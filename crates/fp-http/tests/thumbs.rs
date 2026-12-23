//! Thumbnails through the router: `?th` on files and folders, the "none" answer,
//! permissions, revalidation, shares sharing the cache, and the office handout route.

use std::net::SocketAddr;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use http_body_util::BodyExt;
use image::{Rgb, RgbImage};
use tower::ServiceExt;

struct T {
    d: tempfile::TempDir,
    app: axum::Router,
}

/// `/`: al `rwmd`, gee `g` (download only), drop `w` (drop box). `/plain` has `dthumb`.
fn setup() -> T {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    for dir in [
        "root/pics",
        "root/covered",
        "root/empty",
        "root/docs",
        "plain",
    ] {
        std::fs::create_dir_all(p.join(dir)).unwrap();
    }
    let pic = RgbImage::from_fn(640, 480, |x, y| Rgb([(x / 3) as u8, (y / 2) as u8, 90]));
    pic.save(p.join("root/photo.jpg")).unwrap();
    pic.save(p.join("root/pics/b.png")).unwrap();
    pic.save(p.join("root/pics/a.jpg")).unwrap();
    pic.save(p.join("root/covered/Folder.JPG")).unwrap();
    pic.save(p.join("root/covered/zzz.png")).unwrap();
    pic.save(p.join("plain/photo.jpg")).unwrap();
    std::fs::write(p.join("root/notes.txt"), "text").unwrap();
    std::fs::write(p.join("root/docs/x.txt"), "x").unwrap();
    let cfg = format!(
        "[global]\n  hist: {r}/hist\n  shr: /share\n\
         [accounts]\n  al: alpw\n  gee: geepw\n  drop: droppw\n\
         [/]\n  {r}/root\n  accs:\n    rwmd: al\n    g: gee\n    w: drop\n\
         [/plain]\n  {r}/plain\n  accs:\n    r: al\n  flags:\n    dthumb\n",
        r = p.display()
    );
    let cfg = fp_config::Config::from_str("t.conf", &cfg).unwrap();
    let st = fp_auth::AuthState::new(&cfg);
    let snap = fp_http::Snapshot::build(cfg, st).unwrap();
    let thumbs = fp_thumb::Thumber::new(fp_thumb::Settings::detect(2, None));
    let state = fp_http::AppState::new(snap).with_thumbs(thumbs);
    T {
        d,
        app: fp_http::router(state),
    }
}

async fn send(t: &T, mut req: Request<Body>) -> Response {
    req.extensions_mut()
        .insert(ConnectInfo("127.0.0.1:5555".parse::<SocketAddr>().unwrap()));
    t.app.clone().oneshot(req).await.unwrap()
}

fn get(uri: &str) -> Request<Body> {
    Request::get(uri)
        .header(header::HOST, "files.example")
        .body(Body::empty())
        .unwrap()
}

async fn body(r: Response) -> Vec<u8> {
    r.into_body().collect().await.unwrap().to_bytes().to_vec()
}

/// "No thumbnail": upstream's 200 placeholder SVG, marked `X-Thumb: none`.
fn is_none(r: &Response) -> bool {
    r.status() == StatusCode::OK
        && r.headers().get("x-thumb").is_some_and(|v| v == "none")
        && r.headers()
            .get("content-type")
            .is_some_and(|v| v == "image/svg+xml")
}

fn ctype(r: &Response) -> &str {
    r.headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
}

fn cache_entries(t: &T) -> usize {
    fn walk(p: &std::path::Path) -> usize {
        std::fs::read_dir(p)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| {
                if e.file_type().unwrap().is_dir() {
                    walk(&e.path())
                } else {
                    1
                }
            })
            .sum()
    }
    std::fs::read_dir(t.d.path().join("hist"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| walk(&e.path().join("th")))
        .sum()
}

#[tokio::test]
async fn file_thumbnails_and_revalidation() {
    let t = setup();
    let r = send(&t, get("/photo.jpg?th=w&pw=alpw")).await;
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(ctype(&r), "image/webp");
    let etag = r.headers()[header::ETAG].to_str().unwrap().to_owned();
    let img = image::load_from_memory(&body(r).await).unwrap();
    assert_eq!((img.width(), img.height()), (320, 256));

    // the browser revalidates: 304, no body
    let mut req = get("/photo.jpg?th=w&pw=alpw");
    req.headers_mut()
        .insert(header::IF_NONE_MATCH, etag.parse().unwrap());
    assert_eq!(send(&t, req).await.status(), StatusCode::NOT_MODIFIED);

    // JPEG, fitted (no crop): the whole 4:3 picture
    let r = send(&t, get("/photo.jpg?th=jf&pw=alpw")).await;
    assert_eq!(ctype(&r), "image/jpeg");
    let img = image::load_from_memory(&body(r).await).unwrap();
    assert_eq!((img.width(), img.height()), (320, 240));

    // nothing to show: the placeholder tile, marked X-Thumb: none
    assert!(is_none(&send(&t, get("/notes.txt?th=w&pw=alpw")).await));
    // JPEG XL (`?th=x`): made when this ffmpeg has libjxl, else the placeholder
    let x = send(&t, get("/photo.jpg?th=x&pw=alpw")).await;
    if is_none(&x) {
        eprintln!("JPEG XL: this ffmpeg has no libjxl");
    } else {
        assert_eq!(ctype(&x), "image/jxl");
        let b = body(x).await;
        assert!(
            b.starts_with(&[0xff, 0x0a]) || b[4..8] == *b"JXL ",
            "a JPEG XL file"
        );
    }
    assert!(
        is_none(&send(&t, get("/plain/photo.jpg?th=w&pw=alpw")).await),
        "dthumb"
    );
}

#[tokio::test]
async fn folder_covers() {
    let t = setup();
    // a th-covers name wins, in any case
    let r = send(&t, get("/covered/?th=w&pw=alpw")).await;
    assert_eq!(r.status(), StatusCode::OK);
    let named = body(r).await;
    let direct = body(send(&t, get("/covered/Folder.JPG?th=w&pw=alpw")).await).await;
    assert_eq!(named, direct);
    // else the first picture by name
    let r = send(&t, get("/pics/?th=w&pw=alpw")).await;
    let first = body(r).await;
    assert_eq!(
        first,
        body(send(&t, get("/pics/a.jpg?th=w&pw=alpw")).await).await
    );
    // no picture, no thumbnail
    assert!(is_none(&send(&t, get("/empty/?th=w&pw=alpw")).await));
    assert!(is_none(&send(&t, get("/docs/?th=w&pw=alpw")).await));
}

/// Without a cover or an ordinary picture: the next best file that has a thumbnail. What a file
/// did not give is remembered, and a change in the folder shows at once.
#[tokio::test]
async fn folder_without_pictures_uses_other_files() {
    let t = setup();
    let docs = t.d.path().join("root/docs");
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"><rect width="64" height="64" fill="#c33"/></svg>"##;
    std::fs::write(docs.join("drawing.svg"), svg).unwrap();
    // hidden files are never a folder's face
    std::fs::write(docs.join(".a.svg"), svg.replace("c33", "3c3")).unwrap();
    let own = body(send(&t, get("/docs/drawing.svg?th=w&pw=alpw")).await).await;
    let r = send(&t, get("/docs/?th=w&pw=alpw")).await;
    assert!(!is_none(&r));
    assert_eq!(body(r).await, own);

    // a broken picture comes first by rank, fails, and the drawing is used
    std::fs::write(docs.join("broken.jpg"), "not a jpeg").unwrap();
    let r = send(&t, get("/docs/?th=w&pw=alpw")).await;
    assert_eq!(body(r).await, own);
    let made = cache_entries(&t);
    assert_eq!(made, 2, "the drawing, and \"none\" for the broken picture");
    let r = send(&t, get("/docs/?th=w&pw=alpw")).await;
    assert_eq!(body(r).await, own);
    assert_eq!(cache_entries(&t), made, "nothing tried again");

    // an ordinary picture arrives: it wins
    std::fs::copy(t.d.path().join("root/photo.jpg"), docs.join("new.jpg")).unwrap();
    let r = send(&t, get("/docs/?th=w&pw=alpw")).await;
    let new = body(send(&t, get("/docs/new.jpg?th=w&pw=alpw")).await).await;
    assert_eq!(body(r).await, new);
}

/// A song gives a folder its cover, never its spectrogram.
#[tokio::test]
async fn folder_of_songs_shows_a_cover_only() {
    if !have_ffmpeg() {
        eprintln!("skipped: no ffmpeg");
        return;
    }
    let t = setup();
    let p = t.d.path();
    let ffmpeg = |args: &[&str], out: std::path::PathBuf| {
        let ok = std::process::Command::new("ffmpeg")
            .current_dir(p)
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", "sine=d=1"])
            .args(args)
            .arg(out)
            .status()
            .unwrap()
            .success();
        assert!(ok);
    };
    ffmpeg(&[], p.join("root/empty/a.flac"));
    // the song itself has a spectrogram, the folder nothing
    assert!(!is_none(&send(&t, get("/empty/a.flac?th=w&pw=alpw")).await));
    assert!(is_none(&send(&t, get("/empty/?th=w&pw=alpw")).await));
    let covered = ["-i", "root/photo.jpg", "-map", "0:a", "-map", "1:v"];
    let attached = ["-c:v", "copy", "-disposition:v", "attached_pic"];
    ffmpeg(
        &[&covered[..], &attached[..]].concat(),
        p.join("root/empty/b.flac"),
    );
    assert!(!is_none(&send(&t, get("/empty/?th=w&pw=alpw")).await));
}

#[tokio::test]
async fn permissions() {
    let t = setup();
    // anonymous: nothing
    let r = send(&t, get("/photo.jpg?th=w")).await;
    assert!(matches!(
        r.status(),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
    ));
    // download-only: a file's thumbnail yes (it could download the file), a folder's no
    assert_eq!(
        send(&t, get("/photo.jpg?th=w&pw=geepw")).await.status(),
        StatusCode::OK
    );
    let r = send(&t, get("/pics/?th=w&pw=geepw")).await;
    assert!(matches!(
        r.status(),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
    ));
    // a drop box shows nothing of what is in it
    let r = send(&t, get("/photo.jpg?th=w&pw=droppw")).await;
    assert!(matches!(
        r.status(),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
    ));
    let r = send(&t, get("/pics/?th=w&pw=droppw")).await;
    assert!(matches!(
        r.status(),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
    ));
}

#[tokio::test]
async fn shares_use_the_same_cache_entry() {
    let t = setup();
    let r = send(
        &t,
        Request::post("/?share&pw=alpw")
            .header(header::HOST, "files.example")
            .body(Body::from(
                // a client-chosen key must pass shr-kmin (12) and the variety rule
                r#"{"k":"pictures-key-01","vp":["/pics/"],"perms":["read"]}"#,
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(r.status(), StatusCode::CREATED);
    let a = body(send(&t, get("/pics/a.jpg?th=w&pw=alpw")).await).await;
    let s = send(&t, get("/share/pictures-key-01/a.jpg?th=w")).await;
    assert_eq!(s.status(), StatusCode::OK);
    assert_eq!(body(s).await, a);
    assert_eq!(cache_entries(&t), 1);
    // the share's folder cover, anonymously
    assert_eq!(
        send(&t, get("/share/pictures-key-01/?th=w")).await.status(),
        StatusCode::OK
    );
    // and nothing outside it
    assert_ne!(
        send(&t, get("/share/pictures-key-01/../photo.jpg?th=w"))
            .await
            .status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn handouts_need_a_live_token() {
    let t = setup();
    let r = send(&t, get("/.cpr/th-src/nope/doc.docx")).await;
    assert_eq!(r.status(), StatusCode::NOT_FOUND);
}

/// A stand-in for Euro-Office's conversion service: checks the JWT, fetches the lent file
/// from us like the real one, answers with a PNG on its own origin (or, `evil`, elsewhere).
mod fake_eo {
    use std::sync::{Arc, Mutex};

    use axum::Json;
    use axum::extract::State;
    use axum::routing::{get, post};
    use serde_json::{Value, json};

    pub const SECRET: &str = "s3cret";

    #[derive(Clone, Default)]
    pub struct Seen {
        pub fetched: Arc<Mutex<Vec<Vec<u8>>>>,
        pub evil: bool,
        pub port: u16,
    }

    fn verify(token: &str) -> bool {
        use base64::Engine;
        use hmac::{Hmac, Mac};
        let Some((signed, sig)) = token.rsplit_once('.') else {
            return false;
        };
        let mut mac = Hmac::<sha2::Sha256>::new_from_slice(SECRET.as_bytes()).unwrap();
        mac.update(signed.as_bytes());
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(sig)
            .is_ok_and(|s| mac.verify_slice(&s).is_ok())
    }

    async fn convert(State(s): State<Seen>, Json(req): Json<Value>) -> Json<Value> {
        if !verify(req["token"].as_str().unwrap_or("")) {
            return Json(json!({"error": -8}));
        }
        let url = req["url"].as_str().unwrap().to_owned();
        let got = tokio::task::spawn_blocking(move || {
            ureq::get(&url).call().ok()?.body_mut().read_to_vec().ok()
        })
        .await
        .unwrap();
        let Some(got) = got else {
            return Json(json!({"error": -4}));
        };
        s.fetched.lock().unwrap().push(got);
        let host = if s.evil { "127.0.0.2" } else { "127.0.0.1" };
        Json(json!({"endConvert": true, "fileUrl": format!("http://{host}:{}/out.png", s.port)}))
    }

    async fn png() -> Vec<u8> {
        let mut out = Vec::new();
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            362,
            512,
            image::Rgb([9, 99, 199]),
        ))
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .unwrap();
        out
    }

    pub async fn start(evil: bool) -> Seen {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let seen = Seen {
            evil,
            port: l.local_addr().unwrap().port(),
            ..Seen::default()
        };
        let app = axum::Router::new()
            .route("/converter", post(convert))
            .route("/out.png", get(png))
            .with_state(seen.clone());
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        seen
    }
}

/// The app on a real port (the converter fetches from it), rendering office pages via `eo`.
async fn serve_with_office(eo: &fake_eo::Seen) -> (tempfile::TempDir, u16) {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    std::fs::create_dir_all(p.join("root")).unwrap();
    // a .docx with no preview inside (what Euro-Office itself saves)
    let mut z = zip::ZipWriter::new(std::fs::File::create(p.join("root/report.docx")).unwrap());
    z.start_file(
        "word/document.xml",
        zip::write::SimpleFileOptions::default(),
    )
    .unwrap();
    std::io::Write::write_all(&mut z, b"<w:document/>").unwrap();
    z.finish().unwrap();
    let cfg = format!(
        "[global]\n  hist: {r}/hist\n[accounts]\n  al: alpw\n[/]\n  {r}/root\n  accs:\n    r: al\n",
        r = p.display()
    );
    let cfg = fp_config::Config::from_str("t.conf", &cfg).unwrap();
    let st = fp_auth::AuthState::new(&cfg);
    let snap = fp_http::Snapshot::build(cfg, st).unwrap();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let office = fp_thumb::office::Render {
        converter: format!("http://127.0.0.1:{}/converter", eo.port),
        secret: fake_eo::SECRET.into(),
        callback_base: format!("http://127.0.0.1:{port}"),
        handouts: Default::default(),
    };
    let thumbs = fp_thumb::Thumber::new(fp_thumb::Settings::detect(1, Some(office)));
    let app = fp_http::router(fp_http::AppState::new(snap).with_thumbs(thumbs));
    tokio::spawn(async move {
        axum::serve(l, app.into_make_service_with_connect_info::<SocketAddr>())
            .await
            .unwrap()
    });
    (d, port)
}

async fn http_get(url: String) -> (u16, Vec<u8>) {
    tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build()
            .into();
        let mut r = agent.get(&url).call().unwrap();
        (r.status().as_u16(), r.body_mut().read_to_vec().unwrap())
    })
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn office_pages_rendered_by_the_converter() {
    let eo = fake_eo::start(false).await;
    let (d, port) = serve_with_office(&eo).await;
    let (status, png) = http_get(format!("http://127.0.0.1:{port}/report.docx?th=w&pw=alpw")).await;
    assert_eq!(status, 200);
    let img = image::load_from_memory(&png).unwrap();
    assert_eq!(img.height(), 256, "a 362x512 page cropped into the box");
    // the converter got exactly the file, through the one-time URL
    let fetched = eo.fetched.lock().unwrap().clone();
    assert_eq!(
        fetched,
        vec![std::fs::read(d.path().join("root/report.docx")).unwrap()]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_converter_reply_pointing_elsewhere_is_not_followed() {
    let eo = fake_eo::start(true).await;
    let (_d, port) = serve_with_office(&eo).await;
    let (status, body) =
        http_get(format!("http://127.0.0.1:{port}/report.docx?th=w&pw=alpw")).await;
    // refused → no thumbnail → the placeholder tile, not whatever the converter pointed at
    assert_eq!(status, 200);
    let svg = String::from_utf8(body).unwrap();
    assert!(
        svg.starts_with("<?xml") && svg.contains(">docx</text>"),
        "{svg}"
    );
    assert_eq!(
        eo.fetched.lock().unwrap().len(),
        1,
        "the file was lent, the reply refused"
    );
}

fn have_ffmpeg() -> bool {
    let on_path = |t: &str| {
        std::env::var_os("PATH")
            .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(t).is_file()))
    };
    on_path("ffmpeg") && on_path("ffprobe")
}

/// `?th=opus|owa|caf|mp3|flac|wav`: the audio transcoded, with byte ranges; 415 when it cannot
/// be made (as upstream); `g` is enough (like a download), a drop box and `dthumb` get nothing.
#[tokio::test]
async fn audio_transcodes_with_ranges_and_statuses() {
    if !have_ffmpeg() {
        eprintln!("skipped: no ffmpeg");
        return;
    }
    let t = setup();
    let p = t.d.path();
    let ok = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-f", "lavfi", "-i", "sine=d=2", "-y"])
        .arg(p.join("root/song.flac"))
        .status()
        .unwrap()
        .success();
    assert!(ok);
    std::fs::copy(p.join("root/song.flac"), p.join("plain/song.flac")).unwrap();

    let r = send(&t, get("/song.flac?th=opus&pw=geepw")).await;
    assert_eq!(r.status(), StatusCode::OK, "g may play it");
    assert_eq!(ctype(&r), "audio/ogg; codecs=opus");
    assert_eq!(r.headers()["x-transcode"], "opus");
    assert_eq!(r.headers()[header::ACCEPT_RANGES], "bytes");
    let etag = r.headers()[header::ETAG].to_str().unwrap().to_owned();
    assert!(etag.starts_with("\"ac-"), "{etag}");
    let whole = body(r).await;
    assert_eq!(&whole[..4], b"OggS");

    // a player seeking: one range, the same bytes
    let mut req = get("/song.flac?th=opus&pw=geepw");
    req.headers_mut()
        .insert(header::RANGE, "bytes=100-199".parse().unwrap());
    let r = send(&t, req).await;
    assert_eq!(r.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(body(r).await, whole[100..200]);

    let mut req = get("/song.flac?th=opus&pw=geepw");
    req.headers_mut()
        .insert(header::IF_NONE_MATCH, etag.parse().unwrap());
    assert_eq!(send(&t, req).await.status(), StatusCode::NOT_MODIFIED);

    // what this server cannot or may not make: 415
    for uri in [
        "/song.flac?th=flac&pw=alpw",       // flac is opt-in (allow-flac)
        "/notes.txt?th=opus&pw=alpw",       // not media
        "/pics/?th=opus&pw=alpw",           // a folder
        "/plain/song.flac?th=opus&pw=alpw", // dthumb
    ] {
        assert_eq!(
            send(&t, get(uri)).await.status(),
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "{uri}"
        );
    }
    // the drop box may not read the file
    let s = send(&t, get("/song.flac?th=opus&pw=droppw")).await.status();
    assert!(
        s == StatusCode::FORBIDDEN || s == StatusCode::NOT_FOUND,
        "{s}"
    );
    // a picture spec still makes a picture
    let r = send(&t, get("/photo.jpg?th=j&pw=alpw")).await;
    assert_eq!(ctype(&r), "image/jpeg");
}

/// `th_pregen`: a pass over the volume makes every listed shape of every picture (nested
/// folders included; text files and the volume's own `hist` passed over), into the same cache
/// entries `?th=` then finds.
#[tokio::test]
async fn pregen_makes_the_listed_shapes_ahead_of_time() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    std::fs::create_dir_all(p.join("v/a/b")).unwrap();
    let pic = RgbImage::from_fn(400, 300, |x, y| Rgb([(x / 2) as u8, (y / 2) as u8, 50]));
    pic.save(p.join("v/one.jpg")).unwrap();
    pic.save(p.join("v/a/two.png")).unwrap();
    pic.save(p.join("v/a/b/three.png")).unwrap();
    std::fs::write(p.join("v/a/notes.txt"), "not a picture").unwrap();
    let cfg = format!(
        "[accounts]\n  al: alpw\n[/]\n  {r}/v\n  accs:\n    r: al\n  flags:\n    th_pregen: w,wf3\n",
        r = p.display()
    );
    let cfg = fp_config::Config::from_str("t.conf", &cfg).unwrap();
    let st = fp_auth::AuthState::new(&cfg);
    let snap = fp_http::Snapshot::build(cfg, st).unwrap();
    let vol = snap.vfs.volumes().next().unwrap().clone();
    let th = std::sync::Arc::new(fp_thumb::Thumber::new(fp_thumb::Settings::detect(1, None)));
    let every = std::time::Duration::from_secs(30);
    let t = fp_http::pregen::pregen_volume(&th, &vol, every).await;
    assert_eq!((t.files, t.made), (4, 6), "4 files, 3 pictures × 2 shapes");
    let cached = walkdir_count(&vol.hist.join("th"));
    assert_eq!(cached, 6, "six cache entries");
    // a second pass finds them all (no new entries); the hist folder itself is not walked
    let t2 = fp_http::pregen::pregen_volume(&th, &vol, every).await;
    assert_eq!(t2, t);
    assert_eq!(walkdir_count(&vol.hist.join("th")), 6);
}

fn walkdir_count(dir: &std::path::Path) -> usize {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return 0;
    };
    rd.flatten()
        .map(|e| {
            let p = e.path();
            if p.is_dir() {
                walkdir_count(&p)
            } else {
                usize::from(std::fs::metadata(&p).is_ok_and(|m| m.len() > 0))
            }
        })
        .sum()
}
