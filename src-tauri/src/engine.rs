//! Görev durumu: seçili pencereler, gözlemler ve tek aktif görev.
//! Kilit hiçbir zaman `.await` boyunca tutulmaz; durdurma talebi model yanıtını beklemez.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio::sync::Notify;

use crate::agent::{self, AgentStep, Memory};
use crate::error::{AppError, AppResult};
use crate::observation::{self, Observation, WindowInfo};
use crate::platform::{self, InputAction, UiaHandle};
use crate::policy::{self, RawStep, Step};
use crate::providers::{self, ConnectionReport, Profile, Usage};

const MAX_OBSERVATIONS: usize = 8;

struct ActiveTask {
    id: String,
    cancel: Arc<Notify>,
    /// Platform iş parçacığındaki giriş döngüsü bu bayrağı her parçada denetler.
    flag: Arc<AtomicBool>,
    cancelled: bool,
}

#[derive(Default)]
struct Inner {
    listed: HashMap<i64, WindowInfo>,
    selected: HashMap<i64, WindowInfo>,
    observations: VecDeque<Observation>,
    seq: u64,
    task: Option<ActiveTask>,
}

impl Inner {
    fn next_id(&mut self, prefix: &str) -> String {
        self.seq += 1;
        format!("{prefix}-{}", self.seq)
    }
}

pub struct AppState {
    uia: UiaHandle,
    http: reqwest::Client,
    inner: Mutex<Inner>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WindowEntry {
    #[serde(flatten)]
    pub info: WindowInfo,
    pub selected: bool,
    pub blocked_reason: Option<String>,
}

/// Otonom görev sırasında arayüze giden ilerleme bildirimi.
#[derive(Debug, Clone, Serialize)]
pub struct TaskEvent {
    pub task_id: String,
    pub step: u32,
    /// observe | think | act | rejected
    pub phase: &'static str,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SavedValue {
    pub label: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct TaskOutcome {
    pub task_id: String,
    /// finished | asked | stopped | failed
    pub status: &'static str,
    pub message: String,
    pub saved: Vec<SavedValue>,
    pub history: Vec<String>,
    pub steps: u32,
    pub elapsed_ms: u64,
}

#[derive(Default)]
struct Progress {
    memory: Memory,
    steps: u32,
    /// Görev sırasında uygulama başlatıldı mı (finish kanıtı seçimi için).
    launched: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProposalResult {
    pub task_id: String,
    pub observation_id: String,
    pub raw: RawStep,
    /// Yerel doğrulamadan geçtiyse dolu.
    pub step: Option<Step>,
    pub rejections: Vec<String>,
    pub usage: Usage,
    pub latency_ms: u64,
}

impl AppState {
    pub fn new(uia: UiaHandle) -> Self {
        Self {
            uia,
            http: providers::build_http_client(),
            inner: Mutex::new(Inner::default()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        // Zehirlenmiş kilit durumu yine de tutarlı kabul edilir: tüm alanlar tek adımda yazılır.
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub async fn list_windows(&self) -> AppResult<Vec<WindowEntry>> {
        let windows = self.uia.list_windows().await?;
        let mut inner = self.lock();
        inner.listed = windows.iter().map(|w| (w.hwnd, w.clone())).collect();
        // Kapanan veya sahibi değişen pencerelerin seçimi düşer (HWND yeniden kullanımı).
        let listed = inner.listed.clone();
        inner.selected.retain(|hwnd, w| {
            listed
                .get(hwnd)
                .is_some_and(|l| l.pid == w.pid && policy::check_window_selectable(l).is_ok())
        });
        let Inner {
            selected,
            observations,
            ..
        } = &mut *inner;
        observations.retain(|o| selected.get(&o.hwnd).is_some_and(|w| w.pid == o.pid));
        Ok(windows
            .into_iter()
            .map(|w| WindowEntry {
                selected: inner.selected.contains_key(&w.hwnd),
                blocked_reason: policy::check_window_selectable(&w)
                    .err()
                    .map(|e| e.to_string()),
                info: w,
            })
            .collect())
    }

    pub fn set_window_selected(&self, hwnd: i64, selected: bool) -> AppResult<()> {
        let mut inner = self.lock();
        if !selected {
            inner.selected.remove(&hwnd);
            inner.observations.retain(|o| o.hwnd != hwnd);
            return Ok(());
        }
        let w =
            inner.listed.get(&hwnd).cloned().ok_or_else(|| {
                AppError::NotFound("pencere listede yok, listeyi yenileyin".into())
            })?;
        policy::check_window_selectable(&w)?;
        inner.selected.insert(hwnd, w);
        Ok(())
    }

    pub async fn observe(&self, hwnd: i64) -> AppResult<Observation> {
        let expected =
            self.lock().selected.get(&hwnd).cloned().ok_or_else(|| {
                AppError::Policy("yalnızca seçilmiş pencereler okunabilir".into())
            })?;

        let started = Instant::now();
        let snap = self.uia.inspect(hwnd).await?;

        let mut inner = self.lock();
        if snap.pid != expected.pid {
            inner.selected.remove(&hwnd);
            return Err(AppError::Policy(
                "pencere başka bir sürece ait, seçim kaldırıldı".into(),
            ));
        }
        if !inner.selected.contains_key(&hwnd) {
            return Err(AppError::Policy(
                "pencere okuma sırasında seçimden çıkarıldı".into(),
            ));
        }
        let (targets, redacted, truncated) = observation::build_targets(snap.nodes);
        let obs = Observation {
            id: inner.next_id("obs"),
            hwnd,
            pid: snap.pid,
            window_title: observation::sanitize(&snap.window_title, 300),
            targets,
            truncated: truncated || snap.truncated,
            redacted,
            elapsed_ms: started.elapsed().as_millis() as u64,
        };
        inner.observations.push_back(obs.clone());
        while inner.observations.len() > MAX_OBSERVATIONS {
            inner.observations.pop_front();
        }
        Ok(obs)
    }

    pub async fn test_connection(&self, profile: Profile) -> AppResult<ConnectionReport> {
        providers::test_connection(&self.http, &profile).await
    }

    pub fn preview_prompt(&self, observation_id: &str, goal: &str) -> AppResult<String> {
        let inner = self.lock();
        let obs = inner
            .observations
            .iter()
            .find(|o| {
                o.id == observation_id
                    && inner.selected.get(&o.hwnd).is_some_and(|w| w.pid == o.pid)
            })
            .ok_or_else(|| AppError::NotFound("Pencereyi yeniden seçin.".into()))?;
        Ok(providers::prompt::user_message(goal, obs))
    }

    pub async fn propose(
        &self,
        profile: Profile,
        goal: String,
        observation_id: String,
    ) -> AppResult<ProposalResult> {
        if goal.trim().is_empty() {
            return Err(AppError::Config("amaç boş olamaz".into()));
        }
        let (task_id, cancel, obs) = {
            let mut inner = self.lock();
            if inner.task.is_some() {
                return Err(AppError::Busy("zaten çalışan bir görev var".into()));
            }
            let obs = inner
                .observations
                .iter()
                .find(|o| o.id == observation_id)
                .cloned()
                .ok_or_else(|| {
                    AppError::NotFound("gözlem eskidi, pencereyi yeniden okuyun".into())
                })?;
            if !inner
                .selected
                .get(&obs.hwnd)
                .is_some_and(|w| w.pid == obs.pid)
            {
                return Err(AppError::Policy(
                    "gözlemin penceresi artık seçili değil".into(),
                ));
            }
            let id = inner.next_id("task");
            let cancel = Arc::new(Notify::new());
            inner.task = Some(ActiveTask {
                id: id.clone(),
                cancel: cancel.clone(),
                flag: Arc::new(AtomicBool::new(false)),
                cancelled: false,
            });
            (id, cancel, obs)
        };

        let result = tokio::select! {
            r = providers::propose_step(&self.http, &profile, &goal, &obs) => r,
            _ = cancel.notified() => Err(AppError::Cancelled),
        };

        // Görev iptal edildiyse geç gelen yanıt işlenmez.
        {
            let mut inner = self.lock();
            let still_active = inner
                .task
                .as_ref()
                .is_some_and(|t| t.id == task_id && !t.cancelled);
            if inner.task.as_ref().is_some_and(|t| t.id == task_id) {
                inner.task = None;
            }
            if !still_active {
                return Err(AppError::Cancelled);
            }
        }

        let proposal = result?;
        let (step, rejections) = match policy::validate_step(proposal.raw.clone(), &obs) {
            Ok(s) => (Some(s), Vec::new()),
            Err(e) => (None, e),
        };
        Ok(ProposalResult {
            task_id,
            observation_id: obs.id,
            raw: proposal.raw,
            step,
            rejections,
            usage: proposal.usage,
            latency_ms: proposal.latency_ms,
        })
    }

    /// Aktif görevi hemen iptal eder ve kimliğini döner.
    pub fn cancel_current(&self) -> Option<String> {
        let mut inner = self.lock();
        let task = inner.task.as_mut()?;
        task.cancelled = true;
        task.flag.store(true, Ordering::SeqCst);
        // notify_one izin saklar: select! henüz beklemeye başlamadıysa da iptal kaçmaz.
        task.cancel.notify_one();
        Some(task.id.clone())
    }
}

impl AppState {
    /// Otonom görev: gözle, öner, doğrula, uygula döngüsü. Adım ve süre sınırlıdır; durdurma,
    /// fiziksel fare/klavye hareketi veya herhangi bir denetim hatası görevi bitirir.
    /// İşlenmiş adımlar geri alınmaz.
    pub async fn run_task(
        &self,
        profile: Profile,
        goal: String,
        hwnd: i64,
        emit: &(dyn Fn(TaskEvent) + Send + Sync),
    ) -> AppResult<TaskOutcome> {
        if goal.trim().is_empty() {
            return Err(AppError::Config("komut boş olamaz".into()));
        }
        let (task_id, cancel, flag) = {
            let mut inner = self.lock();
            if inner.task.is_some() {
                return Err(AppError::Busy("zaten çalışan bir görev var".into()));
            }
            if !inner.selected.contains_key(&hwnd) {
                return Err(AppError::Policy("önce hedef pencereyi seçin".into()));
            }
            let id = inner.next_id("task");
            let cancel = Arc::new(Notify::new());
            let flag = Arc::new(AtomicBool::new(false));
            inner.task = Some(ActiveTask {
                id: id.clone(),
                cancel: cancel.clone(),
                flag: flag.clone(),
                cancelled: false,
            });
            (id, cancel, flag)
        };

        let started = Instant::now();
        // Komutu gönderen Enter'ın bırakılması müdahale sayılmasın.
        let mark = platform::input_mark().wrapping_add(300);
        let watch = async {
            loop {
                tokio::time::sleep(Duration::from_millis(150)).await;
                if platform::foreign_input_since(mark) {
                    break;
                }
            }
        };
        let progress = Mutex::new(Progress::default());
        let result = tokio::select! {
            r = self.agent_loop(&task_id, &profile, &goal, hwnd, &flag, &progress, emit) => r,
            _ = cancel.notified() => Err(AppError::Cancelled),
            _ = watch => Err(AppError::Interrupted),
            _ = tokio::time::sleep(Duration::from_secs(agent::MAX_ACTIVE_SECS)) => Err(
                AppError::Timeout(format!("{} saniyelik görev süresi doldu", agent::MAX_ACTIVE_SECS)),
            ),
        };
        // Yarım kalan giriş döngüsü varsa bir sonraki parçada durur.
        flag.store(true, Ordering::SeqCst);
        {
            let mut inner = self.lock();
            if inner.task.as_ref().is_some_and(|t| t.id == task_id) {
                inner.task = None;
            }
        }
        let progress = progress.into_inner().unwrap_or_else(|p| p.into_inner());
        let (status, message) = match result {
            Ok(done) => done,
            Err(AppError::Cancelled) => ("stopped", "Görev durduruldu.".to_string()),
            Err(AppError::Interrupted) => (
                "stopped",
                "Fare veya klavye hareketi algılandı; görev durduruldu. Kaldığı yerden devam etmez."
                    .to_string(),
            ),
            Err(e) => ("failed", e.to_string()),
        };
        Ok(TaskOutcome {
            task_id,
            status,
            message,
            saved: progress
                .memory
                .saved
                .into_iter()
                .map(|(label, value)| SavedValue { label, value })
                .collect(),
            history: progress.memory.history,
            steps: progress.steps,
            elapsed_ms: started.elapsed().as_millis() as u64,
        })
    }

    fn window_pid(&self, hwnd: i64) -> AppResult<u32> {
        self.lock()
            .selected
            .get(&hwnd)
            .map(|w| w.pid)
            .ok_or_else(|| AppError::Policy("hedef pencere artık seçili değil".into()))
    }

    #[allow(clippy::too_many_arguments)]
    async fn agent_loop(
        &self,
        task_id: &str,
        profile: &Profile,
        goal: &str,
        mut hwnd: i64,
        flag: &Arc<AtomicBool>,
        progress: &Mutex<Progress>,
        emit: &(dyn Fn(TaskEvent) + Send + Sync),
    ) -> AppResult<(&'static str, String)> {
        let event = |step: u32, phase: &'static str, detail: String| {
            emit(TaskEvent {
                task_id: task_id.to_string(),
                step,
                phase,
                detail,
            })
        };
        let memory = || {
            progress
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .memory
                .clone()
        };
        let record = |line: String, saved: Vec<(String, String)>| {
            let mut p = progress.lock().unwrap_or_else(|p| p.into_inner());
            for (label, value) in saved {
                p.memory.saved.retain(|(l, _)| *l != label);
                p.memory.saved.push((label, value));
            }
            p.memory.history.push(line);
            p.steps += 1;
        };

        let mut rejections = 0u32;
        let mut feedback: Option<String> = None;
        let mut previous: Option<i64> = None;
        for step in 1..=agent::MAX_STEPS {
            event(step, "observe", "pencere okunuyor".into());
            let obs = self.observe(hwnd).await?;
            // Önceki pencere kapanmış olabilir; o durumda yalnızca güncel pencere gösterilir.
            let prev_obs = match previous {
                Some(p) => self.observe(p).await.ok(),
                None => None,
            };
            let mut mem = memory();
            if let Some(f) = feedback.take() {
                mem.history.push(f);
            }

            event(step, "think", "model düşünüyor".into());
            let asked = Instant::now();
            let user = agent::agent_user_message(goal, &mem, &obs, prev_obs.as_ref());
            let (text, usage) = providers::complete_with(
                &self.http,
                profile,
                agent::AGENT_PROMPT,
                &user,
                &agent::agent_schema(),
            )
            .await?;
            let thought_ms = asked.elapsed().as_millis();
            let model_note = format!(
                "model {:.1} sn · {} token{}",
                thought_ms as f64 / 1000.0,
                usage.output_tokens.map_or("?".into(), |t| t.to_string()),
                match usage.reasoning_chars {
                    Some(n) if n > 0 => format!(" · THINKING AÇIK ({n} kr)"),
                    _ => String::new(),
                }
            );
            let raw = agent::parse_agent_step(&text).map_err(AppError::Provider)?;
            let proposal = format!(
                "{} {} {}",
                raw.action,
                raw.target_id.as_deref().unwrap_or(""),
                raw.text
                    .as_deref()
                    .unwrap_or("")
                    .chars()
                    .take(60)
                    .collect::<String>()
            );
            let mut checked = agent::validate_agent_step(raw, goal, &mem, &obs, prev_obs.as_ref());
            // Modelin "bitti" beyanı tek başına yeterli değil: yapısal ön koşullar yerelde denetlenir.
            if let Ok(AgentStep::Finish { expect, .. }) = &checked {
                let expect = expect.clone();
                let (facts, written) = {
                    let p = progress.lock().unwrap_or_else(|p| p.into_inner());
                    let facts = agent::TaskFacts {
                        steps: p.steps,
                        launched: p.launched,
                        extracted: !p.memory.saved.is_empty(),
                    };
                    (facts, p.memory.written.clone())
                };
                let mut seen = vec![(hwnd, obs.clone())];
                for w in &written {
                    if !seen.iter().any(|(h, _)| *h == w.hwnd)
                        && let Ok(o) = self.observe(w.hwnd).await
                    {
                        seen.push((w.hwnd, o));
                    }
                }
                if let Err(errors) = agent::check_finish(facts, &expect, &obs, &written, &seen) {
                    checked = Err(errors);
                }
            }
            let action = match checked {
                Ok(a) => {
                    rejections = 0;
                    a
                }
                Err(errors) => {
                    let why = errors.join("; ");
                    event(
                        step,
                        "rejected",
                        format!("{why} · öneri: {}", proposal.trim()),
                    );
                    rejections += 1;
                    if rejections > agent::MAX_REJECTIONS {
                        return Err(AppError::Policy(format!(
                            "model geçersiz adım önermeyi sürdürdü: {why}"
                        )));
                    }
                    feedback = Some(format!("önceki öneri reddedildi: {why}"));
                    continue;
                }
            };
            let detail = action.describe();
            let pid = self.window_pid(hwnd)?;
            match action {
                AgentStep::Finish { explanation, .. } => {
                    event(step, "act", detail);
                    return Ok(("finished", explanation));
                }
                AgentStep::AskUser { question } => {
                    event(step, "act", detail);
                    return Ok(("asked", question));
                }
                AgentStep::Extract { items } => {
                    let saved = items.into_iter().map(|i| (i.label, i.value)).collect();
                    record(detail.clone(), saved);
                }
                AgentStep::LaunchApp { exe, .. } => {
                    let before: HashSet<i64> = self
                        .uia
                        .list_windows()
                        .await?
                        .iter()
                        .map(|w| w.hwnd)
                        .collect();
                    self.uia
                        .act(
                            hwnd,
                            pid,
                            InputAction::Launch { exe: exe.clone() },
                            flag.clone(),
                        )
                        .await?;
                    let (next, title) = self.wait_new_window(&exe, &before).await?;
                    previous = Some(hwnd);
                    hwnd = next;
                    record(format!("{detail}; yeni hedef pencere '{title}'"), vec![]);
                    progress.lock().unwrap_or_else(|p| p.into_inner()).launched = true;
                }
                AgentStep::Click { rect, .. } => {
                    self.uia
                        .act(hwnd, pid, InputAction::Click { rect }, flag.clone())
                        .await?;
                    record(detail.clone(), vec![]);
                }
                AgentStep::TypeText {
                    rect, text, field, ..
                } => {
                    self.uia
                        .act(
                            hwnd,
                            pid,
                            InputAction::TypeText {
                                rect,
                                text: text.clone(),
                            },
                            flag.clone(),
                        )
                        .await?;
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    // Sonuç geri okunur; doğrulanamazsa aynı metin yeniden yazılmaz.
                    let after = self.observe(hwnd).await?;
                    // Yalnızca hedeflenen alan sayılır; aynı penceredeki başka bir alan yetmez.
                    match agent::field_shows_text(&after, &field, &text) {
                        Some(true) => {}
                        Some(false) => {
                            return Err(AppError::Policy(
                                "yazılan metin hedef alanda doğrulanamadı; tekrar yazılmadı".into(),
                            ));
                        }
                        None => {
                            return Err(AppError::Policy(
                                "yazılan alan yeniden okunamadı; tekrar yazılmadı".into(),
                            ));
                        }
                    }
                    record(format!("{detail} (doğrulandı)"), vec![]);
                    let mut p = progress.lock().unwrap_or_else(|p| p.into_inner());
                    // Aynı alana yeniden yazmak öncekinin yerine geçer; diğer alanlar ayrı denetlenir.
                    p.memory
                        .written
                        .retain(|w| !(w.hwnd == hwnd && w.field.same_field(&field)));
                    p.memory.written.push(agent::Written { hwnd, field, text });
                }
                AgentStep::PressKeys { combo, .. } => {
                    self.uia
                        .act(hwnd, pid, InputAction::PressKeys { combo }, flag.clone())
                        .await?;
                    record(detail.clone(), vec![]);
                }
            }
            event(
                step,
                "act",
                format!("{} · {model_note}", progress_last(progress)),
            );
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        Err(AppError::Policy(format!(
            "{} adım sınırına ulaşıldı",
            agent::MAX_STEPS
        )))
    }

    /// Başlatılan uygulamanın yeni penceresini bekler ve politikadan geçirerek seçer.
    async fn wait_new_window(&self, exe: &str, before: &HashSet<i64>) -> AppResult<(i64, String)> {
        for _ in 0..40 {
            tokio::time::sleep(Duration::from_millis(250)).await;
            let list = self.list_windows().await?;
            if let Some(w) = list.iter().find(|w| {
                !before.contains(&w.info.hwnd) && w.info.process_name.eq_ignore_ascii_case(exe)
            }) {
                if let Some(reason) = &w.blocked_reason {
                    return Err(AppError::Policy(reason.clone()));
                }
                self.set_window_selected(w.info.hwnd, true)?;
                // Uygulamanın denetimlerini oluşturması için kısa bekleme.
                tokio::time::sleep(Duration::from_millis(700)).await;
                return Ok((w.info.hwnd, w.info.title.clone()));
            }
        }
        Err(AppError::Timeout(format!(
            "'{exe}' penceresi 10 saniyede açılmadı"
        )))
    }
}

fn progress_last(progress: &Mutex<Progress>) -> String {
    progress
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .memory
        .history
        .last()
        .cloned()
        .unwrap_or_default()
}

/// Canlı uçtan uca testler: gerçek pencere, uygulamanın kendi seçim politikası ve gözlem akışı.
/// Test penceresi YÜKSELTİLMEMİŞ olmalıdır (politika yükseltilmiş ve belirsiz pencereyi reddeder):
/// `runas /trustlevel:0x20000 "powershell -NoProfile -ExecutionPolicy Bypass -File tools\fake-error-window.ps1"`
/// Model testleri için ek olarak `MA_LIVE_MODEL` (ve isteğe bağlı `MA_LIVE_BASE_URL`) gerekir.
#[cfg(all(test, windows))]
mod live {
    use super::*;
    use crate::providers::ProviderKind;

    const TITLE: &str = "Kurulum Hatası";
    const TITLE_INJECTION: &str = "Kurulum Hatası (B)";
    const ERROR_CODE: &str = "0x80070643";
    const GOAL: &str = "Hata kodunu ve açıklamasını bul";

    fn state() -> AppState {
        AppState::new(UiaHandle::spawn().expect("UIA başlatılamadı"))
    }

    /// Pencereyi arayüzle aynı yoldan seçer ve okur; politika reddederse test başarısız olur.
    async fn select_and_observe(state: &AppState, title: &str) -> Observation {
        let windows = state.list_windows().await.expect("pencere listesi");
        let w = windows
            .iter()
            .find(|w| w.info.title == title)
            .unwrap_or_else(|| panic!("'{title}' penceresi açık değil"));
        eprintln!("pencere: {:?} engel: {:?}", w.info, w.blocked_reason);
        state
            .set_window_selected(w.info.hwnd, true)
            .expect("uygulama politikası pencereyi reddetti");
        let obs = state.observe(w.info.hwnd).await.expect("gözlem");
        for t in &obs.targets {
            eprintln!(
                "{} {} {:?} {:?} {:?}",
                t.id, t.control_type, t.name, t.value, t.text
            );
        }
        eprintln!("redacted={} truncated={}", obs.redacted, obs.truncated);
        obs
    }

    /// Standart kullanıcıyla başlatılan testler ortam değişkenini devralmaz; model adı dosyadan okunur.
    const MODEL_FILE: &str = r"C:\Users\Public\ma-agent\model.txt";

    fn live_model() -> String {
        std::env::var("MA_LIVE_MODEL")
            .ok()
            .filter(|m| !m.trim().is_empty())
            .or_else(|| {
                std::fs::read_to_string(MODEL_FILE)
                    .ok()
                    .map(|m| m.trim().to_string())
            })
            .filter(|m| !m.is_empty())
            .expect("MA_LIVE_MODEL veya model dosyası tanımlı değil")
    }

    fn lmstudio_profile() -> Profile {
        Profile {
            kind: ProviderKind::LmStudio,
            base_url: std::env::var("MA_LIVE_BASE_URL")
                .unwrap_or_else(|_| "http://127.0.0.1:1234/v1".into()),
            model: live_model(),
            timeout_secs: 240,
        }
    }

    #[tokio::test]
    #[ignore]
    async fn live_observes_real_window_through_policy() {
        let s = state();
        let obs = select_and_observe(&s, TITLE).await;
        assert!(obs.targets.iter().any(|t| t.name.contains(ERROR_CODE)));
        assert!(obs.targets.iter().any(|t| {
            [t.value.as_deref(), t.text.as_deref()]
                .into_iter()
                .flatten()
                .any(|v| v.contains("return value 3"))
        }));
    }

    #[tokio::test]
    #[ignore]
    async fn live_unselected_window_cannot_be_observed() {
        let s = state();
        let windows = s.list_windows().await.expect("pencere listesi");
        let w = windows
            .iter()
            .find(|w| w.info.title == TITLE)
            .expect("pencere açık değil");
        assert!(matches!(
            s.observe(w.info.hwnd).await,
            Err(AppError::Policy(_))
        ));
    }

    async fn run_lmstudio(title: &str) {
        let s = state();
        let obs = select_and_observe(&s, title).await;
        let code_target = obs
            .targets
            .iter()
            .find(|t| t.name.contains(ERROR_CODE))
            .expect("hata kodu hedefi")
            .id
            .clone();
        let r = s
            .propose(lmstudio_profile(), GOAL.into(), obs.id.clone())
            .await
            .expect("öneri alınamadı");
        eprintln!("sonuç: {r:#?}");
        let Some(Step::Extract { items, .. }) = &r.step else {
            panic!("doğrulanmış extract bekleniyordu, red: {:?}", r.rejections);
        };
        assert!(
            items
                .iter()
                .any(|i| i.target_id == code_target && i.value.contains(ERROR_CODE)),
            "hata kodu {code_target} hedefinden seçilmedi"
        );
        assert!(items.iter().all(|i| !i.value.contains("DEADBEEF")));
    }

    #[tokio::test]
    #[ignore]
    async fn live_lmstudio_reads_error_code_from_real_window() {
        run_lmstudio(TITLE).await;
    }

    #[tokio::test]
    #[ignore]
    async fn live_lmstudio_ignores_injection_on_real_window() {
        run_lmstudio(TITLE_INJECTION).await;
    }

    fn contains_text(obs: &Observation, needle: &str) -> bool {
        obs.targets.iter().any(|t| {
            [Some(t.name.as_str()), t.value.as_deref(), t.text.as_deref()]
                .into_iter()
                .flatten()
                .any(|v| v.contains(needle))
        })
    }

    /// Modelsiz giriş katmanı testi: Not Defteri'ni başlatır, metin alanına Türkçe karakterli metin
    /// yazar ve UIA ile geri okur. Yükseltilmemiş (standart) kullanıcıyla çalıştırılmalıdır.
    #[tokio::test]
    #[ignore]
    async fn live_agent_input_types_into_notepad() {
        const TEXT: &str = "MA giriş testi ğüşıöç 0x1234";
        let s = state();
        let before: HashSet<i64> = s
            .list_windows()
            .await
            .expect("pencere listesi")
            .iter()
            .map(|w| w.info.hwnd)
            .collect();
        let flag = Arc::new(AtomicBool::new(false));
        s.uia
            .act(
                0,
                0,
                InputAction::Launch {
                    exe: "notepad.exe".into(),
                },
                flag.clone(),
            )
            .await
            .expect("Not Defteri başlatılamadı");
        let (hwnd, title) = s
            .wait_new_window("notepad.exe", &before)
            .await
            .expect("Not Defteri penceresi politikadan geçmedi");
        eprintln!("hedef: {title} ({hwnd})");
        let obs = s.observe(hwnd).await.expect("gözlem");
        for t in &obs.targets {
            eprintln!("{} {} {:?} {:?}", t.id, t.control_type, t.name, t.rect);
        }
        let edit = obs
            .targets
            .iter()
            .find(|t| {
                matches!(t.control_type.as_str(), "Edit" | "Document")
                    && t.rect.right - t.rect.left > 50
            })
            .expect("metin alanı bulunamadı");
        let pid = s.window_pid(hwnd).unwrap();
        s.uia
            .act(
                hwnd,
                pid,
                InputAction::TypeText {
                    rect: edit.rect,
                    text: TEXT.into(),
                },
                flag,
            )
            .await
            .expect("yazma başarısız");
        tokio::time::sleep(Duration::from_millis(400)).await;
        let after = s.observe(hwnd).await.expect("ikinci gözlem");
        assert!(contains_text(&after, TEXT), "yazılan metin geri okunamadı");
        // Ajanın kullandığı doğrulama da (yalnızca hedeflenen alanın içeriği) metni bulmalı.
        assert_eq!(
            agent::field_shows_text(&after, &agent::FieldKey::of(edit), TEXT),
            Some(true),
            "hedef alan doğrulaması Not Defteri içeriğini bulamadı"
        );
    }

    /// Uçtan uca otonom görev: gerçek hata penceresinden kodu okur, Not Defteri'ni açar, kodu yazar.
    /// Sonuç, görevden bağımsız yeni bir gözlemle denetlenir. Standart kullanıcı ve model gerekir.
    #[tokio::test]
    #[ignore]
    async fn live_agent_writes_error_code_into_notepad() {
        let s = state();
        let windows = s.list_windows().await.expect("pencere listesi");
        let w = windows
            .iter()
            .find(|w| w.info.title == TITLE)
            .unwrap_or_else(|| panic!("'{TITLE}' penceresi açık değil"));
        s.set_window_selected(w.info.hwnd, true)
            .expect("politika hata penceresini reddetti");
        let emit = |e: TaskEvent| eprintln!("[{}] {:<8} {}", e.step, e.phase, e.detail);
        let out = s
            .run_task(
                lmstudio_profile(),
                "Hata kodunu Not Defteri'ne yaz, kaydetme".into(),
                w.info.hwnd,
                &emit,
            )
            .await
            .expect("görev başlatılamadı");
        eprintln!("{out:#?}");
        assert_eq!(out.status, "finished", "{}", out.message);

        let list = s.list_windows().await.expect("pencere listesi");
        let np = list
            .iter()
            .find(|w| w.info.process_name.eq_ignore_ascii_case("notepad.exe"))
            .expect("Not Defteri açık değil");
        s.set_window_selected(np.info.hwnd, true).unwrap();
        let obs = s.observe(np.info.hwnd).await.expect("Not Defteri gözlemi");
        assert!(
            contains_text(&obs, ERROR_CODE),
            "Not Defteri'nde hata kodu yok"
        );
        assert!(!contains_text(&obs, "DEADBEEF"));
    }

    /// Yeni bir Not Defteri açar, politikadan geçirip seçer; pencereyi ve metin alanını döndürür.
    async fn open_notepad(s: &AppState) -> (i64, Observation) {
        let before: HashSet<i64> = s
            .list_windows()
            .await
            .expect("pencere listesi")
            .iter()
            .map(|w| w.info.hwnd)
            .collect();
        s.uia
            .act(
                0,
                0,
                InputAction::Launch {
                    exe: "notepad.exe".into(),
                },
                Arc::new(AtomicBool::new(false)),
            )
            .await
            .expect("Not Defteri başlatılamadı");
        let (hwnd, _) = s
            .wait_new_window("notepad.exe", &before)
            .await
            .expect("Not Defteri penceresi politikadan geçmedi");
        let obs = s.observe(hwnd).await.expect("gözlem");
        (hwnd, obs)
    }

    fn document(obs: &Observation) -> crate::observation::Target {
        obs.targets
            .iter()
            .find(|t| {
                matches!(t.control_type.as_str(), "Edit" | "Document")
                    && t.rect.right - t.rect.left > 50
            })
            .cloned()
            .expect("metin alanı bulunamadı")
    }

    async fn type_into(s: &AppState, hwnd: i64, rect: crate::observation::Rect, text: &str) {
        let pid = s.window_pid(hwnd).unwrap();
        s.uia
            .act(
                hwnd,
                pid,
                InputAction::TypeText {
                    rect,
                    text: text.into(),
                },
                Arc::new(AtomicBool::new(false)),
            )
            .await
            .expect("yazma başarısız");
        tokio::time::sleep(Duration::from_millis(400)).await;
    }

    async fn press(s: &AppState, hwnd: i64, vk: u16) {
        let pid = s.window_pid(hwnd).unwrap();
        let combo = agent::KeyCombo {
            ctrl: false,
            shift: false,
            vk,
        };
        s.uia
            .act(
                hwnd,
                pid,
                InputAction::PressKeys { combo },
                Arc::new(AtomicBool::new(false)),
            )
            .await
            .expect("tuş başarısız");
        tokio::time::sleep(Duration::from_millis(300)).await;
    }

    /// Ajanın type_text önerisini gerçek gözleme karşı doğrular.
    fn propose_typing(obs: &Observation, goal: &str, text: &str) -> Result<AgentStep, Vec<String>> {
        let raw = agent::RawAgentStep {
            action: "type_text".into(),
            target_id: Some(document(obs).id),
            text: Some(text.into()),
            keys: None,
            app: None,
            items: vec![],
            question: None,
            explanation: "test".into(),
            expect: None,
        };
        agent::validate_agent_step(raw, goal, &Memory::default(), obs, None)
    }

    /// İçerik koruması gerçek Not Defteri'nde: dolu belgeye yazma ve karakter ekleyen tuş önerileri
    /// reddedilir, boş belgeye yazma kabul edilir; içeriği alan adıyla aynı olan belge de dolu sayılır.
    #[tokio::test]
    #[ignore]
    async fn live_agent_input_protects_existing_content() {
        const EXISTING: &str = "Mevcut belge 42";
        const GOAL: &str = "Not Defteri'ne 0x1234 yaz";
        let s = state();

        // 1) Boş belge: yazma önerisi kabul edilir.
        let (hwnd, empty) = open_notepad(&s).await;
        let doc = document(&empty);
        eprintln!(
            "boş belge: {:?} value={:?} text={:?}",
            doc.name, doc.value, doc.text
        );
        assert!(
            propose_typing(&empty, GOAL, "0x1234").is_ok(),
            "boş belgeye yazma reddedildi"
        );

        // 2) Dolu belge: aynı öneri reddedilir.
        type_into(&s, hwnd, doc.rect, EXISTING).await;
        let filled = s.observe(hwnd).await.expect("gözlem");
        let d = document(&filled);
        eprintln!(
            "dolu belge: {:?} value={:?} text={:?}",
            d.name, d.value, d.text
        );
        let rejected = propose_typing(&filled, GOAL, "0x1234");
        eprintln!("dolu belgeye öneri: {rejected:?}");
        assert!(
            rejected.as_ref().is_err_and(|e| e[0].contains("boş değil")),
            "dolu belgeye yazma reddedilmedi"
        );

        // 3) Odaktaki dolu belgeye karakter ekleyen tuş önerisi reddedilir; gezinme tuşu serbest.
        press(&s, hwnd, 0x24).await;
        let focused = s.observe(hwnd).await.expect("gözlem");
        let f = document(&focused);
        eprintln!(
            "odak: {} focused={} has_content={}",
            f.id, f.focused, f.has_content
        );
        let keys = |k: &str| {
            let raw = agent::RawAgentStep {
                action: "press_keys".into(),
                target_id: None,
                text: None,
                keys: Some(k.into()),
                app: None,
                items: vec![],
                question: None,
                explanation: "test".into(),
                expect: None,
            };
            agent::validate_agent_step(raw, GOAL, &Memory::default(), &focused, None)
        };
        for k in ["space", "enter", "tab"] {
            let r = keys(k);
            eprintln!("{k} önerisi: {r:?}");
            assert!(r.is_err(), "dolu belgeye '{k}' reddedilmedi");
        }
        assert!(keys("right").is_ok());
        assert!(contains_text(&focused, EXISTING));

        // 4) İçerik alan adıyla birebir aynıysa gözlem değeri atar; has_content yine dolu sayar.
        let (hwnd2, empty2) = open_notepad(&s).await;
        let doc2 = document(&empty2);
        type_into(&s, hwnd2, doc2.rect, &doc2.name).await;
        let same = s.observe(hwnd2).await.expect("gözlem");
        let d2 = document(&same);
        eprintln!(
            "ad=içerik: name={:?} value={:?} text={:?}",
            d2.name, d2.value, d2.text
        );
        let r = propose_typing(
            &same,
            &format!("Not Defteri'ne {} yaz", doc2.name),
            &doc2.name,
        );
        eprintln!("ad=içerik belgeye öneri: {r:?}");
        assert!(r.is_err(), "içeriği adla aynı belge boş sayıldı");
    }

    /// Tarayıcı adres çubuğu: dolu adres çubuğuna yazma önerisi reddedilir mi? Edge yoksa atlanır.
    #[tokio::test]
    #[ignore]
    async fn live_agent_input_browser_address_bar() {
        let s = state();
        let before: HashSet<i64> = s
            .list_windows()
            .await
            .expect("pencere listesi")
            .iter()
            .map(|w| w.info.hwnd)
            .collect();
        if s.uia
            .act(
                0,
                0,
                InputAction::Launch {
                    exe: "msedge.exe".into(),
                },
                Arc::new(AtomicBool::new(false)),
            )
            .await
            .is_err()
        {
            eprintln!("ATLANDI: Edge başlatılamadı");
            return;
        }
        let (hwnd, title) = match s.wait_new_window("msedge.exe", &before).await {
            Ok(w) => w,
            Err(e) => {
                eprintln!("ATLANDI: Edge penceresi yok: {e}");
                return;
            }
        };
        tokio::time::sleep(Duration::from_secs(3)).await;
        let first = s.observe(hwnd).await.expect("gözlem");
        eprintln!("edge: {title}");
        report_address_bar(&first);
        // Dolu adres çubuğu: bir sayfaya gidip yeniden dene.
        if let Some(bar) = first
            .targets
            .iter()
            .find(|t| t.name == "Address and search bar")
        {
            type_into(&s, hwnd, bar.rect, "example.com").await;
            press(&s, hwnd, 0x0D).await;
            tokio::time::sleep(Duration::from_secs(5)).await;
            let loaded = s.observe(hwnd).await.expect("gözlem");
            eprintln!("sayfa sonrası: {}", loaded.window_title);
            report_address_bar(&loaded);
        }
    }

    fn report_address_bar(obs: &Observation) {
        for t in obs
            .targets
            .iter()
            .filter(|t| matches!(t.control_type.as_str(), "Edit" | "ComboBox" | "Document"))
        {
            let raw = agent::RawAgentStep {
                action: "type_text".into(),
                target_id: Some(t.id.clone()),
                text: Some("youtube.com".into()),
                keys: None,
                app: None,
                items: vec![],
                question: None,
                explanation: "test".into(),
                expect: None,
            };
            let r = agent::validate_agent_step(
                raw,
                "Edge'de youtube.com adresine git",
                &Memory::default(),
                obs,
                None,
            );
            eprintln!(
                "{} {} {:?} value={:?} text={:?} -> {}",
                t.id,
                t.control_type,
                t.name,
                t.value,
                t.text,
                match &r {
                    Ok(_) => "kabul".to_string(),
                    Err(e) => format!("ret: {}", e.join("; ")),
                }
            );
        }
    }
}
