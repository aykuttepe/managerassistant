//! Pencere odakta değilken de çalışan, yalnızca kayıtlı tuşları alan Windows kısayolları:
//! komut çubuğunu aç/kapat, otonom görevi acil durdur ve bas-konuş (basılı tut, bırakınca çöz).
//! Bas-konuş çalışan görevi durdurmaz, duraklatır: söylenen metin ek talimat olarak verilebilir.

/// Kayıtlı kısayol etiketleri. Durdurma kısayolu yoksa otonom görev başlamaz.
pub struct Shortcut {
    pub summon: Option<&'static str>,
    pub stop: Option<&'static str>,
    pub talk: Option<&'static str>,
}

impl Shortcut {
    const NONE: Shortcut = Shortcut {
        summon: None,
        stop: None,
        talk: None,
    };
}

#[tauri::command]
pub fn shortcut_label(state: tauri::State<'_, Shortcut>) -> Option<&'static str> {
    state.inner().summon
}

#[tauri::command]
pub fn stop_shortcut_label(state: tauri::State<'_, Shortcut>) -> Option<&'static str> {
    state.inner().stop
}

#[tauri::command]
pub fn talk_shortcut_label(state: tauri::State<'_, Shortcut>) -> Option<&'static str> {
    state.inner().talk
}

#[cfg(not(windows))]
pub fn install(_: &tauri::AppHandle) -> Shortcut {
    Shortcut::NONE
}

#[cfg(windows)]
pub fn install(app: &tauri::AppHandle) -> Shortcut {
    use tauri::{Emitter, Manager};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey,
        UnregisterHotKey, VK_F11, VK_F12, VK_SPACE,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetMessageW, MSG, WM_HOTKEY,
    };

    const SUMMON: i32 = 1;
    const STOP: i32 = 2;
    const TALK: i32 = 3;

    fn register(
        id: i32,
        options: &[(HOT_KEY_MODIFIERS, u32, &'static str)],
    ) -> Option<(&'static str, u32)> {
        options.iter().find_map(|(modifier, vk, label)| {
            // SAFETY: HWND yok; kayıt bu iş parçacığının mesaj kuyruğuna bağlanır.
            unsafe { RegisterHotKey(None, id, MOD_CONTROL | *modifier | MOD_NOREPEAT, *vk) }
                .is_ok()
                .then_some((*label, *vk))
        })
    }

    fn show(window: &tauri::WebviewWindow) -> i64 {
        // SAFETY: Salt okunur sorgu.
        let previous = unsafe { GetForegroundWindow() }.0 as isize as i64;
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        previous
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
            // Basılı tutulur; D = dikte.
            let talk = register(
                TALK,
                &[
                    (MOD_SHIFT, u32::from(b'D'), "Ctrl + Shift + D"),
                    (MOD_SHIFT, VK_F11.0 as u32, "Ctrl + Shift + F11"),
                ],
            );
            let _ = tx.send(Shortcut {
                summon: summon.map(|s| s.0),
                stop: stop.map(|s| s.0),
                talk: talk.map(|s| s.0),
            });
            if summon.is_none() && stop.is_none() && talk.is_none() {
                return;
            }
            let mut msg = MSG::default();
            // SAFETY: msg tüm çağrı boyunca geçerli. HWND yalnızca pencere önerisi olarak iletilir.
            while unsafe { GetMessageW(&mut msg, None, WM_HOTKEY, WM_HOTKEY) }.0 > 0 {
                if msg.wParam.0 == STOP as usize {
                    // Duraklatılmış görev de silinir; arayüz bunu bu bildirimden öğrenir.
                    if let Some(id) = app
                        .try_state::<crate::engine::AppState>()
                        .and_then(|s| s.cancel_current())
                    {
                        let _ = app.emit("task-stopped", id);
                    }
                    continue;
                }
                if msg.wParam.0 == TALK as usize {
                    if let (Some((_, vk)), Some(window)) = (talk, app.get_webview_window("main")) {
                        // Plan §2 Müdahale: bas-konuş çalışan görevi duraklatır; söylenen metin
                        // arayüzde ek talimat olarak gösterilir, kullanıcı Enter ile sürdürür.
                        let interrupted = app
                            .try_state::<crate::engine::AppState>()
                            .and_then(|s| s.pause_current());
                        show(&window);
                        crate::speech::push_to_talk(app.clone(), vk, interrupted);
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
                    let previous = show(&window);
                    let _ = window.emit("command-focus", previous);
                }
            }
            // SAFETY: Kayıtlar bu iş parçacığında açıldı.
            unsafe {
                let _ = UnregisterHotKey(None, SUMMON);
                let _ = UnregisterHotKey(None, STOP);
                let _ = UnregisterHotKey(None, TALK);
            }
        });
    worker
        .ok()
        .and_then(|_| rx.recv().ok())
        .unwrap_or(Shortcut::NONE)
}
