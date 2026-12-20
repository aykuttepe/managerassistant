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

/// Otonom görev. Acil durdurma kısayolu kayıtlı değilse başlamaz. İlk sürümde yalnızca yerel
/// model: her adımda ekran içeriği modele gider ve bulut için ayrı onay modeli henüz yok.
#[tauri::command]
pub async fn run_task(
    app: AppHandle,
    state: State<'_, AppState>,
    shortcut: State<'_, Shortcut>,
    profile: Profile,
    goal: String,
    hwnd: i64,
) -> AppResult<TaskOutcome> {
    if shortcut.stop.is_none() {
        return Err(AppError::Policy(
            "acil durdurma kısayolu kaydedilemedi; otonom mod başlatılmadı".into(),
        ));
    }
    if profile.kind != providers::ProviderKind::LmStudio {
        return Err(AppError::Policy(
            "otonom mod şimdilik yalnızca yerel modelle çalışır".into(),
        ));
    }
    let emit = move |e: crate::engine::TaskEvent| {
        let _ = app.emit("task-event", e);
    };
    state.run_task(profile, goal, hwnd, &emit).await
}
