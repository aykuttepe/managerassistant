mod agent;
mod commands;
mod engine;
mod error;
mod observation;
mod platform;
mod policy;
mod providers;
mod shortcut;
mod speech;

pub fn run() {
    let uia = platform::UiaHandle::spawn().expect("UI Automation başlatılamadı");
    tauri::Builder::default()
        .setup(|app| {
            use tauri::Manager;
            app.manage(shortcut::install(app.handle()));
            Ok(())
        })
        .manage(engine::AppState::new(uia))
        .manage(speech::Speech::default())
        .invoke_handler(tauri::generate_handler![
            shortcut::shortcut_label,
            shortcut::stop_shortcut_label,
            shortcut::talk_shortcut_label,
            commands::preview_prompt,
            commands::default_profiles,
            commands::list_windows,
            commands::set_window_selected,
            commands::observe_window,
            commands::test_connection,
            commands::propose_step,
            commands::cancel_task,
            commands::pause_task,
            commands::run_task,
            commands::resume_task,
        ])
        .run(tauri::generate_context!())
        .expect("uygulama çalıştırılamadı");
}
