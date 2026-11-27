//! Serves the upstream Next.js dashboard as a static export (`next build`, `output: "export"`).
//! The UI is byte-identical to Node; only the backend behind `/api/*` is Rust.
//! Dynamic routes are prerendered once under a `_` placeholder; the page reads real params from the URL.
use axum::{
    body::Body,
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use std::path::{Component, Path, PathBuf};

/// `UI_DIR` env var, set when the export directory exists.
pub fn dir() -> Option<PathBuf> {
    let d = PathBuf::from(std::env::var("UI_DIR").ok()?);
    d.join("index.html").is_file().then_some(d)
}

// Prefix, number of dynamic segments. Longest prefix first.
const DYNAMIC: &[(&str, usize)] = &[
    ("dashboard/media-providers/combo/", 1),
    ("dashboard/media-providers/", 2),
    ("dashboard/providers/", 1),
    ("dashboard/cli-tools/", 1),
];

/// Maps a request path to a file inside the export, or None.
pub fn resolve(root: &Path, path: &str) -> Option<PathBuf> {
    // Export dirs contain literal brackets/parens (e.g. `providers/[id]`, `(dashboard)`).
    let decoded = percent_decode(path)?;
    let rel = decoded.trim_start_matches('/').trim_end_matches('/');
    if Path::new(rel).components().any(|c| !matches!(c, Component::Normal(_))) {
        return None;
    }
    let direct = |r: &str| -> Option<PathBuf> {
        let p = root.join(r);
        if p.is_file() {
            return Some(p);
        }
        let idx = p.join("index.html");
        if idx.is_file() {
            return Some(idx);
        }
        let html = root.join(format!("{r}.html"));
        html.is_file().then_some(html)
    };
    if let Some(p) = direct(rel) {
        return Some(p);
    }
    for (prefix, n) in DYNAMIC {
        if let Some(rest) = rel.strip_prefix(prefix) {
            let segs: Vec<&str> = rest.split('/').collect();
            // Placeholder page plus any trailing RSC file (e.g. `index.txt`, `__next.*.txt`).
            let take = segs.len().min(*n);
            if take == 0 {
                continue;
            }
            let mut parts = vec!["_"; take];
            parts.extend_from_slice(&segs[take..]);
            if let Some(p) = direct(&format!("{prefix}{}", parts.join("/"))) {
                return Some(p);
            }
        }
    }
    None
}

fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 3 <= b.len() {
            out.push(u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).ok()?, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn content_type(p: &Path) -> &'static str {
    match p.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "webmanifest" => "application/json",
        "txt" => "text/plain; charset=utf-8",
        "md" => "text/markdown; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "webp" => "image/webp",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        _ => "application/octet-stream",
    }
}

pub async fn serve(root: &Path, path: &str, dashboard: bool) -> Response {
    let Some(file) = resolve(root, path).or_else(|| Some(root.join("404.html")).filter(|p| p.is_file())) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let status = if file.ends_with("404.html") && !path.trim_matches('/').eq("404") { StatusCode::NOT_FOUND } else { StatusCode::OK };
    match tokio::fs::read(&file).await {
        Ok(mut bytes) => {
            if status == StatusCode::OK && content_type(&file).starts_with("text/html") {
                let theme_link = b"<link rel=\"stylesheet\" href=\"/dashboard/polaris-theme.css\">";
                if let Some(index) = bytes.windows(7).rposition(|part| part.eq_ignore_ascii_case(b"</head>")) {
                    bytes.splice(index..index, theme_link.iter().copied());
                } else {
                    bytes.splice(0..0, theme_link.iter().copied());
                }
                let mut scripts = Vec::new();
                if dashboard {
                    scripts.extend_from_slice(b"<script defer src=\"/dashboard/session.js\"></script>");
                }
                scripts.extend_from_slice(b"<script defer src=\"/dashboard/polaris-brand.js\"></script>");
                if let Some(index) = bytes.windows(7).rposition(|part| part.eq_ignore_ascii_case(b"</body>")) {
                    bytes.splice(index..index, scripts.iter().copied());
                } else {
                    bytes.extend_from_slice(&scripts);
                }
            }
            // Hashed build assets never change; everything else must revalidate after deploys.
            let cache = if path.starts_with("/_next/static/") {
                "public, max-age=31536000, immutable"
            } else if path.starts_with("/providers/") && content_type(&file).starts_with("image/") {
                "public, max-age=86400"
            } else if dashboard {
                "private, no-cache"
            } else {
                "no-cache"
            };
            (
                status,
                [
                    (header::CONTENT_TYPE, HeaderValue::from_static(content_type(&file))),
                    (header::CACHE_CONTROL, HeaderValue::from_static(cache)),
                ],
                Body::from(bytes),
            )
                .into_response()
        }
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_static_dynamic_and_rejects_traversal() {
        let root = std::env::temp_dir().join(format!("nr-ui-{}", std::process::id()));
        for f in [
            "index.html",
            "dashboard/index.html",
            "dashboard/providers/index.html",
            "dashboard/providers/_/index.html",
            "dashboard/providers/_/index.txt",
            "dashboard/media-providers/_/_/index.html",
            "_next/static/a.js",
        ] {
            let p = root.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, "x").unwrap();
        }
        let r = |p: &str| resolve(&root, p).map(|f| f.strip_prefix(&root).unwrap().to_string_lossy().into_owned());
        assert_eq!(r("/dashboard").as_deref(), Some("dashboard/index.html"));
        assert_eq!(r("/dashboard/providers/").as_deref(), Some("dashboard/providers/index.html"));
        assert_eq!(r("/dashboard/providers/claude").as_deref(), Some("dashboard/providers/_/index.html"));
        assert_eq!(r("/dashboard/providers/claude/index.txt").as_deref(), Some("dashboard/providers/_/index.txt"));
        assert_eq!(r("/dashboard/media-providers/image/dall-e").as_deref(), Some("dashboard/media-providers/_/_/index.html"));
        assert_eq!(r("/_next/static/a.js").as_deref(), Some("_next/static/a.js"));
        assert_eq!(r("/dashboard/providers/%5Bid%5D/index.txt").as_deref(), Some("dashboard/providers/_/index.txt"));
        assert_eq!(r("/../etc/passwd"), None);
        assert_eq!(r("/%2e%2e/etc/passwd"), None);
        assert_eq!(r("/dashboard/nope"), None);
        std::fs::remove_dir_all(&root).ok();
    }

    #[tokio::test]
    async fn serve_injects_polaris_theme_and_branding_into_html() {
        let root = std::env::temp_dir().join(format!("pls-ui-inject-{}", std::process::id()));
        let p = root.join("dashboard/index.html");
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, "<html><head></head><body><h1>ok</h1></body></html>").unwrap();
        let resp = serve(&root, "/dashboard", true).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let body = axum::body::to_bytes(resp.into_body(), 1_000_000).await.unwrap();
        let html = std::str::from_utf8(&body).unwrap();
        assert!(html.contains("/dashboard/polaris-theme.css"));
        assert!(html.contains("/dashboard/session.js"));
        assert!(html.contains("/dashboard/polaris-brand.js"));
        std::fs::remove_dir_all(&root).ok();
    }
}
