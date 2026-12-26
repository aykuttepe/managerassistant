//! Platform sürücüsü. Çekirdek yalnızca `UiaHandle` üzerinden sadeleştirilmiş sonuç alır;
//! COM nesneleri sürücü iş parçacığından dışarı çıkmaz.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use tokio::sync::oneshot;

use crate::agent::KeyCombo;
use crate::error::{AppError, AppResult};
use crate::observation::{RawNode, Rect, WindowInfo};

#[cfg(windows)]
mod input;
#[cfg(windows)]
mod shot;
#[cfg(windows)]
mod win;

/// Uygulanacak tek giriş eylemi. Koordinatlar gözlemden gelir; uygulamadan hemen önce
/// pencerenin kimliği, yetkisi ve noktadaki pencere yeniden denetlenir.
#[derive(Debug, Clone)]
pub enum InputAction {
    Click { rect: Rect },
    TypeText { rect: Rect, text: String },
    PressKeys { combo: KeyCombo },
    Launch { exe: String },
}

/// Yerel tarih ve saat: (gün.ay.yıl, haftanın günü 0=Pazar, saat:dakika). Ajana güvenilir bilgi
/// olarak verilir; model tarihi bilemez.
pub fn local_now() -> Option<(String, u16, String)> {
    #[cfg(windows)]
    {
        // SAFETY: Salt okunur sistem sorgusu.
        let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        Some((
            format!("{:02}.{:02}.{}", t.wDay, t.wMonth, t.wYear),
            t.wDayOfWeek,
            format!("{:02}:{:02}", t.wHour, t.wMinute),
        ))
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Görevin kendi gönderdiği giriş dışında fiziksel fare/klavye hareketi oldu mu?
/// `since` görev başlangıcının işaretidir (bkz. `input_mark`).
pub fn foreign_input_since(since: u32) -> bool {
    #[cfg(windows)]
    {
        input::foreign_input_since(since)
    }
    #[cfg(not(windows))]
    {
        let _ = since;
        false
    }
}

/// Müdahale algılaması için başlangıç işareti.
pub fn input_mark() -> u32 {
    #[cfg(windows)]
    {
        input::begin_watch()
    }
    #[cfg(not(windows))]
    {
        0
    }
}

/// Sürücüye giden istek. Yanıt oneshot kanalıyla döner.
pub enum Request {
    ListWindows(oneshot::Sender<AppResult<Vec<WindowInfo>>>),
    Inspect {
        hwnd: i64,
        reply: oneshot::Sender<AppResult<RawSnapshot>>,
    },
    /// Pencerenin görüntüsü (PNG, 1x ve 2x); parola alanları karartılır.
    Capture {
        hwnd: i64,
        reply: oneshot::Sender<AppResult<[Vec<u8>; 2]>>,
    },
    Act {
        hwnd: i64,
        pid: u32,
        action: InputAction,
        cancel: Arc<AtomicBool>,
        reply: oneshot::Sender<AppResult<()>>,
    },
}

pub struct RawSnapshot {
    pub pid: u32,
    pub window_title: String,
    pub nodes: Vec<RawNode>,
    pub truncated: bool,
}

/// Sürücü iş parçacığına bağlanan tutamak. Klonlanabilir, Send + Sync.
#[derive(Clone)]
pub struct UiaHandle {
    tx: std::sync::mpsc::Sender<Request>,
}

const LIST_TIMEOUT: Duration = Duration::from_secs(5);
const INSPECT_TIMEOUT: Duration = Duration::from_secs(15);
const ACT_TIMEOUT: Duration = Duration::from_secs(30);

impl UiaHandle {
    pub fn spawn() -> AppResult<Self> {
        let (tx, rx) = std::sync::mpsc::channel::<Request>();
        #[cfg(windows)]
        win::spawn_worker(rx)?;
        #[cfg(not(windows))]
        std::thread::spawn(move || {
            for req in rx {
                let err = || AppError::Platform("bu platform desteklenmiyor".into());
                match req {
                    Request::ListWindows(r) => drop(r.send(Err(err()))),
                    Request::Inspect { reply, .. } => drop(reply.send(Err(err()))),
                    Request::Capture { reply, .. } => drop(reply.send(Err(err()))),
                    Request::Act { reply, .. } => drop(reply.send(Err(err()))),
                }
            }
        });
        Ok(Self { tx })
    }

    async fn call<T>(
        &self,
        make: impl FnOnce(oneshot::Sender<AppResult<T>>) -> Request,
        timeout: Duration,
    ) -> AppResult<T> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(make(reply))
            .map_err(|_| AppError::Platform("UIA iş parçacığı kapalı".into()))?;
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err(AppError::Platform(
                "UIA iş parçacığı yanıt vermeden kapandı".into(),
            )),
            Err(_) => Err(AppError::Timeout("UIA çağrısı süre sınırını aştı".into())),
        }
    }

    pub async fn list_windows(&self) -> AppResult<Vec<WindowInfo>> {
        self.call(Request::ListWindows, LIST_TIMEOUT).await
    }

    pub async fn inspect(&self, hwnd: i64) -> AppResult<RawSnapshot> {
        self.call(|reply| Request::Inspect { hwnd, reply }, INSPECT_TIMEOUT)
            .await
    }

    pub async fn capture(&self, hwnd: i64) -> AppResult<[Vec<u8>; 2]> {
        self.call(|reply| Request::Capture { hwnd, reply }, INSPECT_TIMEOUT)
            .await
    }

    pub async fn act(
        &self,
        hwnd: i64,
        pid: u32,
        action: InputAction,
        cancel: Arc<AtomicBool>,
    ) -> AppResult<()> {
        self.call(
            |reply| Request::Act {
                hwnd,
                pid,
                action,
                cancel,
                reply,
            },
            ACT_TIMEOUT,
        )
        .await
    }
}
