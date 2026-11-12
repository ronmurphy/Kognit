//! A small web server for the open folder, so a web page being written
//! can be looked at in a browser as it would be served: Tools ▸ Web
//! server (built in), or the Run button (F5) when it is picked there.
//!
//! - It serves the workspace's files at `http://127.0.0.1:<port>/`, on
//!   this computer only, port 8000 or the next free one.
//! - A folder shows its `index.html`, or a list of what is in it.
//! - **Live reload.** Every HTML page it sends gets a few lines of script
//!   that ask the server every 0.7 s whether a file the browser has
//!   loaded has changed on disk, and reload the page when one has. So a
//!   save (by the user, the agent, or another program) shows at once.
//!   The server remembers which files it has served and compares their
//!   modification times; there is no file watcher to keep running.
//! - Files and folders whose name starts with `.` (`.git`, `.env`,
//!   `.kognit`) are not served.
//!
//! It is built on hyper, the HTTP library Kognit's MCP server already
//! uses (`mcp.rs`), running on the app's tokio runtime.

use std::collections::{BTreeMap, HashSet};
use std::convert::Infallible;
use std::hash::{Hash, Hasher};
use std::net::SocketAddr;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use http_body_util::Full;
use hyper::body::{Bytes, Incoming};
use hyper::{Request, Response, StatusCode};

/// The name the server has in the Tools menu and the Run button's list.
pub const TOOL_NAME: &str = "Web server (built in)";

/// The first port tried; the next ones follow if it is taken.
const FIRST_PORT: u16 = 8000;

/// The address pages ask for news on. Starts with `__` so it cannot be a
/// real file of the site (and `.`-free, so the dotfile rule does not hide it).
const RELOAD_PATH: &str = "/__kognit/reload";

/// Added to the end of every HTML page: ask for news, reload on a change.
/// The first answer is the baseline; a different one later means a file
/// changed. A failed request (the server stopped) is ignored.
const RELOAD_SCRIPT: &str = "\n<script>/* Kognit live reload */(()=>{let seen=null;\
setInterval(async()=>{try{const r=await fetch('/__kognit/reload',{cache:'no-store'});\
const now=await r.text();if(seen!==null&&now!==seen){location.reload();}seen=now;}\
catch(e){}},700);})();</script>\n";

/// What the serving tasks share.
struct Shared {
    /// The workspace folder, with links resolved, so a path can be checked
    /// to be inside it.
    root: PathBuf,
    /// Every file sent so far: live reload watches these.
    served: Mutex<HashSet<PathBuf>>,
}

/// A running server. Dropping it stops it.
pub struct WebServer {
    root: PathBuf,
    addr: SocketAddr,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for WebServer {
    fn drop(&mut self) {
        // Ends the accept loop; its connections end with it (`JoinSet`).
        self.task.abort();
    }
}

impl WebServer {
    /// Serve `root` from a task on `rt`.
    pub fn start(rt: &tokio::runtime::Runtime, root: &Path) -> Result<Self, String> {
        let canonical = root
            .canonicalize()
            .map_err(|e| format!("cannot serve {}: {e}", root.display()))?;
        let listener = bind()?;
        let addr = listener.local_addr().map_err(|e| e.to_string())?;
        let shared = Arc::new(Shared {
            root: canonical,
            served: Mutex::new(HashSet::new()),
        });
        let task = rt.spawn(serve(listener, shared));
        Ok(Self {
            root: root.to_path_buf(),
            addr,
            task,
        })
    }

    /// The folder served (as Kognit names it, not resolved).
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// `http://127.0.0.1:8000/`
    pub fn base_url(&self) -> String {
        format!("http://{}/", self.addr)
    }

    /// The address of `file` (a page open in the editor) when it is in the
    /// folder served; the folder's own address otherwise.
    pub fn url_for(&self, file: Option<&Path>) -> String {
        let rel = file.and_then(|f| f.strip_prefix(&self.root).ok());
        match rel {
            Some(rel) if is_page(rel) => {
                let parts: Vec<String> = rel
                    .components()
                    .map(|c| encode(&c.as_os_str().to_string_lossy()))
                    .collect();
                format!("{}{}", self.base_url(), parts.join("/"))
            }
            _ => self.base_url(),
        }
    }
}

/// Bind 127.0.0.1 on the first free port from 8000, else any free port.
fn bind() -> Result<std::net::TcpListener, String> {
    let try_port = |port: u16| std::net::TcpListener::bind(("127.0.0.1", port)).ok();
    let listener = (FIRST_PORT..FIRST_PORT + 10)
        .find_map(try_port)
        .or_else(|| try_port(0))
        .ok_or("no free port to serve on")?;
    // tokio needs the socket non-blocking to take it over.
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    Ok(listener)
}

/// Accept connections until the task is stopped; each gets a task in a
/// `JoinSet`, so stopping this one stops them all.
async fn serve(listener: std::net::TcpListener, shared: Arc<Shared>) {
    let listener = match tokio::net::TcpListener::from_std(listener) {
        Ok(l) => l,
        Err(e) => {
            tracing::error!("web server: {e}");
            return;
        }
    };
    let mut connections = tokio::task::JoinSet::new();
    loop {
        let stream = match listener.accept().await {
            Ok((stream, _)) => stream,
            Err(e) => {
                tracing::warn!("web server: accept: {e}");
                continue;
            }
        };
        // Forget the connections that have finished.
        while connections.try_join_next().is_some() {}
        let shared = Arc::clone(&shared);
        connections.spawn(async move {
            let service = hyper::service::service_fn(move |req| handle(req, Arc::clone(&shared)));
            let io = hyper_util::rt::TokioIo::new(stream);
            if let Err(e) = hyper::server::conn::http1::Builder::new()
                .serve_connection(io, service)
                .await
            {
                tracing::debug!("web server: connection: {e}");
            }
        });
    }
}

fn reply(status: StatusCode, content_type: &str, body: impl Into<Bytes>) -> Response<Full<Bytes>> {
    let mut r = Response::new(Full::new(body.into()));
    *r.status_mut() = status;
    let headers = r.headers_mut();
    if let Ok(v) = hyper::header::HeaderValue::from_str(content_type) {
        headers.insert(hyper::header::CONTENT_TYPE, v);
    }
    // A page under work must never come from the browser's cache.
    headers.insert(
        hyper::header::CACHE_CONTROL,
        hyper::header::HeaderValue::from_static("no-store"),
    );
    r
}

fn not_found() -> Response<Full<Bytes>> {
    reply(
        StatusCode::NOT_FOUND,
        "text/plain; charset=utf-8",
        "Not found",
    )
}

async fn handle(
    req: Request<Incoming>,
    shared: Arc<Shared>,
) -> Result<Response<Full<Bytes>>, Infallible> {
    if req.method() != hyper::Method::GET && req.method() != hyper::Method::HEAD {
        return Ok(reply(
            StatusCode::METHOD_NOT_ALLOWED,
            "text/plain; charset=utf-8",
            "Only GET",
        ));
    }
    let path = req.uri().path();
    if path == RELOAD_PATH {
        return Ok(reply(StatusCode::OK, "text/plain", changes_stamp(&shared)));
    }
    let Some(rel) = request_path(path) else {
        return Ok(not_found());
    };
    let full = shared.root.join(&rel);
    // Links can point out of the folder: resolve them and check again.
    let Ok(full) = full.canonicalize() else {
        return Ok(not_found());
    };
    if !full.starts_with(&shared.root) {
        return Ok(not_found());
    }
    if full.is_dir() {
        // `/docs` must become `/docs/`, or the page's relative links
        // would be read against the folder above.
        if !path.ends_with('/') {
            let mut r = reply(StatusCode::MOVED_PERMANENTLY, "text/plain", "");
            if let Ok(v) = hyper::header::HeaderValue::from_str(&format!("{path}/")) {
                r.headers_mut().insert(hyper::header::LOCATION, v);
            }
            return Ok(r);
        }
        let index = full.join("index.html");
        if index.is_file() {
            return Ok(send_file(&shared, &index).await);
        }
        let page = listing(&full, path);
        return Ok(reply(
            StatusCode::OK,
            "text/html; charset=utf-8",
            with_reload(&page),
        ));
    }
    Ok(send_file(&shared, &full).await)
}

/// Send a file, an HTML one with the live-reload script added.
async fn send_file(shared: &Shared, path: &Path) -> Response<Full<Bytes>> {
    let Ok(bytes) = tokio::fs::read(path).await else {
        return not_found();
    };
    if let Ok(mut served) = shared.served.lock() {
        served.insert(path.to_path_buf());
    }
    let kind = content_type(path);
    if kind.starts_with("text/html") {
        let text = String::from_utf8_lossy(&bytes);
        return reply(StatusCode::OK, kind, with_reload(&text));
    }
    reply(StatusCode::OK, kind, bytes)
}

/// A number that changes when any file served so far changes on disk
/// (its modification time, or its being there at all).
fn changes_stamp(shared: &Shared) -> String {
    let served: Vec<PathBuf> = match shared.served.lock() {
        Ok(s) => s.iter().cloned().collect(),
        Err(_) => return "0".to_owned(),
    };
    // Sorted, so the same files give the same number in any order.
    let times: BTreeMap<PathBuf, Option<std::time::SystemTime>> = served
        .into_iter()
        .map(|p| {
            let modified = std::fs::metadata(&p).and_then(|m| m.modified()).ok();
            (p, modified)
        })
        .collect();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    times.hash(&mut hasher);
    hasher.finish().to_string()
}

/// `page` with the live-reload script added before `</body>` (or at the
/// end, for a page without one).
fn with_reload(page: &str) -> String {
    // The last `</body>`, in any case.
    match page.to_ascii_lowercase().rfind("</body>") {
        Some(at) => format!("{}{RELOAD_SCRIPT}{}", &page[..at], &page[at..]),
        None => format!("{page}{RELOAD_SCRIPT}"),
    }
}

/// The request's path as a path inside the folder: `%20` and the like
/// decoded, and refused (`None`) when a part is `..` or starts with `.`.
fn request_path(path: &str) -> Option<PathBuf> {
    let decoded = decode(path)?;
    let mut out = PathBuf::new();
    for part in decoded.split('/') {
        if part.is_empty() {
            continue;
        }
        if part.starts_with('.') || part.contains('\0') || part.contains('\\') {
            return None;
        }
        out.push(part);
    }
    // Belt and braces: nothing but plain names may be left.
    out.components()
        .all(|c| matches!(c, Component::Normal(_)))
        .then_some(out)
}

/// Decode `%41`-style escapes. `None` for a broken escape or text that
/// is not UTF-8.
fn decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = text.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Escape what a URL path part cannot hold as it is (spaces, `#`, `?`,
/// non-ASCII letters).
fn encode(part: &str) -> String {
    let mut out = String::new();
    for b in part.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Text that goes into HTML as it reads (`<` as `&lt;` and so on).
fn html_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// A page listing a folder with no `index.html`: folders first, then
/// files, each a link. Dotfiles are left out, as they are not served.
fn listing(dir: &Path, url_path: &str) -> String {
    let mut entries: Vec<(bool, String)> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| {
                    (
                        e.path().is_dir(),
                        e.file_name().to_string_lossy().into_owned(),
                    )
                })
                .filter(|(_, name)| !name.starts_with('.'))
                .collect()
        })
        .unwrap_or_default();
    // Folders first (`!is_dir` is `false` for them, which sorts ahead),
    // then by name in any case. `sort_by_key` sorts by what the closure
    // gives for each entry.
    entries.sort_by_key(|(is_dir, name)| (!is_dir, name.to_lowercase()));
    let title = html_escape(url_path);
    let mut page = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{title}</title>\
         <style>body{{font-family:sans-serif;margin:2em}}a{{text-decoration:none}}\
         li{{margin:.2em 0}}</style></head><body><h1>{title}</h1><ul>"
    );
    if url_path != "/" {
        page.push_str("<li><a href=\"../\">../</a></li>");
    }
    for (is_dir, name) in entries {
        let slash = if is_dir { "/" } else { "" };
        page.push_str(&format!(
            "<li><a href=\"{}{slash}\">{}{slash}</a></li>",
            encode(&name),
            html_escape(&name)
        ));
    }
    page.push_str("</ul></body></html>");
    page
}

/// Is `path` a page worth opening in the browser (an HTML file)?
fn is_page(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("html") || e.eq_ignore_ascii_case("htm"))
}

/// The `Content-Type` for a file, by its ending.
fn content_type(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" | "cjs" => "text/javascript; charset=utf-8",
        "json" | "map" => "application/json",
        "txt" | "md" | "ts" | "tsx" => "text/plain; charset=utf-8",
        "xml" => "application/xml",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "wasm" => "application/wasm",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "mp3" => "audio/mpeg",
        "ogg" => "audio/ogg",
        "wav" => "audio/wav",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "pdf" => "application/pdf",
        _ => "application/octet-stream",
    }
}

/// Does the folder look like a web site: an HTML file within two folders
/// of the top (build and dependency folders skipped)? Stops at the first
/// one found, and after looking at a few thousand entries.
pub fn looks_like_a_site(root: &Path) -> bool {
    let mut budget = 3000;
    has_page(root, 0, &mut budget)
}

fn has_page(dir: &Path, depth: usize, budget: &mut usize) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    let mut folders = Vec::new();
    for entry in entries.flatten() {
        if *budget == 0 {
            return false;
        }
        *budget -= 1;
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') {
            continue;
        }
        if path.is_dir() {
            if !crate::file_tree::SKIP_DIRS.contains(&name.as_ref()) {
                folders.push(path);
            }
        } else if is_page(&path) {
            return true;
        }
    }
    depth < 2 && folders.iter().any(|f| has_page(f, depth + 1, budget))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_decoded_and_kept_inside_the_folder() {
        assert_eq!(request_path("/"), Some(PathBuf::new()));
        assert_eq!(
            request_path("/css/site%20main.css"),
            Some(PathBuf::from("css/site main.css"))
        );
        for bad in [
            "/../etc/passwd",
            "/a/%2e%2e/b",
            "/.env",
            "/.git/config",
            "/a%00b",
            "/%zz",
        ] {
            assert_eq!(request_path(bad), None, "{bad}");
        }
        assert_eq!(encode("my page#1.html"), "my%20page%231.html");
        assert_eq!(decode(&encode("é ü")).as_deref(), Some("é ü"));
    }

    #[test]
    fn pages_get_the_reload_script_before_their_end() {
        let page = with_reload("<html><BODY><p>hi</p></BODY></html>");
        let script = page.find("live reload").unwrap();
        assert!(script < page.find("</BODY>").unwrap());
        assert!(with_reload("<p>bare</p>").ends_with("</script>\n"));
        assert_eq!(
            content_type(Path::new("a/b.CSS")),
            "text/css; charset=utf-8"
        );
        assert_eq!(content_type(Path::new("x.bin")), "application/octet-stream");
        assert!(html_escape("<a & \"b\">").contains("&lt;a &amp; &quot;b&quot;&gt;"));
    }

    #[test]
    fn serves_files_lists_folders_and_reloads_on_a_change() {
        let dir = std::env::temp_dir().join(format!("kognit-web-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("docs")).unwrap();
        std::fs::write(dir.join("index.html"), "<body>home</body>").unwrap();
        std::fs::write(dir.join("docs/a.css"), "p{}").unwrap();
        std::fs::write(dir.join(".env"), "SECRET=1").unwrap();
        assert!(looks_like_a_site(&dir));

        let rt = tokio::runtime::Runtime::new().unwrap();
        let server = WebServer::start(&rt, &dir).unwrap();
        let base = server.base_url();
        assert_eq!(
            server.url_for(Some(&dir.join("index.html"))),
            format!("{base}index.html")
        );
        assert_eq!(server.url_for(Some(&dir.join("docs/a.css"))), base);
        let get = |path: &str| {
            let url = format!("{base}{path}");
            rt.block_on(async move {
                let client = reqwest::Client::builder()
                    .redirect(reqwest::redirect::Policy::none())
                    .build()
                    .unwrap();
                let r = client.get(url).send().await.unwrap();
                (r.status().as_u16(), r.text().await.unwrap_or_default())
            })
        };
        let (status, home) = get("");
        assert_eq!(status, 200);
        assert!(
            home.contains("home") && home.contains("live reload"),
            "{home}"
        );
        assert_eq!(get("docs/a.css"), (200, "p{}".to_owned()));
        assert_eq!(get("docs").0, 301, "a folder gets its slash");
        let (_, list) = get("docs/");
        assert!(list.contains("a.css"), "{list}");
        assert_eq!(get(".env").0, 404, "dotfiles are not served");
        assert_eq!(get("missing.html").0, 404);

        // Live reload: the stamp changes when a served file does.
        let (_, before) = get("__kognit/reload");
        assert_eq!(get("__kognit/reload").1, before, "nothing changed yet");
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(dir.join("docs/a.css"), "p{color:red}").unwrap();
        let file = std::fs::File::options()
            .append(true)
            .open(dir.join("docs/a.css"))
            .unwrap();
        // Make sure the time moves even on a coarse clock.
        file.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(2))
            .unwrap();
        assert_ne!(get("__kognit/reload").1, before);

        drop(server);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
