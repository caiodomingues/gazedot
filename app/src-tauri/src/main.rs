//! gazedot: the tracker process. Tauri owns the main thread (tray, dashboard
//! window, app lifecycle); the tracking engine runs on its own thread
//! (`gazedot::shell::spawn`) and never waits on the UI.
//!
//! The dashboard window exists only while it is open: closing it destroys the
//! webview, and the process stays in the tray.

#![windows_subsystem = "windows"]

use std::sync::{Arc, Mutex};

use gazedot::config::{Config, Paths};
use gazedot::policy::UserAction;
use gazedot::shell::{self, EngineHandle, EngineStatus, UiCommand, UiSink};
use gazedot::store::Store;
use serde::Serialize;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, RunEvent, WebviewUrl, WebviewWindowBuilder, WindowEvent};

const DASHBOARD: &str = "dashboard";

struct AppState {
    engine: Mutex<Option<EngineHandle>>,
    database: std::path::PathBuf,
    /// Set by the engine thread when it stops on its own (Quit, end of session, fatal error).
    exit_allowed: std::sync::atomic::AtomicBool,
}

impl AppState {
    fn send(&self, cmd: UiCommand) {
        if let Some(e) = self.engine.lock().expect("engine lock").as_ref() {
            e.send(cmd);
        }
    }
}

struct Sink(AppHandle);

impl UiSink for Sink {
    fn open_dashboard(&self) {
        let app = self.0.clone();
        let _ = self.0.run_on_main_thread(move || open_dashboard(&app));
    }

    fn notice(&self, text: &str) {
        let _ = self.0.emit("notice", text);
    }

    fn stopped(&self, error: Option<String>) {
        if let Some(e) = &error {
            tracing::error!("tracker stopped: {e}");
        }
        self.0.state::<AppState>().exit_allowed.store(true, std::sync::atomic::Ordering::SeqCst);
        self.0.exit(if error.is_some() { 1 } else { 0 });
    }
}

fn open_dashboard(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(DASHBOARD) {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        return;
    }
    let built = WebviewWindowBuilder::new(app, DASHBOARD, WebviewUrl::App("index.html".into()))
        .title("gazedot")
        .inner_size(1180.0, 780.0)
        .min_inner_size(760.0, 560.0)
        .build();
    if let Err(e) = built {
        tracing::error!("opening the dashboard: {e}");
    }
}

#[tauri::command]
fn status(state: tauri::State<'_, AppState>) -> EngineStatus {
    match state.engine.lock().expect("engine lock").as_ref() {
        Some(e) => e.shared().status.lock().expect("status lock").clone(),
        None => EngineStatus::default(),
    }
}

/// Latest preview frame (see `shell::encode_preview` for the layout), or empty.
#[tauri::command]
fn preview(state: tauri::State<'_, AppState>) -> tauri::ipc::Response {
    let bytes = state
        .engine
        .lock()
        .expect("engine lock")
        .as_ref()
        .and_then(|e| e.shared().preview.lock().expect("preview lock").take())
        .unwrap_or_default();
    tauri::ipc::Response::new(bytes)
}

#[tauri::command]
fn action(name: &str, state: tauri::State<'_, AppState>) -> Result<(), String> {
    let a = match name {
        "toggle_dot" => UserAction::ToggleDot,
        "calibrate" => UserAction::Calibrate,
        "cancel_calibration" => UserAction::CancelCalibration,
        "toggle_pause" => UserAction::TogglePause,
        "quit" => UserAction::Quit,
        other => return Err(format!("unknown action {other}")),
    };
    state.send(UiCommand::User(a));
    Ok(())
}

#[tauri::command]
fn dashboard(open: bool, preview: bool, state: tauri::State<'_, AppState>) {
    state.send(UiCommand::Dashboard { open, preview });
}

#[derive(Serialize)]
struct DayView {
    day: String,
    by_activity: Vec<(String, i64)>,
    top_apps: Vec<Line>,
    top_windows: Vec<Line>,
}

#[derive(Serialize)]
struct Line {
    label: String,
    total_ms: i64,
    spans: u32,
}

/// Read-only connection per call: the engine is the only writer, and WAL lets this read alongside it.
#[tauri::command]
fn day_summary(day: Option<String>, state: tauri::State<'_, AppState>) -> Result<DayView, String> {
    let run = || -> anyhow::Result<DayView> {
        let (start, end, label) = gazedot::report::local_day(day.as_deref())?;
        let store = Store::open_read_only(&state.database)?;
        let s = store.day_summary(start, end, 12)?;
        let lines = |v: Vec<gazedot::store::UsageLine>| v.into_iter().map(|l| Line { label: l.label, total_ms: l.total_ms, spans: l.spans }).collect();
        Ok(DayView {
            day: label,
            by_activity: s.by_activity.iter().map(|(k, ms)| (k.as_str().to_owned(), *ms)).collect(),
            top_apps: lines(s.top_apps),
            top_windows: lines(s.top_windows),
        })
    };
    run().map_err(|e| format!("{e:#}"))
}

fn init_logging(paths: &Paths) {
    // One file per run, truncated at start: the log diagnoses the current run, not history.
    if let Some(dir) = paths.log_file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(file) = std::fs::File::create(&paths.log_file) {
        let _ = tracing_subscriber::fmt().with_writer(Mutex::new(file)).with_ansi(false).try_init();
    }
}

fn tray(app: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "Abrir painel", true, None::<&str>)?;
    let dot = MenuItem::with_id(app, "toggle_dot", "Mostrar/ocultar ponto", true, None::<&str>)?;
    let calibrate = MenuItem::with_id(app, "calibrate", "Calibrar", true, None::<&str>)?;
    let pause = MenuItem::with_id(app, "toggle_pause", "Pausar/retomar", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Sair", true, None::<&str>)?;
    let sep = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&open, &sep, &dot, &calibrate, &pause, &sep, &quit])?;
    let mut builder = TrayIconBuilder::with_id("gazedot")
        .tooltip("gazedot")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => open_dashboard(app),
            name => {
                let _ = action(name, app.state::<AppState>());
            }
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                open_dashboard(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;
    Ok(())
}

fn main() {
    // A second launch shows the running instance's dashboard instead of
    // starting another tracker: two would fight over the camera and the database.
    let Ok(_instance) = shell::SingleInstance::acquire("Local\\gazedot") else {
        shell::signal_running_instance();
        return;
    };
    let paths = match Paths::resolve() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("gazedot: {e:#}");
            return;
        }
    };
    init_logging(&paths);
    let cfg = Config::load_or_default(&paths.config_file);

    let app = tauri::Builder::default()
        .manage(AppState { engine: Mutex::new(None), database: paths.database.clone(), exit_allowed: false.into() })
        .invoke_handler(tauri::generate_handler![status, preview, action, dashboard, day_summary])
        .setup(move |app| {
            let handle = app.handle().clone();
            tray(&handle)?;
            let cfg = cfg.map_err(|e| e.context(format!("reading {}", paths.config_file.display())))?;
            let engine = shell::spawn(cfg, paths, Arc::new(Sink(handle.clone())))?;
            *app.state::<AppState>().engine.lock().expect("engine lock") = Some(engine);
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() == DASHBOARD && matches!(event, WindowEvent::Destroyed) {
                window.state::<AppState>().send(UiCommand::Dashboard { open: false, preview: false });
            }
        })
        .build(tauri::generate_context!());
    let app = match app {
        Ok(a) => a,
        Err(e) => {
            tracing::error!("starting: {e}");
            return;
        }
    };
    app.run(|app, event| match event {
        // Closing the dashboard must not end the tracker; only the engine stopping does.
        RunEvent::ExitRequested { api, .. } => {
            if !app.state::<AppState>().exit_allowed.load(std::sync::atomic::Ordering::SeqCst) {
                api.prevent_exit();
            }
        }
        RunEvent::Exit => {
            if let Some(mut e) = app.state::<AppState>().engine.lock().expect("engine lock").take() {
                // No-op when the engine already stopped; otherwise it closes its open span first.
                e.send(UiCommand::User(UserAction::Quit));
                e.join();
            }
        }
        _ => {}
    });
}
