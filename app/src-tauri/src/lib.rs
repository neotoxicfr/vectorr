//! Vectorr desktop app: Tauri commands around [`vectorr_service::Engine`] (which holds the
//! image, runs the background job and makes the exports).

mod clipboard;
mod recent;

use tauri::ipc::{InvokeBody, Request, Response};
use tauri::{AppHandle, Emitter, State};
use vectorr_service::{Engine, Event, ExportDto, ImageInfo, SettingsDto};

/// Opens a file and puts it first in the recent files.
#[tauri::command]
async fn open_path(
    app: AppHandle,
    engine: State<'_, Engine>,
    path: String,
) -> Result<ImageInfo, String> {
    let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
    let name = std::path::Path::new(&path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("image");
    let info = engine.open(name, &bytes)?;
    recent::add(&app, &path);
    Ok(info)
}

/// Recently opened files that still exist, most recent first.
#[tauri::command]
fn recent_files(app: AppHandle) -> Vec<String> {
    recent::list(&app)
}

/// Image sent as a raw body: RGBA pixels when the `x-width` / `x-height` headers are set
/// (clipboard paste), otherwise an encoded file whose name is in `x-name`.
#[tauri::command]
async fn open_bytes(engine: State<'_, Engine>, request: Request<'_>) -> Result<ImageInfo, String> {
    let InvokeBody::Raw(bytes) = request.body() else {
        return Err("expected raw bytes".into());
    };
    let header = |k: &str| request.headers().get(k).and_then(|v| v.to_str().ok());
    let dim = |k: &str| header(k).and_then(|v| v.parse::<u32>().ok());
    if let (Some(w), Some(h)) = (dim("x-width"), dim("x-height")) {
        return engine.open_rgba(w, h, bytes);
    }
    engine.open(header("x-name").unwrap_or("image"), bytes)
}

/// The loaded image as PNG (for display: the webview cannot show every input format).
#[tauri::command]
async fn source_png(engine: State<'_, Engine>) -> Result<Response, String> {
    Ok(Response::new(engine.source_png()?.as_ref().clone()))
}

/// Starts vectorising with `settings`; returns the job number. Results arrive as events.
#[tauri::command]
fn vectorize(
    app: AppHandle,
    engine: State<'_, Engine>,
    settings: SettingsDto,
) -> Result<u64, String> {
    engine.vectorize(&settings, move |ev| {
        let _ = match &ev {
            Event::Progress(e) => app.emit(ev.name(), e),
            Event::Result(e) => app.emit(ev.name(), e),
            Event::Fidelity(e) => app.emit(ev.name(), e),
            Event::Failed(e) => app.emit(ev.name(), e),
        };
    })
}

#[tauri::command]
fn cancel(engine: State<'_, Engine>) {
    engine.cancel();
}

/// Saves the last full result at `path` (one file per colour next to it when splitting);
/// returns the paths written.
#[tauri::command]
async fn save(
    engine: State<'_, Engine>,
    path: String,
    opts: ExportDto,
) -> Result<Vec<String>, String> {
    let path = std::path::PathBuf::from(path);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("vectorr");
    let dir = path.parent().unwrap_or(std::path::Path::new("."));
    let files = engine.export(&opts, stem)?;
    let mut written = Vec::new();
    for (name, bytes) in files {
        // A single file goes exactly where the user chose (extension included).
        let p = if opts.split {
            dir.join(name)
        } else {
            path.clone()
        };
        std::fs::write(&p, bytes).map_err(|e| e.to_string())?;
        written.push(p.display().to_string());
    }
    Ok(written)
}

/// Readable SVG of the last full result onto the clipboard (text, and `image/svg+xml` on
/// Windows).
#[tauri::command]
fn copy_svg(app: AppHandle, engine: State<'_, Engine>) -> Result<(), String> {
    clipboard::copy_svg(&app, &engine.svg_text()?)
}

/// Whether this copy can update itself: installed by the Windows installers, a macOS app or
/// an AppImage. The portable executable and the Linux packages are updated by hand (or by
/// the package manager).
#[tauri::command]
fn can_update() -> bool {
    use tauri::utils::config::BundleType;
    matches!(
        tauri::utils::platform::bundle_type(),
        Some(BundleType::Nsis | BundleType::Msi | BundleType::App | BundleType::AppImage)
    ) && !cfg!(debug_assertions)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .manage(Engine::default())
        .invoke_handler(tauri::generate_handler![
            open_path,
            recent_files,
            open_bytes,
            source_png,
            vectorize,
            cancel,
            save,
            copy_svg,
            can_update
        ])
        .run(tauri::generate_context!())
        .expect("error while running Vectorr");
}
