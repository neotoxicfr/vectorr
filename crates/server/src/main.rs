//! Vectorr web server: the desktop app's interface in a browser, the engine behind HTTP.
//!
//! Each browser tab is a session, named by a random id it sends as `?s=` on every call (no
//! cookie, works without HTTPS). A session holds one image and its latest result; results
//! and progress go out as server-sent events. Sessions idle for 30 minutes are dropped, and
//! the oldest idle one makes room when the limit is reached. There is no login: put it behind
//! a reverse proxy with authentication if it is reachable from outside. Browsers' requests
//! to the API from other sites are refused, so a web page cannot use a visitor's browser to
//! reach a server on their network.
//!
//! Environment: `VECTORR_ADDR` (default `0.0.0.0:8080`), `VECTORR_WEB` (the built interface,
//! default `./web`), `VECTORR_MAX_SESSIONS` (16), `VECTORR_MAX_UPLOAD_MB` (64),
//! `VECTORR_MAX_MPIX` (largest image in megapixels, 50), `VECTORR_MAX_JOBS` (heavy jobs at
//! once across sessions, 2), `VECTORR_PDF` (`1` accepts PDF input: its decoder has no cap on
//! decompressed data, so only where every user is trusted).

use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Query, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{
        IntoResponse, Response,
        sse::{Event as SseEvent, KeepAlive, Sse},
    },
    routing::{get, post},
};
use serde::Deserialize;
use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;
use tokio_stream::{Stream, StreamExt, wrappers::BroadcastStream};
use tower_http::services::{ServeDir, ServeFile};

use vectorr_service::{Engine, Event, ExportDto, ImageInfo, Limits, SettingsDto};

const IDLE: Duration = Duration::from_secs(30 * 60);

struct Session {
    engine: Engine,
    events: broadcast::Sender<Event>,
    seen: Mutex<Instant>,
}

struct Config {
    max_sessions: usize,
    limits: Limits,
}

struct AppState {
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    cfg: Config,
}

type Shared = Arc<AppState>;

#[derive(Deserialize)]
struct Sid {
    s: String,
}

type ApiError = (StatusCode, String);

fn bad(msg: impl Into<String>) -> ApiError {
    (StatusCode::BAD_REQUEST, msg.into())
}

impl AppState {
    /// The session named `id`, created when new; refuses malformed ids.
    fn session(&self, id: &str) -> Result<Arc<Session>, ApiError> {
        let ok = (16..=64).contains(&id.len())
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if !ok {
            return Err(bad("invalid session id"));
        }
        let mut map = self.sessions.lock().expect("sessions");
        if let Some(s) = map.get(id) {
            *s.seen.lock().expect("session") = Instant::now();
            return Ok(s.clone());
        }
        if map.len() >= self.cfg.max_sessions {
            // Room for the newcomer: the session idle for the longest time goes.
            let oldest = map
                .iter()
                .min_by_key(|(_, s)| *s.seen.lock().expect("session"))
                .map(|(k, _)| k.clone());
            if let Some(s) = oldest.and_then(|k| map.remove(&k)) {
                s.engine.cancel();
            }
        }
        let s = Arc::new(Session {
            engine: Engine::with_limits(self.cfg.limits),
            // A few jobs' worth: a listener that stops reading must not hold many results.
            events: broadcast::channel(64).0,
            seen: Mutex::new(Instant::now()),
        });
        map.insert(id.to_string(), s.clone());
        Ok(s)
    }

    fn sweep(&self) {
        self.sessions.lock().expect("sessions").retain(|_, s| {
            let keep = s.seen.lock().expect("session").elapsed() < IDLE;
            if !keep {
                s.engine.cancel();
            }
            keep
        });
    }
}

/// Runs blocking engine work off the async threads.
async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(bad)
}

async fn open(
    State(app): State<Shared>,
    Query(q): Query<Sid>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<ImageInfo>, ApiError> {
    let s = app.session(&q.s)?;
    let name = headers
        .get("x-name")
        .and_then(|v| v.to_str().ok())
        .map(percent_decode)
        .unwrap_or_else(|| "image".into());
    Ok(Json(blocking(move || s.engine.open(&name, &body)).await?))
}

/// Decodes `%XX` escapes (file names are sent URI-encoded, headers being ASCII).
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        if b[i] == b'%'
            && i + 2 < b.len()
            && let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2]))
        {
            out.push((h * 16 + l) as u8);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The cached PNG, sent without a copy.
struct Png(Arc<Vec<u8>>);

impl AsRef<[u8]> for Png {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

async fn source(State(app): State<Shared>, Query(q): Query<Sid>) -> Result<Response, ApiError> {
    let png = app.session(&q.s)?.engine.source_png().map_err(bad)?;
    Ok((
        [
            (header::CONTENT_TYPE, "image/png"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        Bytes::from_owner(Png(png)),
    )
        .into_response())
}

async fn vectorize(
    State(app): State<Shared>,
    Query(q): Query<Sid>,
    Json(settings): Json<SettingsDto>,
) -> Result<Json<u64>, ApiError> {
    let s = app.session(&q.s)?;
    let tx = s.events.clone();
    let job = s
        .engine
        .vectorize(&settings, move |ev| {
            // No listener yet is not an error: the interface opens its stream first anyway.
            let _ = tx.send(ev);
        })
        .map_err(bad)?;
    Ok(Json(job))
}

async fn cancel(State(app): State<Shared>, Query(q): Query<Sid>) -> Result<(), ApiError> {
    app.session(&q.s)?.engine.cancel();
    Ok(())
}

#[derive(Deserialize)]
struct ExportReq {
    opts: ExportDto,
    /// Base name of the file(s), without extension.
    name: String,
}

/// Content type for a file name's extension.
fn mime(name: &str) -> &'static str {
    match name.rsplit('.').next().unwrap_or("") {
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "eps" | "ai" => "application/postscript",
        "png" => "image/png",
        "jpg" => "image/jpeg",
        "webp" => "image/webp",
        "tif" | "tiff" => "image/tiff",
        "bmp" => "image/bmp",
        "zip" => "application/zip",
        "dxf" => "image/vnd.dxf",
        "emf" => "image/emf",
        _ => "application/octet-stream",
    }
}

/// `attachment` with the name in both forms (ASCII fallback and RFC 5987 UTF-8).
fn disposition(name: &str) -> HeaderValue {
    let ascii: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() && c != '"' && c != '\\' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let enc: String = name
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect();
    HeaderValue::from_str(&format!(
        "attachment; filename=\"{ascii}\"; filename*=UTF-8''{enc}"
    ))
    .unwrap_or(HeaderValue::from_static("attachment"))
}

/// Stored (uncompressed) zip of the files.
fn zip(files: Vec<(String, Vec<u8>)>) -> Result<Vec<u8>, String> {
    use std::io::Write;
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let o =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, bytes) in files {
        w.start_file(name, o).map_err(|e| e.to_string())?;
        w.write_all(&bytes).map_err(|e| e.to_string())?;
    }
    Ok(w.finish().map_err(|e| e.to_string())?.into_inner())
}

/// The last full result as a download: the file itself, or a zip of one file per colour.
async fn export(
    State(app): State<Shared>,
    Query(q): Query<Sid>,
    Json(req): Json<ExportReq>,
) -> Result<Response, ApiError> {
    let s = app.session(&q.s)?;
    let stem: String = req
        .name
        .chars()
        .filter(|c| !c.is_control() && !"/\\:*?\"<>|".contains(*c))
        .take(100)
        .collect();
    let stem = if stem.trim().is_empty() {
        "vectorr".into()
    } else {
        stem
    };
    let (name, bytes) = blocking(move || {
        let split = req.opts.split;
        let files = s.engine.export(&req.opts, &stem)?;
        if split {
            Ok((format!("{stem}.zip"), zip(files)?))
        } else {
            files
                .into_iter()
                .next()
                .ok_or_else(|| "nothing exported".into())
        }
    })
    .await?;
    Ok((
        [
            (header::CONTENT_TYPE, HeaderValue::from_static(mime(&name))),
            (header::CONTENT_DISPOSITION, disposition(&name)),
        ],
        bytes,
    )
        .into_response())
}

async fn svg(State(app): State<Shared>, Query(q): Query<Sid>) -> Result<Response, ApiError> {
    let text = app.session(&q.s)?.engine.svg_text().map_err(bad)?;
    Ok((
        [(header::CONTENT_TYPE, "image/svg+xml; charset=utf-8")],
        text,
    )
        .into_response())
}

/// Progress, results, fidelity and failures of the session's jobs.
async fn events(
    State(app): State<Shared>,
    Query(q): Query<Sid>,
) -> Result<Sse<impl Stream<Item = Result<SseEvent, Infallible>>>, ApiError> {
    let s = app.session(&q.s)?;
    let rx = BroadcastStream::new(s.events.subscribe());
    // A listener too slow to keep up loses the oldest events (progress, mostly).
    let stream = rx.filter_map(|ev| {
        let ev = ev.ok()?;
        Some(Ok(SseEvent::default().event(ev.name()).data(ev.json())))
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

fn env_num(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(default)
}

/// Refuses API calls a browser makes for another site (forged uploads, sessions created by a
/// foreign page to evict the others), and sets the security headers of every response.
async fn guard(req: Request, next: Next) -> Response {
    let h = req.headers();
    let site = h.get("sec-fetch-site").and_then(|v| v.to_str().ok());
    let host = h.get(header::HOST).and_then(|v| v.to_str().ok());
    let origin = h
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .map(|o| o.split_once("://").map_or(o, |(_, rest)| rest));
    // Sec-Fetch-Site first: a reverse proxy may rewrite Host (nginx does by default), so the
    // Origin/Host comparison is only for browsers too old to send it.
    let foreign = match site {
        Some(s) => s == "cross-site" || s == "same-site",
        None => origin.is_some_and(|o| o != "null" && Some(o) != host),
    };
    if req.uri().path().starts_with("/api/") && foreign {
        return (StatusCode::FORBIDDEN, "cross-site request refused").into_response();
    }
    let mut res = next.run(req).await;
    let h = res.headers_mut();
    for (k, v) in [
        ("x-content-type-options", "nosniff"),
        ("referrer-policy", "no-referrer"),
        (
            "content-security-policy",
            "default-src 'self'; img-src 'self' blob: data:; style-src 'self' 'unsafe-inline';              connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
        ),
    ] {
        h.insert(k, HeaderValue::from_static(v));
    }
    res
}

fn router(state: Shared, web: &str, max_upload: usize) -> Router {
    let index = format!("{web}/index.html");
    let api = Router::new()
        .route("/open", post(open))
        .route("/source", get(source))
        .route("/vectorize", post(vectorize))
        .route("/cancel", post(cancel))
        .route("/export", post(export))
        .route("/svg", get(svg))
        .route("/events", get(events))
        .route("/health", get(|| async { "ok" }))
        .layer(DefaultBodyLimit::max(max_upload));
    Router::new()
        .nest("/api", api)
        .fallback_service(ServeDir::new(web).fallback(ServeFile::new(index)))
        .layer(middleware::from_fn(guard))
        .with_state(state)
}

async fn shutdown() {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("signal handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {},
            _ = term.recv() => {},
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}

/// `vectorr-server health`: asks the running server for `/api/health` (container health check;
/// the image has no shell or HTTP client). Exit code 0 when it answers 200.
fn health(addr: &str) -> std::process::ExitCode {
    use std::io::{Read, Write};
    let port = addr.rsplit(':').next().unwrap_or("8080");
    let ok = (|| -> std::io::Result<bool> {
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port.parse().unwrap_or(8080)))?;
        s.set_read_timeout(Some(Duration::from_secs(3)))?;
        s.write_all(b"GET /api/health HTTP/1.0\r\nHost: localhost\r\n\r\n")?;
        let mut head = [0u8; 12];
        s.read_exact(&mut head)?;
        Ok(head.ends_with(b" 200"))
    })()
    .unwrap_or(false);
    if ok {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::FAILURE
    }
}

fn main() -> std::process::ExitCode {
    let addr = std::env::var("VECTORR_ADDR").unwrap_or_else(|_| "0.0.0.0:8080".into());
    if std::env::args().nth(1).as_deref() == Some("health") {
        return health(&addr);
    }
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("runtime");
    match rt.block_on(serve(addr)) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("vectorr-server: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

async fn serve(addr: String) -> std::io::Result<()> {
    let web = std::env::var("VECTORR_WEB").unwrap_or_else(|_| "web".into());
    let state = Arc::new(AppState {
        sessions: Mutex::new(HashMap::new()),
        cfg: Config {
            max_sessions: env_num("VECTORR_MAX_SESSIONS", 16).max(1) as usize,
            limits: Limits {
                max_pixels: env_num("VECTORR_MAX_MPIX", 50) * 1_000_000,
                pdf: env_num("VECTORR_PDF", 0) == 1,
            },
        },
    });
    vectorr_service::set_max_jobs(env_num("VECTORR_MAX_JOBS", 2) as usize);
    let max_upload = env_num("VECTORR_MAX_UPLOAD_MB", 64) as usize * 1024 * 1024;
    let sweeper = state.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            sweeper.sweep();
        }
    });
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    eprintln!("Vectorr listening on http://{addr} (interface from {web})");
    // Event streams never end on their own, so no graceful drain: stop at the signal.
    tokio::select! {
        r = axum::serve(listener, router(state, &web, max_upload)) => r,
        _ = shutdown() => Ok(()),
    }
}

#[cfg(test)]
mod tests;
