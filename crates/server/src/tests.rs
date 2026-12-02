use super::*;
use axum::body::Body;
use axum::http::Request;
use http_body_util::BodyExt;
use tower::ServiceExt;

const SID: &str = "test-session-0123456789";

fn state(max_sessions: usize) -> Shared {
    Arc::new(AppState {
        sessions: Mutex::new(HashMap::new()),
        cfg: Config {
            max_sessions,
            limits: Limits {
                max_pixels: 1_000_000,
                pdf: false,
            },
        },
    })
}

fn app(st: &Shared) -> Router {
    router(st.clone(), "does-not-exist", 1024 * 1024)
}

/// A red square on white, as PNG.
fn png() -> Vec<u8> {
    let mut img = image::RgbaImage::from_pixel(64, 48, image::Rgba([255, 255, 255, 255]));
    for y in 12..36 {
        for x in 16..48 {
            img.put_pixel(x, y, image::Rgba([200, 30, 30, 255]));
        }
    }
    let mut out = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .expect("png");
    out
}

async fn call(app: &Router, req: Request<Body>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let r = app.clone().oneshot(req).await.expect("response");
    let (parts, body) = r.into_parts();
    let bytes = body.collect().await.expect("body").to_bytes().to_vec();
    (parts.status, parts.headers, bytes)
}

fn post(path: &str, body: impl Into<Body>) -> Request<Body> {
    Request::post(path).body(body.into()).expect("request")
}

fn post_json(path: &str, json: &str) -> Request<Body> {
    Request::post(path)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json.to_string()))
        .expect("request")
}

fn get_req(path: &str) -> Request<Body> {
    Request::get(path).body(Body::empty()).expect("request")
}

const SETTINGS: &str = r#"{"mode":"auto","detail":0.5,"colors":{"kind":"auto"},"smoothness":0.5,
    "corners":0.5,"geometric":false,"gradients":true,"refine":"fast","removeBackground":false,
    "stacked":true}"#;

fn export_req(split: bool) -> String {
    format!(
        r#"{{"name":"carré","opts":{{"format":"svg","scale":1,"background":null,"jpegQuality":90,
        "split":{split},"gcodeFeed":1000,"gcodePower":1000,"mmPerPx":0.1}}}}"#
    )
}

#[tokio::test]
async fn whole_round_trip() {
    let st = state(4);
    let app = app(&st);
    let q = format!("?s={SID}");

    let (code, _, body) = call(
        &app,
        Request::post(format!("/api/open{q}"))
            .header("x-name", "carr%C3%A9.png")
            .body(Body::from(png()))
            .expect("request"),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let info = String::from_utf8(body).expect("utf8");
    assert!(
        info.contains(r#""name":"carré""#) && info.contains(r#""w":64"#),
        "{info}"
    );

    let (code, h, body) = call(&app, get_req(&format!("/api/source{q}"))).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(h[header::CONTENT_TYPE], "image/png");
    assert!(body.starts_with(b"\x89PNG"));

    // Listen as the event stream does, then start a job and wait for its full result.
    let mut rx = st.session(SID).expect("session").events.subscribe();
    let (code, _, body) = call(&app, post_json(&format!("/api/vectorize{q}"), SETTINGS)).await;
    assert_eq!(code, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let job: u64 = String::from_utf8(body).expect("utf8").parse().expect("job");
    let mut names = Vec::new();
    loop {
        let ev = tokio::time::timeout(Duration::from_secs(30), rx.recv())
            .await
            .expect("in time")
            .expect("event");
        names.push(ev.name());
        if let Event::Result(r) = &ev {
            assert_eq!(r.job, job);
            assert!(r.svg.contains("<svg"));
        }
        if matches!(ev, Event::Fidelity(_) | Event::Failed(_)) {
            break;
        }
    }
    assert!(names.ends_with(&["result", "fidelity"]), "{names:?}");

    let (code, h, body) = call(
        &app,
        post_json(&format!("/api/export{q}"), &export_req(false)),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert_eq!(h[header::CONTENT_TYPE], "image/svg+xml");
    let cd = h[header::CONTENT_DISPOSITION].to_str().expect("ascii");
    assert!(cd.contains("filename*=UTF-8''carr%C3%A9.svg"), "{cd}");
    assert!(String::from_utf8_lossy(&body).contains("<svg"));

    let (code, h, body) = call(
        &app,
        post_json(&format!("/api/export{q}"), &export_req(true)),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(h[header::CONTENT_TYPE], "application/zip");
    assert!(body.starts_with(b"PK\x03\x04"));

    let (code, _, body) = call(&app, get_req(&format!("/api/svg{q}"))).await;
    assert_eq!(code, StatusCode::OK);
    assert!(String::from_utf8_lossy(&body).contains("<svg"));
}

#[tokio::test]
async fn refusals() {
    let st = state(4);
    let app = app(&st);
    let (code, _, _) = call(&app, get_req("/api/health")).await;
    assert_eq!(code, StatusCode::OK);
    // Bad or missing session id.
    let (code, _, _) = call(&app, get_req("/api/svg?s=short")).await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    let (code, _, _) = call(&app, get_req("/api/svg")).await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    // Nothing loaded yet.
    let q = format!("?s={SID}");
    let (code, _, body) = call(&app, post_json(&format!("/api/vectorize{q}"), SETTINGS)).await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    assert_eq!(body, b"no image");
    // Not an image; too large to upload.
    let (code, _, _) = call(&app, post(&format!("/api/open{q}"), "hello")).await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    let (code, _, _) = call(
        &app,
        post(&format!("/api/open{q}"), vec![0u8; 2 * 1024 * 1024]),
    )
    .await;
    assert_eq!(code, StatusCode::PAYLOAD_TOO_LARGE);
    // PDF input is off unless enabled.
    let pdf = b"%PDF-1.7\n1 0 obj<<>>endobj\ntrailer<<>>\n%%EOF".to_vec();
    let (code, _, body) = call(&app, post(&format!("/api/open{q}"), pdf)).await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    assert!(String::from_utf8_lossy(&body).contains("PDF"), "{body:?}");
}

/// A page of another site cannot use a visitor's browser to call the API.
#[tokio::test]
async fn cross_site_calls_are_refused() {
    let st = state(4);
    let app = app(&st);
    let q = format!("?s={SID}");
    let foreign = |k: &str, v: &str| {
        Request::post(format!("/api/open{q}"))
            .header(k, v)
            .header(header::HOST, "nas.local:8080")
            .body(Body::from(png()))
            .expect("request")
    };
    for (k, v) in [
        ("sec-fetch-site", "cross-site"),
        ("origin", "https://evil.example"),
    ] {
        let (code, _, _) = call(&app, foreign(k, v)).await;
        assert_eq!(code, StatusCode::FORBIDDEN, "{k}: {v}");
    }
    assert!(st.sessions.lock().expect("sessions").is_empty());
    // The interface itself: same origin, also behind a proxy that rewrites Host.
    let mut req = foreign("origin", "https://vectorr.example.com");
    req.headers_mut()
        .insert("sec-fetch-site", HeaderValue::from_static("same-origin"));
    let (code, _, _) = call(&app, req).await;
    assert_eq!(code, StatusCode::OK);
    let (code, h, _) = call(&app, foreign("origin", "http://nas.local:8080")).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(h["x-content-type-options"], "nosniff");
    assert!(h.contains_key("content-security-policy"));
}

#[test]
fn oldest_idle_session_makes_room() {
    let st = state(2);
    st.session("aaaaaaaaaaaaaaaa").expect("a");
    std::thread::sleep(Duration::from_millis(5));
    st.session("bbbbbbbbbbbbbbbb").expect("b");
    std::thread::sleep(Duration::from_millis(5));
    st.session("aaaaaaaaaaaaaaaa").expect("a again"); // a is now the most recent
    st.session("cccccccccccccccc").expect("c");
    let map = st.sessions.lock().expect("sessions");
    let mut keys: Vec<&String> = map.keys().collect();
    keys.sort();
    assert_eq!(keys, ["aaaaaaaaaaaaaaaa", "cccccccccccccccc"]);
}

#[test]
fn names_are_decoded_and_sanitised() {
    assert_eq!(percent_decode("carr%C3%A9%20x.png"), "carré x.png");
    assert_eq!(percent_decode("100%"), "100%");
    let h = disposition("a\"b é.svg");
    assert_eq!(
        h.to_str().expect("ascii"),
        "attachment; filename=\"a_b__.svg\"; filename*=UTF-8''a%22b%20%C3%A9.svg"
    );
}
