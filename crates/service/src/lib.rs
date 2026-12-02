//! What the desktop app and the web server do around `vectorr-core`: one image being worked on,
//! vectorised on a background thread, results and progress sent as [`Event`]s, exports made in
//! memory. Both front ends only add their own transport (Tauri commands, HTTP routes).
//!
//! Every new request cancels the previous one, so moving a slider never queues work. Large
//! images first get a quick result on a reduced copy (`preview: true`), then the full one.

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
pub use vectorr_core::Limits;
use vectorr_core::{
    Background, Colors, Control, Mode, Raster, Refine, Session, Settings, Stacking, Stage,
    VectorDoc, decode_with,
    export::{ExportOptions, Format, GcodeOptions, export, export_split, svg},
    fidelity,
};

/// Images above this many pixels get a reduced preview first.
const PREVIEW_PIXELS: u64 = 1_500_000;
const PREVIEW_SIDE: u32 = 1200;

struct Loaded {
    /// The source as PNG, for display (browsers cannot show every input format).
    png: Arc<Vec<u8>>,
    full: Arc<Mutex<Session>>,
    preview: Option<Arc<Mutex<Session>>>,
}

/// One image and its latest result.
/// Heavy jobs (decoding, vectorising, exporting) running at once across every engine:
/// `(running, limit)`, limit 0 = no limit. A server bounds its memory with [`set_max_jobs`].
static JOBS: (Mutex<(usize, usize)>, Condvar) = (Mutex::new((0, 0)), Condvar::new());

/// At most `n` heavy jobs at once in this process (0 = no limit); the others wait their turn.
pub fn set_max_jobs(n: usize) {
    lock(&JOBS.0).1 = n;
    JOBS.1.notify_all();
}

/// Locks, also after a panic in another holder: the engine's state stays usable (a session's
/// caches are only replaced once a stage is complete).
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Runs the engine, turning a panic (a bug) into an error the interface reports.
fn run(sess: &Mutex<Session>, s: &Settings, c: &Control) -> Result<VectorDoc, vectorr_core::Error> {
    let mut g = lock(sess);
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| g.run(s, c))).unwrap_or_else(|p| {
        let msg = p
            .downcast_ref::<&str>()
            .map(|m| m.to_string())
            .or_else(|| p.downcast_ref::<String>().cloned())
            .unwrap_or_default();
        Err(vectorr_core::Error::Internal(msg))
    })
}

/// A running heavy job; its place is freed when dropped.
struct Slot;

fn slot() -> Slot {
    let mut g = lock(&JOBS.0);
    while g.1 > 0 && g.0 >= g.1 {
        g = JOBS.1.wait(g).expect("jobs");
    }
    g.0 += 1;
    Slot
}

impl Drop for Slot {
    fn drop(&mut self) {
        lock(&JOBS.0).0 -= 1;
        JOBS.1.notify_one();
    }
}

#[derive(Default)]
pub struct Engine {
    img: Mutex<Option<Loaded>>,
    job: AtomicU64,
    cancel: Mutex<Option<Arc<AtomicBool>>>,
    last: Arc<Mutex<Option<VectorDoc>>>,
    /// What the decoder accepts (largest image, PDF or not).
    limits: Limits,
}

#[derive(Deserialize, Debug)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ColorsDto {
    Auto,
    Max { n: u16 },
    Fixed { list: Vec<String> },
}

/// Settings as the interface sends them.
#[derive(Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SettingsDto {
    pub mode: String,
    pub detail: f32,
    pub colors: ColorsDto,
    pub smoothness: f32,
    pub corners: f32,
    pub geometric: bool,
    #[serde(default)]
    pub sharp_pixels: bool,
    pub gradients: bool,
    pub refine: String,
    pub remove_background: bool,
    pub stacked: bool,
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
    pub fn to_core(&self) -> Settings {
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
                    // Bounded like the automatic palette: segmentation is linear in its size.
                    Colors::Fixed(list.iter().filter_map(|h| parse_hex(h)).take(256).collect())
                }
            },
            smoothness: self.smoothness.clamp(0.0, 1.0),
            corners: self.corners.clamp(0.0, 1.0),
            geometric: self.geometric,
            sharp_pixels: self.sharp_pixels,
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

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ImageInfo {
    pub name: String,
    pub w: u32,
    pub h: u32,
    pub has_alpha: bool,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ResultEvt {
    pub job: u64,
    pub preview: bool,
    pub svg: String,
    pub shapes: usize,
    pub nodes: usize,
    pub colors: usize,
    pub millis: u64,
    pub bytes: usize,
    pub palette: Vec<String>,
    pub layers: Vec<LayerDto>,
}

#[derive(Serialize, Clone, Debug)]
pub struct LayerDto {
    pub color: String,
    pub shapes: usize,
    pub coverage: f64,
    pub background: bool,
}

#[derive(Serialize, Clone, Debug)]
pub struct ProgressEvt {
    pub job: u64,
    pub stage: &'static str,
    pub preview: bool,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct FidelityEvt {
    pub job: u64,
    pub ssim: f64,
    pub delta_e: f64,
}

#[derive(Serialize, Clone, Debug)]
pub struct ErrorEvt {
    pub job: u64,
    pub message: String,
}

/// What a running job reports, in order: progress, results (preview, then full), fidelity of
/// the full result; or a failure.
#[derive(Clone, Debug)]
pub enum Event {
    Progress(ProgressEvt),
    Result(ResultEvt),
    Fidelity(FidelityEvt),
    Failed(ErrorEvt),
}

impl Event {
    /// Event name the interface listens to.
    pub fn name(&self) -> &'static str {
        match self {
            Event::Progress(_) => "progress",
            Event::Result(_) => "result",
            Event::Fidelity(_) => "fidelity",
            Event::Failed(_) => "failed",
        }
    }

    /// Payload as JSON.
    pub fn json(&self) -> String {
        match self {
            Event::Progress(e) => serde_json::to_string(e),
            Event::Result(e) => serde_json::to_string(e),
            Event::Fidelity(e) => serde_json::to_string(e),
            Event::Failed(e) => serde_json::to_string(e),
        }
        .expect("serialisable")
    }
}

/// Export options as the interface sends them.
#[derive(Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ExportDto {
    pub format: String,
    pub scale: f64,
    /// `#rrggbb`, or none for a transparent background.
    pub background: Option<String>,
    pub jpeg_quality: u8,
    /// One file per colour, named `<stem>-<colour name>.<ext>`.
    pub split: bool,
    pub gcode_feed: f64,
    pub gcode_power: u32,
    pub mm_per_px: f64,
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
    ResultEvt {
        job,
        preview,
        bytes: svg::write(doc, true).len(),
        svg: svg::write_keyed(doc),
        shapes: doc.stats.shapes,
        nodes: doc.stats.nodes,
        colors: doc.stats.colors,
        millis: doc.stats.millis,
        palette: doc.palette.iter().map(|&c| hex(c)).collect(),
        layers: doc
            .layers()
            .into_iter()
            .map(|l| LayerDto {
                color: hex(l.color),
                shapes: l.shapes,
                coverage: l.coverage,
                background: l.background,
            })
            .collect(),
    }
}

/// Stem and lower-case extension of a file name.
fn split_name(name: &str) -> (String, Option<String>) {
    let p = std::path::Path::new(name);
    let ext = p
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_lowercase);
    let stem = p
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("image");
    (stem.to_string(), ext)
}

impl Engine {
    /// An engine that decodes within `limits`, checked from the file header.
    pub fn with_limits(limits: Limits) -> Self {
        Self {
            limits,
            ..Self::default()
        }
    }

    fn load(&self, name: String, src: Raster) -> ImageInfo {
        let info = ImageInfo {
            name,
            w: src.w,
            h: src.h,
            has_alpha: src.has_alpha(),
        };
        let preview = ((src.w as u64 * src.h as u64) > PREVIEW_PIXELS)
            .then(|| Arc::new(Mutex::new(Session::new(src.fit_within(PREVIEW_SIDE)))));
        let png = Arc::new(encode_png(&src));
        self.cancel();
        *lock(&self.img) = Some(Loaded {
            png,
            full: Arc::new(Mutex::new(Session::new(src))),
            preview,
        });
        *lock(&self.last) = None;
        info
    }

    /// Opens an encoded image; `name` is its file name (the extension helps the decoder).
    pub fn open(&self, name: &str, bytes: &[u8]) -> Result<ImageInfo, String> {
        let (stem, ext) = split_name(name);
        let _slot = slot();
        let src = decode_with(bytes, ext.as_deref(), self.limits).map_err(|e| e.to_string())?;
        self.check_size(src.w, src.h)?;
        Ok(self.load(stem, src))
    }

    /// Opens raw RGBA pixels (clipboard).
    pub fn open_rgba(&self, w: u32, h: u32, bytes: &[u8]) -> Result<ImageInfo, String> {
        if w == 0 || h == 0 || bytes.len() as u64 != w as u64 * h as u64 * 4 {
            return Err("invalid image data".into());
        }
        self.check_size(w, h)?;
        Ok(self.load("collage".into(), Raster::from_rgba8(w, h, bytes)))
    }

    fn check_size(&self, w: u32, h: u32) -> Result<(), String> {
        let n = w as u64 * h as u64;
        let max = self.limits.max_pixels;
        if max > 0 && n > max {
            return Err(format!(
                "image too large: {:.1} Mpx (limit {:.1} Mpx)",
                n as f64 / 1e6,
                max as f64 / 1e6
            ));
        }
        Ok(())
    }

    /// The loaded image as PNG.
    pub fn source_png(&self) -> Result<Arc<Vec<u8>>, String> {
        Ok(self
            .img
            .lock()
            .expect("engine")
            .as_ref()
            .ok_or("no image")?
            .png
            .clone())
    }

    /// Starts vectorising on a new thread and returns the job number; `emit` receives the
    /// job's events (from that thread).
    pub fn vectorize(
        &self,
        settings: &SettingsDto,
        emit: impl Fn(Event) + Send + Sync + 'static,
    ) -> Result<u64, String> {
        let (full, preview) = {
            let guard = lock(&self.img);
            let img = guard.as_ref().ok_or("no image")?;
            (img.full.clone(), img.preview.clone())
        };
        let job = self.job.fetch_add(1, Ordering::SeqCst) + 1;
        let cancel = Arc::new(AtomicBool::new(false));
        if let Some(prev) = lock(&self.cancel).replace(cancel.clone()) {
            prev.store(true, Ordering::Relaxed);
        }
        let last = self.last.clone();
        let s = settings.to_core();
        let emit = Arc::new(emit);
        std::thread::spawn(move || {
            let _slot = slot();
            if cancel.load(Ordering::Relaxed) {
                return; // replaced while waiting for its turn
            }
            let ctl = |preview: bool| {
                let emit = emit.clone();
                Control {
                    cancel: cancel.clone(),
                    progress: Box::new(move |st| {
                        emit(Event::Progress(ProgressEvt {
                            job,
                            stage: stage_name(st),
                            preview,
                        }))
                    }),
                }
            };
            let fail = |e: vectorr_core::Error| {
                emit(Event::Failed(ErrorEvt {
                    job,
                    message: e.to_string(),
                }))
            };
            if let Some(p) = preview {
                let r = run(&p, &s, &ctl(true));
                match r {
                    Ok(doc) => emit(Event::Result(result_evt(job, true, &doc))),
                    Err(vectorr_core::Error::Cancelled) => return,
                    Err(e) => return fail(e),
                }
            }
            match run(&full, &s, &ctl(false)) {
                Ok(doc) => {
                    emit(Event::Result(result_evt(job, false, &doc)));
                    if !cancel.load(Ordering::Relaxed) {
                        let f = fidelity(lock(&full).source(), &doc);
                        emit(Event::Fidelity(FidelityEvt {
                            job,
                            ssim: f.ssim,
                            delta_e: f.delta_e,
                        }));
                    }
                    *lock(&last) = Some(doc);
                }
                Err(vectorr_core::Error::Cancelled) => {}
                Err(e) => fail(e),
            }
        });
        Ok(job)
    }

    pub fn cancel(&self) {
        if let Some(c) = lock(&self.cancel).as_ref() {
            c.store(true, Ordering::Relaxed);
        }
    }

    /// The last full result exported: `(file name, bytes)` for each file, named after `stem`
    /// (`<stem>.<ext>`, or `<stem>-<colour>.<ext>` per colour when splitting).
    pub fn export(&self, opts: &ExportDto, stem: &str) -> Result<Vec<(String, Vec<u8>)>, String> {
        let _slot = slot();
        let guard = lock(&self.last);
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
        let ext = f.extension();
        if !opts.split {
            let bytes = export(doc, f, &o).map_err(|e| e.to_string())?;
            return Ok(vec![(format!("{stem}.{ext}"), bytes)]);
        }
        Ok(export_split(doc, f, &o)
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|(name, bytes)| (format!("{stem}-{name}.{ext}"), bytes))
            .collect())
    }

    /// Readable SVG of the last full result, for the clipboard.
    pub fn svg_text(&self) -> Result<String, String> {
        let guard = lock(&self.last);
        Ok(svg::write(
            guard.as_ref().ok_or("nothing to copy yet")?,
            false,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn settings() -> SettingsDto {
        serde_json::from_str(
            r#"{"mode":"auto","detail":0.5,"colors":{"kind":"auto"},"smoothness":0.5,
            "corners":0.5,"geometric":false,"gradients":true,"refine":"fast",
            "removeBackground":false,"stacked":true}"#,
        )
        .expect("settings")
    }

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut r = Raster::filled(w, h, [255, 255, 255, 255]);
        for y in h / 4..h * 3 / 4 {
            for x in w / 4..w * 3 / 4 {
                r.px[(y * w + x) as usize] = [0.8, 0.1, 0.1, 1.0];
            }
        }
        encode_png(&r)
    }

    #[test]
    fn open_vectorize_export() {
        let e = Engine::default();
        let info = e.open("carré.png", &png(64, 48)).expect("open");
        assert_eq!((info.name.as_str(), info.w, info.h), ("carré", 64, 48));
        assert!(e.source_png().expect("png").starts_with(b"\x89PNG"));
        let (tx, rx) = mpsc::channel();
        let job = e
            .vectorize(&settings(), move |ev| tx.send(ev).expect("send"))
            .expect("job");
        let mut got = Vec::new();
        while let Ok(ev) = rx.recv_timeout(std::time::Duration::from_secs(30)) {
            let done = matches!(ev, Event::Fidelity(_) | Event::Failed(_));
            got.push(ev);
            if done {
                break;
            }
        }
        let names: Vec<&str> = got.iter().map(Event::name).collect();
        assert!(names.contains(&"progress") && names.ends_with(&["result", "fidelity"]));
        let Some(Event::Result(r)) = got.iter().find(|e| e.name() == "result") else {
            panic!("no result");
        };
        assert_eq!(r.job, job);
        assert!(r.svg.contains("<svg") && r.layers.len() >= 2);
        let opts: ExportDto = serde_json::from_str(
            r#"{"format":"svg","scale":1,"background":null,"jpegQuality":90,"split":true,
            "gcodeFeed":1000,"gcodePower":1000,"mmPerPx":0.1}"#,
        )
        .expect("opts");
        let files = e.export(&opts, "carré").expect("export");
        assert!(files.len() >= 2 && files.iter().all(|(n, _)| n.starts_with("carré-")));
        assert!(e.svg_text().expect("svg").contains("<svg"));
    }

    #[test]
    fn errors_are_messages() {
        let e = Engine::default();
        assert!(e.vectorize(&settings(), |_| {}).is_err());
        assert!(e.open("x.png", b"not an image").is_err());
        assert!(e.open_rgba(2, 2, &[0; 3]).is_err());
        let small = Engine::with_limits(vectorr_core::Limits {
            max_pixels: 100,
            pdf: true,
        });
        assert!(small.open("big.png", &png(20, 10)).is_err());
        assert!(small.open("ok.png", &png(10, 10)).is_ok());
    }
}
