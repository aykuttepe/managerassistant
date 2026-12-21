//! Varsayılan mikrofondan kayıt (cpal / WASAPI). Akış nesnesi kendi iş parçacığında açılır ve
//! kapanır; örnekler yalnızca bellekte, en fazla `MAX_SECS` boyunca tutulur.

use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};

use super::{MAX_SECS, downmix};

type Buffer = Arc<Mutex<Vec<f32>>>;

pub struct Recording {
    stop: mpsc::Sender<()>,
    worker: JoinHandle<Result<(Vec<f32>, u32), String>>,
}

impl Recording {
    /// Mikrofon açılana kadar bekler; açılamazsa hata döner.
    pub fn start() -> Result<Self, String> {
        let (stop, stopped) = mpsc::channel::<()>();
        let (ready_tx, ready) = mpsc::channel::<Result<(), String>>();
        let worker = std::thread::Builder::new()
            .name("speech-capture".into())
            .spawn(move || {
                let opened = open();
                let (stream, buffer, rate) = match opened {
                    Ok(v) => {
                        let _ = ready_tx.send(Ok(()));
                        v
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e.clone()));
                        return Err(e);
                    }
                };
                // Bırakma veya Recording düşmesi (gönderici kapanır) kaydı bitirir.
                let _ = stopped.recv();
                drop(stream);
                let samples =
                    std::mem::take(&mut *buffer.lock().unwrap_or_else(|p| p.into_inner()));
                Ok((samples, rate))
            })
            .map_err(|e| format!("kayıt iş parçacığı başlatılamadı: {e}"))?;
        match ready.recv() {
            Ok(Ok(())) => Ok(Self { stop, worker }),
            Ok(Err(e)) => Err(e),
            Err(_) => Err("mikrofon açılamadı".into()),
        }
    }

    /// Kaydı bitirir: mono örnekler ve örnekleme hızı.
    pub fn stop(self) -> Result<(Vec<f32>, u32), String> {
        let _ = self.stop.send(());
        self.worker
            .join()
            .map_err(|_| "kayıt iş parçacığı çöktü".to_string())?
    }
}

fn open() -> Result<(cpal::Stream, Buffer, u32), String> {
    let device = cpal::default_host()
        .default_input_device()
        .ok_or("varsayılan mikrofon bulunamadı")?;
    let supported = device
        .default_input_config()
        .map_err(|e| format!("mikrofon ayarı okunamadı: {e}"))?;
    let rate = supported.sample_rate();
    let channels = usize::from(supported.channels());
    let limit = (MAX_SECS * rate) as usize;
    let buffer: Buffer = Arc::default();
    let config = supported.config();
    let stream = match supported.sample_format() {
        SampleFormat::F32 => build::<f32>(&device, config, &buffer, channels, limit),
        SampleFormat::I16 => build::<i16>(&device, config, &buffer, channels, limit),
        SampleFormat::I32 => build::<i32>(&device, config, &buffer, channels, limit),
        SampleFormat::U16 => build::<u16>(&device, config, &buffer, channels, limit),
        SampleFormat::I8 => build::<i8>(&device, config, &buffer, channels, limit),
        other => return Err(format!("desteklenmeyen mikrofon örnek biçimi: {other:?}")),
    }?;
    stream
        .play()
        .map_err(|e| format!("kayıt başlatılamadı: {e}"))?;
    Ok((stream, buffer, rate))
}

fn build<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    buffer: &Buffer,
    channels: usize,
    limit: usize,
) -> Result<cpal::Stream, String>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let buffer = buffer.clone();
    device
        .build_input_stream(
            config,
            move |data: &[T], _: &cpal::InputCallbackInfo| {
                let frame: Vec<f32> = data.iter().map(|s| s.to_sample::<f32>()).collect();
                let mono = downmix(&frame, channels);
                let mut buf = buffer.lock().unwrap_or_else(|p| p.into_inner());
                let room = limit.saturating_sub(buf.len());
                buf.extend_from_slice(&mono[..mono.len().min(room)]);
            },
            // Akış hatası kaydı bitirmez; eksik ses en kötü ihtimalle boş metin üretir.
            |_| {},
            None,
        )
        .map_err(|e| format!("mikrofon akışı açılamadı: {e}"))
}
