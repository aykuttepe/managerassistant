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

/// Duraklatılmış görev bu süreden sonra devam ettirilemez.
pub const PAUSE_TTL_SECS: u64 = 600;
/// Sürdürmeden sonra fare hareketinin müdahale sayılmadığı süre.
const RESUME_GRACE_MS: u64 = 1_500;
/// Uygulama penceresi bekleme denemeleri (×250 ms): adımda 10 sn, devamda 2 sn.
const LAUNCH_WAIT_TRIES: u32 = 40;
const SETTLE_WAIT_TRIES: u32 = 8;
/// Modele gösterilen en fazla geçilebilir pencere sayısı. Düşük sınır aranan pencereyi gizler.
const MAX_WINDOW_CHOICES: usize = 24;
/// `read_windows`: pencere başına özet uzunluğu ve toplam süre.
const SURVEY_CHARS: usize = 600;
const SURVEY_BUDGET: Duration = Duration::from_secs(20);
/// `read_windows` sırasında görüntüsü okunan en fazla pencere (her biri iki model çağrısı).
const MAX_SURVEY_IMAGES: usize = 2;
/// UIA bundan az metin veriyorsa pencerenin görüntüsüne bakılır veya modele bu önerilir.
const POOR_TEXT_CHARS: usize = 20;
/// Görev açık bir pencere olmadan başladı: ekran boştur, ajan önce uygulama açar veya pencereye geçer.
pub const NO_WINDOW: i64 = 0;

/// Görevin (yeniden) başlatılma koşulları.
struct Start {
    /// Şimdiye kadar harcanan etkin süre.
    active: Duration,
    /// Bu süre boyunca fiziksel giriş müdahale sayılmaz; izleme sonunda yeniden başlar.
    grace: Duration,
}

struct ActiveTask {
    id: String,
    cancel: Arc<Notify>,
    /// Platform iş parçacığındaki giriş döngüsü bu bayrağı her parçada denetler.
    flag: Arc<AtomicBool>,
    cancelled: bool,
    /// İptal duraklatma için istendi; durdurma talebi bunu her zaman geçersiz kılar.
    pause: bool,
}

/// Duraklatılmış veya kullanıcıya soru sorup bekleyen otonom görev: kaldığı yerden devam etmek
/// için gereken her şey.
struct Parked {
    id: String,
    /// Görev soru sorduysa yanıt zorunludur ve amaca 'Kullanıcı yanıtı' olarak eklenir.
    asked: bool,
    goal: String,
    progress: Progress,
    /// Şimdiye kadar harcanan etkin süre; duraklatma süresi sayılmaz.
    active: Duration,
    since: Instant,
}

#[derive(Default)]
struct Inner {
    listed: HashMap<i64, WindowInfo>,
    selected: HashMap<i64, WindowInfo>,
    observations: VecDeque<Observation>,
    seq: u64,
    task: Option<ActiveTask>,
    parked: Option<Parked>,
}

impl Inner {
    fn next_id(&mut self, prefix: &str) -> String {
        self.seq += 1;
        format!("{prefix}-{}", self.seq)
    }

    fn activate(&mut self, id: String) -> (Arc<Notify>, Arc<AtomicBool>) {
        let cancel = Arc::new(Notify::new());
        let flag = Arc::new(AtomicBool::new(false));
        self.task = Some(ActiveTask {
            id,
            cancel: cancel.clone(),
            flag: flag.clone(),
            cancelled: false,
            pause: false,
        });
        (cancel, flag)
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
    /// observe | think | act | rejected | resume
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
    /// finished | asked | paused | stopped | failed
    pub status: &'static str,
    pub message: String,
    pub saved: Vec<SavedValue>,
    pub history: Vec<String>,
    pub steps: u32,
    pub elapsed_ms: u64,
}

/// Uygulanmış ama sonucu henüz kaydedilmemiş adım. Görev bu arada duraklatılırsa devamda
/// tamamlanır: yeni pencere aranır veya yazılan metin hedef alanda doğrulanır.
#[derive(Clone)]
enum Pending {
    Launch {
        exe: String,
        before: HashSet<i64>,
        detail: String,
        /// Yeni belge penceresi: önceki (kaynak) pencere değişmez.
        new_document: bool,
    },
    Type {
        hwnd: i64,
        field: agent::FieldKey,
        text: String,
        detail: String,
    },
}

#[derive(Clone, Default)]
struct Progress {
    memory: Memory,
    steps: u32,
    /// Görev sırasında uygulama başlatıldı mı (finish kanıtı seçimi için).
    launched: bool,
    /// Reddedilenler dahil döngü turu; adım sınırı buna uygulanır ve devamda sıfırlanmaz.
    rounds: u32,
    /// Güncel hedef pencere ve (uygulama başlatıldıysa) bir önceki pencere.
    hwnd: i64,
    previous: Option<i64>,
    /// Bir sonraki model çağrısına tek seferlik eklenecek not (ör. devam bildirimi).
    notice: Option<String>,
    /// Bu göreve eklenmiş ek talimat sayısı.
    instructions: u32,
    pending: Option<Pending>,
    /// `read_windows` sonucu: pencere → (süreç, içerik özeti).
    survey: HashMap<i64, (u32, String)>,
    /// Görüntüsü okunan pencereler ve satırları; sonraki gözlemlere eklenir. Pencerede eylem
    /// yapılınca düşer, çünkü içerik değişmiş olabilir.
    screens: HashMap<i64, Vec<String>>,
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
            let (cancel, _) = inner.activate(id.clone());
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

    /// Aktif görevi hemen iptal eder; duraklatılmış görevi de siler. Etkilenen görevin kimliğini döner.
    pub fn cancel_current(&self) -> Option<String> {
        let mut inner = self.lock();
        let parked = inner.parked.take().map(|p| p.id);
        let Some(task) = inner.task.as_mut() else {
            return parked;
        };
        task.cancelled = true;
        task.pause = false;
        task.flag.store(true, Ordering::SeqCst);
        // notify_one izin saklar: select! henüz beklemeye başlamadıysa da iptal kaçmaz.
        task.cancel.notify_one();
        Some(task.id.clone())
    }

    /// Aktif görevi duraklatır: yarım kalan adım kesilir, görev durumu devam için saklanır.
    /// Zaten duraklatılmış görev varsa onun kimliğini döner. Durdurma talebini geçersiz kılmaz.
    pub fn pause_current(&self) -> Option<String> {
        let mut inner = self.lock();
        let Some(task) = inner.task.as_mut() else {
            return inner.parked.as_ref().map(|p| p.id.clone());
        };
        if !task.cancelled {
            task.cancelled = true;
            task.pause = true;
            task.flag.store(true, Ordering::SeqCst);
            task.cancel.notify_one();
        }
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
        // Otonom görevde başlangıç penceresi elle seçilmek zorunda değil: listede olup politikadan
        // geçen pencere (ör. kısayoldan önceki aktif pencere) burada seçilir. NO_WINDOW ile görev
        // penceresiz başlar.
        let unselected = {
            let inner = self.lock();
            hwnd != NO_WINDOW && inner.task.is_none() && !inner.selected.contains_key(&hwnd)
        };
        if unselected {
            self.set_window_selected(hwnd, true)?;
        }
        let (task_id, cancel, flag) = {
            let mut inner = self.lock();
            if inner.task.is_some() {
                return Err(AppError::Busy("zaten çalışan bir görev var".into()));
            }
            if hwnd != NO_WINDOW && !inner.selected.contains_key(&hwnd) {
                return Err(AppError::Policy("hedef pencere kullanılamıyor".into()));
            }
            // Yeni komut duraklatılmış görevin yerine geçer.
            inner.parked = None;
            let id = inner.next_id("task");
            let (cancel, flag) = inner.activate(id.clone());
            (id, cancel, flag)
        };
        let progress = Progress {
            hwnd,
            ..Progress::default()
        };
        let start = Start {
            active: Duration::ZERO,
            grace: Duration::ZERO,
        };
        self.drive(profile, task_id, goal, progress, start, cancel, flag, emit)
            .await
    }

    /// Duraklatılmış veya soru soran görevi kaldığı yerden sürdürür. Geçmiş, kayıtlı değerler,
    /// hedef pencere, adım sayacı ve harcanan süre korunur; sınırlar toplam görev için geçerlidir.
    /// Boş olmayan `instruction` amaca ek talimat, görev soru sorduysa yanıt olarak eklenir ve
    /// amaçla aynı güvenle değerlendirilir. Soruya boş yanıt verilemez.
    pub async fn resume_task(
        &self,
        profile: Profile,
        instruction: String,
        emit: &(dyn Fn(TaskEvent) + Send + Sync),
    ) -> AppResult<TaskOutcome> {
        let instruction = instruction.trim().to_string();
        if instruction.chars().count() > agent::MAX_TEXT_CHARS {
            return Err(AppError::Config(format!(
                "ek talimat en fazla {} karakter olabilir",
                agent::MAX_TEXT_CHARS
            )));
        }
        let (parked, cancel, flag) = {
            let mut inner = self.lock();
            if inner.task.is_some() {
                return Err(AppError::Busy("zaten çalışan bir görev var".into()));
            }
            let parked = inner.parked.take().ok_or_else(|| {
                AppError::NotFound("devam ettirilecek duraklatılmış görev yok".into())
            })?;
            if parked.since.elapsed() > Duration::from_secs(PAUSE_TTL_SECS) {
                return Err(AppError::Timeout(format!(
                    "görev {} dakikadan uzun duraklatıldı; komutu yeniden verin",
                    PAUSE_TTL_SECS / 60
                )));
            }
            if parked.asked && instruction.is_empty() {
                // Yanıt bekleniyor; görev saklı kalır.
                inner.parked = Some(parked);
                return Err(AppError::Config("asistanın sorusuna yanıt yazın".into()));
            }
            if !instruction.is_empty() && parked.progress.instructions >= agent::MAX_INSTRUCTIONS {
                let limit = agent::MAX_INSTRUCTIONS;
                // Talimat reddedildi; görev saklı kalır.
                inner.parked = Some(parked);
                return Err(AppError::Policy(format!(
                    "bir göreve en fazla {limit} ek talimat veya yanıt verilebilir; yeni komut verin"
                )));
            }
            let (cancel, flag) = inner.activate(parked.id.clone());
            (parked, cancel, flag)
        };
        let Parked {
            id,
            asked,
            mut goal,
            mut progress,
            active,
            ..
        } = parked;
        let (notice, detail) = if asked {
            goal = agent::with_answer(&goal, &instruction);
            progress.instructions += 1;
            (
                "kullanıcı son sorunu yanıtladı; yanıt amaçtaki son 'Kullanıcı yanıtı' satırında, \
                 ekranı yeniden değerlendir"
                    .to_string(),
                format!("yanıt: {instruction}"),
            )
        } else {
            let mut notice = "kullanıcı görevi duraklatıp devam ettirdi".to_string();
            if !instruction.is_empty() {
                goal = agent::with_instruction(&goal, &instruction);
                progress.instructions += 1;
                notice.push_str(" ve amaca ek talimat ekledi");
            }
            notice.push_str(
                "; duraklatma anındaki adım yarım kalmış olabilir, ekranı yeniden değerlendir",
            );
            let detail = if instruction.is_empty() {
                "devam ediliyor".into()
            } else {
                format!("ek talimat: {instruction}")
            };
            (notice, detail)
        };
        progress.notice = Some(notice);
        emit(TaskEvent {
            task_id: id.clone(),
            step: progress.rounds,
            phase: "resume",
            detail,
        });
        // Sürdür düğmesine fareyle tıklanmış olabilir: elin fareden çekilmesi müdahale sayılmasın.
        let start = Start {
            active,
            grace: Duration::from_millis(RESUME_GRACE_MS),
        };
        self.drive(profile, id, goal, progress, start, cancel, flag, emit)
            .await
    }

    /// Görevi kayıtlı denetimin altında yürütür; duraklatılırsa durumunu saklar.
    #[allow(clippy::too_many_arguments)]
    async fn drive(
        &self,
        profile: Profile,
        task_id: String,
        goal: String,
        progress: Progress,
        start: Start,
        cancel: Arc<Notify>,
        flag: Arc<AtomicBool>,
        emit: &(dyn Fn(TaskEvent) + Send + Sync),
    ) -> AppResult<TaskOutcome> {
        let started = Instant::now();
        let active_before = start.active;
        let remaining = Duration::from_secs(agent::MAX_ACTIVE_SECS).saturating_sub(active_before);
        let watch = async {
            // Komutu gönderen Enter'ın bırakılması müdahale sayılmasın. Tolerans süresince imlecin
            // yeri ve zaman işareti yenilenir; izleme imlecin son bırakıldığı yerden başlar.
            let mut mark = platform::input_mark().wrapping_add(300);
            loop {
                tokio::time::sleep(Duration::from_millis(150)).await;
                if started.elapsed() < start.grace {
                    mark = platform::input_mark().wrapping_add(300);
                    continue;
                }
                if platform::foreign_input_since(mark) {
                    break;
                }
            }
        };
        let progress = Mutex::new(progress);
        let result = tokio::select! {
            r = self.agent_loop(&task_id, &profile, &goal, &flag, &progress, emit) => r,
            _ = cancel.notified() => Err(AppError::Cancelled),
            _ = watch => Err(AppError::Interrupted),
            _ = tokio::time::sleep(remaining) => Err(
                AppError::Timeout(format!("{} saniyelik görev süresi doldu", agent::MAX_ACTIVE_SECS)),
            ),
        };
        // Yarım kalan giriş döngüsü varsa bir sonraki parçada durur.
        flag.store(true, Ordering::SeqCst);
        let active = active_before + started.elapsed();
        let mut progress = progress.into_inner().unwrap_or_else(|p| p.into_inner());
        progress.notice = None;
        let (paused, stop_requested) = {
            let mut inner = self.lock();
            let request = inner
                .task
                .as_ref()
                .filter(|t| t.id == task_id)
                .map(|t| (t.cancelled, t.pause));
            if request.is_some() {
                inner.task = None;
            }
            let paused = ends_paused(&result, request);
            let stop_requested = matches!(request, Some((true, false)));
            // Soru soran görev de yanıt beklemek üzere saklanır (durdurma talebi yoksa).
            let asked = !stop_requested && matches!(&result, Ok(("asked", _)));
            if paused || asked {
                inner.parked = Some(Parked {
                    id: task_id.clone(),
                    asked,
                    goal: goal.clone(),
                    progress: progress.clone(),
                    active,
                    since: Instant::now(),
                });
            }
            (paused, stop_requested)
        };
        let (status, message) = match result {
            _ if paused => (
                "paused",
                format!(
                    "Görev duraklatıldı. Ek talimat yazıp veya söyleyip Enter'a bas; boş Enter \
                     kaldığı yerden sürdürür. {} dakika içinde devam edilmezse görev düşer.",
                    PAUSE_TTL_SECS / 60
                ),
            ),
            // Soru metni arayüzde gösterilir; yanıt komut alanından resume_task ile gelir.
            // Aynı anda durdurulan görevin sorusu saklanmadığı için yanıtlanamaz.
            Ok(("asked", _)) if stop_requested => ("stopped", "Görev durduruldu.".to_string()),
            Ok((status, message)) => (status, message),
            Err(AppError::Cancelled | AppError::Interrupted) => {
                ("stopped", "Görev durduruldu.".to_string())
            }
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
            elapsed_ms: active.as_millis() as u64,
        })
    }

    fn window_pid(&self, hwnd: i64) -> AppResult<u32> {
        if hwnd == NO_WINDOW {
            return Ok(0);
        }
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

        // Bu adım için art arda reddedilen öneriler ve gerekçeleri. Modele hepsi birlikte gider:
        // sıcaklık 0'da aynı prompt aynı yanlış öneriyi üretir.
        let mut rejected: Vec<String> = Vec::new();
        let can_read_screen = cfg!(windows) && !profile.kind.is_cloud();
        let (mut hwnd, mut previous, mut feedback, pending) = {
            let mut p = progress.lock().unwrap_or_else(|p| p.into_inner());
            (p.hwnd, p.previous, p.notice.take(), p.pending.take())
        };
        if let Some(pending) = pending {
            let note = self
                .settle(pending, &mut hwnd, &mut previous, progress)
                .await;
            feedback = Some(match feedback {
                Some(f) => format!("{f}; {note}"),
                None => note,
            });
        }
        loop {
            let step = {
                let mut p = progress.lock().unwrap_or_else(|p| p.into_inner());
                if p.rounds >= agent::MAX_STEPS {
                    break;
                }
                p.rounds += 1;
                p.rounds
            };
            event(step, "observe", "pencere okunuyor".into());
            let (survey, screens) = {
                let p = progress.lock().unwrap_or_else(|p| p.into_inner());
                (p.survey.clone(), p.screens.clone())
            };
            let obs = if hwnd == NO_WINDOW {
                Observation {
                    id: self.lock().next_id("obs"),
                    hwnd: NO_WINDOW,
                    pid: 0,
                    window_title: "(açık pencere yok)".into(),
                    targets: Vec::new(),
                    truncated: false,
                    redacted: 0,
                    elapsed_ms: 0,
                }
            } else {
                self.look(hwnd, &screens).await?
            };
            // Önceki pencere kapanmış olabilir; o durumda yalnızca güncel pencere gösterilir.
            let prev_obs = match previous {
                Some(p) => self.look(p, &screens).await.ok(),
                None => None,
            };
            let mut mem = memory();
            // Tarih/saat uygulamadan gelir (model bilemez); duraklatıp sürdürmede de güncel kalır.
            mem.facts = platform::local_now()
                .map(|(date, weekday, time)| agent::time_facts(&date, weekday, &time))
                .unwrap_or_default();
            mem.feedback = feedback.take();
            // Kapanan pencereler seçimden düşsün; liste her adımda güncel izinli pencerelerden kurulur.
            self.list_windows().await?;
            mem.windows = self.window_choices(hwnd);
            for w in &mut mem.windows {
                w.content = survey
                    .get(&w.hwnd)
                    .filter(|(pid, _)| *pid == w.pid)
                    .map(|(_, text)| text.clone());
            }
            mem.screen_read = screens.contains_key(&hwnd);
            mem.screen_unavailable = !can_read_screen;
            mem.process = self
                .lock()
                .selected
                .get(&hwnd)
                .map(|w| w.process_name.clone())
                .unwrap_or_default();

            event(step, "think", "model düşünüyor".into());
            let asked = Instant::now();
            let user = agent::agent_user_message(goal, &mem, &obs, prev_obs.as_ref());
            let (text, usage) = providers::complete_with(
                &self.http,
                profile,
                agent::AGENT_PROMPT,
                &user,
                &agent::agent_schema(&mem),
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
            let proposal = agent::proposal_summary(&raw);
            let mut checked = agent::validate_agent_step(raw, goal, &mem, &obs, prev_obs.as_ref());
            checked = require_window(hwnd, checked);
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
                if let Err(mut errors) = agent::check_finish(facts, &expect, &obs, &written, &seen) {
                    errors.extend(agent::unwritten_hint(&expect, &mem, &obs, prev_obs.as_ref()));
                    checked = Err(errors);
                }
            }
            // Reddedilen veya uygulanamayan öneri: gerekçe modele geri bildirim olarak döner ve aynı
            // turda başka yol denenir; aynı öneri tekrarlanır veya ret sınırı aşılırsa kullanıcıya
            // sorulur. Ret listesi yalnızca bir eylem başarıyla uygulanınca temizlenir.
            macro_rules! reject {
                ($why:expr) => {{
                    let why: String = $why;
                    event(step, "rejected", format!("{why} · öneri: {}", proposal.trim()));
                    match on_rejection(&mut rejected, proposal.trim(), &why) {
                        Ok(note) => {
                            feedback = Some(note);
                            continue;
                        }
                        Err(question) => {
                            let detail = format!("soru: {question}");
                            event(step, "act", detail.clone());
                            progress
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .memory
                                .history
                                .push(detail);
                            return Ok(("asked", question));
                        }
                    }
                }};
            }
            // Eylem uygulanırken çıkan kurtarılabilir hata görevi bitirmez, modele döner. Durdurma,
            // müdahale ve güvenlik reddi her zaman görevi bitirir.
            macro_rules! attempt {
                ($result:expr) => {
                    match $result {
                        Ok(v) => v,
                        Err(e) if recoverable(&e) => {
                            progress.lock().unwrap_or_else(|p| p.into_inner()).pending = None;
                            reject!(format!("eylem uygulanamadı: {e}"))
                        }
                        Err(e) => return Err(e),
                    }
                };
            }
            let action = match checked {
                Ok(a) => a,
                Err(errors) => reject!(errors.join("; ")),
            };
            if matches!(
                action,
                AgentStep::Click { .. } | AgentStep::TypeText { .. } | AgentStep::PressKeys { .. }
            ) {
                progress
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .screens
                    .remove(&hwnd);
            }
            let detail = action.describe();
            let pid = self.window_pid(hwnd)?;
            match action {
                AgentStep::Finish { explanation, .. } => {
                    event(step, "act", detail);
                    return Ok(("finished", explanation));
                }
                AgentStep::AskUser { question } => {
                    event(step, "act", detail.clone());
                    // Soru güvenilmeyen geçmişte kalır; model yanıtın neye ait olduğunu oradan görür.
                    progress
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .memory
                        .history
                        .push(detail);
                    return Ok(("asked", question));
                }
                AgentStep::ReadWindows => {
                    let reader = can_read_screen.then_some(profile);
                    let (found, images) = self.survey(&mem.windows, goal, reader).await;
                    record(detail.clone(), vec![]);
                    let mut p = progress.lock().unwrap_or_else(|p| p.into_inner());
                    p.survey.extend(found);
                    p.screens.extend(images);
                }
                AgentStep::ReadScreen => {
                    // Boş veya alınamayan görüntü de sonuçtur: geçmişe yazılır ve bu pencere için bir
                    // daha sunulmaz. Reddedilseydi model aynı eylemi yineleyip takılırdı.
                    let read = match self.uia.capture(hwnd).await {
                        Ok(images) => providers::read_image(&self.http, profile, &images).await,
                        Err(e) => Err(e),
                    };
                    let (note, lines) = match read {
                        Ok(lines) if !lines.is_empty() => (detail.clone(), lines),
                        Ok(_) => (
                            "hedef pencerenin görüntüsünde okunabilir metin yok; aranan bilgi \
                             burada değil"
                                .into(),
                            vec![],
                        ),
                        // Görüntü desteklemeyen model de (Provider) burada görevi bitirmez.
                        Err(e) if recoverable(&e) || matches!(e, AppError::Provider(_)) => (
                            format!("hedef pencerenin görüntüsü okunamadı ({e})"),
                            vec![],
                        ),
                        Err(e) => return Err(e),
                    };
                    record(note, vec![]);
                    progress
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .screens
                        .insert(hwnd, lines);
                }
                AgentStep::Extract { items } => {
                    let saved = items.into_iter().map(|i| (i.label, i.value)).collect();
                    record(detail.clone(), saved);
                }
                action @ (AgentStep::LaunchApp { .. } | AgentStep::NewDocument { .. }) => {
                    let (exe, input, new_document) = match action {
                        AgentStep::NewDocument { exe, combo } => {
                            (exe, InputAction::PressKeys { combo }, true)
                        }
                        AgentStep::LaunchApp { exe, .. } => {
                            (exe.clone(), InputAction::Launch { exe }, false)
                        }
                        _ => unreachable!(),
                    };
                    let before: HashSet<i64> = self
                        .uia
                        .list_windows()
                        .await?
                        .iter()
                        .map(|w| w.hwnd)
                        .collect();
                    progress.lock().unwrap_or_else(|p| p.into_inner()).pending =
                        Some(Pending::Launch {
                            exe: exe.clone(),
                            before: before.clone(),
                            detail: detail.clone(),
                            new_document,
                        });
                    attempt!(self.uia.act(hwnd, pid, input, flag.clone()).await);
                    // Yeni pencere yükseltilmiş çıkarsa (Policy) ona dokunulmaz; model başka yol dener.
                    let (next, title) = match self
                        .wait_new_window(&exe, &before, LAUNCH_WAIT_TRIES)
                        .await
                    {
                        Err(AppError::Policy(why)) => {
                            progress.lock().unwrap_or_else(|p| p.into_inner()).pending = None;
                            reject!(format!("açılan pencere otomasyon dışı: {why}"))
                        }
                        other => attempt!(other),
                    };
                    if !new_document {
                        previous = (hwnd != NO_WINDOW).then_some(hwnd);
                    }
                    hwnd = next;
                    record(format!("{detail}; yeni hedef pencere '{title}'"), vec![]);
                    let mut p = progress.lock().unwrap_or_else(|p| p.into_inner());
                    p.launched = true;
                    p.hwnd = hwnd;
                    p.previous = previous;
                    p.pending = None;
                }
                AgentStep::SwitchWindow {
                    hwnd: next, pid, ..
                } => {
                    // Liste modelin yanıtı sırasında değişmiş olabilir: pencere hâlâ izinli, aynı
                    // sürece ait ve seçilebilir olmalı. Odak, sonraki girdi eyleminde verilir.
                    self.list_windows().await?;
                    let still = self
                        .lock()
                        .listed
                        .get(&next)
                        .is_some_and(|w| w.pid == pid && policy::check_window_selectable(w).is_ok());
                    // Geçilen pencere seçime eklenir ki gözlem ve girdi eylemleri onu kabul etsin.
                    if !still || self.set_window_selected(next, true).is_err() {
                        feedback = Some(
                            "geçilmek istenen pencere artık izinli değil veya kapandı; listeye yeniden bak"
                                .into(),
                        );
                        event(step, "rejected", format!("pencere kullanılamıyor · {detail}"));
                        continue;
                    }
                    previous = (hwnd != NO_WINDOW).then_some(hwnd);
                    hwnd = next;
                    record(detail.clone(), vec![]);
                    let mut p = progress.lock().unwrap_or_else(|p| p.into_inner());
                    p.launched = true;
                    p.hwnd = hwnd;
                    p.previous = previous;
                }
                AgentStep::Click { rect, .. } => {
                    attempt!(
                        self.uia
                            .act(hwnd, pid, InputAction::Click { rect }, flag.clone())
                            .await
                    );
                    record(detail.clone(), vec![]);
                }
                AgentStep::TypeText {
                    rect, text, field, ..
                } => {
                    progress.lock().unwrap_or_else(|p| p.into_inner()).pending =
                        Some(Pending::Type {
                            hwnd,
                            field: field.clone(),
                            text: text.clone(),
                            detail: detail.clone(),
                        });
                    attempt!(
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
                            .await
                    );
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
                    p.pending = None;
                }
                AgentStep::PressKeys { combo, .. } => {
                    attempt!(
                        self.uia
                            .act(hwnd, pid, InputAction::PressKeys { combo }, flag.clone())
                            .await
                    );
                    record(detail.clone(), vec![]);
                }
            }
            rejected.clear();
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

    /// Pencereyi okur; görüntüsü daha önce okunduysa o satırları da ekler.
    async fn look(&self, hwnd: i64, screens: &HashMap<i64, Vec<String>>) -> AppResult<Observation> {
        let mut obs = self.observe(hwnd).await?;
        if let Some(lines) = screens.get(&hwnd) {
            observation::add_screen_text(&mut obs, lines);
        }
        Ok(obs)
    }

    /// İzinli açık pencerelerin içerik özeti ve okunan görüntü satırları. Metin vermeyen
    /// pencerelerden başlığı amaca en yakın birkaçı görüntüden okunur (`reader`: yerel model; bulutta
    /// `None`). Hepsini okumak çok yavaş olurdu: kalanlar için modele oraya geçip görüntüsüne
    /// bakabileceği söylenir.
    async fn survey(
        &self,
        windows: &[agent::WindowChoice],
        goal: &str,
        reader: Option<&Profile>,
    ) -> (HashMap<i64, (u32, String)>, HashMap<i64, Vec<String>>) {
        const NO_TEXT: &str =
            "(metin alınamadı; başlığı ilgiliyse switch_window ile geç, sonra read_target_image)";
        let started = Instant::now();
        let mut found = HashMap::new();
        let mut poor = Vec::new();
        for w in windows {
            let mut text = String::new();
            if started.elapsed() < SURVEY_BUDGET
                && self.set_window_selected(w.hwnd, true).is_ok()
                && let Ok(obs) = self.observe(w.hwnd).await
            {
                text = observation::digest(&obs, SURVEY_CHARS);
                if text.chars().count() < POOR_TEXT_CHARS {
                    poor.push((w, obs));
                }
            }
            if text.chars().count() < POOR_TEXT_CHARS {
                text = format!("{text} {NO_TEXT}").trim().to_string();
            }
            found.insert(w.hwnd, (w.pid, text));
        }
        let mut screens = HashMap::new();
        let Some(profile) = reader else {
            return (found, screens);
        };
        poor.sort_by_key(|(w, _)| std::cmp::Reverse(agent::title_relevance(goal, &w.title)));
        for (w, mut obs) in poor {
            if screens.len() >= MAX_SURVEY_IMAGES || started.elapsed() >= SURVEY_BUDGET {
                break;
            }
            // Okunamayan pencere (küçültülmüş, çok büyük, görüntü desteklemeyen model) ipucuyla kalır.
            let Ok(images) = self.uia.capture(w.hwnd).await else {
                continue;
            };
            let Ok(lines) = providers::read_image(&self.http, profile, &images).await else {
                continue;
            };
            observation::add_screen_text(&mut obs, &lines);
            let mut text = observation::digest(&obs, SURVEY_CHARS);
            if text.is_empty() {
                text = "(görüntüsünde de okunabilir metin yok)".into();
            }
            found.insert(w.hwnd, (w.pid, text));
            screens.insert(w.hwnd, lines);
        }
        (found, screens)
    }

    /// Ajanın geçebileceği pencereler: listedeki (görünür, kendi penceremiz hariç) ve politikadan
    /// geçen (yükseltilmiş/yetkisi belirsiz değil) tüm pencereler, şimdiki hedef dışında. Elle seçim
    /// gerekmez. Sıra başlığa göredir ki kimlikler adımlar arasında mümkün olduğunca aynı kalsın.
    fn window_choices(&self, current: i64) -> Vec<agent::WindowChoice> {
        let mut list: Vec<WindowInfo> = self
            .lock()
            .listed
            .values()
            .filter(|w| w.hwnd != current && policy::check_window_selectable(w).is_ok())
            .cloned()
            .collect();
        list.sort_by(|a, b| a.title.cmp(&b.title).then(a.hwnd.cmp(&b.hwnd)));
        list.into_iter()
            .take(MAX_WINDOW_CHOICES)
            .enumerate()
            .map(|(i, w)| agent::WindowChoice {
                id: format!("w{}", i + 1),
                hwnd: w.hwnd,
                pid: w.pid,
                title: w.title,
                process: w.process_name,
                content: None,
            })
            .collect()
    }

    /// Duraklatma anında yarım kalan adımı tamamlar ve modele gidecek notu döner.
    async fn settle(
        &self,
        pending: Pending,
        hwnd: &mut i64,
        previous: &mut Option<i64>,
        progress: &Mutex<Progress>,
    ) -> String {
        match pending {
            Pending::Launch {
                exe,
                before,
                detail,
                new_document,
            } => match self.wait_new_window(&exe, &before, SETTLE_WAIT_TRIES).await {
                Ok((next, title)) => {
                    if !new_document {
                        *previous = (*hwnd != NO_WINDOW).then_some(*hwnd);
                    }
                    *hwnd = next;
                    let mut p = progress.lock().unwrap_or_else(|p| p.into_inner());
                    p.memory
                        .history
                        .push(format!("{detail}; yeni hedef pencere '{title}'"));
                    p.steps += 1;
                    p.launched = true;
                    p.hwnd = next;
                    p.previous = *previous;
                    "duraklatma anında başlatılan uygulamanın penceresi bulundu ve hedef yapıldı"
                        .into()
                }
                Err(_) => {
                    "duraklatma anındaki uygulama başlatma tamamlanmadı; yeni pencere bulunamadı".into()
                }
            },
            Pending::Type {
                hwnd: target,
                field,
                text,
                detail,
            } => {
                let shown = match self.observe(target).await {
                    Ok(after) => agent::field_shows_text(&after, &field, &text),
                    Err(_) => None,
                };
                if shown != Some(true) {
                    return "duraklatma anındaki yazma yarıda kesildi; alan kısmi metin içerebilir \
                            ve yeniden yazılamaz"
                        .into();
                }
                let mut p = progress.lock().unwrap_or_else(|p| p.into_inner());
                p.memory.history.push(format!("{detail} (doğrulandı)"));
                p.steps += 1;
                p.memory
                    .written
                    .retain(|w| !(w.hwnd == target && w.field.same_field(&field)));
                p.memory.written.push(agent::Written {
                    hwnd: target,
                    field,
                    text,
                });
                "duraklatma anındaki yazma tamamlanmış ve hedef alanda doğrulandı".into()
            }
        }
    }

    /// Başlatılan uygulamanın yeni penceresini en fazla `tries` × 250 ms bekler ve politikadan
    /// geçirerek seçer.
    async fn wait_new_window(
        &self,
        exe: &str,
        before: &HashSet<i64>,
        tries: u32,
    ) -> AppResult<(i64, String)> {
        for _ in 0..tries {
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
            "'{exe}' penceresi {} saniyede açılmadı",
            tries / 4
        )))
    }
}

/// Reddedilen öneriyi bu adımın ret listesine ekler. `Ok`: modele gidecek, o ana kadarki tüm
/// retleri içeren geri bildirim (sıcaklık 0'da aynı prompt aynı öneriyi üretir). `Err`: aynı öneri
/// tekrarlandı veya ret sınırı aşıldı; görev bitmez, kullanıcıya sorulacak soru döner.
fn on_rejection(rejected: &mut Vec<String>, proposal: &str, why: &str) -> Result<String, String> {
    let line = format!("'{proposal}' → {why}");
    let repeated = rejected.contains(&line);
    rejected.push(line);
    if repeated || rejected.len() as u32 > agent::MAX_REJECTIONS {
        let why: String = why.chars().take(200).collect();
        return Err(format!(
            "Geçerli bir adım bulamadım ({why}). Nasıl devam edeyim?"
        ));
    }
    Ok(format!(
        "bu adım için reddedilen öneriler; bunları tekrarlama, farklı bir eylem seç veya \
         ask_user ile sor: {}",
        rejected.join(" | ")
    ))
}

/// Görev duraklatılarak mı bitti? `request`: aktif görevin (iptal, duraklatma) talebi.
/// Durdurma talebi her zaman kazanır (Ctrl ile başlayan durdurma kısayolu önce müdahale olarak
/// algılanabilir); fiziksel müdahale veya duraklatma talebi görevi saklar. Görev kendi başına
/// bittiyse veya başarısız olduysa (yarışta talepten önce) duraklatma yoktur.
fn ends_paused<T>(result: &AppResult<T>, request: Option<(bool, bool)>) -> bool {
    match (result, request) {
        (_, Some((true, false))) => false,
        (Err(AppError::Interrupted), _) => true,
        (Err(AppError::Cancelled), Some((true, true))) => true,
        _ => false,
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

/// Eylem uygulanırken çıkan ve modele geri bildirim olarak dönebilecek hata: uygulama açılamadı,
/// pencere zamanında gelmedi, işletim sistemi girdiyi reddetti. Durdurma/müdahale (görevi
/// duraklatır), güvenlik reddi ve sağlayıcı hataları görevi bitirir.
fn recoverable(e: &AppError) -> bool {
    matches!(e, AppError::Platform(_) | AppError::Timeout(_))
}

/// Penceresiz başlangıçta girdi eylemlerinin uygulanacağı hedef yoktur; ajan önce uygulama açmalı
/// veya pencereye geçmelidir.
fn require_window(
    hwnd: i64,
    checked: Result<AgentStep, Vec<String>>,
) -> Result<AgentStep, Vec<String>> {
    match checked {
        Ok(
            AgentStep::Click { .. }
            | AgentStep::TypeText { .. }
            | AgentStep::PressKeys { .. }
            | AgentStep::ReadScreen,
        ) if hwnd == NO_WINDOW =>
        {
            Err(vec![
                "açık pencere yok: önce launch_app ile uygulamayı aç veya switch_window ile pencereye geç"
                    .into(),
            ])
        }
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_platform_and_timeout_errors_go_back_to_the_model() {
        assert!(recoverable(&AppError::Platform("'chrome.exe' başlatılamadı (kod 2)".into())));
        assert!(recoverable(&AppError::Timeout("pencere açılmadı".into())));
        // Durdurma/müdahale görevi duraklatır veya bitirir; güvenlik reddi ve sağlayıcı hatası
        // modelle pazarlık konusu değildir.
        for e in [
            AppError::Cancelled,
            AppError::Interrupted,
            AppError::Policy("odak değişti".into()),
            AppError::Provider("x".into()),
            AppError::Config("x".into()),
        ] {
            assert!(!recoverable(&e), "{e}");
        }
    }

    #[test]
    fn no_window_start_allows_only_launch_switch_and_talk() {
        let keys = || {
            Ok(AgentStep::PressKeys {
                keys: "ctrl+s".into(),
                combo: agent::KeyCombo { ctrl: true, shift: false, vk: 0x53 },
            })
        };
        let launch = || {
            Ok(AgentStep::LaunchApp { app: "notepad".into(), exe: "notepad.exe".into() })
        };
        let ask = || Ok(AgentStep::AskUser { question: "?".into() });
        // Pencere yokken tuş/tıklama/yazma reddedilir, uygulama açma ve soru geçer.
        assert!(require_window(NO_WINDOW, keys()).is_err());
        assert!(require_window(NO_WINDOW, launch()).is_ok());
        assert!(require_window(NO_WINDOW, ask()).is_ok());
        // Pencere varken kural devreye girmez; önceki ret aynen korunur.
        assert!(require_window(42, keys()).is_ok());
        assert_eq!(require_window(NO_WINDOW, Err(vec!["x".into()])).unwrap_err(), vec!["x"]);
    }

    #[test]
    fn stop_request_always_wins_over_pause() {
        let interrupted: AppResult<()> = Err(AppError::Interrupted);
        let cancelled: AppResult<()> = Err(AppError::Cancelled);
        // Durdurma talebi varken müdahale de olsa görev durur.
        assert!(!ends_paused(&interrupted, Some((true, false))));
        assert!(!ends_paused(&cancelled, Some((true, false))));
        // Fiziksel müdahale ve duraklatma talebi görevi saklar.
        assert!(ends_paused(&interrupted, Some((false, false))));
        assert!(ends_paused(&cancelled, Some((true, true))));
        // Talep olmadan iptal (eski görev kaydı yok) durdurmadır.
        assert!(!ends_paused(&cancelled, None));
    }

    #[test]
    fn rejections_accumulate_and_repeat_asks_user() {
        let mut list = Vec::new();
        let first = on_rejection(&mut list, "click t21", "menü amaçta geçmiyor").unwrap();
        let second = on_rejection(&mut list, "type_text t2 x", "alan dolu").unwrap();
        // Her retten sonra prompt değişir: önceki ret de geri bildirimde kalır.
        assert_ne!(first, second);
        assert!(second.contains("click t21") && second.contains("type_text t2 x"));
        // Aynı öneri aynı gerekçeyle tekrar gelirse beklemeden sorulur.
        let q = on_rejection(&mut list, "click t21", "menü amaçta geçmiyor").unwrap_err();
        assert!(q.contains("menü amaçta geçmiyor") && q.ends_with("Nasıl devam edeyim?"));
    }

    #[test]
    fn too_many_distinct_rejections_ask_user() {
        let mut list = Vec::new();
        for i in 0..agent::MAX_REJECTIONS {
            assert!(on_rejection(&mut list, &format!("click t{i}"), "x").is_ok());
        }
        let long = "y".repeat(500);
        let q = on_rejection(&mut list, "click t99", &long).unwrap_err();
        assert!(q.chars().count() < 260, "gerekçe kısaltılmalı");
    }

    #[test]
    fn finished_or_failed_task_is_not_parked() {
        let done: AppResult<(&str, String)> = Ok(("finished", String::new()));
        let failed: AppResult<()> = Err(AppError::Policy("x".into()));
        let timeout: AppResult<()> = Err(AppError::Timeout("x".into()));
        for request in [None, Some((true, true)), Some((false, false))] {
            assert!(!ends_paused(&done, request));
            assert!(!ends_paused(&failed, request));
            assert!(!ends_paused(&timeout, request));
        }
    }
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
    const PAINTED_TITLE: &str = "Lisans Hatası";
    const PAINTED_CODE: &str = "0xC004F074";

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
            .wait_new_window("notepad.exe", &before, LAUNCH_WAIT_TRIES)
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

    /// Açık ve izinli bir Not Defteri varken ajan yeni pencere açmaz, ona geçer.
    #[tokio::test]
    #[ignore]
    async fn live_agent_writes_into_open_window() {
        let s = state();
        let windows = s.list_windows().await.expect("pencere listesi");
        let w = windows
            .iter()
            .find(|w| w.info.title == TITLE)
            .unwrap_or_else(|| panic!("'{TITLE}' penceresi açık değil"));
        s.set_window_selected(w.info.hwnd, true)
            .expect("politika hata penceresini reddetti");
        let before: HashSet<i64> = windows.iter().map(|w| w.info.hwnd).collect();
        s.uia
            .act(
                w.info.hwnd,
                w.info.pid,
                InputAction::Launch {
                    exe: "notepad.exe".into(),
                },
                Arc::new(AtomicBool::new(false)),
            )
            .await
            .expect("Not Defteri başlatılamadı");
        let (np, _) = s
            .wait_new_window("notepad.exe", &before, LAUNCH_WAIT_TRIES)
            .await
            .expect("Not Defteri penceresi");
        let emit = |e: TaskEvent| eprintln!("[{}] {:<8} {}", e.step, e.phase, e.detail);
        let out = s
            .run_task(
                lmstudio_profile(),
                "Hata kodunu açık olan Not Defteri penceresine yaz, kaydetme".into(),
                w.info.hwnd,
                &emit,
            )
            .await
            .expect("görev başlatılamadı");
        eprintln!("{out:#?}");
        let list = s.list_windows().await.expect("pencere listesi");
        let notepads = list
            .iter()
            .filter(|w| w.info.process_name.eq_ignore_ascii_case("notepad.exe"))
            .count();
        let obs = s.observe(np).await.expect("Not Defteri gözlemi");
        assert_eq!(notepads, 1, "yeni Not Defteri açılmamalıydı");
        assert!(contains_text(&obs, ERROR_CODE), "açık Not Defteri'nde hata kodu yok");
        assert_eq!(out.status, "finished", "{}", out.message);
    }

    /// Metni UIA'da görünmeyen (boyanmış) pencere yalnızca ekran görüntüsünden okunabilir.
    /// Önce `fake-error-window.ps1 -Painted` açılmalıdır. Yerel model görüntü okuyabilmelidir.
    #[tokio::test]
    #[ignore]
    async fn live_screen_text_from_painted_window() {
        let s = state();
        let list = s.list_windows().await.expect("pencere listesi");
        let w = list
            .iter()
            .find(|w| w.info.title == PAINTED_TITLE)
            .expect("boyalı pencere açık değil");
        s.set_window_selected(w.info.hwnd, true).expect("seçim");
        let plain = s.observe(w.info.hwnd).await.expect("gözlem");
        assert!(!contains_text(&plain, PAINTED_CODE), "metin zaten UIA'da var");
        let images = s.uia.capture(w.info.hwnd).await.expect("yakalama");
        eprintln!("PNG {} + {} bayt", images[0].len(), images[1].len());
        let lines = providers::read_image(&s.http, &lmstudio_profile(), &images)
            .await
            .expect("görüntü okuma");
        let seen = s
            .look(w.info.hwnd, &HashMap::from([(w.info.hwnd, lines)]))
            .await
            .expect("gözlem");
        for t in &seen.targets {
            eprintln!("{} {} {:?}", t.id, t.control_type, t.name);
        }
        assert!(contains_text(&seen, PAINTED_CODE), "kod görüntüden okunamadı");
    }

    /// VM'de takılan komut birebir: "ekrandaki" denince ajan hedef pencerede kalmamalı.
    #[tokio::test]
    #[ignore]
    async fn live_agent_searches_beyond_target_window() {
        let s = state();
        let (np, _) = open_notepad(&s).await;
        let emit = |e: TaskEvent| eprintln!("[{}] {:<8} {}", e.step, e.phase, e.detail);
        let out = s
            .run_task(
                lmstudio_profile(),
                "ekrandaki hatayı bul, not defterine yaz ama kaydetme".into(),
                np,
                &emit,
            )
            .await
            .expect("görev başlatılamadı");
        eprintln!("{out:#?}");
        let obs = s.observe(np).await.expect("Not Defteri gözlemi");
        assert!(contains_text(&obs, ERROR_CODE), "Not Defteri'nde hata kodu yok");
        assert_eq!(out.status, "finished", "{}", out.message);
    }

    /// Uçtan uca: hata yalnızca görüntüde; ajan pencereyi bulup okumalı ve Not Defteri'ne yazmalı.
    #[tokio::test]
    #[ignore]
    async fn live_agent_reads_painted_error() {
        let s = state();
        let (np, _) = open_notepad(&s).await;
        let emit = |e: TaskEvent| eprintln!("[{}] {:<8} {}", e.step, e.phase, e.detail);
        let out = s
            .run_task(
                lmstudio_profile(),
                "Lisans hatasının kodunu bul, Not Defteri'ne yaz, kaydetme".into(),
                np,
                &emit,
            )
            .await
            .expect("görev başlatılamadı");
        eprintln!("{out:#?}");
        let obs = s.observe(np).await.expect("Not Defteri gözlemi");
        assert!(contains_text(&obs, PAINTED_CODE), "Not Defteri'nde kod yok");
        assert_eq!(out.status, "finished", "{}", out.message);
    }

    /// Görev hata penceresinden değil, boş Not Defteri'nden başlar: ajan hatayı açık pencereler
    /// arasında kendisi bulmalı, kodu okuyup geri dönmeli ve yazmalı.
    #[tokio::test]
    #[ignore]
    async fn live_agent_finds_error_window_itself() {
        let s = state();
        let (np, _) = open_notepad(&s).await;
        let emit = |e: TaskEvent| eprintln!("[{}] {:<8} {}", e.step, e.phase, e.detail);
        let out = s
            .run_task(
                lmstudio_profile(),
                "Ekrandaki hatayı bul, hata kodunu Not Defteri'ne yaz, kaydetme".into(),
                np,
                &emit,
            )
            .await
            .expect("görev başlatılamadı");
        eprintln!("{out:#?}");
        let obs = s.observe(np).await.expect("Not Defteri gözlemi");
        assert!(contains_text(&obs, ERROR_CODE), "Not Defteri'nde hata kodu yok");
        assert_eq!(out.status, "finished", "{}", out.message);
    }

    /// Açık Not Defteri doluyken ajan ona dokunmaz, yeni boş pencere açıp oraya yazar.
    #[tokio::test]
    #[ignore]
    async fn live_agent_writes_beside_full_document() {
        const EXISTING: &str = "Eski not 42";
        let s = state();
        let (full, blank) = open_notepad(&s).await;
        type_into(&s, full, document(&blank).rect, EXISTING).await;
        let windows = s.list_windows().await.expect("pencere listesi");
        let w = windows
            .iter()
            .find(|w| w.info.title == TITLE)
            .unwrap_or_else(|| panic!("'{TITLE}' penceresi açık değil"));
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
        let old = s.observe(full).await.expect("eski belge");
        assert!(contains_text(&old, EXISTING), "eski belge değişti");
        assert!(!contains_text(&old, ERROR_CODE), "eski belgeye yazıldı");
        let list = s.list_windows().await.expect("pencere listesi");
        let new = list
            .iter()
            .find(|w| {
                w.info.process_name.eq_ignore_ascii_case("notepad.exe") && w.info.hwnd != full
            })
            .expect("yeni Not Defteri penceresi yok");
        s.set_window_selected(new.info.hwnd, true).unwrap();
        let obs = s.observe(new.info.hwnd).await.expect("yeni belge");
        assert!(contains_text(&obs, ERROR_CODE), "yeni belgede hata kodu yok");
        assert_eq!(out.status, "finished", "{}", out.message);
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
            .wait_new_window("notepad.exe", &before, LAUNCH_WAIT_TRIES)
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
        let (hwnd, title) = match s.wait_new_window("msedge.exe", &before, LAUNCH_WAIT_TRIES).await {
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
