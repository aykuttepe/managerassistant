//! SendInput ile fare/klavye girişi ve uygulama başlatma. Yalnızca UIA iş parçacığından çağrılır.
//! Her eylemden hemen önce pencere kimliği, yetkisi, noktadaki pencere ve odak yeniden denetlenir;
//! herhangi biri tutmazsa giriş gönderilmez (fail-closed).

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering};
use std::thread::sleep;
use std::time::Duration;

use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetLastInputInfo, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE,
    KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE,
    LASTINPUTINFO, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEINPUT, SendInput, VIRTUAL_KEY,
    VK_CONTROL, VK_RETURN, VK_SHIFT, VK_TAB,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    GA_ROOT, GetAncestor, GetCursorPos, GetForegroundWindow, IsIconic, IsWindow, SW_RESTORE,
    SW_SHOWNORMAL, SetCursorPos, SetForegroundWindow, ShowWindow, WindowFromPoint,
};
use windows::core::{HSTRING, w};

use super::InputAction;
use super::win::{process_info, to_hwnd, window_pid};
use crate::error::{AppError, AppResult};
use crate::observation::Rect;

/// Son gönderilen yapay girişin zamanı (GetTickCount). Müdahale algılaması bunu dışarıda bırakır.
static LAST_INJECT: AtomicU32 = AtomicU32::new(0);
/// Yapay girişin işlenmesi için tanınan pay.
const INJECT_GRACE_MS: u32 = 400;
/// İmlecin görev tarafından bırakıldığı yer (x << 32 | y). Küçük el titremesi müdahale sayılmaz.
static EXPECTED_CURSOR: AtomicI64 = AtomicI64::new(i64::MIN);
const CURSOR_TOLERANCE: i32 = 24;
const CHUNK: usize = 16;

pub fn now_tick() -> u32 {
    // SAFETY: Parametresiz sistem sorgusu.
    unsafe { GetTickCount() }
}

fn mark_inject() {
    LAST_INJECT.store(now_tick(), Ordering::SeqCst);
}

/// `a` zamanı `b`'den sonra mı? GetTickCount 49 günde bir başa döner.
fn after(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) > 0
}

fn cursor() -> Option<POINT> {
    let mut pt = POINT::default();
    // SAFETY: pt çıkış parametresidir.
    unsafe { GetCursorPos(&mut pt) }.ok().map(|_| pt)
}

fn remember_cursor() {
    if let Some(pt) = cursor() {
        EXPECTED_CURSOR.store(
            ((pt.x as i64) << 32) | (pt.y as u32 as i64),
            Ordering::SeqCst,
        );
    }
}

/// Müdahale izlemesini başlatır: imlecin şimdiki yerini kaydeder ve zaman işaretini döner.
pub fn begin_watch() -> u32 {
    remember_cursor();
    now_tick()
}

fn cursor_moved() -> bool {
    let packed = EXPECTED_CURSOR.load(Ordering::SeqCst);
    let (Some(pt), false) = (cursor(), packed == i64::MIN) else {
        return false;
    };
    let (x, y) = ((packed >> 32) as i32, packed as i32);
    (pt.x - x).abs() > CURSOR_TOLERANCE || (pt.y - y).abs() > CURSOR_TOLERANCE
}

/// Şu an basılı tutulan bir tuş veya fare düğmesi var mı? Yalnızca üst bit (anlık durum)
/// okunur; "son çağrıdan beri basıldı" biti kendi gönderdiğimiz girişi de içerir.
fn any_key_down() -> bool {
    (0x01..=0xFEu16)
        .filter(|vk| *vk != 0xE7) // VK_PACKET: Unicode yazma
        // SAFETY: Salt okunur tuş durumu sorgusu.
        .any(|vk| (unsafe { GetAsyncKeyState(vk as i32) } as u16) & 0x8000 != 0)
}

/// Görevin kendi girişi dışında anlamlı bir fiziksel müdahale oldu mu? Son giriş zamanı
/// yapay girişten sonraysa imlecin 24 pikselden fazla kayması veya basılı bir tuş aranır.
pub fn foreign_input_since(since: u32) -> bool {
    let mut info = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // SAFETY: info doğru boyutla başlatıldı.
    if !unsafe { GetLastInputInfo(&mut info) }.as_bool() {
        return false;
    }
    let injected = LAST_INJECT
        .load(Ordering::SeqCst)
        .wrapping_add(INJECT_GRACE_MS);
    let base = if after(injected, since) {
        injected
    } else {
        since
    };
    after(info.dwTime, base) && (cursor_moved() || any_key_down())
}

fn policy(msg: impl Into<String>) -> AppError {
    AppError::Policy(msg.into())
}

fn root(hwnd: HWND) -> HWND {
    // SAFETY: Salt okunur pencere sorgusu.
    unsafe { GetAncestor(hwnd, GA_ROOT) }
}

/// Pencere hâlâ aynı süreçte mi ve yükseltilmemiş mi?
fn check_window(hwnd: HWND, pid: u32) -> AppResult<()> {
    // SAFETY: Salt okunur pencere sorgusu.
    if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
        return Err(AppError::NotFound("hedef pencere kapandı".into()));
    }
    if window_pid(hwnd) != pid {
        return Err(policy("pencere başka bir sürece geçti, eylem uygulanmadı"));
    }
    match process_info(pid).1 {
        Some(false) => Ok(()),
        _ => Err(policy(
            "pencerenin yetkisi doğrulanamadı, eylem uygulanmadı",
        )),
    }
}

fn send(inputs: &[INPUT]) -> AppResult<()> {
    // SAFETY: Dizi geçerli INPUT yapıları içerir.
    let sent = unsafe { SendInput(inputs, size_of::<INPUT>() as i32) };
    mark_inject();
    if sent as usize != inputs.len() {
        return Err(AppError::Platform(
            "giriş gönderilemedi (UIPI veya kilit ekranı engelliyor olabilir)".into(),
        ));
    }
    Ok(())
}

fn key(vk: VIRTUAL_KEY, up: bool) -> INPUT {
    let extended = matches!(vk.0, 0x21..=0x28 | 0x2D | 0x2E);
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    if extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn unicode(unit: u16, up: bool) -> INPUT {
    let mut flags = KEYEVENTF_UNICODE;
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(0),
                wScan: unit,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn mouse(down: bool) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: 0,
                dwFlags: if down {
                    MOUSEEVENTF_LEFTDOWN
                } else {
                    MOUSEEVENTF_LEFTUP
                },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn cancelled(cancel: &AtomicBool) -> AppResult<()> {
    if cancel.load(Ordering::SeqCst) {
        Err(AppError::Cancelled)
    } else {
        Ok(())
    }
}

fn is_foreground(hwnd: HWND) -> bool {
    // SAFETY: Salt okunur pencere sorgusu.
    root(unsafe { GetForegroundWindow() }) == hwnd
}

/// Hedefi öne getirir. Windows izin vermezse eylem yapılmaz.
fn ensure_foreground(hwnd: HWND) -> AppResult<()> {
    if is_foreground(hwnd) {
        return Ok(());
    }
    // SAFETY: Geçerliliği check_window ile denetlenmiş pencere.
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = SetForegroundWindow(hwnd);
    }
    for _ in 0..10 {
        if is_foreground(hwnd) {
            return Ok(());
        }
        sleep(Duration::from_millis(50));
    }
    Err(policy("hedef pencere öne getirilemedi, eylem uygulanmadı"))
}

/// Hedefin merkezine tıklar. Noktadaki en üst pencere hedef değilse (ör. üstünde başka pencere
/// varsa) tıklama yapılmaz.
fn click(hwnd: HWND, rect: Rect) -> AppResult<()> {
    let pt = POINT {
        x: rect.left + (rect.right - rect.left) / 2,
        y: rect.top + (rect.bottom - rect.top) / 2,
    };
    // SAFETY: Salt okunur nokta sorgusu.
    let at = root(unsafe { WindowFromPoint(pt) });
    if at != hwnd {
        // SAFETY: Parametresiz süreç sorgusu.
        let own = window_pid(at) == unsafe { GetCurrentProcessId() };
        return Err(policy(if own {
            "komut çubuğu hedefin üstünde, tıklama yapılmadı"
        } else {
            "hedefin üstünde başka bir pencere var, tıklama yapılmadı"
        }));
    }
    // SAFETY: İmleç taşıma; ardından tek sol tıklama.
    unsafe { SetCursorPos(pt.x, pt.y) }
        .map_err(|e| AppError::Platform(format!("imleç taşınamadı: {}", e.message())))?;
    mark_inject();
    remember_cursor();
    sleep(Duration::from_millis(30));
    send(&[mouse(true), mouse(false)])?;
    sleep(Duration::from_millis(120));
    Ok(())
}

fn type_text(hwnd: HWND, text: &str, cancel: &AtomicBool) -> AppResult<()> {
    let units: Vec<char> = text.chars().collect();
    for chunk in units.chunks(CHUNK) {
        cancelled(cancel)?;
        if !is_foreground(hwnd) {
            return Err(policy("odak hedef pencereden çıktı, yazma durduruldu"));
        }
        let mut inputs = Vec::with_capacity(chunk.len() * 4);
        for c in chunk {
            match c {
                '\n' => inputs.extend([key(VK_RETURN, false), key(VK_RETURN, true)]),
                '\t' => inputs.extend([key(VK_TAB, false), key(VK_TAB, true)]),
                c => {
                    let mut buf = [0u16; 2];
                    for unit in c.encode_utf16(&mut buf) {
                        inputs.extend([unicode(*unit, false), unicode(*unit, true)]);
                    }
                }
            }
        }
        send(&inputs)?;
        sleep(Duration::from_millis(15));
    }
    Ok(())
}

fn press(hwnd: HWND, combo: crate::agent::KeyCombo) -> AppResult<()> {
    ensure_foreground(hwnd)?;
    let main = VIRTUAL_KEY(combo.vk);
    let mut inputs = Vec::new();
    if combo.ctrl {
        inputs.push(key(VK_CONTROL, false));
    }
    if combo.shift {
        inputs.push(key(VK_SHIFT, false));
    }
    inputs.extend([key(main, false), key(main, true)]);
    if combo.shift {
        inputs.push(key(VK_SHIFT, true));
    }
    if combo.ctrl {
        inputs.push(key(VK_CONTROL, true));
    }
    send(&inputs)
}

fn launch(exe: &str) -> AppResult<()> {
    // Yalnızca izin listesindeki dosya adı gelir (agent::APPS); App Paths ile çözülür.
    // SAFETY: Tüm dizgiler çağrı boyunca yaşar.
    let r = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &HSTRING::from(exe),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    if (r.0 as isize) <= 32 {
        return Err(AppError::Platform(format!(
            "'{exe}' başlatılamadı (kod {})",
            r.0 as isize
        )));
    }
    Ok(())
}

pub fn act(hwnd_value: i64, pid: u32, action: InputAction, cancel: &AtomicBool) -> AppResult<()> {
    cancelled(cancel)?;
    if let InputAction::Launch { exe } = &action {
        return launch(exe);
    }
    let hwnd = to_hwnd(hwnd_value);
    check_window(hwnd, pid)?;
    match action {
        InputAction::Click { rect } => click(hwnd, rect),
        InputAction::TypeText { rect, text } => {
            click(hwnd, rect)?;
            cancelled(cancel)?;
            check_window(hwnd, pid)?;
            if !is_foreground(hwnd) {
                return Err(policy("tıklamadan sonra hedef odakta değil, yazılmadı"));
            }
            type_text(hwnd, &text, cancel)
        }
        InputAction::PressKeys { combo } => press(hwnd, combo),
        InputAction::Launch { .. } => unreachable!(),
    }
}
