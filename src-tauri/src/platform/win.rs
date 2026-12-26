//! windows-rs ile UI Automation sürücüsü. Tüm COM çağrıları tek bir MTA iş parçacığında yürür.
//! Okuma burada; giriş eylemleri `input` modülündedir ve aynı iş parçacığında sırayla yürür.

use std::ffi::c_void;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GWL_EXSTYLE, GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, IsWindow, IsWindowVisible, WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, Interface, PWSTR};

use super::{RawSnapshot, Request};
use crate::error::{AppError, AppResult};
use crate::observation::{
    MAX_DEPTH, MAX_FIELD_CHARS, MAX_TARGETS, MAX_VISITED, RawNode, Rect, WindowInfo,
};

/// Tek gözlem için toplam süre bütçesi.
const INSPECT_BUDGET: Duration = Duration::from_secs(8);
const MAX_SIBLINGS: usize = 500;

fn plat(e: windows::core::Error) -> AppError {
    AppError::Platform(format!("{} (0x{:08X})", e.message(), e.code().0))
}

pub fn spawn_worker(rx: Receiver<Request>) -> AppResult<()> {
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<AppResult<()>>();
    std::thread::Builder::new()
        .name("uia-mta".into())
        .spawn(move || {
            // SAFETY: Bu iş parçacığı COM'u bir kez başlatır ve çıkışta kapatır.
            let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            if let Err(e) = hr.ok() {
                let _ = ready_tx.send(Err(plat(e)));
                return;
            }
            match create_automation() {
                Ok(automation) => {
                    let _ = ready_tx.send(Ok(()));
                    for req in rx {
                        match req {
                            Request::ListWindows(reply) => {
                                let _ = reply.send(list_windows());
                            }
                            Request::Inspect { hwnd, reply } => {
                                let _ = reply.send(inspect(&automation, hwnd));
                            }
                            Request::Capture { hwnd, reply } => {
                                let images = inspect(&automation, hwnd).and_then(|snap| {
                                    let passwords: Vec<Rect> = snap
                                        .nodes
                                        .iter()
                                        .filter(|n| n.is_password)
                                        .map(|n| n.rect)
                                        .collect();
                                    super::shot::capture(to_hwnd(hwnd), &passwords)
                                });
                                let _ = reply.send(images);
                            }
                            Request::Act {
                                hwnd,
                                pid,
                                action,
                                cancel,
                                reply,
                            } => {
                                let _ = reply.send(super::input::act(hwnd, pid, action, &cancel));
                            }
                        }
                    }
                    drop(automation);
                }
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                }
            }
            unsafe { CoUninitialize() };
        })
        .map_err(|e| AppError::Platform(format!("UIA iş parçacığı başlatılamadı: {e}")))?;
    ready_rx
        .recv()
        .map_err(|_| AppError::Platform("UIA iş parçacığı başlatılamadı".into()))?
}

fn create_automation() -> AppResult<IUIAutomation> {
    // SAFETY: COM bu iş parçacığında başlatıldı.
    unsafe {
        let a: IUIAutomation =
            CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).map_err(plat)?;
        // Yanıt vermeyen uygulamalar sürücüyü kilitlemesin.
        if let Ok(a2) = a.cast::<IUIAutomation2>() {
            let _ = a2.SetConnectionTimeout(2_000);
            let _ = a2.SetTransactionTimeout(5_000);
        }
        Ok(a)
    }
}

pub(super) fn to_hwnd(v: i64) -> HWND {
    HWND(v as isize as *mut c_void)
}

fn from_hwnd(h: HWND) -> i64 {
    h.0 as isize as i64
}

unsafe extern "system" fn collect_hwnd(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: lparam, list_windows içindeki Vec'e işaret eder ve EnumWindows süresince yaşar.
    let v = unsafe { &mut *(lparam.0 as *mut Vec<HWND>) };
    v.push(hwnd);
    true.into()
}

fn is_cloaked(hwnd: HWND) -> bool {
    let mut cloaked: u32 = 0;
    // SAFETY: Çıkış tamponu u32 boyutundadır.
    let ok = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut c_void,
            size_of::<u32>() as u32,
        )
    }
    .is_ok();
    ok && cloaked != 0
}

pub(super) fn process_info(pid: u32) -> (String, Option<bool>) {
    // SAFETY: Tutamaklar bu fonksiyonda açılır ve kapatılır.
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return (String::new(), None);
        };
        let mut buf = [0u16; 1024];
        let mut size = buf.len() as u32;
        let name = if QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut size,
        )
        .is_ok()
        {
            let path = String::from_utf16_lossy(&buf[..size as usize]);
            path.rsplit('\\').next().unwrap_or_default().to_string()
        } else {
            String::new()
        };

        let mut elevated = None;
        let mut token = HANDLE::default();
        if OpenProcessToken(process, TOKEN_QUERY, &mut token).is_ok() {
            let mut elev = TOKEN_ELEVATION::default();
            let mut ret = 0u32;
            if GetTokenInformation(
                token,
                TokenElevation,
                Some(&mut elev as *mut TOKEN_ELEVATION as *mut c_void),
                size_of::<TOKEN_ELEVATION>() as u32,
                &mut ret,
            )
            .is_ok()
            {
                elevated = Some(elev.TokenIsElevated != 0);
            }
            let _ = CloseHandle(token);
        }
        let _ = CloseHandle(process);
        (name, elevated)
    }
}

fn window_title(hwnd: HWND) -> String {
    // SAFETY: Tampon uzunluğu GetWindowTextLengthW + 1'dir.
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let n = GetWindowTextW(hwnd, &mut buf);
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }
}

pub(super) fn window_pid(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    // SAFETY: pid çıkış parametresidir.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid
}

fn list_windows() -> AppResult<Vec<WindowInfo>> {
    let mut hwnds: Vec<HWND> = Vec::new();
    // SAFETY: Geri çağırma yalnızca hwnds vektörüne yazar.
    unsafe {
        EnumWindows(
            Some(collect_hwnd),
            LPARAM(&mut hwnds as *mut Vec<HWND> as isize),
        )
    }
    .map_err(plat)?;
    let own_pid = unsafe { GetCurrentProcessId() };

    let mut out = Vec::new();
    for hwnd in hwnds {
        // SAFETY: Salt okunur pencere sorguları.
        let visible = unsafe { IsWindowVisible(hwnd) }.as_bool();
        if !visible || is_cloaked(hwnd) {
            continue;
        }
        let ex_style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32;
        if ex_style & WS_EX_TOOLWINDOW.0 != 0 {
            continue;
        }
        let title = window_title(hwnd);
        if title.trim().is_empty() {
            continue;
        }
        let pid = window_pid(hwnd);
        if pid == own_pid {
            continue;
        }
        let (process_name, elevated) = process_info(pid);
        out.push(WindowInfo {
            hwnd: from_hwnd(hwnd),
            title,
            pid,
            process_name,
            elevated,
        });
    }
    Ok(out)
}

/// Ekran metni geçersiz UTF-16 içerebilir; kayıplı dönüşüm hatayı gizlemek yerine U+FFFD koyar.
fn bstr_text(b: &windows::core::BSTR) -> String {
    String::from_utf16_lossy(b)
}

fn bstr(r: windows::core::Result<windows::core::BSTR>) -> String {
    r.map(|b| bstr_text(&b)).unwrap_or_default()
}

/// Önbellekten bir düğümü okur. Parola alanının değeri hiç sorgulanmaz.
fn read_node(el: &IUIAutomationElement, depth: u32) -> RawNode {
    // SAFETY: Eleman bu iş parçacığında oluşturuldu; tüm çağrılar önbellekten okur,
    // yalnızca TextPattern metni canlı sorgulanır.
    unsafe {
        // Fail-closed: IsPassword okunamazsa alan parola sayılır, adı ve değeri okunmaz.
        let is_password = el.CachedIsPassword().map(|b| b.as_bool()).unwrap_or(true);
        let control_type_id = el.CachedControlType().map(|c| c.0).unwrap_or(0);
        let rect = el
            .CachedBoundingRectangle()
            .map(|r| Rect {
                left: r.left,
                top: r.top,
                right: r.right,
                bottom: r.bottom,
            })
            .unwrap_or_default();
        let mut node = RawNode {
            depth,
            control_type_id,
            name: if is_password {
                String::new()
            } else {
                bstr(el.CachedName())
            },
            automation_id: bstr(el.CachedAutomationId()),
            is_password,
            is_offscreen: el.CachedIsOffscreen().map(|b| b.as_bool()).unwrap_or(false),
            is_enabled: el.CachedIsEnabled().map(|b| b.as_bool()).unwrap_or(false),
            has_focus: el
                .CachedHasKeyboardFocus()
                .map(|b| b.as_bool())
                .unwrap_or(false),
            value: None,
            text: None,
            rect,
        };
        if is_password {
            return node;
        }
        node.value = el
            .GetCachedPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
            .ok()
            .and_then(|p| p.CachedValue().ok())
            .map(|b| bstr_text(&b));
        if node.value.is_none() {
            node.text = el
                .GetCachedPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
                .ok()
                .and_then(|p| p.DocumentRange().ok())
                .and_then(|r| r.GetText(MAX_FIELD_CHARS as i32 + 1).ok())
                .map(|b| bstr_text(&b));
        }
        node
    }
}

fn inspect(automation: &IUIAutomation, hwnd_value: i64) -> AppResult<RawSnapshot> {
    let started = Instant::now();
    let hwnd = to_hwnd(hwnd_value);
    // SAFETY: Tüm COM nesneleri bu iş parçacığında kalır.
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() {
            return Err(AppError::NotFound("pencere artık yok".into()));
        }
        let pid = window_pid(hwnd);

        let req = automation.CreateCacheRequest().map_err(plat)?;
        for prop in [
            UIA_NamePropertyId,
            UIA_ControlTypePropertyId,
            UIA_AutomationIdPropertyId,
            UIA_IsPasswordPropertyId,
            UIA_IsOffscreenPropertyId,
            UIA_IsEnabledPropertyId,
            UIA_BoundingRectanglePropertyId,
            UIA_ValueValuePropertyId,
            UIA_HasKeyboardFocusPropertyId,
        ] {
            req.AddProperty(prop).map_err(plat)?;
        }
        req.AddPattern(UIA_ValuePatternId).map_err(plat)?;
        req.AddPattern(UIA_TextPatternId).map_err(plat)?;

        let root = automation
            .ElementFromHandleBuildCache(hwnd, &req)
            .map_err(plat)?;
        let walker = automation.ControlViewWalker().map_err(plat)?;
        let window_title = {
            let t = bstr(root.CachedName());
            if t.is_empty() {
                self::window_title(hwnd)
            } else {
                t
            }
        };

        let mut nodes = Vec::new();
        let mut truncated = false;
        let mut visited = 0usize;
        // Belge sırasını korumak için çocuklar ters sırayla yığına eklenir.
        let mut stack = vec![(root, 0u32)];
        while let Some((el, depth)) = stack.pop() {
            visited += 1;
            if visited > MAX_VISITED
                || nodes.len() >= MAX_TARGETS * 3
                || started.elapsed() > INSPECT_BUDGET
            {
                truncated = true;
                break;
            }
            nodes.push(read_node(&el, depth));
            if depth >= MAX_DEPTH {
                truncated = true;
                continue;
            }
            let mut children = Vec::new();
            let mut next = walker.GetFirstChildElementBuildCache(&el, &req).ok();
            while let Some(child) = next {
                next = walker.GetNextSiblingElementBuildCache(&child, &req).ok();
                children.push(child);
                if children.len() >= MAX_SIBLINGS {
                    truncated = true;
                    break;
                }
            }
            stack.extend(children.into_iter().rev().map(|c| (c, depth + 1)));
        }

        Ok(RawSnapshot {
            pid,
            window_title,
            nodes,
            truncated,
        })
    }
}
