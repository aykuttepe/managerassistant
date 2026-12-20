//! Pencere odakta değilken de çalışan, yalnızca kayıtlı tuşları alan Windows kısayolları:
//! komut çubuğunu aç/kapat ve otonom görevi acil durdur.

/// Kayıtlı kısayol etiketleri. Durdurma kısayolu yoksa otonom görev başlamaz.
pub struct Shortcut {
    pub summon: Option<&'static str>,
    pub stop: Option<&'static str>,
}

#[tauri::command]
pub fn shortcut_label(state: tauri::State<'_, Shortcut>) -> Option<&'static str> {
    state.inner().summon
}

#[tauri::command]
pub fn stop_shortcut_label(state: tauri::State<'_, Shortcut>) -> Option<&'static str> {
    state.inner().stop
}

#[cfg(not(windows))]
pub fn install(_: &tauri::AppHandle) -> Shortcut {
    Shortcut {
        summon: None,
        stop: None,
    }
}

#[cfg(windows)]
pub fn install(app: &tauri::AppHandle) -> Shortcut {
    use tauri::{Emitter, Manager};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey,
        UnregisterHotKey, VK_F12, VK_SPACE,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetMessageW, MSG, WM_HOTKEY,
    };

    const SUMMON: i32 = 1;
    const STOP: i32 = 2;

    fn register(
        id: i32,
        options: &[(HOT_KEY_MODIFIERS, u32, &'static str)],
    ) -> Option<&'static str> {
        options.iter().find_map(|(modifier, vk, label)| {
            // SAFETY: HWND yok; kayıt bu iş parçacığının mesaj kuyruğuna bağlanır.
            unsafe { RegisterHotKey(None, id, MOD_CONTROL | *modifier | MOD_NOREPEAT, *vk) }
                .is_ok()
                .then_some(*label)
        })
    }

    let app = app.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let worker = std::thread::Builder::new()
        .name("command-shortcut".into())
        .spawn(move || {
            let summon = register(
                SUMMON,
                &[
                    (MOD_SHIFT, VK_SPACE.0 as u32, "Ctrl + Shift + Space"),
                    (MOD_ALT, VK_SPACE.0 as u32, "Ctrl + Alt + Space"),
                ],
            );
            // Ctrl+Alt kullanılmaz: Türkçe Q klavyede AltGr (=Ctrl+Alt) + Q '@' yazar.
            let stop = register(
                STOP,
                &[
                    (MOD_SHIFT, u32::from(b'Q'), "Ctrl + Shift + Q"),
                    (MOD_SHIFT, VK_F12.0 as u32, "Ctrl + Shift + F12"),
                ],
            );
            let _ = tx.send(Shortcut { summon, stop });
            if summon.is_none() && stop.is_none() {
                return;
            }
            let mut msg = MSG::default();
            // SAFETY: msg tüm çağrı boyunca geçerli. HWND yalnızca pencere önerisi olarak iletilir.
            while unsafe { GetMessageW(&mut msg, None, WM_HOTKEY, WM_HOTKEY) }.0 > 0 {
                if msg.wParam.0 == STOP as usize {
                    if let Some(state) = app.try_state::<crate::engine::AppState>() {
                        state.cancel_current();
                    }
                    continue;
                }
                if msg.wParam.0 != SUMMON as usize {
                    continue;
                }
                let Some(window) = app.get_webview_window("main") else {
                    break;
                };
                if window.is_focused().unwrap_or(false) && !window.is_minimized().unwrap_or(false) {
                    let _ = window.minimize();
                } else {
                    let previous = unsafe { GetForegroundWindow() }.0 as isize as i64;
                    let _ = window.unminimize();
                    let _ = window.show();
                    let _ = window.set_focus();
                    let _ = window.emit("command-focus", previous);
                }
            }
            // SAFETY: Kayıtlar bu iş parçacığında açıldı.
            unsafe {
                let _ = UnregisterHotKey(None, SUMMON);
                let _ = UnregisterHotKey(None, STOP);
            }
        });
    worker
        .ok()
        .and_then(|_| rx.recv().ok())
        .unwrap_or(Shortcut {
            summon: None,
            stop: None,
        })
}
