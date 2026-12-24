//! Bas-konuş: kısayol basılıyken mikrofon kaydı, bırakılınca yerel Türkçe transkripsiyon.
//! Ses yalnızca bellekte tutulur; diske yazılmaz, ağa gitmez. Kayıt ve çözümleme ayrı iş
//! parçacıklarında yürür, arayüz ve acil durdurma beklemez.

use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::sync::Arc;
use std::sync::{Mutex, MutexGuard};

use serde::Serialize;

#[cfg(windows)]
mod capture;
#[cfg(windows)]
mod whisper;

/// whisper.cpp girdisi: 16 kHz mono f32.
pub const SAMPLE_RATE: u32 = 16_000;
/// Bundan kısa basışlar yanlışlıkla basma sayılır ve çözülmez.
const MIN_SECS: f32 = 0.35;
/// Tek kayıt üst sınırı; fazlası atılır.
pub const MAX_SECS: u32 = 30;
/// Model dosyası için ortam değişkeni (tam yol).
pub const MODEL_ENV: &str = "MA_WHISPER_MODEL";
/// Klasörde aranan modeller, tercih sırasıyla. Türkçe için `base` alt sınırdır.
const MODEL_NAMES: &[&str] = &[
    "ggml-small-q8_0.bin",
    "ggml-small-q5_1.bin",
    "ggml-small.bin",
    "ggml-medium-q5_0.bin",
    "ggml-large-v3-turbo-q5_0.bin",
    "ggml-base-q8_0.bin",
    "ggml-base-q5_1.bin",
    "ggml-base.bin",
];

/// Arayüze giden bas-konuş bildirimi (`voice-event`).
#[derive(Debug, Clone, Serialize)]
pub struct VoiceEvent {
    /// recording | transcribing | text | empty | error
    pub phase: &'static str,
    pub text: String,
    /// Basış sırasında çalışan görev duraklatıldıysa (veya zaten duraklatılmışsa) kimliği.
    pub interrupted_task: Option<String>,
}

impl VoiceEvent {
    pub fn new(phase: &'static str, text: impl Into<String>) -> Self {
        Self {
            phase,
            text: text.into(),
            interrupted_task: None,
        }
    }
}

#[derive(Default)]
struct Inner {
    #[cfg(windows)]
    recording: Option<capture::Recording>,
    transcribing: bool,
    #[cfg(windows)]
    model: Option<Arc<whisper::Model>>,
}

/// Uygulama durumu: aynı anda tek kayıt ve tek çözümleme.
#[derive(Default)]
pub struct Speech {
    inner: Mutex<Inner>,
}

impl Speech {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Kaydı başlatır; zaten kayıttaysa `false` döner. Önceki ses hâlâ çözülüyorsa veya
    /// mikrofon açılamazsa hata döner.
    #[cfg(windows)]
    pub fn start(&self) -> Result<bool, String> {
        let mut inner = self.lock();
        if inner.transcribing {
            return Err("önceki konuşma hâlâ çözülüyor".into());
        }
        if inner.recording.is_some() {
            return Ok(false);
        }
        inner.recording = Some(capture::Recording::start()?);
        Ok(true)
    }

    /// Kaydı bitirir ve metne çevirir. Uzun sürer: çağıran ayrı iş parçacığındadır.
    /// `Ok(None)`: çok kısa basış veya konuşma yok.
    #[cfg(windows)]
    pub fn finish(&self) -> Result<Option<String>, String> {
        let recording = {
            let mut inner = self.lock();
            let Some(r) = inner.recording.take() else {
                return Ok(None);
            };
            inner.transcribing = true;
            r
        };
        let result = recording.stop().and_then(|(samples, rate)| {
            let mono16k = resample_linear(&samples, rate, SAMPLE_RATE);
            if (mono16k.len() as f32) < MIN_SECS * SAMPLE_RATE as f32 || is_silent(&mono16k) {
                return Ok(None);
            }
            let model = self.model()?;
            let text = clean_transcript(&model.transcribe(&mono16k)?);
            Ok((!text.is_empty()).then_some(text))
        });
        self.lock().transcribing = false;
        result
    }

    /// Model ilk kullanımda yüklenir ve bellekte kalır.
    #[cfg(windows)]
    fn model(&self) -> Result<Arc<whisper::Model>, String> {
        if let Some(m) = self.lock().model.clone() {
            return Ok(m);
        }
        let path = model_path().ok_or_else(|| {
            format!(
                "Türkçe konuşma modeli bulunamadı. {} ortam değişkenine whisper.cpp ggml model \
                 yolunu yazın veya modeli {} klasörüne koyun (ör. ggml-small-q8_0.bin).",
                MODEL_ENV,
                model_dir()
                    .map(|d| d.display().to_string())
                    .unwrap_or_default()
            )
        })?;
        let model = Arc::new(whisper::Model::load(&path)?);
        self.lock().model = Some(model.clone());
        Ok(model)
    }
}

/// Bas-konuş kısayoluna basıldı: kaydı başlatır, `vk` bırakılınca çözer ve sonucu
/// `voice-event` olarak arayüze iletir. Hiçbir adım çağıran (kısayol) iş parçacığını bekletmez.
#[cfg(windows)]
pub fn push_to_talk(app: tauri::AppHandle, vk: u32, interrupted_task: Option<String>) {
    use tauri::{Emitter, Manager};
    use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;

    let emit = move |app: &tauri::AppHandle, mut e: VoiceEvent, task: &Option<String>| {
        e.interrupted_task = task.clone();
        let _ = app.emit("voice-event", e);
    };
    match app.state::<Speech>().start() {
        Ok(true) => {}
        // Bu kayıt zaten bir bırakma izleyicisine bağlı.
        Ok(false) => return,
        Err(e) => {
            emit(&app, VoiceEvent::new("error", e), &interrupted_task);
            return;
        }
    }
    emit(&app, VoiceEvent::new("recording", ""), &interrupted_task);
    let watcher = app.clone();
    let spawned = std::thread::Builder::new()
        .name("push-to-talk".into())
        .spawn(move || {
            let app = watcher;
            let started = std::time::Instant::now();
            let limit = std::time::Duration::from_secs(u64::from(MAX_SECS));
            // RegisterHotKey bırakma bildirmez; tuşun fiziksel durumu yoklanır.
            // SAFETY: Salt okunur tuş durumu sorgusu.
            while unsafe { GetAsyncKeyState(vk as i32) } as u16 & 0x8000 != 0
                && started.elapsed() < limit
            {
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
            emit(&app, VoiceEvent::new("transcribing", ""), &interrupted_task);
            let event = match app.state::<Speech>().finish() {
                Ok(Some(text)) => VoiceEvent::new("text", text),
                Ok(None) => VoiceEvent::new("empty", ""),
                Err(e) => VoiceEvent::new("error", e),
            };
            emit(&app, event, &interrupted_task);
        });
    if spawned.is_err() {
        // Kayıt açık kalmasın.
        let _ = app.state::<Speech>().finish();
    }
}

/// `%LOCALAPPDATA%\ManagerAssistant\models`
fn model_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(|d| PathBuf::from(d).join("ManagerAssistant").join("models"))
}

fn model_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os(MODEL_ENV).map(PathBuf::from) {
        return p.is_file().then_some(p);
    }
    let dir = model_dir()?;
    pick_model(&dir, |p| p.is_file())
}

fn pick_model(dir: &Path, exists: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    MODEL_NAMES.iter().map(|n| dir.join(n)).find(|p| exists(p))
}

/// Çok kanallı örnekleri ortalayarak mono yapar.
pub fn downmix(interleaved: &[f32], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return interleaved.to_vec();
    }
    interleaved
        .chunks_exact(channels)
        .map(|frame| frame.iter().sum::<f32>() / channels as f32)
        .collect()
}

/// Doğrusal aradeğerleme ile örnekleme hızı dönüşümü. Konuşma için yeterli; whisper
/// girdisi 16 kHz'dir ve mikrofonlar çoğunlukla 44,1/48 kHz verir.
pub fn resample_linear(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || input.is_empty() || from == 0 {
        return input.to_vec();
    }
    let ratio = from as f64 / to as f64;
    let len = ((input.len() as f64) / ratio).floor() as usize;
    (0..len)
        .map(|i| {
            let pos = i as f64 * ratio;
            let idx = pos.floor() as usize;
            let frac = (pos - idx as f64) as f32;
            let a = input[idx.min(input.len() - 1)];
            let b = input[(idx + 1).min(input.len() - 1)];
            a + (b - a) * frac
        })
        .collect()
}

/// Neredeyse sessiz kayıt: whisper sessizlikte uydurma metin üretebilir, çözülmez.
fn is_silent(samples: &[f32]) -> bool {
    samples.iter().fold(0f32, |m, s| m.max(s.abs())) < 0.01
}

/// whisper çıktısını komut metnine çevirir: boşlukları sadeleştirir, `[Müzik]`, `(alkış)` gibi
/// ses etiketlerini ve sondaki tek noktayı atar.
pub fn clean_transcript(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut depth = 0u32;
    let mut starred = false;
    for c in raw.chars() {
        match c {
            '[' | '(' => depth += 1,
            ']' | ')' => depth = depth.saturating_sub(1),
            '*' => starred = !starred,
            _ if depth == 0 && !starred => out.push(c),
            _ => {}
        }
    }
    let text = out.split_whitespace().collect::<Vec<_>>().join(" ");
    let text = text
        .strip_suffix('.')
        .filter(|t| !t.ends_with('.'))
        .unwrap_or(&text);
    text.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downmix_averages_frames() {
        assert_eq!(downmix(&[1.0, 0.0, 0.5, 0.5], 2), vec![0.5, 0.5]);
        assert_eq!(downmix(&[0.2, 0.4], 1), vec![0.2, 0.4]);
    }

    #[test]
    fn resample_48k_to_16k_keeps_duration() {
        let one_sec = vec![0.0f32; 48_000];
        assert_eq!(resample_linear(&one_sec, 48_000, 16_000).len(), 16_000);
        let ramp: Vec<f32> = (0..6).map(|i| i as f32).collect();
        assert_eq!(resample_linear(&ramp, 3, 1), vec![0.0, 3.0]);
        assert_eq!(resample_linear(&[0.0, 1.0], 1, 2), vec![0.0, 0.5, 1.0, 1.0]);
        assert_eq!(resample_linear(&ramp, 16_000, 16_000), ramp);
    }

    #[test]
    fn silence_is_detected() {
        assert!(is_silent(&[0.001, -0.002]));
        assert!(!is_silent(&[0.001, -0.3]));
    }

    #[test]
    fn transcript_is_cleaned() {
        assert_eq!(
            clean_transcript(" [Müzik]  Hata kodunu   Not Defteri'ne yaz. "),
            "Hata kodunu Not Defteri'ne yaz"
        );
        assert_eq!(
            clean_transcript("(alkış) *gülüşmeler* Sadece kodu yaz"),
            "Sadece kodu yaz"
        );
        assert_eq!(clean_transcript("Bekle..."), "Bekle...");
        assert_eq!(clean_transcript("Kaydetme?"), "Kaydetme?");
        assert_eq!(clean_transcript("[BLANK_AUDIO]"), "");
    }

    #[test]
    fn model_is_picked_by_preference() {
        let dir = Path::new("m");
        let have =
            |names: &'static [&'static str]| move |p: &Path| names.iter().any(|n| p.ends_with(n));
        assert_eq!(
            pick_model(dir, have(&["ggml-base.bin", "ggml-small-q5_1.bin"])),
            Some(dir.join("ggml-small-q5_1.bin"))
        );
        assert_eq!(pick_model(dir, have(&["ggml-tiny.bin"])), None);
    }
}
