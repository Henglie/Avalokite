//! `avalokite-app` - Tauri v2 desktop shell for Avalokite (观世音).
//!
//! Hosts the unified `AvalokiteRuntime`, serves the loopback Pumen HTTP command
//! bus on `127.0.0.1`, exposes Tauri IPC commands to the static M3 frontend,
//! and cleanly terminates all managed browser instances on exit.

use avk_core::pumen::{PermissionTier, PumenRequest, PumenResponse};
use avk_core::{APP_NAME_EN, APP_NAME_ZH, APP_VERSION, DEFAULT_PUMEN_PORT};
use avk_runtime::pumen_bus::{execute_pumen, start_pumen_http_server};
use avk_runtime::AvalokiteRuntime;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tauri::{RunEvent, State, WebviewWindow, Window};

/// Shared application state managed by Tauri.
pub struct AppState {
    pub runtime: Arc<AvalokiteRuntime>,
    pub pumen_port: u16,
}

#[tauri::command]
async fn pumen_call(
    state: State<'_, AppState>,
    command: String,
    params: Option<Value>,
) -> Result<PumenResponse, String> {
    let req = PumenRequest {
        command,
        params: params.unwrap_or_else(|| json!({})),
    };
    Ok(execute_pumen(&state.runtime, req, PermissionTier::FullAdmin).await)
}

#[tauri::command]
fn app_info(state: State<'_, AppState>) -> Value {
    json!({
        "app": APP_NAME_EN,
        "name_zh": APP_NAME_ZH,
        "version": APP_VERSION,
        "pumen_port": state.pumen_port,
        "data_root": state.runtime.data_root,
        "kernels_dir": state.runtime.kernels_dir,
        "hook_dll_available": state.runtime.hook_dll_path.is_some(),
    })
}

#[tauri::command]
fn window_minimize(window: WebviewWindow) -> Result<(), String> {
    window.minimize().map_err(|e| e.to_string())
}

#[tauri::command]
fn window_toggle_maximize(window: WebviewWindow) -> Result<bool, String> {
    let maximized = window.is_maximized().map_err(|e| e.to_string())?;
    if maximized {
        window.unmaximize().map_err(|e| e.to_string())?;
        Ok(false)
    } else {
        window.maximize().map_err(|e| e.to_string())?;
        Ok(true)
    }
}

#[tauri::command]
fn window_is_maximized(window: WebviewWindow) -> Result<bool, String> {
    window.is_maximized().map_err(|e| e.to_string())
}

#[tauri::command]
fn window_close(window: WebviewWindow) -> Result<(), String> {
    window.close().map_err(|e| e.to_string())
}

#[tauri::command]
fn window_bring_to_front(window: WebviewWindow) -> Result<(), String> {
    let _ = window.unminimize();
    let _ = window.show();
    let _ = window.set_always_on_top(true);
    let _ = window.set_focus();
    let _ = window.set_always_on_top(false);
    Ok(())
}

#[tauri::command]
fn window_start_dragging(window: WebviewWindow) -> Result<(), String> {
    window.start_dragging().map_err(|e| e.to_string())
}

#[tauri::command]
fn window_start_resize_dragging(window: Window, direction: String) -> Result<(), String> {
    let dir = match direction.trim().to_ascii_lowercase().as_str() {
        "n" | "north" => tauri_runtime::ResizeDirection::North,
        "s" | "south" => tauri_runtime::ResizeDirection::South,
        "e" | "east" => tauri_runtime::ResizeDirection::East,
        "w" | "west" => tauri_runtime::ResizeDirection::West,
        "ne" | "northeast" => tauri_runtime::ResizeDirection::NorthEast,
        "nw" | "northwest" => tauri_runtime::ResizeDirection::NorthWest,
        "se" | "southeast" => tauri_runtime::ResizeDirection::SouthEast,
        "sw" | "southwest" => tauri_runtime::ResizeDirection::SouthWest,
        other => return Err(format!("unsupported resize direction: {other}")),
    };
    window.start_resize_dragging(dir).map_err(|e| e.to_string())
}

#[cfg(windows)]
fn webview_window_hwnd(window: &WebviewWindow) -> Result<isize, String> {
    let hwnd = window.hwnd().map_err(|e| e.to_string())?;
    let raw = hwnd.0 as isize;
    if raw == 0 {
        return Err("window handle (HWND) is null".to_string());
    }
    Ok(raw)
}

#[cfg(not(windows))]
fn webview_window_hwnd(_window: &WebviewWindow) -> Result<isize, String> {
    Ok(0)
}

#[tauri::command]
fn window_set_capture_protection(
    window: WebviewWindow,
    mode: String,
) -> Result<avk_win::window::CaptureProtectionStatus, String> {
    let parsed_mode = avk_win::window::CaptureProtectionMode::parse_str(&mode).ok_or_else(|| {
        format!(
            "unsupported capture protection mode '{mode}'; expected 'none', 'monitor_black', or 'exclude_transparent'"
        )
    })?;
    let hwnd = webview_window_hwnd(&window)?;
    avk_win::window::set_self_capture_protection(hwnd, parsed_mode).map_err(|e| e.to_string())
}

#[tauri::command]
fn window_get_capture_protection(
    window: WebviewWindow,
) -> Result<avk_win::window::CaptureProtectionStatus, String> {
    let hwnd = webview_window_hwnd(&window)?;
    avk_win::window::get_window_capture_protection(hwnd).map_err(|e| e.to_string())
}

#[cfg(windows)]
fn apply_win11_rounded_corners(window: &WebviewWindow) {
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::FreeLibrary;
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

    // DWMWA_WINDOW_CORNER_PREFERENCE = 33, DWMWCP_ROUND = 2 (Windows 11+).
    // Gracefully ignored on Windows 10 where DwmSetWindowAttribute returns E_INVALIDARG.
    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWCP_ROUND: u32 = 2;

    let Ok(hwnd) = window.hwnd() else {
        return;
    };
    let hwnd_ptr: *mut c_void = hwnd.0;
    if hwnd_ptr.is_null() {
        return;
    }

    type DwmSetWindowAttributeFn =
        unsafe extern "system" fn(*mut c_void, u32, *const c_void, u32) -> i32;

    let mut dll_wide: Vec<u16> = "dwmapi.dll".encode_utf16().collect();
    dll_wide.push(0);

    unsafe {
        let module = LoadLibraryW(dll_wide.as_ptr());
        if module.is_null() {
            return;
        }
        if let Some(proc_addr) = GetProcAddress(module, b"DwmSetWindowAttribute\0".as_ptr()) {
            let set_attr: DwmSetWindowAttributeFn = std::mem::transmute(proc_addr);
            let pref: u32 = DWMWCP_ROUND;
            let _ = set_attr(
                hwnd_ptr,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&pref as *const u32).cast::<c_void>(),
                std::mem::size_of::<u32>() as u32,
            );
        }
        FreeLibrary(module);
    }
}

fn parse_dispatch_url_arg() -> Option<String> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--dispatch-url" {
            if let Some(url) = args.next() {
                let trimmed = url.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        } else if let Some(rest) = arg.strip_prefix("--dispatch-url=") {
            let trimmed = rest.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

/// Entry point invoked by `main.rs`.
pub fn run() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .try_init();

    let startup_dispatch_url = parse_dispatch_url_arg();
    let (data_root, kernels_dir, hook_dll) = AvalokiteRuntime::default_paths();
    let preferred_port = std::env::var("AVALOKITE_PUMEN_PORT")
        .ok()
        .and_then(|s| s.trim().parse::<u16>().ok())
        .unwrap_or(DEFAULT_PUMEN_PORT);

    let (runtime, pumen_port, server_handle) = tauri::async_runtime::block_on(async move {
        let runtime = AvalokiteRuntime::open(data_root, kernels_dir, hook_dll)
            .expect("failed to initialize AvalokiteRuntime");

        if let Some(url) = startup_dispatch_url {
            tracing::info!("Cold-start --dispatch-url received: {url}");
            if let Err(err) = runtime.dispatch_url(&url, None).await {
                tracing::warn!("Cold-start --dispatch-url failed for '{url}': {err}");
            }
        }

        let (port, handle) = match start_pumen_http_server(
            runtime.clone(),
            preferred_port,
            PermissionTier::FullAdmin,
        )
        .await
        {
            Ok(res) => res,
            Err(err) => {
                tracing::warn!(
                    "Preferred Pumen port {preferred_port} unavailable ({err}); falling back to ephemeral loopback port"
                );
                start_pumen_http_server(runtime.clone(), 0, PermissionTier::FullAdmin)
                    .await
                    .expect("failed to bind fallback loopback Pumen HTTP server")
            }
        };

        (runtime, port, handle)
    });

    tracing::info!(
        "Avalokite {APP_VERSION} started (Pumen HTTP 127.0.0.1:{pumen_port}, data_root={})",
        runtime.data_root.display()
    );

    let state = AppState {
        runtime: runtime.clone(),
        pumen_port,
    };

    let app = tauri::Builder::default()
        .manage(state)
        .setup(|app| {
            #[cfg(windows)]
            {
                use tauri::Manager;
                if let Some(win) = app.get_webview_window("main") {
                    apply_win11_rounded_corners(&win);
                }
            }
            #[cfg(not(windows))]
            let _ = app;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            pumen_call,
            app_info,
            window_minimize,
            window_toggle_maximize,
            window_is_maximized,
            window_close,
            window_bring_to_front,
            window_start_dragging,
            window_start_resize_dragging,
            window_set_capture_protection,
            window_get_capture_protection,
        ])
        .build(tauri::generate_context!())
        .expect("error while building Avalokite Tauri application");

    let runtime_for_exit = runtime;
    let server_handle_slot = Mutex::new(Some(server_handle));

    app.run(move |_app_handle, event| {
        if let RunEvent::Exit = event {
            if let Ok(mut slot) = server_handle_slot.lock() {
                if let Some(handle) = slot.take() {
                    handle.abort();
                }
            }
            let rt = runtime_for_exit.clone();
            let stopped = tauri::async_runtime::block_on(async move {
                rt.stop_all_avatars().await
            });
            tracing::info!("Avalokite exited cleanly; stopped {stopped} running avatar(s)");
        }
    });
}
