//! Arayüzün çağırabileceği komutlar. Kimlikleri ve izin kararlarını Rust üretir.

use tauri::{AppHandle, Emitter, State};

use crate::engine::{AppState, ProposalResult, TaskOutcome, WindowEntry};
use crate::error::{AppError, AppResult};
use crate::observation::Observation;
use crate::providers::{self, ConnectionReport, Profile, ProfileInfo};
use crate::shortcut::Shortcut;

#[tauri::command]
pub fn default_profiles() -> Vec<ProfileInfo> {
    providers::default_profiles()
}

#[tauri::command]
pub async fn list_windows(state: State<'_, AppState>) -> AppResult<Vec<WindowEntry>> {
    state.list_windows().await
}

#[tauri::command]
pub fn set_window_selected(state: State<'_, AppState>, hwnd: i64, selected: bool) -> AppResult<()> {
    state.set_window_selected(hwnd, selected)
}

#[tauri::command]
pub async fn observe_window(state: State<'_, AppState>, hwnd: i64) -> AppResult<Observation> {
    state.observe(hwnd).await
}

#[tauri::command]
pub async fn test_connection(
    state: State<'_, AppState>,
    profile: Profile,
) -> AppResult<ConnectionReport> {
    state.test_connection(profile).await
}

#[tauri::command]
pub fn preview_prompt(
    state: State<'_, AppState>,
    observation_id: String,
    goal: String,
) -> AppResult<String> {
    state.preview_prompt(&observation_id, &goal)
}

#[tauri::command]
pub async fn propose_step(
    state: State<'_, AppState>,
    profile: Profile,
    goal: String,
    observation_id: String,
) -> AppResult<ProposalResult> {
    state.propose(profile, goal, observation_id).await
}

#[tauri::command]
pub fn cancel_task(state: State<'_, AppState>) -> Option<String> {
    state.cancel_current()
}

#[tauri::command]
pub fn pause_task(state: State<'_, AppState>) -> Option<String> {
    state.pause_current()
}

/// Otonom görev için ortak ön koşullar: acil durdurma kısayolu ve yerel model (bulut model yalnızca
/// test bayrağıyla, bkz. `providers::autonomous_allowed`).
fn autonomous_allowed(shortcut: &Shortcut, profile: &Profile) -> AppResult<()> {
    if shortcut.stop.is_none() {
        return Err(AppError::Policy(
            "acil durdurma kısayolu kaydedilemedi; otonom mod başlatılmadı".into(),
        ));
    }
    if !providers::autonomous_allowed(profile.kind) {
        return Err(AppError::Policy(format!(
            "otonom mod bulut modelle yalnızca test ortamında ({}=1) çalışır",
            providers::CLOUD_AGENT_ENV
        )));
    }
    Ok(())
}

/// Otonom görev. Acil durdurma kısayolu kayıtlı değilse başlamaz. Bulut model yalnızca test
/// bayrağıyla: her adımda ekran içeriği modele gider ve bulut için ayrı onay modeli henüz yok.
#[tauri::command]
pub async fn run_task(
    app: AppHandle,
    state: State<'_, AppState>,
    shortcut: State<'_, Shortcut>,
    profile: Profile,
    goal: String,
    hwnd: i64,
) -> AppResult<TaskOutcome> {
    autonomous_allowed(&shortcut, &profile)?;
    let emit = move |e: crate::engine::TaskEvent| {
        let _ = app.emit("task-event", e);
    };
    state.run_task(profile, goal, hwnd, &emit).await
}

/// Duraklatılmış görevi, varsa ek talimatla, kaldığı yerden sürdürür.
#[tauri::command]
pub async fn resume_task(
    app: AppHandle,
    state: State<'_, AppState>,
    shortcut: State<'_, Shortcut>,
    profile: Profile,
    instruction: String,
) -> AppResult<TaskOutcome> {
    autonomous_allowed(&shortcut, &profile)?;
    let emit = move |e: crate::engine::TaskEvent| {
        let _ = app.emit("task-event", e);
    };
    state.resume_task(profile, instruction, &emit).await
}
