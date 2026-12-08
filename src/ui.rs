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

const PKG_VERSION: &str = env!("CARGO_PKG_VERSION");

fn apply_replacements(input: &str, pairs: &[(&str, &str)]) -> String {
    let mut out = String::new();
    for (from, to) in pairs {
        let src = if out.is_empty() { input } else { out.as_str() };
        if src.contains(from) {
            out = src.replace(from, to);
        }
    }
    if out.is_empty() {
        input.to_string()
    } else {
        out
    }
}

fn replace_version_after(input: &str, prefix: &str, delimiter: char) -> String {
    if !input.contains(prefix) {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find(prefix) {
        let end_prefix = pos + prefix.len();
        out.push_str(&rest[..end_prefix]);
        let after = &rest[end_prefix..];
        if let Some(delim_pos) = after.find(delimiter) {
            let candidate = &after[..delim_pos];
            if !candidate.is_empty()
                && candidate.len() <= 24
                && candidate
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
            {
                out.push_str(PKG_VERSION);
                rest = &after[delim_pos..];
                continue;
            }
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

fn rewrite_branding_html_or_txt(input: &str) -> String {
    const PAIRS: &[(&str, &str)] = &[
        ("https://github.com/aphelion31/9router", "https://github.com/aphelion31/polaris"),
        ("https://github.com/decolua/9router", "https://github.com/aphelion31/polaris"),
        ("9Router on GitHub", "Polaris on GitHub"),
        ("9Router - Built with Rust", "Polaris - Built with Rust"),
        ("9Router - AI Routing Gateway", "Polaris - AI Routing Gateway"),
        ("How 9Router Works", "How Polaris Works"),
        ("2. 9Router Hub", "2. Polaris Hub"),
        ("9Router Hub", "Polaris Hub"),
        (">9Router<", ">Polaris<"),
        ("alt=\"9Router\"", "alt=\"Polaris\""),
        ("\\\"alt\\\":\\\"9Router\\\"", "\\\"alt\\\":\\\"Polaris\\\""),
        ("\"children\":\"9Router\"", "\"children\":\"Polaris\""),
        ("\\\"children\\\":\\\"9Router\\\"", "\\\"children\\\":\\\"Polaris\\\""),
        ("\"name\":\"9Router\"", "\"name\":\"Polaris\""),
        ("\\\"name\\\":\\\"9Router\\\"", "\\\"name\\\":\\\"Polaris\\\""),
    ];
    let out = apply_replacements(input, PAIRS);
    let out = replace_version_after(&out, ">v<!-- -->", '<');
    let out = replace_version_after(&out, "\"version\":\"", '"');
    replace_version_after(&out, "\\\"version\\\":\\\"", '\\')
}

fn rewrite_branding_js(input: &str) -> String {
    const PAIRS: &[(&str, &str)] = &[
        ("https://github.com/aphelion31/9router", "https://github.com/aphelion31/polaris"),
        ("https://github.com/decolua/9router", "https://github.com/aphelion31/polaris"),
        ("9Router on GitHub", "Polaris on GitHub"),
        ("9Router - Built with Rust", "Polaris - Built with Rust"),
        ("9Router - AI Routing Gateway", "Polaris - AI Routing Gateway"),
        ("How 9Router Works", "How Polaris Works"),
        ("2. 9Router Hub", "2. Polaris Hub"),
        ("9Router Hub", "Polaris Hub"),
        ("name:\"9Router\"", "name:\"Polaris\""),
        ("name:'9Router'", "name:'Polaris'"),
        ("alt:\"9Router\"", "alt:\"Polaris\""),
        ("alt:'9Router'", "alt:'Polaris'"),
        ("children:\"9Router\"", "children:\"Polaris\""),
        ("children:'9Router'", "children:'Polaris'"),
        (
            r###"(0,a.jsxs)("div",{className:"flex flex-col gap-1.5",children:[(0,a.jsxs)("div",{className:"flex justify-between text-xs text-text-muted",children:[(0,a.jsx)("span",{children:"Disk /"}),(0,a.jsx)("span",{children:y.disk?`${u(y.disk.usedBytes)} / ${u(y.disk.totalBytes)}${null!==$?` (${$.toFixed(0)}%)`:""}`:"—"})]}),(0,a.jsx)(f,{pct:$})]})"###,
            r###"(0,a.jsx)(a.Fragment,{children:(Array.isArray(y?.disks)&&y.disks.length?y.disks:[{mount:"/",...(y?.disk||{})}]).map((e,t)=>{let s=e&&e.totalBytes?e.usedBytes/e.totalBytes*100:null;return(0,a.jsxs)("div",{className:"flex flex-col gap-1.5",children:[(0,a.jsxs)("div",{className:"flex justify-between text-xs text-text-muted",children:[(0,a.jsx)("span",{children:`Disk ${e.mount||"/"}`}),(0,a.jsx)("span",{children:e&&e.totalBytes?`${u(e.usedBytes)} / ${u(e.totalBytes)}${null!==s?` (${s.toFixed(0)}%)`:""}`:"—"})]}),(0,a.jsx)(f,{pct:s})]},e.mount||t)})})"###,
        ),
    ];
    let out = apply_replacements(input, PAIRS);
    replace_version_after(&out, "Built with Rust\",version:\"", '"')
}

pub async fn serve(root: &Path, path: &str, dashboard: bool) -> Response {
    let Some(file) = resolve(root, path).or_else(|| Some(root.join("404.html")).filter(|p| p.is_file())) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let status = if file.ends_with("404.html") && !path.trim_matches('/').eq("404") { StatusCode::NOT_FOUND } else { StatusCode::OK };
    match tokio::fs::read(&file).await {
        Ok(mut bytes) => {
            let ct = content_type(&file);
            let mut js_rewritten = false;
            if status == StatusCode::OK {
                if ct.starts_with("text/html") {
                    if let Ok(text) = std::str::from_utf8(&bytes) {
                        let rewritten = rewrite_branding_html_or_txt(text);
                        if rewritten != text {
                            bytes = rewritten.into_bytes();
                        }
                    }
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
                } else if ct.starts_with("text/plain")
                    && file.extension().and_then(|e| e.to_str()) == Some("txt")
                {
                    if let Ok(text) = std::str::from_utf8(&bytes) {
                        let rewritten = rewrite_branding_html_or_txt(text);
                        if rewritten != text {
                            bytes = rewritten.into_bytes();
                        }
                    }
                } else if ct.starts_with("application/javascript") {
                    if let Ok(text) = std::str::from_utf8(&bytes) {
                        let rewritten = rewrite_branding_js(text);
                        if rewritten != text {
                            bytes = rewritten.into_bytes();
                            js_rewritten = true;
                        }
                    }
                }
            }
            // Hashed build assets never change unless rewritten at serve time; everything else revalidates after deploys.
            let cache = if js_rewritten {
                "public, no-cache"
            } else if path.starts_with("/_next/static/") {
                "public, max-age=31536000, immutable"
            } else if path.starts_with("/providers/") && ct.starts_with("image/") {
                "public, max-age=86400"
            } else if dashboard {
                "private, no-cache"
            } else {
                "no-cache"
            };
            (
                status,
                [
                    (header::CONTENT_TYPE, HeaderValue::from_static(ct)),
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

    #[tokio::test]
    async fn serve_rewrites_9router_branding_in_html_rsc_and_js_chunks() {
        let root = std::env::temp_dir().join(format!("pls-ui-brand-{}", std::process::id()));
        let dash = root.join("dashboard/index.html");
        let rsc = root.join("dashboard/index.txt");
        let rewritten_chunk = root.join("_next/static/chunks/app/layout-abc.js");
        let clean_chunk = root.join("_next/static/chunks/vendor-xyz.js");
        std::fs::create_dir_all(dash.parent().unwrap()).unwrap();
        std::fs::create_dir_all(rewritten_chunk.parent().unwrap()).unwrap();

        std::fs::write(
            &dash,
            "<html><head><title>9Router - Built with Rust</title></head><body><h1>9Router</h1><span class=\"text-xs text-text-muted\">v<!-- -->0.2.1</span><a href=\"https://github.com/aphelion31/9router\">9Router on GitHub</a><script>self.__next_f.push([1,\"{\\\"name\\\":\\\"9Router\\\",\\\"version\\\":\\\"0.2.1\\\"}\"])</script></body></html>",
        )
        .unwrap();
        std::fs::write(
            &rsc,
            "0:[\"$\",\"div\",null,{\"children\":\"9Router\",\"repo\":\"https://github.com/aphelion31/9router\",\"version\":\"0.2.1\"}]",
        )
        .unwrap();
        std::fs::write(
            &rewritten_chunk,
            "const cfg={name:\"9Router\",description:\"AI routing gateway. Built with Rust\",version:\"0.2.1\"};const sig=\"X-9Router-Signature\";const flag=l.has9Router;const ext=\"9Router for Github Copilot\";",
        )
        .unwrap();
        std::fs::write(&clean_chunk, "const ok=1;const sig=\"X-9Router-Signature\";").unwrap();

        let html_resp = serve(&root, "/dashboard", true).await;
        let html_body = axum::body::to_bytes(html_resp.into_body(), 1_000_000).await.unwrap();
        let html = std::str::from_utf8(&html_body).unwrap();
        assert!(html.contains("<title>Polaris - Built with Rust</title>"));
        assert!(html.contains(">Polaris</h1>"));
        assert!(html.contains(&format!("v<!-- -->{}</span>", PKG_VERSION)));
        assert!(html.contains("https://github.com/aphelion31/polaris"));
        assert!(html.contains("Polaris on GitHub"));
        assert!(html.contains(&format!("\\\"name\\\":\\\"Polaris\\\",\\\"version\\\":\\\"{}\\\"", PKG_VERSION)));
        assert!(!html.contains("9Router"));

        let rsc_resp = serve(&root, "/dashboard/index.txt", true).await;
        let rsc_body = axum::body::to_bytes(rsc_resp.into_body(), 1_000_000).await.unwrap();
        let rsc_str = std::str::from_utf8(&rsc_body).unwrap();
        assert!(rsc_str.contains("\"children\":\"Polaris\""));
        assert!(rsc_str.contains("https://github.com/aphelion31/polaris"));
        assert!(rsc_str.contains(&format!("\"version\":\"{}\"", PKG_VERSION)));
        assert!(!rsc_str.contains("9Router"));

        let js_resp = serve(&root, "/_next/static/chunks/app/layout-abc.js", false).await;
        assert_eq!(js_resp.headers().get(header::CACHE_CONTROL).unwrap(), "public, no-cache");
        let js_body = axum::body::to_bytes(js_resp.into_body(), 1_000_000).await.unwrap();
        let js_str = std::str::from_utf8(&js_body).unwrap();
        assert!(js_str.contains(&format!(
            "name:\"Polaris\",description:\"AI routing gateway. Built with Rust\",version:\"{}\"",
            PKG_VERSION
        )));
        assert!(js_str.contains("X-9Router-Signature"));
        assert!(js_str.contains("l.has9Router"));
        assert!(js_str.contains("9Router for Github Copilot"));

        let clean_resp = serve(&root, "/_next/static/chunks/vendor-xyz.js", false).await;
        assert_eq!(
            clean_resp.headers().get(header::CACHE_CONTROL).unwrap(),
            "public, max-age=31536000, immutable"
        );

        std::fs::remove_dir_all(&root).ok();
    }

    #[tokio::test]
    async fn serve_rewrites_dashboard_disk_widget_for_multi_partitions() {
        let root = std::env::temp_dir().join(format!("pls-ui-disks-{}", std::process::id()));
        let chunk = root.join("_next/static/chunks/app/(dashboard)/dashboard/page-cbd9f375bbd9a68c.js");
        std::fs::create_dir_all(chunk.parent().unwrap()).unwrap();
        std::fs::write(
            &chunk,
            r###"x=y.disk,(0,a.jsxs)("div",{className:"flex flex-col gap-1.5",children:[(0,a.jsxs)("div",{className:"flex justify-between text-xs text-text-muted",children:[(0,a.jsx)("span",{children:"Disk /"}),(0,a.jsx)("span",{children:y.disk?`${u(y.disk.usedBytes)} / ${u(y.disk.totalBytes)}${null!==$?` (${$.toFixed(0)}%)`:""}`:"—"})]}),(0,a.jsx)(f,{pct:$})]})"###,
        )
        .unwrap();

        let resp = serve(&root, "/_next/static/chunks/app/(dashboard)/dashboard/page-cbd9f375bbd9a68c.js", false).await;
        assert_eq!(resp.headers().get(header::CACHE_CONTROL).unwrap(), "public, no-cache");
        let body = axum::body::to_bytes(resp.into_body(), 1_000_000).await.unwrap();
        let js = std::str::from_utf8(&body).unwrap();
        assert!(js.contains("Array.isArray(y?.disks)"));
        assert!(js.contains("Disk ${e.mount||\"/\"}"));
        assert!(!js.contains("children:\"Disk /\""));

        std::fs::remove_dir_all(&root).ok();
    }
}
