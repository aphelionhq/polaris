//! SSRF guard, ported from upstream `shared/utils/ssrfGuard.js`.
use std::net::IpAddr;

/// False for loopback, private, link-local, CGNAT, metadata, multicast and IPv4-in-IPv6 forms of those.
pub fn public_address(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let o = ip.octets();
            !(ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_unspecified()
                || ip.is_broadcast()
                || o[0] == 0
                || o[0] >= 224
                || (o[0] == 100 && (64..=127).contains(&o[1])))
        }
        IpAddr::V6(ip) => {
            let g = ip.segments();
            let low = std::net::Ipv4Addr::new((g[6] >> 8) as u8, g[6] as u8, (g[7] >> 8) as u8, g[7] as u8);
            // IPv4-mapped, NAT64 64:ff9b::/96 and deprecated IPv4-compatible all embed an IPv4 address.
            if ip.to_ipv4_mapped().is_some()
                || (g[0] == 0x64 && g[1] == 0xff9b && g[2..6] == [0; 4])
                || (g[..6] == [0; 6] && !ip.is_loopback() && !ip.is_unspecified())
            {
                return public_address(low.into());
            }
            !(ip.is_loopback()
                || ip.is_unspecified()
                || ip.is_multicast()
                || (g[0] & 0xfe00) == 0xfc00
                || (g[0] & 0xffc0) == 0xfe80)
        }
    }
}

fn ip_literal(host: &str) -> Option<IpAddr> {
    host.trim_start_matches('[').trim_end_matches(']').parse().ok()
}

/// Upstream `dashboardGuard.isLocalRequest`: loopback TCP peer, no forwarding headers,
/// and a loopback Origin when one is sent. Missing peer info (tests) is never local.
pub fn is_local_request(peer: Option<std::net::SocketAddr>, headers: &axum::http::HeaderMap) -> bool {
    let loopback = |ip: IpAddr| ip.is_loopback() || matches!(ip, IpAddr::V6(v6) if v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback()));
    if !peer.is_some_and(|p| loopback(p.ip())) {
        return false;
    }
    if headers.contains_key("x-forwarded-for") || headers.contains_key("x-real-ip") {
        return false;
    }
    match headers.get("origin").map(|o| o.to_str().ok().and_then(|o| reqwest::Url::parse(o).ok())) {
        None => true,
        Some(Some(u)) => u.host_str().is_some_and(|h| h == "localhost" || ip_literal(h).is_some_and(loopback)),
        Some(None) => false,
    }
}

/// Literal check: scheme, blocked hostnames and IP literals. No DNS.
pub fn literal_ok(url: &reqwest::Url) -> bool {
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    let Some(host) = url.host_str() else { return false };
    if let Some(ip) = ip_literal(host) {
        return public_address(ip);
    }
    let d = host.trim_end_matches('.').to_ascii_lowercase();
    !(matches!(d.as_str(), "localhost" | "ip6-localhost" | "ip6-loopback" | "")
        || [".internal", ".local", ".localhost"].iter().any(|s| d.ends_with(s)))
}

/// Literal check plus DNS: rejects hostnames that resolve to internal addresses.
/// ponytail: DNS rebinding between this check and the fetch is not pinned; pin with
/// `ClientBuilder::resolve_to_addrs` (as validate_node does) if this becomes a concern.
pub async fn url_is_public(raw: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(raw) else { return false };
    if !literal_ok(&url) {
        return false;
    }
    let Some(d) = url.host_str().filter(|h| ip_literal(h).is_none()) else { return true };
    let port = url.port_or_known_default().unwrap_or(443);
    match tokio::net::lookup_host((d, port)).await {
        Ok(addrs) => addrs.into_iter().all(|a| public_address(a.ip())),
        Err(_) => true, // resolution failure: let the fetch fail with its own error, like upstream
    }
}

/// Origin (`scheme://host[:port]`) for HTTP/HTTPS URLs; `None` for invalid or opaque URLs.
pub fn url_origin(raw: &str) -> Option<String> {
    let url = reqwest::Url::parse(raw).ok()?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return None;
    }
    Some(url.origin().ascii_serialization())
}

/// True when `raw`'s origin matches one of `trusted_origins` (e.g. a deployment-configured SearXNG URL).
pub fn is_trusted_origin(raw: &str, trusted_origins: &[String]) -> bool {
    !trusted_origins.is_empty()
        && url_origin(raw).is_some_and(|origin| trusted_origins.iter().any(|t| t == &origin))
}

/// SSRF validation allowing explicit `trusted_origins` and requiring public-only resolution otherwise.
pub async fn assert_allowed_url(raw: &str, trusted_origins: &[String]) -> Result<(), String> {
    if is_trusted_origin(raw, trusted_origins) || url_is_public(raw).await {
        Ok(())
    } else {
        Err("Blocked URL: private or internal network address is not allowed".to_string())
    }
}

/// Perform an HTTP request with SSRF checks on the initial URL and every redirect hop.
/// Redirects out of a trusted origin are still checked against `assert_allowed_url`.
pub async fn send_public(
    client: &reqwest::Client,
    method: reqwest::Method,
    raw_url: &str,
    headers: axum::http::HeaderMap,
    body: Option<Vec<u8>>,
    trusted_origins: &[String],
    max_redirects: usize,
) -> Result<reqwest::Response, String> {
    static NO_REDIRECT_CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    let _ = client;
    let no_redirect = NO_REDIRECT_CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(std::time::Duration::from_millis(crate::config::FETCH_CONNECT_TIMEOUT_MS))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    });

    let mut current = reqwest::Url::parse(raw_url).map_err(|e| format!("Blocked URL: {e}"))?;
    assert_allowed_url(current.as_str(), trusted_origins).await?;
    let mut current_method = method;
    let mut current_body = body;

    for hop in 0..=max_redirects {
        let mut req = no_redirect.request(current_method.clone(), current.clone());
        for (name, val) in &headers {
            if name != reqwest::header::HOST && name != reqwest::header::CONTENT_LENGTH {
                req = req.header(name, val);
            }
        }
        if let Some(b) = &current_body {
            req = req.body(b.clone());
        }
        let resp = no_redirect
            .execute(req.build().map_err(|e| e.to_string())?)
            .await
            .map_err(|e| e.without_url().to_string())?;
        if !resp.status().is_redirection() {
            return Ok(resp);
        }
        let Some(location) = resp
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .filter(|s| !s.is_empty())
        else {
            return Ok(resp);
        };
        if hop >= max_redirects {
            return Err("Blocked URL: too many redirects".to_string());
        }
        let next = current
            .join(location)
            .map_err(|_| "Blocked URL: invalid redirect".to_string())?;
        assert_allowed_url(next.as_str(), trusted_origins).await?;
        if matches!(resp.status().as_u16(), 301..=303) && current_method != reqwest::Method::HEAD {
            current_method = reqwest::Method::GET;
            current_body = None;
        }
        current = next;
    }
    Err("Blocked URL: too many redirects".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_request_rules() {
        let lo: std::net::SocketAddr = "127.0.0.1:5".parse().unwrap();
        let pub_: std::net::SocketAddr = "203.0.113.1:5".parse().unwrap();
        let h = |k: &str, v: &str| { let mut m = axum::http::HeaderMap::new(); m.insert(axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(), v.parse().unwrap()); m };
        assert!(is_local_request(Some(lo), &Default::default()));
        assert!(is_local_request(Some(lo), &h("origin", "http://localhost:20128")));
        assert!(!is_local_request(Some(lo), &h("origin", "https://evil.example")));
        assert!(!is_local_request(Some(lo), &h("x-forwarded-for", "1.2.3.4")));
        assert!(!is_local_request(Some(pub_), &Default::default()));
        assert!(!is_local_request(None, &Default::default()));
    }

    #[tokio::test]
    async fn blocks_internal_forms() {
        for u in [
            "http://localhost/", "http://localhost./", "http://127.0.0.1/", "http://10.1.2.3/",
            "http://169.254.169.254/latest", "http://100.64.0.1/", "http://[::1]/",
            "http://[::ffff:127.0.0.1]/", "http://[::ffff:7f00:1]/", "http://[64:ff9b::a00:1]/",
            "http://[fe80::1]/", "http://[fd00::1]/", "http://foo.internal/", "file:///etc/passwd",
            "http://0.0.0.0/", "http://172.16.5.5/",
        ] {
            assert!(!url_is_public(u).await, "{u} should be blocked");
        }
        assert!(url_is_public("https://1.1.1.1/").await);
        assert!(url_is_public("http://[2606:4700::1111]/").await);
    }

    #[tokio::test]
    async fn trusted_origins_allow_configured_internal_host_but_block_cross_origin_redirects() {
        let secret_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let secret_addr = secret_listener.local_addr().unwrap();
        let trusted_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let trusted_addr = trusted_listener.local_addr().unwrap();

        let app = axum::Router::new()
            .route("/ok", axum::routing::get(|| async { "trusted-ok" }))
            .route("/escape", axum::routing::get(move || async move {
                (
                    axum::http::StatusCode::FOUND,
                    [(axum::http::header::LOCATION, format!("http://{secret_addr}/steal"))],
                )
            }))
            .route("/loop", axum::routing::get(|| async {
                (axum::http::StatusCode::FOUND, [(axum::http::header::LOCATION, "/loop")])
            }));
        let srv = tokio::spawn(async move { axum::serve(trusted_listener, app).await.unwrap() });
        let trusted_url = format!("http://{trusted_addr}/ok");
        let trusted = vec![url_origin(&trusted_url).unwrap()];

        assert!(is_trusted_origin(&trusted_url, &trusted));
        assert!(assert_allowed_url(&trusted_url, &trusted).await.is_ok());
        assert!(assert_allowed_url(&format!("http://{secret_addr}/"), &trusted).await.is_err());

        let client = reqwest::Client::new();
        let ok_res = send_public(
            &client,
            reqwest::Method::GET,
            &trusted_url,
            Default::default(),
            None,
            &trusted,
            5,
        )
        .await
        .unwrap();
        assert_eq!(ok_res.text().await.unwrap(), "trusted-ok");

        let esc_err = send_public(
            &client,
            reqwest::Method::GET,
            &format!("http://{trusted_addr}/escape"),
            Default::default(),
            None,
            &trusted,
            5,
        )
        .await
        .unwrap_err();
        assert!(esc_err.contains("Blocked URL"), "{esc_err}");

        let loop_err = send_public(
            &client,
            reqwest::Method::GET,
            &format!("http://{trusted_addr}/loop"),
            Default::default(),
            None,
            &trusted,
            2,
        )
        .await
        .unwrap_err();
        assert!(loop_err.contains("too many redirects"), "{loop_err}");
        srv.abort();
    }
}
