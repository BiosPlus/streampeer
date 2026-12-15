pub mod crypto;
pub mod origin;
pub mod p2p_seeder;
pub mod pipeline;
pub mod session;
pub mod updater;
pub mod vpn;

use std::sync::atomic::Ordering;

use tauri::{AppHandle, Manager, State};

use crate::{
    origin::BroadcasterStats,
    pipeline::unmount_macos_ram_disk,
    session::{
        check_environment_status, connect_vpn_session, disconnect_vpn_session,
        get_broadcaster_stats, get_preview_key_b64, run_terminal_command_impl,
        start_broadcast_session, stop_broadcast_session, stop_vpn_resources, AppState,
        BroadcastError, BroadcastStartConfig, EnvStatus, SessionInfo,
    },
    vpn::{wipe_vpn_shm_dir, VpnConnectConfig, VpnError, VpnStatus},
};

#[tauri::command]
fn check_environment() -> EnvStatus {
    check_environment_status()
}

#[tauri::command]
async fn get_vpn_status(state: State<'_, AppState>) -> Result<VpnStatus, VpnError> {
    Ok(state.vpn_status.lock().await.clone())
}

#[tauri::command]
async fn connect_vpn(
    app: AppHandle,
    state: State<'_, AppState>,
    config: VpnConnectConfig,
) -> Result<VpnStatus, VpnError> {
    connect_vpn_session(&app, &state, config).await
}

#[tauri::command]
async fn disconnect_vpn(app: AppHandle, state: State<'_, AppState>) -> Result<VpnStatus, VpnError> {
    disconnect_vpn_session(&app, &state).await
}

#[tauri::command]
fn generate_passphrase() -> String {
    crypto::generate_passphrase(24)
}

#[tauri::command]
async fn start_broadcast(
    app: AppHandle,
    state: State<'_, AppState>,
    config: BroadcastStartConfig,
) -> Result<SessionInfo, BroadcastError> {
    start_broadcast_session(&app, &state, config).await
}

#[tauri::command]
async fn stop_broadcast(app: AppHandle, state: State<'_, AppState>) -> Result<(), BroadcastError> {
    stop_broadcast_session(&app, &state).await;
    Ok(())
}

#[tauri::command]
async fn get_preview_key(state: State<'_, AppState>) -> Result<Option<String>, BroadcastError> {
    Ok(get_preview_key_b64(&state).await)
}

#[tauri::command]
async fn get_stats(state: State<'_, AppState>) -> Result<BroadcasterStats, BroadcastError> {
    Ok(get_broadcaster_stats(&state).await)
}

#[tauri::command]
async fn run_terminal_command(
    app: AppHandle,
    state: State<'_, AppState>,
    command: String,
) -> Result<String, BroadcastError> {
    run_terminal_command_impl(&app, &state, &command).await
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(AppState::new())
        .invoke_handler(tauri::generate_handler![
            check_environment,
            generate_passphrase,
            start_broadcast,
            stop_broadcast,
            get_preview_key,
            get_stats,
            run_terminal_command,
            connect_vpn,
            disconnect_vpn,
            get_vpn_status,
            updater::check_for_updates
        ])
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let app = window.app_handle().clone();
                let state = app.state::<AppState>();
                if state
                    .is_closing
                    .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                    .is_err()
                {
                    return;
                }
                let win = window.clone();
                tauri::async_runtime::spawn(async move {
                    let state = app.state::<AppState>();
                    let sess = state.session.lock().await.take();
                    if let Some(s) = sess {
                        s.stop().await;
                    }
                    stop_vpn_resources(&state).await;
                    wipe_vpn_shm_dir();
                    unmount_macos_ram_disk(None);
                    let _ = win.destroy();
                });
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running StreamPeer desktop broadcaster");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vpn::{VpnMode, VpnState};

    #[test]
    fn generate_passphrase_produces_24_alphanumeric_chars() {
        let p1 = generate_passphrase();
        let p2 = generate_passphrase();
        assert_eq!(p1.len(), 24);
        assert_eq!(p2.len(), 24);
        assert_ne!(p1, p2);
        assert!(p1.chars().all(|c| c.is_ascii_alphanumeric()));
    }

    #[tokio::test]
    async fn app_state_defaults_to_disconnected_and_idle() {
        let state = AppState::new();
        assert!(get_preview_key_b64(&state).await.is_none());
        let stats = get_broadcaster_stats(&state).await;
        assert!(!stats.running);
        let vpn = state.vpn_status.lock().await.clone();
        assert_eq!(vpn.mode, VpnMode::Disabled);
        assert_eq!(vpn.state, VpnState::Disconnected);
        assert!(!vpn.killswitch);
    }
}
