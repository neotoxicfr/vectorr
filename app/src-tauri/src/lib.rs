//! Vectorr desktop app: Tauri commands around `vectorr-core`.
//!
//! Vectorising runs on a background thread. Every new request cancels the previous one, so
//! moving a slider never queues work. Large images first get a quick result on a reduced copy
//! (`preview: true`), then the full-resolution one.

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tauri::ipc::{InvokeBody, Request, Response};
use tauri::{AppHandle, Emitter, State};
use vectorr_core::{
    Background, Colors, Control, Mode, Raster, Refine, Session, Settings, Stacking, Stage,
    VectorDoc, decode,
    export::{ExportOptions, Format, GcodeOptions, export, export_split, svg},
    fidelity,
};

/// Images above this many pixels get a reduced preview first.
const PREVIEW_PIXELS: u64 = 1_500_000;
const PREVIEW_SIDE: u32 = 1200;

struct Loaded {
    name: String,
    /// The source as PNG, for display (the webview cannot show every input format).
    png: Arc<Vec<u8>>,
    full: Arc<Mutex<Session>>,
    preview: Option<Arc<Mutex<Session>>>,
}

#[derive(Default)]
struct AppState {
    img: Mutex<Option<Loaded>>,
    job: AtomicU64,
    cancel: Mutex<Option<Arc<AtomicBool>>>,
    last: Arc<Mutex<Option<VectorDoc>>>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum ColorsDto {
    Auto,
    Max { n: u16 },
    Fixed { list: Vec<String> },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SettingsDto {
    mode: String,
    detail: f32,
    colors: ColorsDto,
    smoothness: f32,
    corners: f32,
    gradients: bool,
    refine: String,
    remove_background: bool,
    stacked: bool,
}

fn parse_hex(s: &str) -> Option<[u8; 3]> {
    let s = s.trim_start_matches('#');
    if s.len() != 6 {
        return None;
    }
    let v = u32::from_str_radix(s, 16).ok()?;
    Some([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

fn hex(c: [u8; 4]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

impl SettingsDto {
    fn to_core(&self) -> Settings {
        Settings {
            mode: match self.mode.as_str() {
                "illustration" => Mode::Illustration,
                "photo" => Mode::Photo,
                "pixelart" => Mode::PixelArt,
                "lineart" => Mode::LineArt,
                _ => Mode::Auto,
            },
            detail: self.detail.clamp(0.0, 1.0),
            colors: match &self.colors {
                ColorsDto::Auto => Colors::Auto,
                ColorsDto::Max { n } => Colors::Max((*n).clamp(1, 256)),
                ColorsDto::Fixed { list } => {
                    Colors::Fixed(list.iter().filter_map(|h| parse_hex(h)).collect())
                }
            },
            smoothness: self.smoothness.clamp(0.0, 1.0),
            corners: self.corners.clamp(0.0, 1.0),
            gradients: self.gradients,
            refine: match self.refine.as_str() {
                "off" => Refine::Off,
                "best" => Refine::Best,
                _ => Refine::Fast,
            },
            background: if self.remove_background {
                Background::Remove
            } else {
                Background::Keep
            },
            stacking: if self.stacked {
                Stacking::Stacked
            } else {
                Stacking::Cutouts
            },
            max_side: None,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ImageInfo {
    name: String,
    w: u32,
    h: u32,
    has_alpha: bool,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct ResultEvt {
    job: u64,
    preview: bool,
    svg: String,
    shapes: usize,
    nodes: usize,
    colors: usize,
    millis: u64,
    bytes: usize,
    palette: Vec<String>,
    layers: Vec<LayerDto>,
}

#[derive(Serialize, Clone)]
struct LayerDto {
    color: String,
    shapes: usize,
}

#[derive(Serialize, Clone)]
struct ProgressEvt {
    job: u64,
    stage: &'static str,
    preview: bool,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct FidelityEvt {
    job: u64,
    ssim: f64,
    delta_e: f64,
}

#[derive(Serialize, Clone)]
struct ErrorEvt {
    job: u64,
    message: String,
}

fn load(state: &AppState, name: String, src: Raster) -> ImageInfo {
    let info = ImageInfo {
        name: name.clone(),
        w: src.w,
        h: src.h,
        has_alpha: src.has_alpha(),
    };
    let preview = ((src.w as u64 * src.h as u64) > PREVIEW_PIXELS)
        .then(|| Arc::new(Mutex::new(Session::new(src.fit_within(PREVIEW_SIDE)))));
    let png = Arc::new(encode_png(&src));
    *state.img.lock().expect("state") = Some(Loaded {
        name,
        png,
        full: Arc::new(Mutex::new(Session::new(src))),
        preview,
    });
    *state.last.lock().expect("state") = None;
    info
}

#[tauri::command]
async fn open_path(state: State<'_, AppState>, path: String) -> Result<ImageInfo, String> {
    let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
    let p = std::path::Path::new(&path);
    let ext = p
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_lowercase);
    let src = decode(&bytes, ext.as_deref()).map_err(|e| e.to_string())?;
    let name = p
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("image")
        .to_string();
    Ok(load(&state, name, src))
}

/// Image sent as a raw body: RGBA pixels when the `x-width` / `x-height` headers are set
/// (clipboard paste), otherwise an encoded file whose name is in `x-name`.
#[tauri::command]
async fn open_bytes(state: State<'_, AppState>, request: Request<'_>) -> Result<ImageInfo, String> {
    let InvokeBody::Raw(bytes) = request.body() else {
        return Err("expected raw bytes".into());
    };
    let header = |k: &str| request.headers().get(k).and_then(|v| v.to_str().ok());
    let dim = |k: &str| header(k).and_then(|v| v.parse::<u32>().ok());
    if let (Some(w), Some(h)) = (dim("x-width"), dim("x-height")) {
        if w == 0 || h == 0 || bytes.len() as u64 != w as u64 * h as u64 * 4 {
            return Err("invalid image data".into());
        }
        return Ok(load(
            &state,
            "collage".into(),
            Raster::from_rgba8(w, h, bytes),
        ));
    }
    let name = header("x-name").unwrap_or("image");
    let p = std::path::Path::new(name);
    let ext = p
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_lowercase);
    let src = decode(bytes, ext.as_deref()).map_err(|e| e.to_string())?;
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("image");
    Ok(load(&state, stem.to_string(), src))
}

/// The loaded image as PNG (for display: the webview cannot show every input format).
#[tauri::command]
async fn source_png(state: State<'_, AppState>) -> Result<Response, String> {
    let png = state
        .img
        .lock()
        .expect("state")
        .as_ref()
        .ok_or("no image")?
        .png
        .clone();
    Ok(Response::new(png.as_ref().clone()))
}

fn encode_png(src: &Raster) -> Vec<u8> {
    let mut out = Vec::new();
    let enc = image::codecs::png::PngEncoder::new_with_quality(
        &mut out,
        image::codecs::png::CompressionType::Fast,
        image::codecs::png::FilterType::Sub,
    );
    // Writing to memory only fails on absurd sizes, which decode already refuses.
    let _ = image::ImageEncoder::write_image(
        enc,
        &src.to_rgba8(),
        src.w,
        src.h,
        image::ExtendedColorType::Rgba8,
    );
    out
}

/// Colours of the result with their shape count, in palette order (fills, or strokes for line art).
fn layers(doc: &VectorDoc) -> Vec<LayerDto> {
    let mut out: Vec<([u8; 4], usize)> = Vec::new();
    for s in &doc.shapes {
        let c = match (&s.fill, &s.stroke) {
            (Some(p), _) => p.average(),
            (None, Some(st)) => st.color,
            (None, None) => continue,
        };
        match out.iter_mut().find(|(k, _)| k[..3] == c[..3]) {
            Some((_, n)) => *n += 1,
            None => out.push((c, 1)),
        }
    }
    out.into_iter()
        .map(|(c, shapes)| LayerDto {
            color: hex(c),
            shapes,
        })
        .collect()
}

fn stage_name(s: Stage) -> &'static str {
    match s {
        Stage::Prepare => "prepare",
        Stage::Palette => "palette",
        Stage::Segment => "segment",
        Stage::Trace => "trace",
        Stage::Fit => "fit",
        Stage::Done => "done",
    }
}

fn result_evt(job: u64, preview: bool, doc: &VectorDoc) -> ResultEvt {
    let text = svg::write(doc, true);
    ResultEvt {
        job,
        preview,
        bytes: text.len(),
        svg: text,
        shapes: doc.stats.shapes,
        nodes: doc.stats.nodes,
        colors: doc.stats.colors,
        millis: doc.stats.millis,
        palette: doc.palette.iter().map(|&c| hex(c)).collect(),
        layers: layers(doc),
    }
}

/// Starts vectorising with `settings`; returns the job number. Results arrive as events.
#[tauri::command]
fn vectorize(
    app: AppHandle,
    state: State<'_, AppState>,
    settings: SettingsDto,
) -> Result<u64, String> {
    let (full, preview) = {
        let guard = state.img.lock().expect("state");
        let img = guard.as_ref().ok_or("no image")?;
        (img.full.clone(), img.preview.clone())
    };
    let job = state.job.fetch_add(1, Ordering::SeqCst) + 1;
    let cancel = Arc::new(AtomicBool::new(false));
    if let Some(prev) = state.cancel.lock().expect("state").replace(cancel.clone()) {
        prev.store(true, Ordering::Relaxed);
    }
    let last = state.last.clone();
    let s = settings.to_core();
    std::thread::spawn(move || {
        let ctl = |preview: bool| {
            let app = app.clone();
            Control {
                cancel: cancel.clone(),
                progress: Box::new(move |st| {
                    let _ = app.emit(
                        "progress",
                        ProgressEvt {
                            job,
                            stage: stage_name(st),
                            preview,
                        },
                    );
                }),
            }
        };
        if let Some(p) = preview {
            let r = p.lock().expect("session").run(&s, &ctl(true));
            match r {
                Ok(doc) => {
                    let _ = app.emit("result", result_evt(job, true, &doc));
                }
                Err(vectorr_core::Error::Cancelled) => return,
                Err(e) => {
                    let _ = app.emit(
                        "failed",
                        ErrorEvt {
                            job,
                            message: e.to_string(),
                        },
                    );
                    return;
                }
            }
        }
        let mut session = full.lock().expect("session");
        match session.run(&s, &ctl(false)) {
            Ok(doc) => {
                let _ = app.emit("result", result_evt(job, false, &doc));
                if !cancel.load(Ordering::Relaxed) {
                    let f = fidelity(session.source(), &doc);
                    let _ = app.emit(
                        "fidelity",
                        FidelityEvt {
                            job,
                            ssim: f.ssim,
                            delta_e: f.delta_e,
                        },
                    );
                }
                *last.lock().expect("state") = Some(doc);
            }
            Err(vectorr_core::Error::Cancelled) => {}
            Err(e) => {
                let _ = app.emit(
                    "failed",
                    ErrorEvt {
                        job,
                        message: e.to_string(),
                    },
                );
            }
        }
    });
    Ok(job)
}

#[tauri::command]
fn cancel(state: State<'_, AppState>) {
    if let Some(c) = state.cancel.lock().expect("state").as_ref() {
        c.store(true, Ordering::Relaxed);
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExportDto {
    format: String,
    scale: f64,
    /// `#rrggbb`, or none for a transparent background.
    background: Option<String>,
    jpeg_quality: u8,
    /// One file per colour, named `<stem>-couleur-rrggbb.<ext>` next to `path`.
    split: bool,
    gcode_feed: f64,
    gcode_power: u32,
    mm_per_px: f64,
}

fn format_of(s: &str) -> Option<Format> {
    Some(match s {
        "svg" => Format::Svg,
        "svg-compact" => Format::SvgCompact,
        "pdf" => Format::Pdf,
        "ai" => Format::Ai,
        "eps" => Format::Eps,
        "dxf" => Format::Dxf,
        "dxf-lines" => Format::DxfLines,
        "emf" => Format::Emf,
        "hpgl" => Format::Hpgl,
        "gcode" => Format::Gcode,
        "png" => Format::Png,
        "jpg" => Format::Jpg,
        "webp" => Format::Webp,
        "tiff" => Format::Tiff,
        "bmp" => Format::Bmp,
        _ => return None,
    })
}

/// Saves the last full result; returns the paths written.
#[tauri::command]
async fn save(
    state: State<'_, AppState>,
    path: String,
    opts: ExportDto,
) -> Result<Vec<String>, String> {
    let guard = state.last.lock().expect("state");
    let doc = guard.as_ref().ok_or("nothing to save yet")?;
    let f = format_of(&opts.format).ok_or("unknown format")?;
    let o = ExportOptions {
        scale: opts.scale,
        background: opts
            .background
            .as_deref()
            .and_then(parse_hex)
            .map(|[r, g, b]| [r, g, b, 255]),
        jpeg_quality: opts.jpeg_quality.clamp(1, 100),
        gcode: GcodeOptions {
            feed: opts.gcode_feed,
            power: opts.gcode_power,
            mm_per_px: opts.mm_per_px,
            ..GcodeOptions::default()
        },
        hpgl_mm_per_px: opts.mm_per_px,
    };
    let path = std::path::PathBuf::from(path);
    if !opts.split {
        let bytes = export(doc, f, &o).map_err(|e| e.to_string())?;
        std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
        return Ok(vec![path.display().to_string()]);
    }
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("vectorr");
    let dir = path.parent().unwrap_or(std::path::Path::new("."));
    let mut written = Vec::new();
    for (name, bytes) in export_split(doc, f, &o).map_err(|e| e.to_string())? {
        let p = dir.join(format!("{stem}-{name}.{}", f.extension()));
        std::fs::write(&p, bytes).map_err(|e| e.to_string())?;
        written.push(p.display().to_string());
    }
    Ok(written)
}

/// Readable SVG of the last full result, for the clipboard.
#[tauri::command]
fn svg_text(state: State<'_, AppState>) -> Result<String, String> {
    let guard = state.last.lock().expect("state");
    Ok(svg::write(
        guard.as_ref().ok_or("nothing to copy yet")?,
        false,
    ))
}

/// Name of the loaded image (for the default file name when saving).
#[tauri::command]
fn image_name(state: State<'_, AppState>) -> Option<String> {
    state
        .img
        .lock()
        .expect("state")
        .as_ref()
        .map(|i| i.name.clone())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .manage(AppState::default())
        .invoke_handler(tauri::generate_handler![
            open_path, open_bytes, source_png, vectorize, cancel, save, svg_text, image_name
        ])
        .run(tauri::generate_context!())
        .expect("error while running Vectorr");
}
