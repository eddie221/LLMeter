//! Menu bar (macOS) / system tray icon with a small status panel.
//!
//! Clicking the icon toggles the `tray` webview window, positioned under the icon. It shows
//! the API server state, whether remote access and API keys are on, the loaded models with
//! their load settings, and the request queue. The panel hides itself when it loses focus,
//! so it behaves like a menu bar popover. The right-click menu opens the main window or quits.

use crate::types::{LoadedModelStatus, ModelLoadSettings, QueueModelSummary, QueueSnapshot, ServerStatus};
use crate::AppState;
use serde::Serialize;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{
    AppHandle, Emitter, Manager, PhysicalPosition, Rect, Runtime, State, WebviewUrl,
    WebviewWindow, WebviewWindowBuilder, WindowEvent,
};

pub const PANEL_LABEL: &str = "tray";
const PANEL_WIDTH: f64 = 360.0;
const PANEL_HEIGHT: f64 = 520.0;

#[derive(Debug, Clone, Serialize)]
pub struct TrayServer {
    pub status: ServerStatus,
    /// The server listens on something other than loopback, so other machines can reach it.
    pub remote_access: bool,
    pub require_api_key: bool,
    pub max_concurrency: usize,
    /// None = no limit.
    pub max_queue_length: Option<u32>,
    /// None = wait forever.
    pub queue_timeout_secs: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TrayModel {
    pub name: String,
    pub model_type: Option<String>,
    pub loading: bool,
    pub loaded: bool,
    pub busy: bool,
    pub port: Option<u16>,
    pub context_length: Option<u32>,
    pub n_threads: Option<u32>,
    pub vision: bool,
    pub load_settings: Option<ModelLoadSettings>,
    pub draft_model_name: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TraySnapshot {
    pub server: TrayServer,
    pub models: Vec<TrayModel>,
    pub queue: Vec<QueueModelSummary>,
}

fn tray_model(db: &crate::db::Db, status: LoadedModelStatus) -> Option<TrayModel> {
    if !status.loaded && !status.loading && status.error.is_none() {
        return None;
    }
    let draft_model_name = status
        .load_settings
        .as_ref()
        .and_then(|s| s.draft_model_id)
        .and_then(|id| db.get_model_by_id(id).ok().flatten())
        .map(|m| m.name);
    Some(TrayModel {
        name: status.model_name.unwrap_or_else(|| "Unknown model".into()),
        model_type: status.model_type,
        loading: status.loading,
        loaded: status.loaded,
        busy: status.busy,
        port: status.port,
        context_length: status.context_length,
        n_threads: status.n_threads,
        vision: status.reads_images,
        load_settings: status.load_settings,
        draft_model_name,
        error: status.error,
    })
}

/// Everything the status panel shows. Only reads state; no login is needed because the panel
/// lives in the desktop app on the machine that runs the server, and it shows no user data.
#[tauri::command]
pub async fn tray_snapshot(state: State<'_, AppState>) -> Result<TraySnapshot, String> {
    let settings = state.db.get_settings()?;
    let mut status = state.server.status();
    status.host = settings.host.clone();
    status.port = settings.port;
    if status.state != "running" && crate::server_link::other(state.db.data_dir()).is_some() {
        status.state = "running".into();
        status.error = state.follower.shared_for_new_work().err();
    }
    let server = TrayServer {
        status,
        remote_access: !crate::tls::is_loopback_host(&settings.host),
        require_api_key: settings.require_api_key,
        max_concurrency: settings.concurrency(),
        max_queue_length: Some(settings.max_queue_length.unwrap_or(crate::types::DEFAULT_MAX_QUEUE_LENGTH)).filter(|n| *n > 0),
        queue_timeout_secs: Some(settings.queue_timeout_secs.unwrap_or(crate::types::DEFAULT_QUEUE_TIMEOUT_SECS)).filter(|n| *n > 0),
    };
    let shared = state.follower.shared();
    // A server that just ended counts as one without models.
    let statuses = match &shared {
        Some(server) => server.statuses().await.unwrap_or_default(),
        None => state.runtime.statuses().await,
    };
    let models = statuses
        .into_iter()
        .filter_map(|s| tray_model(&state.db, s))
        .collect();
    // Per-model counts only; whose requests they are stays on the Queue page.
    let queue = match &shared {
        Some(server) => match server.admin() {
            Ok(admin) => server.get::<QueueSnapshot>(admin, "/web/queue").await.map(|queue| queue.models).unwrap_or_default(),
            Err(_) => Vec::new(),
        },
        None => state.runtime.queue_snapshot(0, false).await.models,
    };
    Ok(TraySnapshot { server, models, queue })
}

/// Bring the main window to the front (from the panel's "Open LLMeter" button).
#[tauri::command]
pub fn tray_open_main(app: AppHandle) {
    hide_panel(&app);
    show_main(&app);
}

#[tauri::command]
pub fn tray_hide(app: AppHandle) {
    hide_panel(&app);
}

#[tauri::command]
pub fn tray_quit(app: AppHandle) {
    // Goes through RunEvent::ExitRequested, which stops the model processes first.
    app.exit(0);
}

fn show_main<R: Runtime>(app: &AppHandle<R>) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
    }
}

fn hide_panel<R: Runtime>(app: &AppHandle<R>) {
    if let Some(panel) = app.get_webview_window(PANEL_LABEL) {
        let _ = panel.hide();
    }
}

fn build_panel<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<WebviewWindow<R>> {
    let panel = WebviewWindowBuilder::new(app, PANEL_LABEL, WebviewUrl::App("index.html".into()))
        .title("LLMeter Status")
        .inner_size(PANEL_WIDTH, PANEL_HEIGHT)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .visible(false)
        .focused(true)
        .build()?;
    let handle = panel.clone();
    panel.on_window_event(move |event| {
        // Popover behaviour: clicking anywhere else closes the panel.
        if let WindowEvent::Focused(false) = event {
            let _ = handle.hide();
        }
    });
    Ok(panel)
}

/// Place the panel just under the tray icon, centred on it and kept on the icon's monitor.
fn position_panel<R: Runtime>(panel: &WebviewWindow<R>, icon: &Rect) {
    let scale = panel.scale_factor().unwrap_or(1.0);
    let icon_pos = icon.position.to_physical::<f64>(scale);
    let icon_size = icon.size.to_physical::<f64>(scale);
    let width = PANEL_WIDTH * scale;
    let height = PANEL_HEIGHT * scale;
    let mut x = icon_pos.x + icon_size.width / 2.0 - width / 2.0;
    // Menu bar at the top (macOS, most Linux): open below. Taskbar at the bottom (Windows): open above.
    let mut y = icon_pos.y + icon_size.height + 4.0 * scale;
    if let Ok(Some(monitor)) = panel.monitor_from_point(icon_pos.x, icon_pos.y) {
        let m_pos = monitor.position();
        let m_size = monitor.size();
        let (left, top) = (m_pos.x as f64, m_pos.y as f64);
        let (right, bottom) = (left + m_size.width as f64, top + m_size.height as f64);
        x = x.clamp(left + 8.0 * scale, (right - width - 8.0 * scale).max(left));
        if y + height > bottom {
            y = (icon_pos.y - height - 4.0 * scale).max(top);
        }
    }
    let _ = panel.set_position(PhysicalPosition::new(x.round() as i32, y.round() as i32));
}

fn toggle_panel<R: Runtime>(app: &AppHandle<R>, icon: &Rect) {
    let panel = match app.get_webview_window(PANEL_LABEL) {
        Some(panel) => panel,
        None => match build_panel(app) {
            Ok(panel) => panel,
            Err(err) => {
                tracing::warn!(error = %err, "could not create the tray panel");
                return;
            }
        },
    };
    if panel.is_visible().unwrap_or(false) {
        let _ = panel.hide();
        return;
    }
    position_panel(&panel, icon);
    let _ = panel.show();
    let _ = panel.set_focus();
    // Lets the panel refresh at once instead of waiting for its next poll.
    let _ = app.emit_to(PANEL_LABEL, "tray-panel-shown", ());
}

pub fn setup<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "tray-open", "Open LLMeter", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "tray-quit", "Quit LLMeter", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &PredefinedMenuItem::separator(app)?, &quit])?;
    let icon = tauri::image::Image::from_bytes(include_bytes!("../icons/tray-icon.png"))?;

    TrayIconBuilder::with_id("llmeter-tray")
        .icon(icon)
        // Template icons follow the menu bar's light/dark appearance on macOS.
        .icon_as_template(true)
        .tooltip("LLMeter")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "tray-open" => show_main(app),
            "tray-quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                rect,
                ..
            } = event
            {
                toggle_panel(tray.app_handle(), &rect);
            }
        })
        .build(app)?;

    // Build the panel up front so the first click opens it without a page load.
    build_panel(app)?;
    Ok(())
}
