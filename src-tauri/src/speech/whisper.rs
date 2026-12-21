//! whisper.cpp (whisper-rs) ile yerel Türkçe transkripsiyon. CPU üzerinde, ağ erişimi yok.

use std::path::Path;

use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

pub struct Model {
    ctx: WhisperContext,
}

impl Model {
    pub fn load(path: &Path) -> Result<Self, String> {
        let params = WhisperContextParameters {
            use_gpu: false,
            ..Default::default()
        };
        let ctx = WhisperContext::new_with_params(path, params)
            .map_err(|e| format!("konuşma modeli yüklenemedi ({}): {e}", path.display()))?;
        Ok(Self { ctx })
    }

    /// 16 kHz mono f32 örnekleri Türkçe metne çevirir. Çeviri yapılmaz.
    pub fn transcribe(&self, samples: &[f32]) -> Result<String, String> {
        let mut state = self
            .ctx
            .create_state()
            .map_err(|e| format!("konuşma çözümleyici başlatılamadı: {e}"))?;
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        params.set_language(Some("tr"));
        params.set_translate(false);
        params.set_no_context(true);
        params.set_single_segment(true);
        params.set_suppress_blank(true);
        params.set_suppress_nst(true);
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get().min(8));
        params.set_n_threads(threads as i32);
        state
            .full(params, samples)
            .map_err(|e| format!("konuşma çözülemedi: {e}"))?;
        Ok(state
            .as_iter()
            .map(|segment| segment.to_string())
            .collect::<Vec<_>>()
            .join(" "))
    }
}
