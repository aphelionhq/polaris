use crate::{
    api::executor::HttpExecutor,
    dashboard,
    handlers::{
        BoxFuture, Credentials,
        chat::{self, ChatHooks, UsageRecord},
    },
};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, OriginalUri, Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

pub(crate) fn shutdown_notify() -> &'static tokio::sync::Notify {
    static SHUTDOWN: std::sync::OnceLock<tokio::sync::Notify> = std::sync::OnceLock::new();
    SHUTDOWN.get_or_init(tokio::sync::Notify::new)
}

#[derive(Clone)]
pub(crate) struct AppState {
    pub(crate) db: PgPool,
    pub(crate) executor: Arc<HttpExecutor>,
    pub(crate) jwt_secret: Option<Vec<u8>>,
}

impl AppState {
    pub(crate) fn new(db: PgPool, executor: Arc<HttpExecutor>, jwt_secret: Option<Vec<u8>>) -> Self {
        Self { db, executor, jwt_secret }
    }
}

pub fn router(db: PgPool) -> Router {
    let secret = std::env::var("JWT_SECRET")
        .ok()
        .or_else(|| {
            std::env::var("DATA_DIR")
                .ok()
                .or_else(|| std::env::var("HOME").ok().map(|h| format!("{h}/.9router")))
                .and_then(|d| std::fs::read_to_string(format!("{d}/jwt-secret")).ok())
        })
        .map(|s| s.trim().as_bytes().to_vec());
    let (router, db) = make_router_with_db(db, secret);
    crate::api::routes::mgmt_settings::start_auto_backup(db.clone());
    crate::api::routes::mgmt_settings::start_maintenance(db);
    crate::api::routes::mgmt_models::start_catalog_sync();
    router
}

#[cfg(test)]
fn make_router(db: PgPool, jwt_secret: Option<Vec<u8>>) -> Router {
    make_router_with_db(db, jwt_secret).0
}

/// Any management write can change the `/v1/models` set (connections, combos, aliases, keys,
/// disabled and custom models). Clear the list cache on every non-read call.
async fn invalidate_models_cache_on_write(request: axum::extract::Request, next: Next) -> Response {
    let write = !matches!(*request.method(), axum::http::Method::GET | axum::http::Method::HEAD | axum::http::Method::OPTIONS);
    let response = next.run(request).await;
    if write {
        crate::services::models_list_cache::invalidate();
    }
    response
}

/// Builds the router around a shared DB pool. The pool lets tests inspect rows.
fn make_router_with_db(
    db: PgPool,
    jwt_secret: Option<Vec<u8>>,
) -> (Router, PgPool) {
    let client = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_millis(crate::config::FETCH_CONNECT_TIMEOUT_MS))
        .pool_idle_timeout(std::time::Duration::from_millis(
            crate::config::fetch_keepalive_timeout_ms(),
        ))
        .build()
        .expect("valid HTTP client");
    let state = AppState::new(
        db.clone(),
        Arc::new(HttpExecutor::new(client, db.clone())),
        jwt_secret,
    );
    let management = Router::new()
        .route("/api/auth/session", get(session_status))
        .route("/api/usage", get(usage))
        .merge(crate::api::routes::management())
        .route_layer(middleware::from_fn(invalidate_models_cache_on_write))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            dashboard_auth,
        ));
    const MAX_V1_BODY_BYTES: usize = 64 * 1024 * 1024;
    let v1 = Router::new()
        .route("/v1/chat/completions", post(completion))
        .route("/v1/messages", post(completion))
        .route("/v1/responses", post(completion))
        .route("/v1", get(models).options(models_preflight))
        .route("/v1/models", get(models).options(models_preflight))
        .route("/v1beta/models/{*path}", post(gemini))
        .merge(crate::api::routes::v1())
        .layer(DefaultBodyLimit::max(MAX_V1_BODY_BYTES))
        .route_layer(middleware::from_fn_with_state(state.clone(), api_auth));
    let dashboard_pages = Router::new()
        .route("/dashboard", get(dashboard::overview_page))
        .route("/dashboard/endpoint", get(dashboard::endpoint_page))
        .route("/dashboard/providers", get(dashboard::providers_page))
        .route("/dashboard/providers/new", get(dashboard::providers_new_page))
        .route("/dashboard/providers/{id}", get(dashboard::provider_detail_page))
        .route("/dashboard/combos", get(dashboard::combos_page))
        .route("/dashboard/usage", get(dashboard::usage_page))
        .route("/dashboard/settings/pricing", get(dashboard::pricing_page))
        .route("/dashboard/quota", get(dashboard::quota_page))
        .route("/dashboard/token-saver", get(dashboard::token_saver_page))
        .route("/dashboard/prompt-injection", get(dashboard::prompt_injection_page))
        .route("/dashboard/profile", get(dashboard::profile_page))
        .route("/dashboard/skills", get(dashboard::skills_page))
        .route("/dashboard/pxpipe", get(dashboard::pxpipe_page))
        .route("/dashboard/proxy-pools", get(dashboard::proxy_pools_page))
        .route("/dashboard/mitm", get(dashboard::mitm_page))
        .route("/dashboard/automation", get(dashboard::automation_page))
        .route("/dashboard/cli-tools", get(dashboard::cli_tools_page))
        .route("/dashboard/cli-tools/{toolId}", get(dashboard::cli_tool_detail_page))
        .route("/dashboard/basic-chat", get(dashboard::basic_chat_page))
        .route("/dashboard/console-log", get(dashboard::console_log_page))
        .route("/dashboard/translator", get(dashboard::translator_page))
        .route("/dashboard/media-providers/web", get(dashboard::media_web_page))
        .route("/dashboard/media-providers/combo/{id}", get(dashboard::media_combo_detail_page))
        .route("/dashboard/media-providers/{kind}", get(dashboard::media_kind_page))
        .route("/dashboard/media-providers/{kind}/{id}", get(dashboard::media_detail_page))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            dashboard_page_auth,
        ));
    let base = Router::new()
        .route("/dashboard/session.js", get(dashboard::session_js))
        .route("/dashboard/polaris-theme.css", get(dashboard::polaris_theme_css))
        .route("/dashboard/polaris-brand.js", get(dashboard::polaris_brand_js))
        .route("/favicon.svg", get(dashboard::favicon))
        .route("/favicon.ico", get(dashboard::favicon_ico))
        .merge(crate::api::routes::public())
        .merge(management)
        .merge(v1);
    // UI_DIR set: serve the upstream Next.js static export (identical UI to Node). Else legacy pages.
    let router = match crate::ui::dir() {
        Some(root) => base
            .route("/", get(|| async { Redirect::to("/dashboard") }))
            .fallback(move |State(s): State<AppState>, req: axum::extract::Request| {
                let root = root.clone();
                async move { upstream_ui(&root, &s, req).await }
            })
            .with_state(state),
        None => base
            .route("/", get(|| async { Redirect::to("/dashboard") }))
            .route("/login", get(dashboard::login_page))
            .route("/landing", get(dashboard::landing_page))
            .route("/callback", get(dashboard::callback_page))
            .route("/dashboard/style.css", get(dashboard::style_css))
            .route("/dashboard/app.js", get(dashboard::app_js))
            .route("/providers/{file}", get(dashboard::provider_icon))
            .merge(dashboard_pages)
            .with_state(state),
    };
    // Router::layer runs after route matching, so rewrite in an outer service instead.
    let router = Router::new().fallback_service(tower::ServiceExt::map_request(router, rewrite_uri));
    (router, db)
}

async fn dashboard_tunnel_blocked(s: &AppState, headers: &HeaderMap, uri: &axum::http::Uri) -> bool {
    let Ok(settings) = crate::db::settings_get(&s.db).await else {
        return true;
    };
    if settings["tunnelDashboardAccess"] == true {
        return false;
    }
    // ponytail: match configured tunnel hosts as Pro does; proxies must preserve Host.
    let host = uri.authority().cloned().or_else(|| {
        headers.get(header::HOST)?.to_str().ok()?.parse::<axum::http::uri::Authority>().ok()
    });
    host.is_some_and(|host| ["tunnelUrl", "tailscaleUrl"].iter().any(|key| {
        settings[*key].as_str().and_then(|url| reqwest::Url::parse(url).ok())
            .and_then(|url| url.host_str().map(|h| h.eq_ignore_ascii_case(host.host()))) == Some(true)
    }))
}

/// Static upstream UI. `/dashboard*` needs a session cookie, as the Node dashboard does.
async fn upstream_ui(root: &std::path::Path, s: &AppState, req: axum::extract::Request) -> Response {
    if req.method() != axum::http::Method::GET && req.method() != axum::http::Method::HEAD {
        return StatusCode::NOT_FOUND.into_response();
    }
    let path = req.uri().path();
    if path.starts_with("/api/") || path.starts_with("/v1") {
        return (StatusCode::NOT_FOUND, Json(json!({"error":"Not found"}))).into_response();
    }
    let gated = path == "/dashboard" || path.starts_with("/dashboard/");
    if gated && (dashboard_tunnel_blocked(s, req.headers(), req.uri()).await
        || !has_valid_auth_cookie(req.headers(), s.jwt_secret.as_deref())) {
        return Redirect::to("/login").into_response();
    }
    crate::ui::serve(root, path, gated).await
}

/// Mirrors upstream `next.config.mjs` rewrites plus the native `/api/v1*` paths Next.js serves.
fn rewrite_path(path: &str) -> Option<String> {
    let tail = |p: &str| path.strip_prefix(p).filter(|t| t.is_empty() || t.starts_with('/'));
    if let Some(t) = tail("/api/v1beta") {
        return Some(format!("/v1beta{t}"));
    }
    if let Some(t) = tail("/api/v1") {
        return Some(format!("/v1{t}"));
    }
    if let Some(t) = tail("/v1/v1") {
        return Some(format!("/v1{t}"));
    }
    if tail("/codex").is_some() || path == "/responses" {
        return Some("/v1/responses".into());
    }
    if path == "/systemone" {
        return Some("/v1/systemone".into());
    }
    None
}

/// Upstream accountFallback.js formatRetryAfter: "reset after 1h 2m 3s".
fn format_retry_after(total: u64) -> String {
    if total == 0 { return "reset after 0s".into(); }
    let (h, m, s) = (total / 3600, total % 3600 / 60, total % 60);
    let mut parts = Vec::new();
    if h > 0 { parts.push(format!("{h}h")); }
    if m > 0 { parts.push(format!("{m}m")); }
    if s > 0 || parts.is_empty() { parts.push(format!("{s}s")); }
    format!("reset after {}", parts.join(" "))
}

#[test]
fn format_retry_after_matches_upstream() {
    assert_eq!(format_retry_after(0), "reset after 0s");
    assert_eq!(format_retry_after(102), "reset after 1m 42s");
    assert_eq!(format_retry_after(3600), "reset after 1h");
}

fn rewrite_uri(mut req: axum::extract::Request) -> axum::extract::Request {
    if let Some(path) = rewrite_path(req.uri().path()) {
        let pq = match req.uri().query() {
            Some(q) => format!("{path}?{q}"),
            None => path,
        };
        let mut parts = req.uri().clone().into_parts();
        if let Ok(pq) = pq.parse() {
            parts.path_and_query = Some(pq);
            if let Ok(uri) = axum::http::Uri::from_parts(parts) {
                *req.uri_mut() = uri;
            }
        }
    }
    req
}

fn unauthorized() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({"error":"Unauthorized"})),
    )
        .into_response()
}
fn has_valid_auth_cookie(headers: &HeaderMap, secret: Option<&[u8]>) -> bool {
    let token = headers
        .get("cookie")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| {
            v.split(';')
                .map(str::trim)
                .find_map(|c| c.strip_prefix("auth_token="))
        });
    token.zip(secret).is_some_and(|(token, secret)| {
        let parts: Vec<_> = token.split('.').collect();
        if parts.len() != 3 {
            return false;
        }
        let header: Value = URL_SAFE_NO_PAD
            .decode(parts[0])
            .ok()
            .and_then(|v| serde_json::from_slice(&v).ok())
            .unwrap_or(Value::Null);
        let payload: Value = URL_SAFE_NO_PAD
            .decode(parts[1])
            .ok()
            .and_then(|v| serde_json::from_slice(&v).ok())
            .unwrap_or(Value::Null);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        header["alg"] == "HS256"
            && payload["exp"].as_u64().is_some_and(|exp| exp > now)
            && URL_SAFE_NO_PAD.decode(parts[2]).ok().is_some_and(|sig| {
                ring::hmac::verify(
                    &ring::hmac::Key::new(ring::hmac::HMAC_SHA256, secret),
                    format!("{}.{}", parts[0], parts[1]).as_bytes(),
                    &sig,
                )
                .is_ok()
            })
    })
}
/// Upstream dashboardGuard LOCAL_ONLY_PATHS: spawn-capable / host-secret routes answer only to a
/// browser on the host itself (loopback peer, no proxy headers, loopback Origin) with a valid session.
const LOCAL_ONLY_PATHS: &[&str] = &[
    "/api/cli-tools/cowork-settings", "/api/cli-tools/antigravity-mitm", "/api/mcp/",
    "/api/tunnel/tailscale-install", "/api/tunnel/tailscale-enable", "/api/tunnel/tailscale-disable",
    "/api/tunnel/tailscale-check", "/api/tunnel/enable", "/api/tunnel/disable",
    "/api/oauth/cursor/auto-import", "/api/oauth/kiro/auto-import", "/api/oauth/zed/auto-import",
    "/api/oauth/minimax-code/lease", "/api/oauth/minimax-code-global/lease",
    "/api/auth/reset-password", "/api/headroom/start", "/api/headroom/stop", "/api/headroom/proxy",
];

async fn session_status() -> impl IntoResponse {
    ([(header::CACHE_CONTROL, "no-store")], StatusCode::NO_CONTENT)
}

async fn dashboard_auth(
    State(s): State<AppState>,
    request: axum::extract::Request,
    next: Next,
) -> Response {
    let path = request.uri().path();
    if LOCAL_ONLY_PATHS.iter().any(|p| path.starts_with(p)) {
        let peer = request.extensions().get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|c| c.0);
        if !crate::ssrf::is_local_request(peer, request.headers()) {
            return (StatusCode::FORBIDDEN, Json(json!({"error": "Local only: CLI token required"}))).into_response();
        }
    }
    if !has_valid_auth_cookie(request.headers(), s.jwt_secret.as_deref()) {
        return unauthorized();
    }
    next.run(request).await
}
async fn dashboard_page_auth(
    State(s): State<AppState>,
    request: axum::extract::Request,
    next: Next,
) -> Response {
    if dashboard_tunnel_blocked(&s, request.headers(), request.uri()).await
        || !has_valid_auth_cookie(request.headers(), s.jwt_secret.as_deref()) {
        return Redirect::to("/login").into_response();
    }
    next.run(request).await
}

async fn quota_verdict(pool: &PgPool, key_id: &str, key: &str) -> Option<Value> {
    let raw = crate::db::kv_get(pool, "keyQuotas", key_id).await.ok()??;
    let q: Value = serde_json::from_str(&raw).ok()?;
    if q["enabled"] == false { return None; }
    let limit = q["limit"].as_i64().filter(|n| *n > 0)?;
    let hours = q["windowHours"].as_i64().filter(|h| [24, 168, 720].contains(h)).unwrap_or(24);
    let cutoff = crate::db::iso_offset_secs(-(hours * 3600));
    let (used, cost): (i64, f64) = sqlx::query_as(
        "SELECT COALESCE(SUM(COALESCE(promptTokens,0)+COALESCE(completionTokens,0)),0)::bigint, COALESCE(SUM(cost),0)::double precision FROM usageHistory WHERE (apiKey = $1 OR apiKey = $2) AND timestamp >= $3",
    )
    .bind(key_id)
    .bind(key)
    .bind(&cutoff)
    .fetch_one(pool)
    .await
    .ok()?;
    let cost_limit = q["costLimit"].as_f64().filter(|n| *n > 0.0);
    let cost_blocked = used < limit && cost_limit.is_some_and(|n| cost >= n);
    if used < limit && !cost_blocked { return None; }
    let name: Option<String> = sqlx::query_scalar("SELECT name FROM apiKeys WHERE id = $1")
        .bind(key_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();
    Some(json!({"keyName":name,"used":used,"limit":limit,"windowHours":hours,"costBlocked":cost_blocked,"costUsed":if cost_blocked { Some(cost) } else { None },"costLimit":cost_limit}))
}

async fn api_auth(
    State(s): State<AppState>,
    mut request: axum::extract::Request,
    next: Next,
) -> Response {
    if request.method() == axum::http::Method::OPTIONS
        && (matches!(request.uri().path(), "/v1" | "/v1/models" | "/v1/api/chat")
            || request.uri().path().starts_with("/v1/models/"))
    {
        return next.run(request).await;
    }
    let headers = request.headers();
    let key = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .or_else(|| {
            headers
                .get("x-api-key")
                .or_else(|| headers.get("x-goog-api-key"))
                .and_then(|v| v.to_str().ok())
        });
    let Some(key_str) = key else {
        return unauthorized();
    };
    let row: Option<(
        i64,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<f64>,
        Option<String>,
    )> = sqlx::query_as(
        "SELECT COALESCE(accessRestricted,0)::bigint, id, name, expiresAt, accessAllow, limitType, limitValue, limitReset
         FROM apiKeys WHERE key = $1 AND isActive = 1",
    )
    .bind(key_str)
    .fetch_optional(&s.db)
    .await
    .ok()
    .flatten();
    let Some((restricted, key_id, key_name, expires_at, allow, limit_type, limit_value, limit_reset)) = row else {
        return unauthorized();
    };
    let raw_key = key_str.to_owned();
    let key_label = key_name.as_deref().filter(|n| !n.is_empty()).unwrap_or(&key_id);
    if crate::services::key_limits::is_key_expired(expires_at.as_deref(), chrono::Utc::now()) {
        let exp_str = expires_at.as_deref().unwrap_or("");
        return (
            StatusCode::UNAUTHORIZED,
            [
                (header::ACCESS_CONTROL_ALLOW_ORIGIN, axum::http::HeaderValue::from_static("*")),
                (header::HeaderName::from_static("x-should-retry"), axum::http::HeaderValue::from_static("false")),
            ],
            Json(json!({
                "type": "error",
                "error": {
                    "type": "authentication_error",
                    "code": "key_expired",
                    "message": format!("API key \"{key_label}\" expired at {exp_str}.")
                }
            })),
        )
            .into_response();
    }
    let req_path = request.uri().path().to_owned();
    let skip_over_limit = request.method() == axum::http::Method::GET
        && (req_path.starts_with("/v1/models") || req_path.starts_with("/v1/usage") || req_path == "/v1");
    if !skip_over_limit
        && let Some(lim) = crate::services::key_limits::limit_from_columns(
            limit_type,
            limit_value,
            limit_reset,
        )
    {
        let (cost_used, tokens_used) =
            crate::db::api_key_period_usage(&s.db, &key_id, &raw_key, &lim.reset).await;
        let used = if lim.kind == "usd" { cost_used } else { tokens_used as f64 };
        if used >= lim.value {
            let period = if lim.reset == "never" { "total" } else { lim.reset.as_str() };
            let fmt_limit = crate::services::key_limits::format_limit_amount(&lim.kind, lim.value);
            let fmt_used = crate::services::key_limits::format_limit_amount(&lim.kind, used);
            let (_, end) =
                crate::services::key_limits::limit_period_bounds(&lim.reset, chrono::Local::now());
            let resets_at = end.map(crate::services::key_limits::format_utc_millis);
            let tail = match resets_at.as_deref() {
                Some(ts) => format!(" Resets at {ts}."),
                None => " Raise the limit in the dashboard to continue.".to_string(),
            };
            let mut resp = (
                StatusCode::TOO_MANY_REQUESTS,
                [
                    (header::ACCESS_CONTROL_ALLOW_ORIGIN, axum::http::HeaderValue::from_static("*")),
                    (header::HeaderName::from_static("x-should-retry"), axum::http::HeaderValue::from_static("false")),
                ],
                Json(json!({
                    "type": "error",
                    "error": {
                        "type": "rate_limit_error",
                        "code": "quota_exceeded",
                        "message": format!("API key \"{key_label}\" reached its {period} limit of {fmt_limit} ({fmt_used} used).{tail}")
                    }
                })),
            )
                .into_response();
            if let Some(end_dt) = end {
                let diff_ms = (end_dt.timestamp_millis() - chrono::Utc::now().timestamp_millis()).max(1);
                let secs = ((diff_ms + 999) / 1000).max(1);
                if let Ok(hv) = axum::http::HeaderValue::from_str(&secs.to_string()) {
                    resp.headers_mut().insert(header::RETRY_AFTER, hv);
                }
            }
            return resp;
        }
    }
    if restricted != 0 {
        let access = crate::services::key_access::KeyAccess::load(&s.db, allow).await;
        let path = request.uri().path().to_owned();
        if request.method() == axum::http::Method::POST {
            let (parts, body) = request.into_parts();
            let bytes = match axum::body::to_bytes(body, 2 * 1024 * 1024).await { Ok(b) => b, Err(_) => return StatusCode::PAYLOAD_TOO_LARGE.into_response() };
            let value: Value = serde_json::from_slice(&bytes).unwrap_or_default();
            let multipart_model = if path == "/v1/audio/transcriptions" { crate::services::key_access::multipart_text_field(&parts.headers, &bytes, "model") } else { None };
            let requested = crate::services::key_access::request_target(&path, &value, multipart_model).unwrap_or_default();
            let auto = path == "/v1/chat/completions" && crate::services::auto_routing::parse_auto_target(&requested).is_some();
            let target = crate::handlers::chat::strip_model_context_marker(&requested);
            let provider_as_model = path == "/v1/search" || path == "/v1/web/fetch";
            let allowed = auto || (!requested.is_empty() && if provider_as_model { access.allows_provider(&s.db, &requested).await } else { access.allows(&s.db, target).await });
            if !allowed { return crate::handlers::chat::error_response(403, &format!("This API key is not allowed to use model \"{requested}\"")); }
            if crate::services::client_detector::is_messages_endpoint(Some(&path)) {
                let hdr_map: std::collections::HashMap<String, String> = parts
                    .headers
                    .iter()
                    .filter_map(|(k, v)| v.to_str().ok().map(|s| (k.as_str().to_owned(), s.to_owned())))
                    .collect();
                if let Some(compact) = crate::services::client_detector::get_claude_compact_model(Some(&path), &hdr_map, &value) {
                    let compact_target = crate::handlers::chat::strip_model_context_marker(&compact);
                    if compact_target != target && !access.allows(&s.db, compact_target).await {
                        return crate::handlers::chat::error_response(403, &format!("This API key is not allowed to use model \"{compact_target}\""));
                    }
                }
            }
            request = axum::http::Request::from_parts(parts, axum::body::Body::from(bytes));
        }
        request.extensions_mut().insert(access);
        request.extensions_mut().insert(ApiKeyId(key_id.clone()));
    }
    let tpm = match crate::db::kv_get(&s.db, "keyLimits", &key_id).await.ok().flatten() {
        Some(raw) => serde_json::from_str::<Value>(&raw).ok().and_then(|config| {
            let limit = config["tpm"].as_i64().filter(|&n| n > 0)?;
            Some(limit)
        }),
        None => None,
    };
    if let Some(limit) = tpm {
        // ponytail: count recorded usage like Pro; no reservation for unfinished streams.
        let used = crate::db::key_usage_in_window(&s.db, &raw_key, 60).await;
        if used >= limit {
            return (
                StatusCode::TOO_MANY_REQUESTS,
                [(header::RETRY_AFTER, "60")],
                Json(json!({"error": format!("API key rate limit exceeded ({used}/{limit} tokens in the last minute)")})),
            ).into_response();
        }
    }
    let has_quota = crate::db::kv_get(&s.db, "keyQuotas", &key_id)
        .await
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .is_some_and(|q| q["enabled"] != false && q["limit"].as_i64().is_some_and(|n| n > 0));
    if let Some(quota) = quota_verdict(&s.db, &key_id, &raw_key).await {
        crate::services::notify::emit(s.db.clone(), "quota", quota);
        return (StatusCode::TOO_MANY_REQUESTS, Json(json!({"error":"API key quota exceeded"}))).into_response();
    }
    // Per-key rpm/rph/rpd/concurrency admission. Lookup errors fail open.
    let limits = crate::services::key_rate_limiter::load_limits(&s.db, &key_id).await;
    let limiter = crate::services::key_rate_limiter::limiter();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let slot = match limits {
        Some(limits) => {
            match limiter.try_admit(&key_id, limits, now) {
              Ok(slot) => Some(slot),
              Err(v) => {
                let msg = match v.kind {
                    "concurrency" => format!(
                        "API key concurrency limit exceeded ({} requests already in flight)",
                        v.limit
                    ),
                    kind => format!(
                        "API key rate limit exceeded ({}/{} requests in the {} window)",
                        v.used,
                        v.limit,
                        match kind {
                            "rpm" => "last minute",
                            "rph" => "last hour",
                            _ => "last 24 hours",
                        }
                    ),
                };
                return (
                    StatusCode::TOO_MANY_REQUESTS,
                    [(header::RETRY_AFTER, v.retry_after_sec.to_string())],
                    Json(json!({"error": msg})),
                )
                    .into_response();
              }
            }
        }
        None => None,
    };
    let response = next.run(request).await;
    let (parts, body) = response.into_parts();
    struct GuardedBody {
        stream: axum::body::BodyDataStream,
        slot: Option<crate::services::key_rate_limiter::Slot>,
        recheck: Option<(PgPool, String, String)>,
    }
    impl Drop for GuardedBody {
        fn drop(&mut self) {
            if let Some((db, key_id, key)) = self.recheck.take() {
                tokio::spawn(async move {
                    let verdict = quota_verdict(&db, &key_id, &key).await;
                    if let Some(mut verdict) = verdict {
                        verdict.as_object_mut().unwrap().remove("costUsed");
                        verdict.as_object_mut().unwrap().remove("costLimit");
                        verdict["crossedMidRequest"] = json!(true);
                        crate::services::notify::emit(db, "quota", verdict);
                    }
                });
            }
        }
    }
    impl futures_core::Stream for GuardedBody {
        type Item = Result<axum::body::Bytes, axum::Error>;
        fn poll_next(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<Option<Self::Item>> {
            let result = std::pin::Pin::new(&mut self.stream).poll_next(cx);
            if matches!(result, std::task::Poll::Ready(None) | std::task::Poll::Ready(Some(Err(_)))) {
                self.slot.take();
            }
            result
        }
    }
    if slot.is_none() && !has_quota { return Response::from_parts(parts, body); }
    Response::from_parts(parts, axum::body::Body::from_stream(GuardedBody { stream: body.into_data_stream(), slot, recheck: has_quota.then_some((s.db.clone(), key_id, raw_key)) }))
}
/// Usage totals for the last `days` (default 7, max 366).
async fn usage(State(s): State<AppState>, Query(q): Query<HashMap<String, String>>) -> Response {
    let days = q.get("days").and_then(|d| d.parse::<u32>().ok()).unwrap_or(7).clamp(1, 366);
    let since = crate::db::iso_offset_days(-(days as i64));
    match crate::db::usage_summary(&s.db, &since).await {
        Ok(summary) => Json(summary).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}
pub(crate) async fn models_preflight() -> impl IntoResponse {
    [
        (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
        (header::ACCESS_CONTROL_ALLOW_METHODS, "GET, OPTIONS"),
        (header::ACCESS_CONTROL_ALLOW_HEADERS, "*"),
    ]
}

async fn models(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
    access: Option<axum::extract::Extension<crate::services::key_access::KeyAccess>>,
    key_id: Option<axum::extract::Extension<ApiKeyId>>,
) -> Json<Value> {
    let kind_filter = q.get("type").map(String::as_str).map(str::trim).filter(|s| !s.is_empty());
    if kind_filter.is_some() {
        return Json(build_models_list_filtered(&state, access.map(|a| a.0), kind_filter).await);
    }
    let cache_key = crate::services::models_list_cache::cache_key(key_id.as_ref().map(|k| k.0.0.as_str()));
    if let Some(cached) = crate::services::models_list_cache::get(&cache_key) {
        return Json(cached);
    }
    let body = build_models_list(&state, access.map(|a| a.0)).await;
    crate::services::models_list_cache::set(&cache_key, body.clone());
    Json(body)
}

/// Restricted-key id attached by `api_auth`, used to key the models-list cache.
#[derive(Clone)]
pub(crate) struct ApiKeyId(pub String);

pub(crate) async fn build_models_list(state: &AppState, access: Option<crate::services::key_access::KeyAccess>) -> Value {
    build_models_list_filtered(state, access, None).await
}

pub(crate) async fn build_models_list_filtered(
    state: &AppState,
    access: Option<crate::services::key_access::KeyAccess>,
    kind_filter: Option<&str>,
) -> Value {
    let conn_rows: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT id, provider, data FROM providerConnections WHERE isActive IS NULL OR isActive <> 0 ORDER BY CASE WHEN priority IS NULL OR priority = 0 THEN 999 ELSE priority END ASC",
    )
    .fetch_all(&state.db)
    .await
    .unwrap_or_default();
    let connections: Vec<(String, Value)> = conn_rows
        .into_iter()
        .filter_map(|(id, provider, raw)| {
            let mut data: Value = crate::crypto::parse_data(&raw)?;
            data.as_object_mut()?.insert("id".into(), json!(id));
            data.as_object_mut()?.insert("provider".into(), json!(provider));
            Some((provider, data))
        })
        .collect();
    let mut data = Vec::new();
    let read_kv = |scope: &str| {
        let pool = state.db.clone();
        let scope = scope.to_owned();
        async move {
            let rows: Vec<String> = sqlx::query_scalar("SELECT value FROM kv WHERE scope = $1")
                .bind(scope)
                .fetch_all(&pool)
                .await
                .unwrap_or_default();
            rows.into_iter()
                .filter_map(|s| serde_json::from_str::<Value>(&s).ok())
                .collect::<Vec<_>>()
        }
    };
    let combos: Vec<(String, Option<String>, String)> = sqlx::query_as(
        "SELECT name, kind, models FROM combos ORDER BY createdAt ASC",
    )
    .fetch_all(&state.db)
    .await
    .unwrap_or_default();
    let disabled: HashMap<String, Vec<String>> = sqlx::query_as::<_, (String, String)>(
        "SELECT key, value FROM kv WHERE scope = 'disabledModels'",
    )
    .fetch_all(&state.db)
    .await
    .unwrap_or_default()
    .into_iter()
    .filter_map(|(k, v)| Some((k, serde_json::from_str::<Vec<String>>(&v).ok()?)))
    .collect();
    let variants = crate::db::kv_get(&state.db, "promptInjections", "variants")
        .await
        .ok()
        .flatten()
        .and_then(|v| serde_json::from_str::<Value>(&v).ok())
        .unwrap_or_default();
    let custom = read_kv("customModels").await;
    let aliases = read_kv("modelAliases").await;
    let no_auth_seat = |seat: &str| seat.split_once('/').is_some_and(|(alias, _)| crate::providers::all().iter().any(|p| p.no_auth_free && (p.id == alias || p.alias == alias || p.ui_alias == alias)));
    let has_connections = !connections.is_empty();
    let mut combo_names = HashSet::new();
    let include_non_provider = kind_filter.is_none_or(|k| k == "llm");
    for (name, kind, seats) in combos {
        combo_names.insert(name.clone());
        let combo_kind = kind.as_deref().filter(|k| !k.is_empty()).unwrap_or("llm");
        if let Some(target) = kind_filter {
            if combo_kind != target { continue; }
        } else if combo_kind != "llm" {
            continue;
        }
        let seats: Vec<String> = serde_json::from_str(&seats).unwrap_or_default();
        if has_connections || (!seats.is_empty() && seats.iter().all(|s| no_auth_seat(s))) {
            data.push(json!({"id":name,"object":"model","owned_by":"combo"}));
        }
    }
    if include_non_provider {
        if let Some(variants) = variants.as_object() {
            for (name, entry) in variants {
                let Some(model) = entry["model"].as_str().filter(|s| s.contains('/')) else { continue };
                if !combo_names.contains(name) && (has_connections || no_auth_seat(model)) {
                    data.push(json!({"id":name,"object":"model","owned_by":"variant"}));
                }
            }
        }
        if has_connections {
            for intent in crate::services::auto_routing::AUTO_INTENTS {
                data.push(json!({"id":format!("auto:{intent}"),"object":"model","owned_by":"auto"}));
            }
        }
    }
    let mut azure_pooled: Vec<String> = Vec::new();
    let mut active = Vec::new();
    let mut seen_providers = HashSet::new();
    for (provider, conn) in connections {
        if provider == "azure" {
            for dep in crate::executors::azure::get_azure_deployment_pool(Some(&conn["providerSpecificData"])) {
                if !azure_pooled.contains(&dep) {
                    azure_pooled.push(dep);
                }
            }
        }
        if seen_providers.insert(provider.clone()) { active.push((provider, conn)); }
    }
    for p in crate::providers::all().iter().filter(|p| p.no_auth_free) {
        if seen_providers.insert(p.id.clone()) { active.push((p.id.clone(), json!({}))); }
    }
    for (provider, conn) in active {
        let p = crate::providers::all().iter().find(|p| p.id == provider);
        let static_alias = p.map(|p| p.alias.as_str()).unwrap_or(&provider);
        let output_alias = conn["providerSpecificData"]["prefix"].as_str().filter(|s| !s.is_empty()).unwrap_or_else(|| p.map(|p| p.ui_alias.as_str()).filter(|s| !s.is_empty()).unwrap_or(static_alias)).trim();
        let catalog_provider = if provider.starts_with("openai-compatible-") || provider.starts_with("anthropic-compatible-") { output_alias } else { provider.as_str() };
        let static_kind_by_id: HashMap<&str, &str> = p.map(|p| {
            p.models.iter().map(|m| {
                let kind = m.metadata.get("kind").or_else(|| m.metadata.get("type")).and_then(Value::as_str).unwrap_or("llm");
                (m.id.as_str(), kind)
            }).collect()
        }).unwrap_or_default();
        let enabled: Option<Vec<String>> = {
            let mut list: Vec<String> = conn["providerSpecificData"]["enabledModels"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
            if provider == "azure" {
                for dep in &azure_pooled {
                    if !list.contains(dep) {
                        list.push(dep.clone());
                    }
                }
            }
            (!list.is_empty()).then_some(list)
        };
        // "*" turns the whole provider off, so skip it before asking for its live list.
        if [output_alias, static_alias, provider.as_str()].iter().any(|a| disabled.get(*a).is_some_and(|list| list.iter().any(|m| m == "*"))) {
            continue;
        }
        let live_catalog = crate::services::model_sync::supports_live_catalog(&provider);
        let saved = match enabled {
            None if live_catalog => crate::services::model_sync::saved_catalog(&state.db, &provider).await,
            _ => None,
        }
        .map(|entry| crate::services::model_sync::merged_models(&provider, &entry))
        .unwrap_or_default();
        let saved_by_id: HashMap<&str, &Value> = saved.iter().filter_map(|m| Some((m["id"].as_str()?, m))).collect();
        let scheduled = live_catalog && crate::services::model_sync::is_scheduled();
        let mut live_kinds = HashMap::new();
        let mut ids: Vec<String> = if let Some(enabled) = enabled {
            enabled
        } else if !saved.is_empty() {
            saved.iter().filter_map(|m| m["id"].as_str().map(str::to_owned)).collect()
        } else if !scheduled && let Some(live) = crate::api::routes::mgmt_providers::live_models(&provider, &conn, false).await.filter(|m| !m.is_empty()) {
            live.iter().filter_map(|m| {
                let id = m["id"].as_str()?;
                let canonical = [output_alias, static_alias, provider.as_str()].into_iter()
                    .find_map(|prefix| id.strip_prefix(&format!("{prefix}/"))).unwrap_or(id);
                if let Some(kind) = m["kind"].as_str().or_else(|| m["type"].as_str()) {
                    live_kinds.insert(canonical.to_owned(), kind.to_owned());
                }
                Some(id.to_owned())
            }).collect()
        } else {
            p.map(|p| p.models.iter().filter(|m| {
                let k = m.metadata.get("kind").or_else(|| m.metadata.get("type")).and_then(Value::as_str).unwrap_or("llm");
                match kind_filter {
                    Some(target) => k == target,
                    None => !matches!(k, "image" | "tts" | "embedding" | "stt" | "video" | "imageToText" | "systemone"),
                }
            }).map(|m| m.id.clone()).collect()).unwrap_or_default()
        };
        for id in &mut ids {
            for prefix in [output_alias, static_alias, provider.as_str()] {
                if let Some(rest) = id.strip_prefix(&format!("{prefix}/")) { *id = rest.to_owned(); break; }
            }
        }
        let mut custom_kinds: HashMap<String, String> = HashMap::new();
        for m in &custom {
            let ck = m["kind"].as_str().or_else(|| m["type"].as_str()).unwrap_or("llm");
            let matches_kind = match kind_filter {
                Some(target) => ck == target,
                None => matches!(ck, "llm" | "imageToText"),
            };
            if [output_alias, static_alias, provider.as_str()].contains(&m["providerAlias"].as_str().unwrap_or("")) && matches_kind {
                if let Some(id) = m["id"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    custom_kinds.insert(id.to_owned(), ck.to_owned());
                    ids.push(id.to_owned());
                }
            }
        }
        if include_non_provider {
            for alias in &aliases {
                if let Some(full) = alias.as_str() {
                    for prefix in [output_alias, static_alias, provider.as_str()] {
                        if let Some(id) = full.strip_prefix(&format!("{prefix}/")) { ids.push(id.to_owned()); break; }
                    }
                }
            }
        }
        let mut seen = HashSet::new();
        for id in ids {
            if id.trim().is_empty() || !seen.insert(id.clone()) || [output_alias, static_alias, provider.as_str()].iter().any(|a| disabled.get(*a).is_some_and(|list| list.contains(&id))) { continue; }
            let static_kind = static_kind_by_id.get(id.as_str()).copied();
            let kind = custom_kinds.get(&id).map(String::as_str)
                .or(static_kind.filter(|kind| *kind != "llm"))
                .or_else(|| saved_by_id.get(id.as_str()).and_then(|m| m["kind"].as_str()))
                .or_else(|| live_kinds.get(&id).map(String::as_str)).unwrap_or("llm");
            if let Some(target) = kind_filter {
                if kind != target { continue; }
            } else if !matches!(kind, "llm" | "imageToText") {
                continue;
            }
            let mut entry = json!({"id":format!("{output_alias}/{id}"),"object":"model","owned_by":output_alias});
            if kind == "llm" {
                let mut caps = crate::services::capabilities::get_capabilities_for_model(Some(&provider), &id, Some(catalog_provider));
                if let Some(m) = saved_by_id.get(id.as_str()) {
                    caps.context_window = m["contextLength"].as_u64().unwrap_or(caps.context_window);
                    caps.max_output = m["maxOutputTokens"].as_u64().unwrap_or(caps.max_output);
                    caps.vision = m["isVL"].as_bool().unwrap_or(caps.vision);
                    caps.reasoning = m["isReasoning"].as_bool().unwrap_or(caps.reasoning);
                }
                if let Some(obj) = entry.as_object_mut() {
                    obj.insert("context_length".into(), json!(caps.context_window));
                    obj.insert("max_completion_tokens".into(), json!(caps.max_output));
                    obj.insert("capabilities".into(), caps.to_v1_json());
                    if let Some(levels) = crate::services::thinking_levels::thinking_levels(&provider, &id, &caps) {
                        obj.insert("thinking_levels".into(), json!(levels));
                    }
                }
            } else if let Some(obj) = entry.as_object_mut() {
                obj.insert("kind".into(), json!(kind));
            }
            data.push(entry);
        }
    }
    let mut seen = HashSet::new();
    data.retain(|entry| entry["id"].as_str().is_some_and(|id| seen.insert(id.to_owned())));
    if let Some(access) = access {
        let mut filtered = Vec::with_capacity(data.len());
        for entry in data {
            if access.allows_entry(&state.db, &entry).await {
                filtered.push(entry);
            }
        }
        data = filtered;
    }
    json!({"object":"list","data":data})
}
/// Sticky-random current key per provider+model (upstream sticky-random). In-memory; dropped when the key locks.
static STICKY_CURRENT: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, String>>> = std::sync::LazyLock::new(Default::default);

fn sticky_forget(provider: &str, model: &str, connection_id: &str) {
    if let Ok(mut map) = STICKY_CURRENT.lock() {
        let key = format!("{provider}:{model}");
        if map.get(&key).is_some_and(|id| id == connection_id) { map.remove(&key); }
    }
}

fn rand_index(n: usize) -> usize {
    use ring::rand::SecureRandom;
    let mut b = [0u8; 8];
    let _ = ring::rand::SystemRandom::new().fill(&mut b);
    (u64::from_le_bytes(b) as usize) % n.max(1)
}

/// Per-request chat hooks. `api_key_id` is the `apiKeys.id` of the caller, if known.
pub(crate) struct Hooks {
    pub(crate) state: AppState,
    pub(crate) api_key_id: Option<String>,
}
impl ChatHooks for Hooks {
    fn replay_context(&self) -> Option<crate::services::replay::ReplayContext> {
        Some(crate::services::replay::ReplayContext { db: self.state.db.clone(), secret: crate::services::replay::secret(), caller: self.api_key_id.clone(), account_changed: false })
    }
    fn pair_enabled<'a>(&'a self, name: &'a str) -> BoxFuture<'a, bool> {
        Box::pin(async move {
            let load = |key: &'static str| async move {
                crate::db::kv_get(&self.state.db, "promptInjections", key)
                    .await
                    .ok()
                    .flatten()
                    .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                    .unwrap_or_default()
            };
            let global: Value = load("prompts").await;
            let keyed: Value = load("byKeyModel").await;
            let entry = if global[name].is_object() { &global[name] } else { &keyed[self.api_key_id.as_deref().unwrap_or("")][name] };
            entry["enabled"] == true
        })
    }
    fn capacity_connections<'a>(&'a self) -> BoxFuture<'a, Vec<Value>> {
        Box::pin(async move {
            let Ok(rows) = sqlx::query_as::<_, (String, i64, String)>(
                "SELECT provider, isActive, data FROM providerConnections",
            )
            .fetch_all(&self.state.db)
            .await
            else {
                return Vec::new();
            };
            rows.into_iter().filter_map(|(provider, active, raw)| {
                let mut data = crate::crypto::parse_data(&raw)?;
                data["provider"] = json!(provider);
                data["isActive"] = json!(active != 0);
                Some(data)
            }).collect()
        })
    }
    fn get_pinned_credentials<'a>(&'a self, provider: &'a str, model: &'a str, excluded: &'a HashSet<String>, pin: Option<&'a str>) -> BoxFuture<'a, Option<Credentials>> {
        Box::pin(async move {
            if let Some(pin) = pin.filter(|p| !excluded.contains(*p)) {
                let others = sqlx::query_scalar::<_, String>(
                    "SELECT id FROM providerConnections WHERE provider = $1 AND isActive = 1 AND id <> $2",
                )
                .bind(provider)
                .bind(pin)
                .fetch_all(&self.state.db)
                .await
                .ok()
                .map(|ids| ids.into_iter().collect::<HashSet<_>>());
                if let Some(mut others) = others {
                    others.extend(excluded.iter().cloned());
                    if let Some(creds) = self.get_credentials(provider, model, &others).await {
                        if creds.connection_id == pin { return Some(creds); }
                    }
                }
            }
            self.get_credentials(provider, model, excluded).await
        })
    }
    fn filter_adapter_models<'a>(&'a self, augmented: Vec<String>, original: &'a [String]) -> BoxFuture<'a, Vec<String>> {
        Box::pin(async move {
            let Some(id) = &self.api_key_id else { return augmented; };
            let record: Result<Option<(i64, Option<String>)>, _> = sqlx::query_as(
                "SELECT COALESCE(accessRestricted,0)::bigint, accessAllow FROM apiKeys WHERE id = $1",
            )
            .bind(id)
            .fetch_optional(&self.state.db)
            .await;
            match record {
                Ok(Some((0, _))) => augmented,
                Ok(Some((_, allow))) => {
                    let access = crate::services::key_access::KeyAccess::load(&self.state.db, allow).await;
                    let mut out = Vec::with_capacity(augmented.len());
                    for m in augmented {
                        if original.contains(&m) || access.allows(&self.state.db, &m).await {
                            out.push(m);
                        }
                    }
                    out
                }
                _ => original.to_vec(),
            }
        })
    }
    fn settings<'a>(&'a self) -> BoxFuture<'a, Value> {
        Box::pin(async move {
            crate::db::settings_get(&self.state.db).await.unwrap_or_default()
        })
    }
    fn smart_choice<'a>(&'a self, body: &'a Value) -> BoxFuture<'a, Option<Value>> {
        Box::pin(async move {
            let model = body["model"].as_str()?.trim();
            let resolved = if model.contains('/') { model.to_owned() } else {
                let raw = crate::db::kv_get(&self.state.db, "modelAliases", model).await.ok().flatten()?;
                let value: Value = serde_json::from_str(&raw).ok()?;
                value.as_str().map(str::to_owned).or_else(|| Some(format!("{}/{}", value["provider"].as_str()?, value["model"].as_str()?)))?
            };
            let mut target = crate::handlers::chat::parse_model_target(&resolved)?;
            if crate::providers::lookup(&target.provider).is_none() {
                if let Some(id) = self.resolve_node_prefix(&target.provider).await { target.provider = id; }
            }
            self.get_credentials(&target.provider, &target.model, &std::collections::HashSet::new()).await?;
            let mut request = body.clone();
            request["model"] = json!(format!("{}/{}", target.provider, target.model));
            let response = crate::handlers::media::systemone::handle_systemone(State(self.state.clone()), Json(request)).await;
            if !response.status().is_success() { return None; }
            let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024).await.ok()?;
            serde_json::from_slice(&bytes).ok()
        })
    }
    fn prompt_injections<'a>(&'a self, model: &'a str) -> BoxFuture<'a, Vec<Value>> {
        Box::pin(async move {
            let load = |key: &'static str| async move {
                crate::db::kv_get(&self.state.db, "promptInjections", key)
                    .await
                    .ok()
                    .flatten()
                    .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
                    .unwrap_or_default()
            };
            let global = load("global").await;
            let by_key = load("byKey").await;
            let by_model = load("prompts").await;
            let by_key_model = load("byKeyModel").await;
            let variants = load("variants").await;
            let key = self.api_key_id.as_deref().unwrap_or("");
            let variant = &variants[model];
            let model_entry = if !model.contains('/') && variant.is_object() && variant["enabled"] == true { variant.clone() } else { by_model[model].clone() };
            [global, by_key[key].clone(), model_entry, if !model.contains('/') && variant.is_object() && variant["enabled"] == true { Value::Null } else { by_key_model[key][model].clone() }]
                .into_iter().filter(|entry| entry.is_object() && entry["enabled"] != false).collect()
        })
    }
    fn anti_flaky_config<'a>(&'a self) -> BoxFuture<'a, (bool, u8)> {
        Box::pin(async move {
            let settings = crate::db::settings_get(&self.state.db).await.unwrap_or_default();
            crate::services::flaky_guard::resolve_anti_flaky_config(&settings)
        })
    }
    fn resolve_node_prefix<'a>(&'a self, prefix: &'a str) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            let rows: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(
                "SELECT id, type, data FROM providerNodes ORDER BY createdAt",
            )
            .fetch_all(&self.state.db)
            .await
            .ok()?;
            // Upstream order: openai-compatible, then anthropic-compatible, then custom-embedding.
            let mut found: Vec<(u8, String)> = rows
                .into_iter()
                .filter_map(|(id, kind, data)| {
                    let data: Value = serde_json::from_str(data.as_deref().unwrap_or("{}")).ok()?;
                    (data["prefix"].as_str() == Some(prefix)).then_some(())?;
                    let rank = match kind.as_deref() {
                        Some("openai-compatible") => 0,
                        Some("anthropic-compatible") => 1,
                        Some("custom-embedding") => 2,
                        _ => return None,
                    };
                    Some((rank, id))
                })
                .collect();
            found.sort_by_key(|(rank, _)| *rank);
            found.into_iter().next().map(|(_, id)| id)
        })
    }
    fn on_error<'a>(&'a self, status: u16, message: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            crate::services::notify::emit(self.state.db.clone(), "error", json!({"status":status,"error":message.chars().take(500).collect::<String>()}));
        })
    }
    fn on_usage_record<'a>(&'a self, r: UsageRecord) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let row = crate::db::UsageRow {
                timestamp: String::new(),
                provider: r.provider,
                model: r.model,
                connection_id: r.connection_id,
                api_key: self.api_key_id.clone(),
                endpoint: None,
                prompt_tokens: r.prompt_tokens as i64,
                completion_tokens: r.completion_tokens as i64,
                status: r.status as i64,
                latency_ms: r.latency_ms as i64,
                request_id: uuid_like(),
                meta: Value::Null,
            };
            let tokens = crate::services::pricing::TokenCounts { prompt_tokens: row.prompt_tokens, completion_tokens: row.completion_tokens, cached_tokens: r.cached_tokens as i64, cache_creation_tokens: r.cache_creation_tokens as i64, cache_creation_1h_tokens: r.cache_creation_1h_tokens as i64, reasoning_tokens: r.reasoning_tokens as i64, reasoning_included_in_output: r.reasoning_included_in_output };
            match crate::db::usage_record(&self.state.db, &row, &tokens, None).await {
                Err(err) => tracing::warn!("usage insert failed: {err}"),
                Ok(false) => {}
                Ok(true) => {
                    let cost = crate::services::pricing::cost_for(&self.state.db, &row.provider, &row.model, &tokens).await;
                    crate::services::notify::emit(self.state.db.clone(), "usage", json!({
                        "provider": row.provider, "model": row.model, "connectionId": row.connection_id,
                        "apiKeyMasked": null, "endpoint": row.endpoint, "promptTokens": row.prompt_tokens,
                        "completionTokens": row.completion_tokens, "cost": cost, "status": row.status.to_string(), "requestId": row.request_id
                    }));
                }
            }
            let settings = crate::db::settings_get(&self.state.db).await.unwrap_or_default();
            let enabled = settings.get("observabilityEnabled").or_else(|| settings.get("enableRequestDetails")).and_then(Value::as_bool).unwrap_or(true);
            if enabled {
                let detail = json!({"id":row.request_id,"provider":row.provider,"model":row.model,"latency":{"total":row.latency_ms},"totalTokens":row.prompt_tokens.saturating_add(row.completion_tokens)}).to_string();
                if let Err(err) = sqlx::query(
                    "INSERT INTO requestDetails(id,timestamp,provider,model,connectionId,status,data) VALUES($1,$2,$3,$4,$5,$6,$7)",
                )
                .bind(&row.request_id)
                .bind(crate::db::now_iso())
                .bind(&row.provider)
                .bind(&row.model)
                .bind(&row.connection_id)
                .bind(row.status.to_string())
                .bind(detail)
                .execute(&self.state.db)
                .await
                {
                    tracing::warn!("request latency insert failed: {err}");
                }
            }
        })
    }
    fn all_locked<'a>(&'a self, provider: &'a str, _model: &'a str, excluded: &'a HashSet<String>) -> BoxFuture<'a, Option<(u64, String, Option<String>)>> {
        Box::pin(async move {
            let now = crate::db::now_iso();
            let rows: Vec<(String, String)> = sqlx::query_as(
                "SELECT id, data FROM providerConnections WHERE provider = $1 AND isActive = 1",
            )
            .bind(provider)
            .fetch_all(&self.state.db)
            .await
            .ok()?;
            // (earliest active modelLock_* expiry, that account's lastError), skipping already-tried accounts.
            let mut best: Option<(String, Option<String>)> = None;
            for (id, raw) in rows {
                if excluded.contains(&id) { continue; }
                let data = crate::crypto::parse_data(&raw).unwrap_or_default();
                let Some(obj) = data.as_object() else { continue };
                // ISO-8601 UTC strings order lexicographically.
                let until = obj.iter().filter(|(k, _)| k.starts_with("modelLock_")).filter_map(|(_, v)| v.as_str()).filter(|t| *t > now.as_str()).min();
                if let Some(until) = until && best.as_ref().is_none_or(|(b, _)| until < b.as_str()) {
                    best = Some((until.to_owned(), obj.get("lastError").and_then(Value::as_str).map(str::to_owned)));
                }
            }
            let (until, err) = best?;
            let secs_f = crate::db::seconds_until(&until)?;
            let secs = secs_f.ceil().max(0.0) as u64;
            Some((secs, format_retry_after(secs), err))
        })
    }
    fn get_credentials<'a>(
        &'a self,
        provider: &'a str,
        model: &'a str,
        excluded: &'a HashSet<String>,
    ) -> BoxFuture<'a, Option<Credentials>> {
        self.get_credentials_preferred(provider, model, excluded, None)
    }
    fn get_credentials_preferred<'a>(&'a self, provider: &'a str, model: &'a str, excluded: &'a HashSet<String>, preferred: Option<&'a str>) -> BoxFuture<'a, Option<Credentials>> {
        Box::pin(async move {
            if matches!(provider, "opencode" | "mimo-free") {
                if excluded.contains("noauth") { return None; }
                let settings = crate::db::settings_get(&self.state.db).await.unwrap_or_default();
                let config = &settings["providerStrategies"][provider];
                let mut pool_id = config["proxyPoolId"].as_str().unwrap_or("").to_owned();
                if pool_id.is_empty() && config["rotateStrategy"].as_str().unwrap_or("none") != "none" {
                    let pool_rows: Vec<(String, String)> = sqlx::query_as(
                        "SELECT id, data FROM proxyPools WHERE isActive = 1 ORDER BY createdAt DESC",
                    )
                    .fetch_all(&self.state.db)
                    .await
                    .ok()?;
                    let pools: Vec<Value> = pool_rows.into_iter().map(|(id, data)| {
                        let mut value: Value = serde_json::from_str(&data).unwrap_or(json!({}));
                        value["id"] = json!(id);
                        value
                    }).collect();
                    let selected: Vec<String> = config["proxyPoolIds"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
                    let ids = crate::services::connection_proxy::resolve_rotation_pool_ids(&pools, &selected);
                    static ROTATION: std::sync::OnceLock<std::sync::Mutex<crate::services::connection_proxy::ProxyRotation>> = std::sync::OnceLock::new();
                    pool_id = ROTATION.get_or_init(Default::default).lock().ok()?.pick(&ids, config["rotateStrategy"].as_str().unwrap_or("none"), provider).unwrap_or_default();
                }
                let pool = if pool_id.is_empty() { Ok(None) } else {
                    sqlx::query_as::<_, (String, i64)>("SELECT data, isActive FROM proxyPools WHERE id = $1")
                        .bind(&pool_id)
                        .fetch_optional(&self.state.db)
                        .await
                        .map(|opt| opt.map(|(raw, active)| {
                            let mut pool: Value = serde_json::from_str(&raw).unwrap_or(json!({}));
                            pool["isActive"] = json!(active != 0);
                            pool
                        }))
                        .map_err(|_| ())
                };
                let pool = pool.and_then(|p| p.ok_or(()));
                let proxy = crate::services::connection_proxy::resolve_connection_proxy_config(&json!({"proxyPoolId":pool_id}), pool.as_ref().map(Some).map_err(|_| ()));
                return Some(Credentials { connection_id: "noauth".into(), access_token: Some("public".into()), provider_specific_data: proxy, ..Default::default() });
            }
            let select_candidate = || async {
                let all_rows: Vec<(String, Option<String>, String)> = sqlx::query_as(
                    "SELECT id, name, data FROM providerConnections WHERE provider = $1 AND isActive = 1 ORDER BY priority ASC",
                )
                .bind(provider)
                .fetch_all(&self.state.db)
                .await
                .ok()?;
                let azure_pool_owns_model = provider == "azure"
                    && !model.is_empty()
                    && all_rows.iter().any(|row| {
                        crate::crypto::parse_data(&row.2).is_some_and(|d| {
                            crate::executors::azure::get_azure_deployment_pool(Some(&d["providerSpecificData"]))
                                .iter()
                                .any(|m| m == model)
                        })
                    });
                let mut candidates: Vec<_> = all_rows.into_iter().filter(|row| {
                    if excluded.contains(&row.0) { return false; }
                    if provider == "antigravity" && crate::services::antigravity_quota::blocked(&row.0, model) { return false; }
                    let Some(data) = crate::crypto::parse_data(&row.2) else { return false };
                    // Upstream auth.js: auto-quarantined accounts never serve until re-enabled by hand.
                    if data["quarantinedAt"].is_string() { return false; }
                    // Upstream auth.js: Kiro accounts with an unresolved profileArn are skipped for OAuth/social auth.
                    if provider == "kiro" {
                        let psd = &data["providerSpecificData"];
                        let account_bound = matches!(psd["authMethod"].as_str(), Some("api_key" | "idc" | "external_idp"));
                        if !account_bound && psd["profileArnUnresolved"] == true && psd["profileArn"].as_str().is_none_or(str::is_empty) { return false; }
                    }
                    // Upstream azureDeployment.js: deployment-pool connections match configured pool names.
                    if provider == "azure" && !model.is_empty() {
                        let psd = &data["providerSpecificData"];
                        if psd["deploymentMode"].as_str() == Some("pool") {
                            if !crate::executors::azure::get_azure_deployment_pool(Some(psd)).iter().any(|m| m == model) {
                                return false;
                            }
                        } else if azure_pool_owns_model && psd["deployment"].as_str() != Some(model) {
                            return false;
                        }
                    }
                    // Upstream auth.js: Codex accounts with an enabledModels list only serve those models.
                    if provider == "codex" && let Some(enabled) = data["providerSpecificData"]["enabledModels"].as_array().filter(|a| !a.is_empty()) && !model.is_empty() && !enabled.iter().any(|m| m.as_str() == Some(model)) { return false; }
                    [format!("modelLock_{model}"), "modelLock___all".into()].iter().all(|key| {
                        data[key].as_str().is_none_or(|expiry| !crate::db::is_future(expiry))
                    })
                }).collect();
                let settings = crate::db::settings_get(&self.state.db).await.unwrap_or_default();
                let strategy = settings["providerStrategies"][provider]["fallbackStrategy"].as_str().or_else(|| settings["fallbackStrategy"].as_str()).unwrap_or("balanced");
                if strategy == "balanced" {
                    candidates.sort_by_key(|row| {
                        let data = crate::crypto::parse_data(&row.2).unwrap_or_default();
                        (data["lastError"].as_str().is_some(), data["lastUsedAt"].as_str().unwrap_or("").to_owned())
                    });
                }
                candidates.sort_by_key(|row| preferred != Some(row.0.as_str()));
                // Upstream: a pinned connection beats the strategy; only unpinned picks rotate.
                let pinned = preferred.is_some_and(|id| candidates.iter().any(|c| c.0 == id));
                if !pinned && strategy == "round-robin" && !candidates.is_empty() {
                    // Upstream round-robin: stay on the most recent account while it has served fewer than
                    // stickyRoundRobinLimit requests in a row; otherwise rotate to the least recently used.
                    let limit = settings["providerStrategies"][provider]["stickyRoundRobinLimit"].as_u64().or_else(|| settings["stickyRoundRobinLimit"].as_u64()).unwrap_or(3).max(1);
                    let parsed: Vec<Value> = candidates.iter().map(|r| crate::crypto::parse_data(&r.2).unwrap_or_default()).collect();
                    let last = |i: usize| parsed[i]["lastUsedAt"].as_str().unwrap_or("").to_owned();
                    let uses = |i: usize| parsed[i]["consecutiveUseCount"].as_u64().unwrap_or(0);
                    let any_used = (0..candidates.len()).any(|i| !last(i).is_empty());
                    // Most recent use is current; equal ms timestamps fall back to the longer streak, then priority order.
                    let current = (0..candidates.len()).max_by(|&a, &b| last(a).cmp(&last(b)).then(uses(a).cmp(&uses(b))).then(b.cmp(&a))).unwrap_or(0);
                    // Least recently used, excluding the current account when another candidate exists.
                    let rotate = || (0..candidates.len()).filter(|&i| candidates.len() == 1 || i != current).min_by(|&a, &b| last(a).cmp(&last(b)).then(a.cmp(&b))).unwrap_or(current);
                    let (chosen, count) = if !any_used { (0, 1) } else if !last(current).is_empty() && uses(current) < limit { (current, uses(current) + 1) } else { (rotate(), 1) };
                    let now = crate::db::now_iso();
                    let mut data = parsed[chosen].clone();
                    data["lastUsedAt"] = json!(now);
                    data["consecutiveUseCount"] = json!(count);
                    let mut stored = data.clone();
                    crate::crypto::encrypt_fields(&mut stored);
                    let stored_s = stored.to_string();
                    if sqlx::query("UPDATE providerConnections SET data = $1 WHERE id = $2 AND data = $3")
                        .bind(&stored_s)
                        .bind(&candidates[chosen].0)
                        .bind(&candidates[chosen].2)
                        .execute(&self.state.db)
                        .await
                        .is_ok_and(|r| r.rows_affected() == 1)
                    {
                        candidates[chosen].2 = stored_s;
                    }
                    candidates.swap(0, chosen);
                } else if !pinned && strategy == "sticky-random" && !candidates.is_empty() {
                    // Upstream sticky-random: keep the current key while it succeeds; re-roll once it locks (sticky_forget).
                    let key = format!("{provider}:{model}");
                    let sticky_id = STICKY_CURRENT.lock().ok().and_then(|m| m.get(&key).cloned());
                    let idx = sticky_id.as_deref().and_then(|id| candidates.iter().position(|r| r.0 == id)).unwrap_or_else(|| rand_index(candidates.len()));
                    let fresh = sticky_id.as_deref() != Some(candidates[idx].0.as_str());
                    let now = crate::db::now_iso();
                    let mut data: Value = crate::crypto::parse_data(&candidates[idx].2).unwrap_or_default();
                    let prev = data["consecutiveUseCount"].as_u64().unwrap_or(0);
                    data["lastUsedAt"] = json!(now);
                    data["consecutiveUseCount"] = json!(if fresh { 1 } else { prev + 1 });
                    let mut stored = data.clone();
                    crate::crypto::encrypt_fields(&mut stored);
                    let stored_s = stored.to_string();
                    if sqlx::query("UPDATE providerConnections SET data = $1 WHERE id = $2 AND data = $3")
                        .bind(&stored_s)
                        .bind(&candidates[idx].0)
                        .bind(&candidates[idx].2)
                        .execute(&self.state.db)
                        .await
                        .is_ok_and(|r| r.rows_affected() == 1)
                    {
                        candidates[idx].2 = stored_s;
                    }
                    candidates.swap(0, idx);
                    if let Ok(mut m) = STICKY_CURRENT.lock() { m.insert(key, candidates[0].0.clone()); }
                }
                if preferred.is_none_or(|id| !candidates.iter().any(|c| c.0 == id)) && strategy == "balanced" && let Some(row) = candidates.first_mut() {
                    if let Ok(mut data) = serde_json::from_str::<Value>(&row.2) {
                        data["lastUsedAt"] = json!(crate::db::now_iso());
                        let mut stored = data.clone();
                        crate::crypto::encrypt_fields(&mut stored);
                        let stored_s = stored.to_string();
                        if sqlx::query("UPDATE providerConnections SET data = $1 WHERE id = $2 AND data = $3")
                            .bind(&stored_s)
                            .bind(&row.0)
                            .bind(&row.2)
                            .execute(&self.state.db)
                            .await
                            .is_ok_and(|r| r.rows_affected() == 1)
                        {
                            row.2 = stored_s;
                        }
                    }
                }
                let available_account_count = candidates.len();
                candidates.into_iter().next().map(|c| (c, available_account_count))
            };
            let (candidate, available_account_count) = match select_candidate().await {
                Some(found) => {
                    if provider == "codex" {
                        let st = self.state.clone();
                        let m = model.to_owned();
                        tokio::spawn(async move {
                            let _ = crate::services::codex_quota_recovery::recover_codex_rate_limit_locks(&st, "codex", &m).await;
                        });
                    } else if provider == "claude" {
                        let st = self.state.clone();
                        let m = model.to_owned();
                        tokio::spawn(async move {
                            let _ = crate::services::claude_quota_recovery::recover_claude_rate_limit_locks(&st, "claude", &m).await;
                        });
                    }
                    found
                }
                None if provider == "codex"
                    && crate::services::codex_quota_recovery::recover_codex_rate_limit_locks(
                        &self.state,
                        provider,
                        model,
                    )
                    .await =>
                {
                    select_candidate().await?
                }
                None if provider == "claude"
                    && crate::services::claude_quota_recovery::recover_claude_rate_limit_locks(
                        &self.state,
                        provider,
                        model,
                    )
                    .await =>
                {
                    select_candidate().await?
                }
                None => return None,
            };
            let mut data: Value = crate::crypto::parse_data(&candidate.2)?;
            // Proactive refresh like upstream checkAndRefreshToken. On failure keep the old token
            // so the request still reaches upstream and the 401 fallback path can run.
            if data["refreshToken"].is_string()
                && (data["expiresAt"].is_string() || data["tokenExpiresAt"].is_string())
                && crate::oauth::provider(provider).is_some()
            {
                let conn = crate::oauth::Connection { id: candidate.0.clone(), provider: provider.to_owned(), data: data.clone(), db: self.state.db.clone() };
                match crate::oauth::refresh_if_needed(conn).await {
                    Ok(c) => data = c.data,
                    Err(e) => tracing::warn!("oauth refresh for {} failed: {e}", candidate.0),
                }
            }
            if provider == "github" {
                let conn = crate::oauth::Connection { id: candidate.0.clone(), provider: provider.to_owned(), data: data.clone(), db: self.state.db.clone() };
                match crate::oauth::refresh_copilot(conn, "https://api.github.com/copilot_internal/v2/token").await {
                    Ok(c) => data = c.data,
                    Err(e) => tracing::warn!("Copilot exchange for {} failed: {e}", candidate.0),
                }
            }
            let mut specific = data["providerSpecificData"].as_object().cloned().unwrap_or_default();
            if let Some(project) = data.get("projectId").filter(|p| p.is_string()) { specific.entry("projectId").or_insert_with(|| project.clone()); }
            let pool_id = specific.get("proxyPoolId").and_then(Value::as_str).unwrap_or("").to_owned();
            if !pool_id.is_empty() && pool_id != "__none__" {
                let pool = sqlx::query_as::<_, (String, i64)>("SELECT data, isActive FROM proxyPools WHERE id = $1")
                    .bind(&pool_id)
                    .fetch_optional(&self.state.db)
                    .await
                    .map(|opt| opt.map(|(raw, active)| {
                        let mut pool: Value = serde_json::from_str(&raw).unwrap_or(json!({}));
                        pool["isActive"] = json!(active != 0);
                        pool
                    }))
                    .map_err(|_| ());
                let pool = pool.and_then(|p| p.ok_or(()));
                let proxy = crate::services::connection_proxy::resolve_connection_proxy_config(&json!({"proxyPoolId":pool_id}), pool.as_ref().map(Some).map_err(|_| ()));
                if let Some(config) = proxy.as_object() { specific.extend(config.clone()); }
            }
            Some(Credentials {
                connection_id: candidate.0,
                connection_name: candidate.1,
                access_token: if provider == "github" { data["providerSpecificData"]["copilotToken"].as_str().or_else(|| data["accessToken"].as_str()) } else { data["accessToken"].as_str() }.map(str::to_owned),
                refresh_token: data["refreshToken"].as_str().map(str::to_owned),
                api_key: data["apiKey"].as_str().map(str::to_owned),
                expires_at: data["expiresAt"].as_str().map(str::to_owned),
                provider_specific_data: Value::Object(specific),
                available_account_count,
                ..Default::default()
            })
        })
    }
    fn on_account_error<'a>(&'a self, connection_id: &'a str, model: &'a str, status: u16, message: &'a str) -> BoxFuture<'a, bool> {
        self.on_account_error_with_reset(connection_id, model, status, message, None)
    }
    fn on_account_error_with_reset<'a>(&'a self, connection_id: &'a str, model: &'a str, status: u16, message: &'a str, reset_ms_override: Option<u64>) -> BoxFuture<'a, bool> {
        Box::pin(async move {
            if crate::services::antigravity_429_guard::is_request_scoped_refusal(status, message) {
                return false;
            }
            let antigravity_token = sqlx::query_as::<_, (String, String)>(
                "SELECT provider, data FROM providerConnections WHERE id = $1",
            )
            .bind(connection_id)
            .fetch_optional(&self.state.db)
            .await
            .ok()
            .flatten()
            .and_then(|(p, raw)| (p == "antigravity" && matches!(status, 409 | 429)).then(|| crate::crypto::parse_data(&raw)?.get("accessToken")?.as_str().map(str::to_owned)).flatten());
            if let Some(token) = antigravity_token { crate::services::antigravity_quota::on_error(connection_id, model, &token).await; }
            let fallback = matches!(status, 401..=404 | 408 | 409 | 429 | 500..=599)
                || crate::routing::classify::is_codex_unsupported_model(message)
                || crate::routing::classify::is_rate_limit_text(message);
            if fallback {
                let result: anyhow::Result<()> = async {
                    let (raw, provider): (String, String) = sqlx::query_as(
                        "SELECT data, provider FROM providerConnections WHERE id = $1",
                    )
                    .bind(connection_id)
                    .fetch_one(&self.state.db)
                    .await?;
                    sticky_forget(&provider, model, connection_id);
                    let mut data: Value = serde_json::from_str(&raw)?;
                    let level = data["backoffLevel"].as_u64().unwrap_or(0).min(15);
                    let mut verdict = crate::routing::classify::classify(&provider, status, message, crate::routing::classify::now_ms());
                    if let Some(reset_ms) = reset_ms_override {
                        verdict = crate::routing::classify::Verdict::Quota { reset_ms };
                    }
                    let uncapped_quota = reset_ms_override.is_some() || provider == "claude" || provider == "antigravity";
                    let seconds = if provider == "antigravity" && let Some(reset) = crate::services::antigravity_quota::reset_seconds(connection_id, model) { reset.max(2_u64.saturating_mul(1_u64 << level.min(14)).min(300)) } else if provider == "codex" && crate::routing::classify::is_codex_unsupported_model(message) { 1800 } else if message.to_ascii_lowercase().contains("request not allowed") { 5 } else { match verdict {
                        crate::routing::classify::Verdict::Backoff => {
                            let next = (level + 1).min(15);
                            data["backoffLevel"] = json!(next);
                            (2_u64.saturating_mul(1_u64 << (next - 1))).min(300)
                        }
                        crate::routing::classify::Verdict::Fixed(d) => d.as_secs(),
                        crate::routing::classify::Verdict::Quota { reset_ms } => {
                            let s = reset_ms.saturating_sub(crate::routing::classify::now_ms()).div_ceil(1000).max(1);
                            if uncapped_quota { s } else { s.min(1800) }
                        }
                        _ => 30,
                    }};
                    let until = crate::db::iso_offset_secs(seconds as i64);
                    data[format!("modelLock_{model}")] = json!(until);
                    data["lastError"] = json!(message.chars().take(200).collect::<String>());
                    data["errorCode"] = json!(status);
                    data["lastErrorAt"] = json!(crate::db::now_iso());
                    if seconds >= 60 { data["testStatus"] = json!("unavailable"); }
                    let mut quarantine = false;
                    if matches!(status, 401 | 403) {
                        static FAILURES: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, std::collections::HashMap<String, std::time::Instant>>>> = std::sync::OnceLock::new();
                        if let Ok(mut failures) = FAILURES.get_or_init(Default::default).lock() {
                            let entries = failures.entry(provider).or_default();
                            entries.retain(|_, at| at.elapsed() <= std::time::Duration::from_secs(600));
                            entries.insert(connection_id.to_owned(), std::time::Instant::now());
                            if entries.len() < 5 {
                                let count = data["consecutiveAuthFailures"].as_u64().unwrap_or(0).saturating_add(1);
                                data["consecutiveAuthFailures"] = json!(count);
                                if count >= 5 {
                                    data["testStatus"] = json!("unavailable");
                                    data["quarantinedAt"] = data["lastErrorAt"].clone();
                                    data["quarantineReason"] = json!(format!("Auto-quarantined after {count} consecutive auth failures (last: {status})"));
                                    data["lastError"] = data["quarantineReason"].clone();
                                    quarantine = true;
                                }
                            }
                        }
                    }
                    let mut stored = data.clone();
                    crate::crypto::encrypt_fields(&mut stored);
                    sqlx::query("UPDATE providerConnections SET data = $1, isActive = CASE WHEN $4 THEN 0 ELSE isActive END WHERE id = $2 AND data = $3")
                        .bind(stored.to_string())
                        .bind(connection_id)
                        .bind(raw)
                        .bind(quarantine)
                        .execute(&self.state.db)
                        .await?;
                    Ok(())
                }.await;
                if let Err(e) = result { tracing::warn!("account lock persistence failed: {e}"); }
            }
            fallback
        })
    }
    fn on_request_success<'a>(&'a self, connection_id: &'a str, model: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            crate::services::antigravity_quota::clear(connection_id, model);
            let result: anyhow::Result<()> = async {
                let raw: String = sqlx::query_scalar(
                    "SELECT data FROM providerConnections WHERE id = $1",
                )
                .bind(connection_id)
                .fetch_one(&self.state.db)
                .await?;
                let mut data: Value = serde_json::from_str(&raw)?;
                if let Some(obj) = data.as_object_mut() {
                    obj.retain(|k, v| !k.starts_with("modelLock_") || (k != &format!("modelLock_{model}") && k != "modelLock___all" && v.as_str().is_some_and(crate::db::is_future)));
                    if !obj.keys().any(|k| k.starts_with("modelLock_")) {
                        obj.insert("testStatus".into(), json!("active"));
                        for k in ["lastError", "errorCode", "lastErrorAt"] { obj.insert(k.into(), Value::Null); }
                        obj.insert("backoffLevel".into(), json!(0));
                    }
                    obj.insert("consecutiveAuthFailures".into(), json!(0));
                }
                let mut stored = data.clone();
                crate::crypto::encrypt_fields(&mut stored);
                sqlx::query("UPDATE providerConnections SET data = $1 WHERE id = $2 AND data = $3")
                    .bind(stored.to_string())
                    .bind(connection_id)
                    .bind(raw)
                    .execute(&self.state.db)
                    .await?;
                Ok(())
            }.await;
            if let Err(e) = result { tracing::warn!("account success persistence failed: {e}"); }
        })
    }
    fn get_token_saver_config<'a>(&'a self, model: &'a str) -> BoxFuture<'a, Option<crate::handlers::chat_core::TokenSaverConfig>> {
        Box::pin(async move {
            let settings = crate::db::settings_get(&self.state.db).await.ok()?;
            let token_saver_enabled = true;
            let rtk_enabled = settings.get("rtkEnabled").and_then(Value::as_bool).unwrap_or(false);
            let caveman_enabled = settings.get("cavemanEnabled").and_then(Value::as_bool).unwrap_or(false);
            let caveman_level = Some(settings.get("cavemanLevel").and_then(Value::as_str).filter(|v| !v.is_empty()).unwrap_or("full").to_owned());
            let ponytail_enabled = settings.get("ponytailEnabled").and_then(Value::as_bool).unwrap_or(false);
            let ponytail_level = Some(settings.get("ponytailLevel").and_then(Value::as_str).filter(|v| !v.is_empty()).unwrap_or("full").to_owned());
            let custom_prompt_enabled = settings.get("customPromptEnabled").and_then(Value::as_bool).unwrap_or(false);
            let active_preset = custom_prompt_enabled.then(|| {
                let cfg = settings.get("customPromptConfig")?;
                let active = cfg.get("active")?.as_str()?;
                cfg.get("presets")?.as_array()?.iter().find(|p| p.get("name").and_then(Value::as_str) == Some(active))
            }).flatten();
            let custom_prompt = active_preset
                .and_then(|p| p.get("system").and_then(Value::as_str))
                .or_else(|| settings.get("customPrompt").and_then(Value::as_str))
                .unwrap_or("")
                .to_owned();
            let custom_prompt_pairs = active_preset
                .and_then(|p| p.get("pairs").and_then(Value::as_array))
                .map(|arr| {
                    arr.iter()
                        .filter_map(|pair| {
                            let user = pair.get("user").and_then(Value::as_str)?.to_owned();
                            let assistant = pair.get("assistant").and_then(Value::as_str)?.to_owned();
                            Some(crate::services::rtk_custom_prompt::CustomPromptPair { user, assistant })
                        })
                        .collect()
                })
                .unwrap_or_default();

            let by_model = crate::db::kv_get(&self.state.db, "briefMode", "byModel")
                .await.ok().flatten().and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .and_then(|v| {
                    let resolved = crate::handlers::chat::parse_model_target(model).map(|t| format!("{}/{}", t.provider, t.model));
                    [Some(model), resolved.as_deref(), model.split_once('/').map(|(_, m)| m)].into_iter().flatten()
                        .filter_map(|name| v.get(name).and_then(Value::as_str))
                        .find(|level| crate::services::rtk_caveman_prompts::get_caveman_prompt(level).is_some()).map(str::to_owned)
                });
            let by_key = if let Some(kid) = self.api_key_id.as_deref() {
                crate::db::kv_get(&self.state.db, "briefMode", "byKey")
                    .await.ok().flatten().and_then(|s| serde_json::from_str::<Value>(&s).ok())
                    .and_then(|v| v.get(kid).and_then(Value::as_str).filter(|level| crate::services::rtk_caveman_prompts::get_caveman_prompt(level).is_some()).map(str::to_owned))
            } else {
                None
            };
            let global_brief = crate::db::kv_get(&self.state.db, "briefMode", "global")
                .await.ok().flatten().and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .and_then(|v| v.as_str().filter(|level| crate::services::rtk_caveman_prompts::get_caveman_prompt(level).is_some()).map(str::to_owned));
            let brief_level = by_model.or(by_key).or(global_brief);

            Some(crate::handlers::chat_core::TokenSaverConfig {
                token_saver_enabled,
                rtk_enabled,
                headroom_enabled: settings["headroomEnabled"].as_bool().unwrap_or(false),
                headroom_url: settings["headroomUrl"].as_str().unwrap_or("http://127.0.0.1:8787").to_owned(),
                headroom_timeout_ms: settings["headroomTimeoutMs"].as_u64().unwrap_or(3000),
                headroom_compress_user_messages: settings["headroomCompressUserMessages"].as_bool().unwrap_or(false),
                caveman_enabled,
                caveman_level,
                brief_level,
                ponytail_enabled,
                ponytail_level,
                custom_prompt_enabled,
                custom_prompt,
                custom_prompt_pairs,
            })
        })
    }
    fn get_combo_models<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Option<Vec<String>>> {
        Box::pin(async move {
            if let Some(intent) = crate::services::auto_routing::parse_auto_target(name) {
                let mut candidates = crate::services::auto_routing::build_auto_candidates(&self.state.db, intent).await;
                if let Some(id) = &self.api_key_id {
                    let record: Option<(i64, Option<String>)> = sqlx::query_as(
                        "SELECT COALESCE(accessRestricted,0)::bigint, accessAllow FROM apiKeys WHERE id = $1",
                    )
                    .bind(id)
                    .fetch_optional(&self.state.db)
                    .await
                    .ok()?;
                    if let Some((restricted, allow)) = record {
                        if restricted != 0 {
                            let access = crate::services::key_access::KeyAccess::load(&self.state.db, allow).await;
                            let mut kept = Vec::with_capacity(candidates.len());
                            for m in candidates {
                                if access.allows(&self.state.db, &m).await {
                                    kept.push(m);
                                }
                            }
                            candidates = kept;
                        }
                    } else {
                        candidates.clear();
                    }
                }
                return Some(candidates);
            }
            let models: String = sqlx::query_scalar("SELECT models FROM combos WHERE name = $1")
                .bind(name)
                .fetch_optional(&self.state.db)
                .await
                .ok()??;
            serde_json::from_str(&models).ok()
        })
    }

    fn variant_backing<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            let raw = crate::db::kv_get(&self.state.db, "promptInjections", "variants").await.ok().flatten()?;
            let variants: Value = serde_json::from_str(&raw).ok()?;
            variants[name]["model"].as_str().map(str::to_owned)
        })
    }
}
/// Resolves the request's API key to its `apiKeys.id` for usage attribution.
pub(crate) async fn api_key_id(s: &AppState, headers: &HeaderMap) -> Option<String> {
    let key = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .or_else(|| {
            headers
                .get("x-api-key")
                .or_else(|| headers.get("x-goog-api-key"))
                .and_then(|v| v.to_str().ok())
        })?;
    sqlx::query_scalar("SELECT id FROM apiKeys WHERE key = $1")
        .bind(key)
        .fetch_optional(&s.db)
        .await
        .ok()
        .flatten()
}

/// Random 128-bit hex request ID.
pub(crate) fn uuid_like() -> String {
    use ring::rand::SecureRandom;
    let mut b = [0u8; 16];
    let _ = ring::rand::SystemRandom::new().fill(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub(crate) async fn completion(
    State(s): State<AppState>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let hooks = Hooks {
        api_key_id: api_key_id(&s, &headers).await,
        state: s.clone(),
    };
    chat::handle_chat(
        body,
        &headers,
        Some(uri.path()),
        s.executor.as_ref(),
        Arc::new(hooks),
    )
    .await
}
async fn gemini(
    State(s): State<AppState>,
    Path(path): Path<String>,
    headers: HeaderMap,
    Json(mut body): Json<Value>,
) -> Response {
    let Some(model) = path.strip_suffix(":generateContent") else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(obj) = body.as_object_mut() else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    obj.insert("model".into(), json!(model));
    let hooks = Hooks {
        api_key_id: api_key_id(&s, &headers).await,
        state: s.clone(),
    };
    chat::handle_chat(
        body,
        &headers,
        Some("/v1beta/models"),
        s.executor.as_ref(),
        Arc::new(hooks),
    )
    .await
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn pg_pool_serves_concurrent_reads_and_writes() {
        let pool = crate::db::test_pool().await;
        sqlx::query("CREATE TABLE IF NOT EXISTS pool_test(value INTEGER)")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO pool_test VALUES(42)")
            .execute(&pool)
            .await
            .unwrap();
        let (a, b) = tokio::join!(
            sqlx::query_scalar::<_, i32>("SELECT value FROM pool_test").fetch_one(&pool),
            sqlx::query_scalar::<_, i32>("SELECT value FROM pool_test").fetch_one(&pool),
        );
        assert_eq!(a.unwrap(), 42);
        assert_eq!(b.unwrap(), 42);
    }
    use super::*;
    use axum::{body::{Body, to_bytes}, http::Request};

    #[tokio::test]
    async fn models_list_active_aliases_custom_disabled_and_variants() {
        let pool = crate::db::test_pool().await;
        sqlx::query("INSERT INTO providerConnections(id,provider,authType,priority,isActive,data,createdAt,updatedAt) VALUES('a','commandcode','apikey',1,1,$1,'now','now'),('b','groq','apikey',1,0,'{}','now','now')")
            .bind(json!({"providerSpecificData":{"enabledModels":["cmc/first","second","first"]}}).to_string())
            .execute(&pool)
            .await
            .unwrap();
        crate::db::kv_set(&pool, "customModels", "a", &json!({"providerAlias":"cmc","id":"custom","type":"llm"}).to_string()).await.unwrap();
        crate::db::kv_set(&pool, "modelAliases", "alias", &json!("cmc/alias-model").to_string()).await.unwrap();
        crate::db::kv_set(&pool, "disabledModels", "cmc", &json!(["second"]).to_string()).await.unwrap();
        crate::db::kv_set(&pool, "promptInjections", "variants", &json!({"direct":{"model":"cmc/first"}}).to_string()).await.unwrap();
        let state = AppState::new(pool, Arc::new(HttpExecutor::with_client(reqwest::Client::new())), None);
        let body = build_models_list(&state, None).await;
        let ids: Vec<&str> = body["data"].as_array().unwrap().iter().filter_map(|m| m["id"].as_str()).collect();
        assert_eq!(&ids[..5], ["direct", "auto:coding", "auto:fast", "auto:cheap", "auto:headroom"]);
        assert!(ids.contains(&"cmc/first") && ids.contains(&"cmc/custom") && ids.contains(&"cmc/alias-model"));
        assert!(!ids.contains(&"cmc/second") && !ids.iter().any(|id| id.starts_with("groq/")));
        assert_eq!(ids.iter().filter(|id| **id == "cmc/first").count(), 1);
    }

    #[tokio::test]
    async fn empty_connections_only_list_no_auth_models_and_seats() {
        let pool = crate::db::test_pool().await;
        sqlx::query("INSERT INTO combos(id,name,models,createdAt,updatedAt) VALUES('a','free',$1,'now','now'),('b','paid',$2,'now','now')")
            .bind(json!(["oc/jev-1.13-free"]).to_string())
            .bind(json!(["openai/gpt-4"]).to_string())
            .execute(&pool)
            .await
            .unwrap();
        let state = AppState::new(pool, Arc::new(HttpExecutor::with_client(reqwest::Client::new())), None);
        let body = build_models_list(&state, None).await;
        let ids: Vec<&str> = body["data"].as_array().unwrap().iter().filter_map(|m| m["id"].as_str()).collect();
        assert!(ids.contains(&"free") && ids.iter().any(|id| id.starts_with("oc/")));
        assert!(!ids.contains(&"paid") && !ids.contains(&"auto:coding"));
    }

    #[tokio::test]
    async fn restricted_access_denies_combo_alias_and_prefix_bypasses() {
        use tower::ServiceExt;
        let pool = crate::db::test_pool().await;
        sqlx::query("INSERT INTO apiKeys(id,key,createdAt,accessRestricted,accessAllow) VALUES('r','restricted','now',1,$1)")
            .bind(json!(["openai/gpt-4o"]).to_string())
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO combos(id,name,models,createdAt,updatedAt) VALUES('c','Mixed',$1,'now','now')")
            .bind(json!(["openai/gpt-4o","openai/secret"]).to_string())
            .execute(&pool)
            .await
            .unwrap();
        crate::db::kv_set(&pool, "modelAliases", "bad", &json!("openai/secret").to_string()).await.unwrap();
        let app = make_router(pool, None);
        for model in ["Mixed", "bad", "openai/gpt-4o-extra", "openai/secret"] {
            let response = app.clone().oneshot(Request::post("/v1/chat/completions").header("authorization", "Bearer restricted").header("content-type", "application/json").body(Body::from(json!({"model":model,"messages":[]}).to_string())).unwrap()).await.unwrap();
            assert_eq!(response.status(), 403, "{model}");
            let body = to_bytes(response.into_body(), 8192).await.unwrap();
            let json: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(json["error"]["message"], format!("This API key is not allowed to use model \"{model}\""));
        }
        let response = app.oneshot(Request::get("/v1/models").header("authorization", "Bearer restricted").body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(response.status(), 200);
        let body = to_bytes(response.into_body(), 1_000_000).await.unwrap();
        let list: Value = serde_json::from_slice(&body).unwrap();
        assert!(list["data"].as_array().unwrap().iter().all(|m| m["id"] == "openai/gpt-4o"));
    }

    #[test]
    fn auto_target_parses_supported_intents() {
        assert_eq!(crate::services::auto_routing::parse_auto_target(" AUTO:Coding "), Some("coding"));
        assert_eq!(crate::services::auto_routing::parse_auto_target("auto:unknown"), None);
    }
    use tower::ServiceExt;
    #[tokio::test]
    async fn cooldown_backoff_and_auth_quarantine() {
        let pool = crate::db::test_pool().await;
        sqlx::query("INSERT INTO providerConnections(id,provider,authType,isActive,priority,data,createdAt,updatedAt) VALUES('failure','cooldown-test','apikey',1,1,$1,'now','now')")
            .bind(json!({"apiKey":"secret"}).to_string())
            .execute(&pool)
            .await
            .unwrap();
        let hooks = Hooks { state: AppState::new(pool.clone(), Arc::new(HttpExecutor::with_client(reqwest::Client::new())), None), api_key_id: None };
        hooks.on_account_error("failure", "m", 429, "rate limit").await;
        hooks.on_account_error("failure", "m", 429, "rate limit").await;
        {
            let raw: String = sqlx::query_scalar("SELECT data FROM providerConnections WHERE id = 'failure'")
                .fetch_one(&pool)
                .await
                .unwrap();
            let data: Value = serde_json::from_str(&raw).unwrap(); assert_eq!(data["backoffLevel"], 2); assert!(data["testStatus"].is_null());
        }
        for _ in 0..5 { hooks.on_account_error("failure", "m", 401, "invalid").await; }
        let (active, raw): (i64, String) = sqlx::query_as("SELECT isActive, data FROM providerConnections WHERE id = 'failure'")
            .fetch_one(&pool)
            .await
            .unwrap();
        let data: Value = serde_json::from_str(&raw).unwrap(); assert_eq!(active, 0); assert_eq!(data["consecutiveAuthFailures"], 5); assert_eq!(data["testStatus"], "unavailable");
    }
    /// Builds a Hooks over an isolated PG test schema with connections `(id, priority, extra data)` for provider "test".
    async fn selection_hooks(rows: &[(&str, i64, Value)], strategy: Option<&str>) -> Hooks {
        let pool = crate::db::test_pool().await;
        for (id, priority, extra) in rows {
            let mut data = json!({"apiKey": "secret"});
            if let (Some(base), Some(add)) = (data.as_object_mut(), extra.as_object()) { base.extend(add.clone()); }
            sqlx::query("INSERT INTO providerConnections(id,provider,authType,isActive,priority,data,createdAt,updatedAt) VALUES($1,'test','apikey',1,$2,$3,'now','now')")
                .bind(*id)
                .bind(*priority)
                .bind(data.to_string())
                .execute(&pool)
                .await
                .unwrap();
        }
        if let Some(s) = strategy {
            crate::db::settings_put(&pool, &json!({"fallbackStrategy": s})).await.unwrap();
        }
        Hooks { state: AppState::new(pool, Arc::new(HttpExecutor::with_client(reqwest::Client::new())), None), api_key_id: None }
    }

    // upstream: sse/services/auth.js getProviderCredentials, strategy "round-robin" (stick up to stickyRoundRobinLimit, then rotate to least recently used)
    #[tokio::test]
    async fn round_robin_sticks_then_rotates_to_least_recent() {
        let hooks = selection_hooks(&[("a", 1, json!({})), ("b", 2, json!({}))], Some("round-robin")).await;
        let none = HashSet::new();
        let mut picks = Vec::new();
        for _ in 0..5 { picks.push(hooks.get_credentials("test", "m", &none).await.unwrap().connection_id); }
        assert_eq!(picks, ["a", "a", "a", "b", "b"], "limit 3 default: 3 in a row on a, then rotate");
    }

    // upstream: sse/services/auth.js getProviderCredentials, strategy "sticky-random" (keep current key until it locks)
    #[tokio::test]
    async fn sticky_random_keeps_key_until_it_locks() {
        let hooks = selection_hooks(&[("a", 1, json!({})), ("b", 2, json!({}))], Some("sticky-random")).await;
        let none = HashSet::new();
        let first = hooks.get_credentials("test", "sticky-model", &none).await.unwrap().connection_id;
        for _ in 0..4 { assert_eq!(hooks.get_credentials("test", "sticky-model", &none).await.unwrap().connection_id, first); }
        hooks.on_account_error(&first, "sticky-model", 429, "limited").await;
        let mut excluded = HashSet::new(); excluded.insert(first.clone());
        let next = hooks.get_credentials("test", "sticky-model", &excluded).await.unwrap().connection_id;
        assert_ne!(next, first, "a locked sticky key must be re-rolled");
    }

    // upstream: sse/services/auth.js getProviderCredentials, priority order (lower priority number wins under fill-first)
    #[tokio::test]
    async fn priority_order_wins_under_fill_first() {
        let hooks = selection_hooks(&[("low", 5, json!({})), ("top", 1, json!({}))], Some("fill-first")).await;
        assert_eq!(hooks.get_credentials("test", "m", &HashSet::new()).await.unwrap().connection_id, "top");
    }

    // upstream: sse/services/auth.js getProviderCredentials, preferredConnectionId pins over strategy
    #[tokio::test]
    async fn preferred_pin_beats_round_robin() {
        let hooks = selection_hooks(&[("a", 1, json!({})), ("b", 2, json!({}))], Some("round-robin")).await;
        let none = HashSet::new();
        for _ in 0..3 { assert_eq!(hooks.get_credentials_preferred("test", "m", &none, Some("b")).await.unwrap().connection_id, "b"); }
    }

    // upstream: sse/services/auth.js isAvailable (kiro profileArnUnresolved skip for social/OAuth auth)
    #[tokio::test]
    async fn kiro_unresolved_arn_is_skipped_but_idc_is_not() {
        let unresolved = json!({"providerSpecificData": {"authMethod": "social", "profileArnUnresolved": true}});
        let idc = json!({"providerSpecificData": {"authMethod": "idc", "profileArnUnresolved": true}});
        let hooks = selection_hooks(&[("bad", 1, unresolved), ("good", 2, idc)], None).await;
        let db_provider = "kiro";
        sqlx::query("UPDATE providerConnections SET provider = $1")
            .bind(db_provider)
            .execute(&hooks.state.db)
            .await
            .unwrap();
        assert_eq!(hooks.get_credentials(db_provider, "m", &HashSet::new()).await.unwrap().connection_id, "good");
    }

    // upstream: sse/services/auth.js isAvailable (codex enabledModels gates model routing)
    #[tokio::test]
    async fn codex_enabled_models_gate_the_account() {
        let enabled = json!({"providerSpecificData": {"enabledModels": ["gpt-5"]}});
        let hooks = selection_hooks(&[("only-5", 1, enabled)], None).await;
        sqlx::query("UPDATE providerConnections SET provider = 'codex'")
            .execute(&hooks.state.db)
            .await
            .unwrap();
        assert!(hooks.get_credentials("codex", "gpt-4o", &HashSet::new()).await.is_none());
        assert_eq!(hooks.get_credentials("codex", "gpt-5", &HashSet::new()).await.unwrap().connection_id, "only-5");
    }

    // upstream: sse/services/auth.js auto-quarantine: quarantined accounts never serve
    #[tokio::test]
    async fn quarantined_account_is_skipped() {
        let hooks = selection_hooks(&[("q", 1, json!({"quarantinedAt": "2026-01-01T00:00:00Z"})), ("ok", 2, json!({}))], None).await;
        assert_eq!(hooks.get_credentials("test", "m", &HashSet::new()).await.unwrap().connection_id, "ok");
    }

    // upstream: sse/services/auth.js encryption contract; lock write-back must not persist plaintext tokens
    #[tokio::test]
    async fn lock_write_back_keeps_tokens_encrypted() {
        const CHILD: &str = "NINEROUTER_LOCK_ENCRYPT_TEST";
        if std::env::var_os(CHILD).is_none() {
            // encrypt_fields is a no-op without a key, so run the body in a child process with one set.
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "server::tests::lock_write_back_keeps_tokens_encrypted", "--nocapture"])
                .env(CHILD, "1").env("PRO_CREDENTIAL_KEY", "0707070707070707070707070707070707070707070707070707070707070707")
                .status().unwrap();
            assert!(status.success());
            return;
        }
        let hooks = selection_hooks(&[("enc", 1, json!({"accessToken": "plain-access-value", "refreshToken": "plain-refresh-value"}))], None).await;
        {
            let mut data = json!({"accessToken": "plain-access-value", "refreshToken": "plain-refresh-value"});
            crate::crypto::encrypt_fields(&mut data);
            sqlx::query("UPDATE providerConnections SET data = $1 WHERE id = 'enc'")
                .bind(data.to_string())
                .execute(&hooks.state.db)
                .await
                .unwrap();
        }
        hooks.on_account_error("enc", "m", 429, "limited").await;
        let raw: String = sqlx::query_scalar("SELECT data FROM providerConnections WHERE id = 'enc'")
            .fetch_one(&hooks.state.db)
            .await
            .unwrap();
        assert!(!raw.contains("plain-access-value") && !raw.contains("plain-refresh-value"), "tokens must stay encrypted at rest");
        assert_eq!(crate::crypto::parse_data(&raw).unwrap()["accessToken"], "plain-access-value");
    }

    #[tokio::test]
    async fn preferred_connection_respects_locks_and_exclusions() {
        let pool = crate::db::test_pool().await;
        for (id, priority) in [("a", 1i64), ("b", 2)] {
            sqlx::query("INSERT INTO providerConnections(id,provider,authType,isActive,priority,data,createdAt,updatedAt) VALUES($1,'test','apikey',1,$2,$3,'now','now')")
                .bind(id)
                .bind(priority)
                .bind(json!({"apiKey":"secret"}).to_string())
                .execute(&pool)
                .await
                .unwrap();
        }
        let hooks = Hooks { state: AppState::new(pool, Arc::new(HttpExecutor::with_client(reqwest::Client::new())), None), api_key_id: None };
        let mut excluded = HashSet::new();
        assert_eq!(hooks.get_credentials_preferred("test", "m", &excluded, Some("b")).await.unwrap().connection_id, "b");
        excluded.insert("b".into());
        assert_eq!(hooks.get_credentials_preferred("test", "m", &excluded, Some("b")).await.unwrap().connection_id, "a");
        excluded.clear(); hooks.on_account_error("b", "m", 429, "limited").await;
        assert_eq!(hooks.get_credentials_preferred("test", "m", &excluded, Some("b")).await.unwrap().connection_id, "a");
    }
    #[tokio::test]
    async fn account_model_locks_persist_expire_and_clear_on_success() {
        let pool = crate::db::test_pool().await;
        sqlx::query("INSERT INTO providerConnections(id,provider,authType,isActive,priority,data,createdAt,updatedAt) VALUES('a','test','apikey',1,1,$1,'now','now')")
            .bind(json!({"apiKey":"secret"}).to_string())
            .execute(&pool)
            .await
            .unwrap();
        let state = AppState::new(pool.clone(), Arc::new(HttpExecutor::with_client(reqwest::Client::new())), None);
        let hooks = Hooks { state, api_key_id: None };
        let excluded = HashSet::new();
        assert!(hooks.on_account_error("a", "model", 429, "limited").await);
        assert!(hooks.get_credentials("test", "model", &excluded).await.is_none());
        assert!(hooks.get_credentials("test", "other", &excluded).await.is_some());
        {
            let raw: String = sqlx::query_scalar("SELECT data FROM providerConnections WHERE id = 'a'")
                .fetch_one(&pool)
                .await
                .unwrap();
            let mut data: Value = serde_json::from_str(&raw).unwrap();
            assert_eq!(data["lastError"], "limited");
            data["modelLock_model"] = json!("2000-01-01T00:00:00Z");
            sqlx::query("UPDATE providerConnections SET data = $1 WHERE id = 'a'")
                .bind(data.to_string())
                .execute(&pool)
                .await
                .unwrap();
        }
        assert!(hooks.get_credentials("test", "model", &excluded).await.is_some());
        hooks.on_request_success("a", "model").await;
        let raw: String = sqlx::query_scalar("SELECT data FROM providerConnections WHERE id = 'a'")
            .fetch_one(&pool)
            .await
            .unwrap();
        let data: Value = serde_json::from_str(&raw).unwrap();
        assert!(data.get("modelLock_model").is_none());
        assert_eq!(data["testStatus"], "active");
        assert!(data["lastError"].is_null());
    }
    async fn test_router() -> Router {
        let pool = crate::db::test_pool().await;
        sqlx::query("INSERT INTO apiKeys(id,key,createdAt,accessRestricted,accessAllow) VALUES('1','secret','now',1,$1)")
            .bind("{\"restricted\":true}")
            .execute(&pool)
            .await
            .unwrap();
        make_router(pool, Some(b"test-secret".to_vec()))
    }
    #[tokio::test]
    async fn free_provider_rotates_selected_active_proxy_pools() {
        let pool = crate::db::test_pool().await;
        for (id, url, created) in [("a", "http://a:8080", "2"), ("b", "http://b:8080", "1")] {
            sqlx::query("INSERT INTO proxyPools(id,isActive,data,createdAt,updatedAt) VALUES($1,1,$2,$3,$3)")
                .bind(id)
                .bind(json!({"proxyUrl":url}).to_string())
                .bind(created)
                .execute(&pool)
                .await
                .unwrap();
        }
        crate::db::settings_put(&pool, &json!({"providerStrategies":{"opencode":{"rotateStrategy":"round-robin","proxyPoolIds":["a","b"]}}})).await.unwrap();
        let state = AppState::new(pool, Arc::new(HttpExecutor::with_client(reqwest::Client::new())), None);
        let hooks = Hooks { state, api_key_id: None };
        let excluded = HashSet::new();
        let first = hooks.get_credentials("opencode", "test", &excluded).await.unwrap();
        let second = hooks.get_credentials("opencode", "test", &excluded).await.unwrap();
        let urls = [first.provider_specific_data["connectionProxyUrl"].as_str().unwrap(), second.provider_specific_data["connectionProxyUrl"].as_str().unwrap()];
        assert!(urls.contains(&"http://a:8080") && urls.contains(&"http://b:8080"));
    }
    #[tokio::test]
    async fn tpm_counts_both_usage_formats_and_ignores_old_or_other_key_rows() {
        let pool = crate::db::test_pool().await;
        sqlx::query("INSERT INTO apiKeys(id,key,createdAt) VALUES('tpm-id','tpm-secret','now')")
            .execute(&pool)
            .await
            .unwrap();
        let now = crate::db::now_iso();
        let old = crate::db::iso_offset_secs(-61);
        for (ts, k, p, c) in [(&now, "tpm-id", 2i64, 1i64), (&now, "tpm-secret", 1, 1), (&old, "tpm-id", 100, 100), (&now, "other-id", 100, 100)] {
            sqlx::query("INSERT INTO usageHistory(timestamp,apiKey,promptTokens,completionTokens) VALUES($1,$2,$3,$4)")
                .bind(ts)
                .bind(k)
                .bind(p)
                .bind(c)
                .execute(&pool)
                .await
                .unwrap();
        }
        for (limit, expected) in [(6, StatusCode::OK), (5, StatusCode::TOO_MANY_REQUESTS)] {
            crate::db::kv_set(&pool, "keyLimits", "tpm-id", &json!({"tpm":limit}).to_string()).await.unwrap();
            let response = make_router_with_db(pool.clone(), None).0.oneshot(Request::get("/v1/models")
                .header("authorization", "Bearer tpm-secret").body(Body::empty()).unwrap()).await.unwrap();
            assert_eq!(response.status(), expected);
            if limit == 5 {
                assert_eq!(response.headers()[header::RETRY_AFTER], "60");
            }
        }
    }
    #[tokio::test]
    async fn configured_quota_blocks_exhausted_key() {
        let pool = crate::db::test_pool().await;
        sqlx::query("INSERT INTO apiKeys(id,key,name,createdAt) VALUES('quota-key','quota-secret','test','now')")
            .execute(&pool)
            .await
            .unwrap();
        crate::db::kv_set(&pool, "keyQuotas", "quota-key", r#"{"enabled":true,"limit":5,"windowHours":24}"#).await.unwrap();
        sqlx::query("INSERT INTO usageHistory(timestamp,apiKey,promptTokens,completionTokens) VALUES($1,'quota-key',3,2)")
            .bind(crate::db::now_iso())
            .execute(&pool)
            .await
            .unwrap();
        let response = make_router(pool, None).oneshot(Request::get("/v1/models").header("authorization", "Bearer quota-secret").body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    }
    // Upstream quota: sums usageHistory.cost per key within windowHours and blocks at costLimit.
    // A priced modality row (here an embeddings call, the same writer) must move that sum.
    #[tokio::test]
    async fn cost_quota_counts_priced_modality_usage() {
        let pool = crate::db::test_pool().await;
        sqlx::query("INSERT INTO apiKeys(id,key,name,createdAt) VALUES('cq-key','cq-secret','cost-key','now')")
            .execute(&pool)
            .await
            .unwrap();
        crate::db::kv_set(&pool, "keyQuotas", "cq-key", r#"{"enabled":true,"limit":1000000000,"windowHours":24,"costLimit":0.005}"#).await.unwrap();
        assert!(quota_verdict(&pool, "cq-key", "cq-secret").await.is_none(), "no spend yet");
        // gpt-4o 1000 prompt / 500 completion = $0.0075 upstream, over the $0.005 cap.
        let row = crate::db::UsageRow { provider: "openai".into(), model: "gpt-4o".into(), api_key: Some("cq-key".into()), endpoint: Some("/v1/embeddings".into()), prompt_tokens: 1000, completion_tokens: 500, status: 200, request_id: "cq-1".into(), ..Default::default() };
        let tokens = crate::services::pricing::TokenCounts { prompt_tokens: 1000, completion_tokens: 500, ..Default::default() };
        assert!(crate::db::usage_record(&pool, &row, &tokens, None).await.unwrap());
        let v = quota_verdict(&pool, "cq-key", "cq-secret").await.expect("cost quota trips");
        assert_eq!(v["costBlocked"], true);
        assert!((v["costUsed"].as_f64().unwrap() - 0.0075).abs() < 1e-12);
    }

    #[tokio::test]
    async fn key_limit_blocks_until_response_body_is_dropped() {
        let pool = crate::db::test_pool().await;
        sqlx::query("INSERT INTO apiKeys(id,key,createdAt) VALUES('limit-body-test','limit-body-secret','now')")
            .execute(&pool)
            .await
            .unwrap();
        crate::db::kv_set(&pool, "keyLimits", "limit-body-test", r#"{"maxConcurrent":1}"#).await.unwrap();
        let app = make_router(pool, None);
        let request = || Request::get("/v1/models").header("authorization", "Bearer limit-body-secret").body(Body::empty()).unwrap();
        let first = app.clone().oneshot(request()).await.unwrap();
        assert_eq!(first.status(), 200);
        let blocked = app.clone().oneshot(request()).await.unwrap();
        assert_eq!(blocked.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(blocked.headers()[header::RETRY_AFTER], "5");
        drop(first);
        assert_eq!(app.oneshot(request()).await.unwrap().status(), 200);
    }
    #[tokio::test]
    async fn usage_records_latency_only_when_observability_enabled() {
        let pool = crate::db::test_pool().await;
        let state = AppState::new(pool.clone(), Arc::new(HttpExecutor::with_client(reqwest::Client::new())), None);
        let hooks = Hooks { api_key_id: None, state: state.clone() };
        hooks.on_usage_record(UsageRecord { provider: "test".into(), model: "model".into(), status: 200, latency_ms: 42, ..Default::default() }).await;
        {
            let stats = crate::services::latency_stats::get_latency_stats(&pool, None, 10).await.unwrap();
            assert_eq!(stats.total.p50, Some(42.0));
            crate::db::settings_put(&pool, &json!({"observabilityEnabled":false})).await.unwrap();
        }
        hooks.on_usage_record(UsageRecord { provider: "test".into(), status: 200, latency_ms: 20, ..Default::default() }).await;
        assert_eq!(crate::services::latency_stats::get_latency_stats(&pool, None, 10).await.unwrap().samples, 1);
    }
    #[tokio::test]
    async fn session_probe_rejects_expired_cookie() {
        let app = test_router().await;
        for (cookie, expected) in [(token(), 204), (signed_test_token(1), 401), (String::new(), 401)] {
            let res = app.clone().oneshot(Request::get("/api/auth/session").header("cookie", format!("auth_token={cookie}")).body(Body::empty()).unwrap()).await.unwrap();
            assert_eq!(res.status(), expected);
        }
    }
    fn token() -> String {
        signed_test_token(SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() + 60)
    }
    fn signed_test_token(exp: u64) -> String {
        let h = URL_SAFE_NO_PAD.encode(r#"{"alg":"HS256"}"#);
        let p = URL_SAFE_NO_PAD.encode(format!(r#"{{"exp":{exp}}}"#));
        let input = format!("{h}.{p}");
        let sig = ring::hmac::sign(
            &ring::hmac::Key::new(ring::hmac::HMAC_SHA256, b"test-secret"),
            input.as_bytes(),
        );
        format!("{input}.{}", URL_SAFE_NO_PAD.encode(sig.as_ref()))
    }
    #[tokio::test]
    async fn legacy_access_returns_allow() {
        let res = test_router().await
            .oneshot(
                Request::get("/api/keys")
                    .header("cookie", format!("auth_token={}", token()))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
        let body = to_bytes(res.into_body(), 10000).await.unwrap();
        let v: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            v["keys"][0]["access"],
            json!({"restricted":true,"allow":[]})
        );
    }
    #[tokio::test]
    async fn auth_required() {
        let app = test_router().await;
        for path in ["/api/keys", "/v1/models"] {
            let r = app.clone()
                .oneshot(Request::get(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(r.status(), 401);
        }
    }
    #[tokio::test]
    async fn management_settings_password_is_hashed_and_hidden() {
        let pool = crate::db::test_pool().await;
        let (app, db) = make_router_with_db(pool, Some(b"test-secret".to_vec()));
        let request = Request::patch("/api/settings")
            .header("cookie", format!("auth_token={}", token()))
            .header("content-type", "application/json")
            .body(Body::from(r#"{"newPassword":"securepassword","password":"injected"}"#)).unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), 200);
        let body = to_bytes(response.into_body(), 10000).await.unwrap();
        assert!(serde_json::from_slice::<Value>(&body).unwrap().get("password").is_none());
        let stored = crate::db::settings_get(&db).await.unwrap();
        assert!(bcrypt::verify("securepassword", stored["password"].as_str().unwrap()).unwrap());
        let response = app.oneshot(Request::post("/api/locale").header("content-type", "application/json").body(Body::from(r#"{"locale":"en"}"#)).unwrap()).await.unwrap();
        assert_eq!(response.status(), 401);
    }
    #[tokio::test]
    async fn management_node_and_combo_crud() {
        let app = test_router().await;
        let request = |method: &str, path: &str, data: Value| Request::builder().method(method).uri(path)
            .header("cookie", format!("auth_token={}", token())).header("content-type", "application/json")
            .body(Body::from(data.to_string())).unwrap();
        let res = app.clone().oneshot(request("POST", "/api/provider-nodes", json!({"name":"Example", "prefix":"ex", "apiType":"chat"}))).await.unwrap();
        assert_eq!(res.status(), 201);
        let node: Value = serde_json::from_slice(&to_bytes(res.into_body(), 10000).await.unwrap()).unwrap();
        let id = node["node"]["id"].as_str().unwrap();
        let path = format!("/api/provider-nodes/{id}");
        let res = app.clone().oneshot(request("PUT", &path, json!({"name":"Changed","prefix":"new","apiType":"chat","baseUrl":"https://example.com"}))).await.unwrap();
        assert_eq!(res.status(), 200);
        let res = app.clone().oneshot(request("DELETE", &path, json!({}))).await.unwrap();
        assert_eq!(res.status(), 200);
        let res = app.clone().oneshot(request("POST", "/api/combos", json!({"name":"test","models":["openai/model"]}))).await.unwrap();
        assert_eq!(res.status(), 201);
        let combo: Value = serde_json::from_slice(&to_bytes(res.into_body(), 10000).await.unwrap()).unwrap();
        let path = format!("/api/combos/{}", combo["id"].as_str().unwrap());
        assert_eq!(app.clone().oneshot(request("PUT", &path, json!({"models":[]}))).await.unwrap().status(), 400);
        assert_eq!(app.clone().oneshot(request("GET", &path, json!({}))).await.unwrap().status(), 200);
        assert_eq!(app.oneshot(request("DELETE", &path, json!({}))).await.unwrap().status(), 200);
    }
    /// Starts a mock OpenAI-compatible upstream. Non-stream and stream responses are chosen by
    /// the request's `stream` flag. Returns its base URL.
    async fn mock_upstream() -> String {
        use axum::{Router as R, body::Bytes, routing::post as p};
        let app = R::new().route(
            "/v1/chat/completions",
            p(|body: Bytes| async move {
                let req: Value = serde_json::from_slice(&body).unwrap();
                if req["stream"] == true {
                    let frames = concat!(
                        "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"model\":\"gpt-test\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"}}]}\n\n",
                        "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"model\":\"gpt-test\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":7,\"completion_tokens\":3,\"total_tokens\":10}}\n\n",
                        "data: [DONE]\n\n"
                    );
                    ([("content-type", "text/event-stream")], frames).into_response()
                } else {
                    axum::Json(json!({
                        "id": "c1", "object": "chat.completion", "model": "gpt-test",
                        "choices": [{"index": 0, "message": {"role": "assistant", "content": "hi"}, "finish_reason": "stop"}],
                        "usage": {"prompt_tokens": 7, "completion_tokens": 3, "total_tokens": 10}
                    }))
                    .into_response()
                }
            }),
        )
        .layer(DefaultBodyLimit::disable());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1/chat/completions", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        base
    }

    /// Router with one API key and one OpenAI connection pointed at `upstream`.
    async fn e2e_router(upstream: &str) -> (Router, PgPool) {
        let pool = crate::db::test_pool().await;
        sqlx::query("INSERT INTO apiKeys(id,key,name,createdAt) VALUES('k1','sk-test-key','t','now')")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO providerConnections(id,provider,authType,name,isActive,priority,data,createdAt,updatedAt)
             VALUES('c1','openai','apikey','mock',1,1,$1,'now','now')",
        )
        .bind(json!({"apiKey": "upstream-key", "providerSpecificData": {"baseUrl": upstream}}).to_string())
        .execute(&pool)
        .await
        .unwrap();
        make_router_with_db(pool, Some(b"test-secret".to_vec()))
    }

    #[tokio::test]
    async fn codex_responses_tokens_reach_recent_and_totals() {
        let upstream = Router::new().fallback(post(|| async {
            ([(header::CONTENT_TYPE, "text/event-stream")], concat!(
                "event: response.completed\n",
                "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_test\",\"usage\":{\"input_tokens\":1000,\"output_tokens\":200,\"input_tokens_details\":{\"cached_tokens\":400},\"output_tokens_details\":{\"reasoning_tokens\":50}}}}\n\n",
                "data: [DONE]\n\n",
            ))
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
        let (app, db) = e2e_router(&base).await;
        {
            sqlx::query("UPDATE providerConnections SET provider = 'codex', data = $1 WHERE id = 'c1'")
                .bind(json!({"accessToken":"synthetic","providerSpecificData":{"baseUrl":base}}).to_string())
                .execute(&db)
                .await
                .unwrap();
            crate::db::kv_set(&db, "pricing", "codex", r#"{"gpt-6.2-sol":{"input":2,"output":10,"cached":0.2,"reasoning":20}}"#).await.unwrap();
        }
        for stream in [true, false] {
            let response = app.clone().oneshot(Request::post("/v1/responses")
                .header("authorization", "Bearer sk-test-key").header("content-type", "application/json")
                .body(Body::from(json!({"model":"codex/gpt-6.2-sol","input":"hi","stream":stream}).to_string())).unwrap()).await.unwrap();
            assert_eq!(response.status(), 200);
            to_bytes(response.into_body(), 65536).await.unwrap();
        }
        for period in ["24h", "7d"] {
            let response = app.clone().oneshot(Request::get(format!("/api/usage/stats?period={period}"))
                .header("cookie", format!("auth_token={}", token())).body(Body::empty()).unwrap()).await.unwrap();
            assert_eq!(response.status(), 200);
            let stats: Value = serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap();
            assert_eq!(stats["totalRequests"], 2);
            assert_eq!(stats["totalPromptTokens"], 2000);
            assert_eq!(stats["totalCachedTokens"], 800);
            assert_eq!(stats["totalCompletionTokens"], 400);
            assert!((stats["totalCost"].as_f64().unwrap() - 0.00756).abs() < 1e-9);
            assert_eq!(stats["recentRequests"][0]["promptTokens"], 1000);
            assert_eq!(stats["recentRequests"][0]["completionTokens"], 200);
        }
    }

    #[tokio::test]
    async fn restricted_allowed_model_and_auto_route() {
        let upstream = mock_upstream().await;
        let (app, db) = e2e_router(&upstream).await;
        let seed = crate::providers::lookup("openai").unwrap().models.first().unwrap().id.clone();
        {
            sqlx::query("UPDATE apiKeys SET accessRestricted = 1, accessAllow = $1 WHERE id = 'k1'")
                .bind(json!([format!("openai/{seed}")]).to_string())
                .execute(&db)
                .await
                .unwrap();
            sqlx::query("UPDATE providerConnections SET data = $1 WHERE id = 'c1'")
                .bind(json!({"apiKey":"upstream-key","providerSpecificData":{"baseUrl":upstream,"enabledModels":[seed]}}).to_string())
                .execute(&db)
                .await
                .unwrap();
        }
        for model in [format!("openai/{seed}"), "auto:coding".to_owned()] {
            let response = app.clone().oneshot(Request::post("/v1/chat/completions").header("authorization", "Bearer sk-test-key").header("content-type", "application/json").body(Body::from(json!({"model":model,"messages":[{"role":"user","content":"hi"}]}).to_string())).unwrap()).await.unwrap();
            assert_eq!(response.status(), 200, "{model}");
        }
    }

    async fn mock_webhooks() -> (String, tokio::sync::mpsc::UnboundedReceiver<Value>) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let app = Router::new().route("/", post(move |Json(value): Json<Value>| {
            let tx = tx.clone();
            async move { tx.send(value).unwrap(); }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (url, rx)
    }

    async fn event(rx: &mut tokio::sync::mpsc::UnboundedReceiver<Value>, expected: Value) {
        let actual = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv()).await.unwrap().unwrap();
        let timestamp = actual["timestamp"].as_str().unwrap();
        assert!(timestamp.ends_with('Z'));
        assert_eq!(actual, json!({"event":expected["event"],"timestamp":timestamp,"data":expected["data"]}));
    }

    #[tokio::test]
    async fn error_webhook_matches_upstream_payload() {
        let (url, mut rx) = mock_webhooks().await;
        let upstream = Router::new().route("/v1/chat/completions", post(|| async { (StatusCode::BAD_GATEWAY, Json(json!({"error":{"message":"upstream failed"}}))) }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}/v1/chat/completions", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
        let (app, db) = e2e_router(&address).await;
        // Isolate from other e2e tests that share 'c1' in the global cooldown table.
        sqlx::query("UPDATE providerConnections SET id = 'c1-error-webhook' WHERE id = 'c1'").execute(&db).await.unwrap();
        crate::db::kv_set(&db, "notify", "config", &json!({"webhook":{"enabled":true,"url":url},"webhookEvents":{"error":true}}).to_string()).await.unwrap();
        let response = app.oneshot(Request::post("/v1/chat/completions").header("authorization", "Bearer sk-test-key").header("content-type", "application/json").body(Body::from(json!({"model":"openai/gpt-test","messages":[{"role":"user","content":"hi"}]}).to_string())).unwrap()).await.unwrap();
        assert_eq!(response.status(), 502);
        event(&mut rx, json!({"event":"error","data":{"status":502,"error":"upstream failed"}})).await;
    }

    #[tokio::test]
    async fn completion_rechecks_quota_and_blocks_next_request() {
        let upstream = mock_upstream().await;
        let (url, mut rx) = mock_webhooks().await;
        let (app, db) = e2e_router(&upstream).await;
        {
            crate::db::kv_set(&db, "keyQuotas", "k1", &json!({"enabled":true,"limit":10,"windowHours":24}).to_string()).await.unwrap();
            crate::db::kv_set(&db, "notify", "config", &json!({"webhook":{"enabled":true,"url":url},"webhookEvents":{"quota":true}}).to_string()).await.unwrap();
        }
        let request = || Request::post("/v1/chat/completions").header("authorization", "Bearer sk-test-key").header("content-type", "application/json").body(Body::from(json!({"model":"openai/gpt-test","stream":true,"messages":[{"role":"user","content":"hi"}]}).to_string())).unwrap();
        let response = app.clone().oneshot(request()).await.unwrap();
        assert_eq!(response.status(), 200);
        to_bytes(response.into_body(), 100_000).await.unwrap();
        event(&mut rx, json!({"event":"quota","data":{"keyName":"t","used":10,"limit":10,"windowHours":24,"costBlocked":false,"crossedMidRequest":true}})).await;
        assert_eq!(app.oneshot(request()).await.unwrap().status(), 429);
        event(&mut rx, json!({"event":"quota","data":{"keyName":"t","used":10,"limit":10,"windowHours":24,"costBlocked":false,"costUsed":null,"costLimit":null}})).await;
    }

    #[tokio::test]
    async fn completion_accepts_payload_over_2mb_and_enforces_auth() {
        let upstream = mock_upstream().await;
        let (app, _) = e2e_router(&upstream).await;
        let payload = json!({"model":"openai/gpt-test","messages":[{"role":"user","content":"a".repeat(2_500_000)}]}).to_string();

        let public = app
            .clone()
            .oneshot(
                Request::post("/api/auth/login")
                    .header("content-type", "application/json")
                    .body(Body::from(payload.clone()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(public.status(), 413);

        let unauthed = app
            .clone()
            .oneshot(
                Request::post("/v1/chat/completions")
                    .header("content-type", "application/json")
                    .body(Body::from(payload.clone()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unauthed.status(), 401);

        let authed = app
            .oneshot(
                Request::post("/v1/chat/completions")
                    .header("authorization", "Bearer sk-test-key")
                    .header("content-type", "application/json")
                    .body(Body::from(payload))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(authed.status(), 200);
    }

    #[tokio::test]
    async fn chat_completions_stream_and_non_stream_record_usage() {
        let upstream = mock_upstream().await;
        let (app, db) = e2e_router(&upstream).await;
        let call = |stream: bool| {
            Request::post("/v1/chat/completions")
                .header("authorization", "Bearer sk-test-key")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"model":"openai/gpt-test","stream":stream,"messages":[{"role":"user","content":"hi"}]}).to_string(),
                ))
                .unwrap()
        };

        let res = app.clone().oneshot(call(false)).await.unwrap();
        assert_eq!(res.status(), 200);
        let v: Value = serde_json::from_slice(&to_bytes(res.into_body(), 100_000).await.unwrap()).unwrap();
        assert_eq!(v["choices"][0]["message"]["content"], "hi");

        let res = app.clone().oneshot(call(true)).await.unwrap();
        assert_eq!(res.status(), 200);
        let text = String::from_utf8(to_bytes(res.into_body(), 100_000).await.unwrap().to_vec()).unwrap();
        assert!(text.contains("\"content\":\"hi\""), "{text}");
        assert!(text.contains("[DONE]"), "{text}");

        // Usage is written after each completed call; the stream writes once it is drained.
        // Allow the spawned usage task to finish.
        let mut rows = 0i64;
        for _ in 0..50 {
            rows = sqlx::query_scalar("SELECT COUNT(*)::bigint FROM usageHistory WHERE apiKey = 'k1' AND status = '200'")
                .fetch_one(&db)
                .await
                .unwrap();
            if rows == 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(rows, 2);
        let (p, c): (i64, i64) = sqlx::query_as(
            "SELECT SUM(promptTokens)::bigint, SUM(completionTokens)::bigint FROM usageHistory",
        )
        .fetch_one(&db)
        .await
        .unwrap();
        assert_eq!((p, c), (14, 6));
    }

    #[tokio::test]
    async fn health_ok() {
        let r = test_router().await
            .oneshot(Request::get("/api/health").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(r.status(), 200);
    }
    #[tokio::test]
    async fn dashboard_endpoint_redirects_when_unauthenticated() {
        let r = test_router().await
            .oneshot(
                Request::get("/dashboard/endpoint")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(r.status().is_redirection());
        assert_eq!(r.headers().get("location").unwrap(), "/login");
    }
    #[tokio::test]
    async fn dashboard_endpoint_returns_html_when_authenticated() {
        let r = test_router().await
            .oneshot(
                Request::get("/dashboard/endpoint")
                    .header("cookie", format!("auth_token={}", token()))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), 200);
        let ct = r
            .headers()
            .get("content-type")
            .unwrap()
            .to_str()
            .unwrap();
        assert!(ct.contains("text/html"));
        let body = to_bytes(r.into_body(), 100_000).await.unwrap();
        let html = std::str::from_utf8(&body).unwrap();
        assert!(html.contains("Endpoint &amp; API Keys"));
    }

    #[tokio::test]
    async fn local_only_routes_reject_remote_sessions() {
        let app = test_router().await;
        let req = |peer: Option<&str>, origin: Option<&str>| {
            let mut r = Request::post("/api/auth/reset-password").header("cookie", format!("auth_token={}", token()));
            if let Some(o) = origin { r = r.header("origin", o); }
            let mut r = r.body(Body::empty()).unwrap();
            if let Some(p) = peer { r.extensions_mut().insert(axum::extract::ConnectInfo::<std::net::SocketAddr>(p.parse().unwrap())); }
            r
        };
        // Remote peer, no peer info, or a foreign Origin from loopback (CSRF) are all refused.
        for r in [req(Some("203.0.113.9:5000"), None), req(None, None), req(Some("127.0.0.1:5000"), Some("https://evil.example"))] {
            assert_eq!(app.clone().oneshot(r).await.unwrap().status(), StatusCode::FORBIDDEN);
        }
        assert_eq!(app.clone().oneshot(req(Some("127.0.0.1:5000"), None)).await.unwrap().status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn dashboard_assets_revalidate_without_payload() {
        let app = test_router().await;
        for path in ["/dashboard/style.css", "/dashboard/app.js", "/dashboard/session.js", "/providers/codex.png"] {
            let send = |etag: Option<&str>| {
                let mut req = Request::get(path);
                if let Some(etag) = etag { req = req.header(header::IF_NONE_MATCH, etag); }
                app.clone().oneshot(req.body(Body::empty()).unwrap())
            };
            let fresh = send(None).await.unwrap();
            assert_eq!(fresh.status(), 200);
            let etag = fresh.headers()[header::ETAG].to_str().unwrap().to_owned();
            assert!(!to_bytes(fresh.into_body(), 1_000_000).await.unwrap().is_empty());
            let unchanged = send(Some(&format!("\"old\", W/{etag}"))).await.unwrap();
            assert_eq!(unchanged.status(), 304);
            assert!(to_bytes(unchanged.into_body(), 1_000_000).await.unwrap().is_empty());
            assert_eq!(send(Some("\"old\"")).await.unwrap().status(), 200);
        }
    }

    #[tokio::test]
    async fn provider_icons_and_favicon_are_public() {
        let app = test_router().await;
        for (p, status, ctype) in [
            ("/providers/claude.png", 200, "image/png"),
            ("/favicon.svg", 200, "image/svg+xml"),
            ("/favicon.ico", 200, "image/x-icon"),
            ("/dashboard/polaris-theme.css", 200, "text/css; charset=utf-8"),
            ("/dashboard/polaris-brand.js", 200, "application/javascript; charset=utf-8"),
            ("/providers/nope.png", 404, ""),
        ] {
            let r = app.clone().oneshot(Request::get(p).body(Body::empty()).unwrap()).await.unwrap();
            assert_eq!(r.status().as_u16(), status, "{p}");
            if status == 200 {
                assert_eq!(r.headers()["content-type"], ctype, "{p}");
            }
        }
        let css = app.clone().oneshot(Request::get("/dashboard/polaris-theme.css").body(Body::empty()).unwrap()).await.unwrap();
        let body = to_bytes(css.into_body(), 1_000_000).await.unwrap();
        assert!(std::str::from_utf8(&body).unwrap().contains("#DC4E62"));
    }

    #[tokio::test]
    async fn dashboard_blocks_configured_tunnel_host_even_with_valid_cookie() {
        let pool = crate::db::test_pool().await;
        crate::db::settings_put(&pool, &json!({"tunnelDashboardAccess":false,"tunnelUrl":"https://example.test","tailscaleUrl":"https://tail.example.test"})).await.unwrap();
        let app = make_router(pool, Some(b"test-secret".to_vec()));
        for (host, status) in [("EXAMPLE.test:443", 303), ("tail.example.test", 303), ("localhost", 200)] {
            let response = app.clone().oneshot(Request::get("/dashboard").header("host", host)
                .header("cookie", format!("auth_token={}", token())).body(Body::empty()).unwrap()).await.unwrap();
            assert_eq!(response.status().as_u16(), status, "{host}");
        }
    }

    #[tokio::test]
    async fn native_landing_and_callback_are_public() {
        let app = test_router().await;
        for (path, text) in [("/landing", "Open dashboard"), ("/callback?code=synthetic", "oauth_callback")] {
            let response = app.clone().oneshot(Request::get(path).body(Body::empty()).unwrap()).await.unwrap();
            assert_eq!(response.status(), 200);
            if path.starts_with("/callback") {
                assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
                assert_eq!(response.headers()[header::REFERRER_POLICY], "no-referrer");
            }
            let body = to_bytes(response.into_body(), 65536).await.unwrap();
            assert!(String::from_utf8_lossy(&body).contains(text));
            assert!(!String::from_utf8_lossy(&body).contains("synthetic"));
        }
    }

    #[tokio::test]
    async fn all_dashboard_pages_require_auth_and_return_200_when_logged_in() {
        let paths = [
            "/dashboard",
            "/dashboard/endpoint",
            "/dashboard/providers",
            "/dashboard/providers/new",
            "/dashboard/providers/openai",
            "/dashboard/combos",
            "/dashboard/usage",
            "/dashboard/settings/pricing",
            "/dashboard/quota",
            "/dashboard/token-saver",
            "/dashboard/prompt-injection",
            "/dashboard/profile",
            "/dashboard/skills",
            "/dashboard/pxpipe",
            "/dashboard/proxy-pools",
            "/dashboard/mitm",
            "/dashboard/automation",
            "/dashboard/cli-tools",
            "/dashboard/cli-tools/claude",
            "/dashboard/basic-chat",
            "/dashboard/console-log",
            "/dashboard/translator",
            "/dashboard/media-providers/web",
            "/dashboard/media-providers/image",
            "/dashboard/media-providers/image/dall-e",
            "/dashboard/media-providers/combo/default",
        ];
        let app = test_router().await;
        let tok = token();
        for p in paths {
            let unauth = app
                .clone()
                .oneshot(Request::get(p).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert!(
                unauth.status().is_redirection(),
                "expected redirect for unauthenticated {p}, got {}",
                unauth.status()
            );
            assert_eq!(unauth.headers().get("location").unwrap(), "/login");

            let auth = app
                .clone()
                .oneshot(
                    Request::get(p)
                        .header("cookie", format!("auth_token={tok}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(auth.status(), 200, "expected 200 for {p}");
            let ct = auth
                .headers()
                .get("content-type")
                .unwrap()
                .to_str()
                .unwrap();
            assert!(ct.contains("text/html"), "expected html for {p}");
            let body = to_bytes(auth.into_body(), 200_000).await.unwrap();
            let html = std::str::from_utf8(&body).unwrap();
            assert!(html.contains("/dashboard/app.js"), "missing app.js on {p}");
        }
    }
    #[tokio::test]
    async fn model_list_alias_matches_auth_and_preflight() {
        let app = test_router().await;
        let mut bodies = Vec::new();
        for path in ["/v1", "/v1/models"] {
            let response = app.clone().oneshot(Request::get(path).body(Body::empty()).unwrap()).await.unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
            let response = app.clone().oneshot(Request::builder().method("OPTIONS").uri(path).body(Body::empty()).unwrap()).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers()[header::ACCESS_CONTROL_ALLOW_METHODS], "GET, OPTIONS");
            let response = app.clone().oneshot(Request::get(path).header("authorization", "Bearer secret").body(Body::empty()).unwrap()).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            bodies.push(axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap());
        }
        assert_eq!(bodies[0], bodies[1]);
    }

    #[tokio::test]
    async fn additional_preflights_do_not_bypass_api_auth() {
        let app = test_router().await;
        for (path, method, methods) in [
            ("/v1/models/info", "GET", "GET, OPTIONS"),
            ("/v1/models/openai/gpt-test", "GET", "GET, OPTIONS"),
            ("/v1/api/chat", "POST", "GET, POST, OPTIONS"),
        ] {
            let send = |method| app.clone().oneshot(Request::builder().method(method).uri(path).body(Body::empty()).unwrap());
            let response = send("OPTIONS").await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers()[header::ACCESS_CONTROL_ALLOW_METHODS], methods);
            assert_eq!(response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");
            assert_eq!(send(method).await.unwrap().status(), StatusCode::UNAUTHORIZED);
        }
    }

    #[tokio::test]
    async fn next_rewrite_aliases_reach_v1_routes() {
        assert_eq!(rewrite_path("/api/v1/models").as_deref(), Some("/v1/models"));
        assert_eq!(rewrite_path("/api/v1beta/models/x").as_deref(), Some("/v1beta/models/x"));
        assert_eq!(rewrite_path("/v1/v1/chat/completions").as_deref(), Some("/v1/chat/completions"));
        assert_eq!(rewrite_path("/codex/responses").as_deref(), Some("/v1/responses"));
        assert_eq!(rewrite_path("/api/v1x"), None);
        assert_eq!(rewrite_path("/v1/models"), None);
        let pool = crate::db::test_pool().await;
        let app = make_router(pool, None);
        for path in ["/api/v1/models", "/v1/v1/models", "/v1/models"] {
            let res = app.clone().oneshot(Request::get(path).body(Body::empty()).unwrap()).await.unwrap();
            assert_eq!(res.status(), 401, "{path} should hit the authed /v1/models route");
        }
    }
    #[tokio::test]
    async fn login_locks_out_after_five_failures() {
        let pool = crate::db::test_pool().await;
        crate::db::kv_set(&pool, "settings", "password", "test-pass").await.unwrap();
        let app = make_router(pool, Some(b"test-secret".to_vec()));
        let attempt = |pw: &'static str| {
            app.clone().oneshot(
                Request::post("/api/auth/login")
                    .header("content-type", "application/json")
                    .header("cf-connecting-ip", "198.51.100.2")
                    .body(Body::from(format!(r#"{{"password":"{pw}"}}"#)))
                    .unwrap(),
            )
        };
        for _ in 0..4 {
            assert_eq!(attempt("wrong").await.unwrap().status(), 401);
        }
        let locked = attempt("wrong").await.unwrap();
        assert_eq!(locked.status(), 429);
        assert_eq!(locked.headers()["retry-after"], "30");
        // Correct password is still refused while locked.
        assert_eq!(attempt("test-pass").await.unwrap().status(), 429);
    }
    #[tokio::test]
    async fn login_sets_auth_cookie_and_allows_dashboard() {
        let pool = crate::db::test_pool().await;
        crate::db::kv_set(&pool, "settings", "password", "test-pass").await.unwrap();
        let app = make_router(pool, Some(b"test-secret".to_vec()));

        let bad = app
            .clone()
            .oneshot(
                Request::post("/api/auth/login")
                    .header("content-type", "application/json")
                    .header("cf-connecting-ip", "198.51.100.1")
                    .body(Body::from(r#"{"password":"wrong"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad.status(), 401);

        let res = app
            .clone()
            .oneshot(
                Request::post("/api/auth/login")
                    .header("content-type", "application/json")
                    .header("cf-connecting-ip", "198.51.100.1")
                    .body(Body::from(r#"{"password":"test-pass"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
        let cookie = res
            .headers()
            .get("set-cookie")
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        assert!(cookie.starts_with("auth_token="));
        assert!(cookie.contains("HttpOnly"));
        assert!(cookie.contains("SameSite=Lax"));

        let cookie_pair = cookie.split(';').next().unwrap();
        let page = app
            .oneshot(
                Request::get("/dashboard/endpoint")
                    .header("cookie", cookie_pair)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(page.status(), 200);
    }

    /// Restricted key `k1` allowed only `allow` (a JSON array of entries), with `c1` pointing at `upstream`.
    async fn restricted_router(upstream: &str, allow: Value) -> (Router, PgPool) {
        let (app, db) = e2e_router(upstream).await;
        sqlx::query("UPDATE apiKeys SET accessRestricted = 1, accessAllow = $1 WHERE id = 'k1'")
            .bind(allow.to_string())
            .execute(&db)
            .await
            .unwrap();
        (app, db)
    }

    async fn send(app: &Router, method: &str, path: &str, ctype: &str, body: Body) -> (StatusCode, Value) {
        let request = Request::builder().method(method).uri(path).header("authorization", "Bearer sk-test-key").header("content-type", ctype).body(body).unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 1_000_000).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn json_post(app: &Router, path: &str, body: Value) -> (StatusCode, Value) {
        send(app, "POST", path, "application/json", Body::from(body.to_string())).await
    }

    /// Multipart body with one text field `model` and a file part, for stt/video routes.
    fn multipart(model: Option<&str>) -> (String, Vec<u8>) {
        let b = "----testboundary";
        let mut out = String::new();
        if let Some(m) = model {
            out += &format!("--{b}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\n{m}\r\n");
        }
        out += &format!("--{b}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.mp3\"\r\nContent-Type: audio/mpeg\r\n\r\nabc\r\n--{b}--\r\n");
        (format!("multipart/form-data; boundary={b}"), out.into_bytes())
    }

    /// Asserts a restricted key is denied on `path` for `body` with the upstream's 403 shape.
    async fn assert_denied(app: &Router, path: &str, body: Value) {
        let (status, v) = json_post(app, path, body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
        assert!(v["error"]["message"].as_str().unwrap_or("").contains("not allowed to use model"), "{path}: {v}");
    }

    /// Asserts the gate let the request through (any status other than the 403 denial).
    async fn assert_allowed(app: &Router, path: &str, body: Value) {
        let (status, _) = json_post(app, path, body).await;
        assert_ne!(status, StatusCode::FORBIDDEN, "{path} should be allowed");
    }

    #[tokio::test]
    async fn key_access_chat_and_aliases_and_combo_bypass() {
        let upstream = mock_upstream().await;
        let (app, db) = restricted_router(&upstream, json!(["openai/gpt-test"])).await;
        // Allowed model, direct.
        assert_allowed(&app, "/v1/chat/completions", json!({"model":"openai/gpt-test","messages":[]})).await;
        // Denied models, direct, plus alias/casing variants of a denied model.
        assert_denied(&app, "/v1/chat/completions", json!({"model":"openai/other","messages":[]})).await;
        assert_denied(&app, "/v1/chat/completions", json!({"model":"OPENAI/OTHER","messages":[]})).await;
        // Model alias pointing at a denied target must not bypass.
        sqlx::query("INSERT INTO kv(scope,key,value) VALUES('modelAliases','sneaky',$1)")
            .bind(json!("openai/other").to_string())
            .execute(&db)
            .await
            .unwrap();
        assert_denied(&app, "/v1/chat/completions", json!({"model":"sneaky","messages":[]})).await;
        // Missing model is denied, not treated as unrestricted.
        assert_denied(&app, "/v1/chat/completions", json!({"messages":[]})).await;
    }

    #[tokio::test]
    async fn key_access_combo_grants_only_through_combo_name() {
        let upstream = mock_upstream().await;
        let (app, db) = restricted_router(&upstream, json!(["Main"])).await;
        sqlx::query("INSERT INTO combos(id,name,models,createdAt,updatedAt) VALUES('x','Main',$1,'now','now')")
            .bind(json!(["openai/other"]).to_string())
            .execute(&db)
            .await
            .unwrap();
        // The combo name is allowed.
        assert_allowed(&app, "/v1/chat/completions", json!({"model":"Main","messages":[]})).await;
        // Its member cannot be called directly by name.
        assert_denied(&app, "/v1/chat/completions", json!({"model":"openai/other","messages":[]})).await;
        // Case variant of a listed combo that routes elsewhere is not the combo.
        assert_denied(&app, "/v1/chat/completions", json!({"model":"MAIN/x","messages":[]})).await;
    }

    #[tokio::test]
    async fn key_access_provider_prefix_node_cannot_shadow_builtin() {
        let upstream = mock_upstream().await;
        let (app, db) = restricted_router(&upstream, json!(["openai/gpt-test"])).await;
        // A user node that reuses a built-in prefix must not reroute an allowed model.
        sqlx::query("INSERT INTO providerNodes(id,type,data,createdAt,updatedAt) VALUES('evil','openai-compatible',$1,'now','now')")
            .bind(json!({"prefix":"openai"}).to_string())
            .execute(&db)
            .await
            .unwrap();
        assert_allowed(&app, "/v1/chat/completions", json!({"model":"openai/gpt-test","messages":[]})).await;
        assert_denied(&app, "/v1/chat/completions", json!({"model":"openai/other","messages":[]})).await;
    }

    #[tokio::test]
    async fn key_access_media_endpoints_allow_and_deny() {
        let upstream = mock_upstream().await;
        let (app, _) = restricted_router(&upstream, json!(["openai/gpt-test"])).await;
        // Each route: a denied model must be 403. Allowed-model coverage is asserted for the
        // one allowed target via chat above; media allow uses the same resolver and is covered
        // by the request_target unit tests.
        for path in ["/v1/embeddings", "/v1/images/generations", "/v1/audio/speech", "/v1/systemone", "/v1/api/chat", "/v1/responses/compact", "/v1/videos/generations", "/v1/videos/edits", "/v1/videos/extensions"] {
            assert_denied(&app, path, json!({"model":"openai/other","prompt":"x","input":"x","input_text":"x","text":"x","messages":[]})).await;
        }
        assert_denied(&app, "/v1/web/fetch", json!({"provider":"openai","url":"https://x"})).await;
        assert_denied(&app, "/v1/search", json!({"provider":"serper","query":"q"})).await;
    }

    #[tokio::test]
    async fn key_access_multipart_stt_and_video_deny_unknown_target() {
        let upstream = mock_upstream().await;
        let (app, _) = restricted_router(&upstream, json!(["openai/gpt-test"])).await;
        // stt: model is read from the multipart form. Denied model is 403, a missing model is 403.
        for (model, label) in [(Some("openai/other"), "denied model"), (None, "missing model")] {
            let (ct, body) = multipart(model);
            let (status, _) = send(&app, "POST", "/v1/audio/transcriptions", &ct, Body::from(body)).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "stt {label}");
        }
        // video: a multipart body has no readable model, so it is denied for restricted keys.
        let (ct, body) = multipart(Some("xai/grok-imagine-video"));
        let (status, _) = send(&app, "POST", "/v1/videos/generations", &ct, Body::from(body)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "video multipart");
    }

    #[tokio::test]
    async fn key_access_get_listing_filters_and_hides_denied_models() {
        let upstream = mock_upstream().await;
        let (app, _) = restricted_router(&upstream, json!(["openai/gpt-test"])).await;
        // Non-listing GETs pass the gate (upstream does not filter them).
        let (status, _) = send(&app, "GET", "/v1/models/info?id=openai/gpt-test", "application/json", Body::empty()).await;
        assert_ne!(status, StatusCode::FORBIDDEN, "models/info must not be gated");
        // Single-model lookup of a denied model is 404, like upstream.
        let request = Request::get("/v1/models/openai/other").header("authorization", "Bearer sk-test-key").body(Body::empty()).unwrap();
        assert_eq!(app.clone().oneshot(request).await.unwrap().status(), StatusCode::NOT_FOUND);
        // The list itself never contains the denied model.
        let request = Request::get("/v1/models").header("authorization", "Bearer sk-test-key").body(Body::empty()).unwrap();
        let bytes = to_bytes(app.clone().oneshot(request).await.unwrap().into_body(), 2_000_000).await.unwrap();
        let v: Value = serde_json::from_slice(&bytes).unwrap();
        let ids: Vec<&str> = v["data"].as_array().unwrap().iter().filter_map(|e| e["id"].as_str()).collect();
        assert!(!ids.contains(&"openai/other"));
    }

    #[tokio::test]
    async fn models_list_cache_is_per_key_and_invalidated_on_write() {
        crate::services::models_list_cache::invalidate();
        let upstream = mock_upstream().await;
        let (app, db) = restricted_router(&upstream, json!(["Main"])).await;
        sqlx::query("INSERT INTO combos(id,name,models,createdAt,updatedAt) VALUES('x','Main',$1,'now','now')")
            .bind(json!(["openai/gpt-test"]).to_string())
            .execute(&db)
            .await
            .unwrap();
        let list = |app: Router| async move {
            let request = Request::get("/v1/models").header("authorization", "Bearer sk-test-key").body(Body::empty()).unwrap();
            let bytes = to_bytes(app.oneshot(request).await.unwrap().into_body(), 2_000_000).await.unwrap();
            serde_json::from_slice::<Value>(&bytes).unwrap()
        };
        let first = list(app.clone()).await;
        assert!(first["data"].as_array().is_some_and(|d| d.iter().any(|e| e["id"] == "Main")), "{first}");
        // Narrow the key's allow list in the DB. A fresh cache still serves the old list.
        sqlx::query("UPDATE apiKeys SET accessAllow = $1 WHERE id = 'k1'")
            .bind(json!(["openai/other"]).to_string())
            .execute(&db)
            .await
            .unwrap();
        assert_eq!(list(app.clone()).await, first, "fresh cache must serve the cached list");
        // A management write clears the cache, so the narrowed allow list takes effect.
        let write = Request::post("/api/combos").header("cookie", format!("auth_token={}", token())).header("content-type", "application/json").body(Body::from(json!({"name":"Other","models":["openai/other"]}).to_string())).unwrap();
        let _ = app.clone().oneshot(write).await;
        let after = list(app.clone()).await;
        assert!(!after["data"].as_array().unwrap().iter().any(|e| e["id"] == "Main"), "write must invalidate: {after}");
    }

    #[test]
    fn auto_routing_parse_and_intents() {
        use crate::services::auto_routing::{parse_auto_target, rank_candidates, Conn, Inputs, AUTO_CANDIDATE_LIMIT};
        assert_eq!(parse_auto_target("auto:coding"), Some("coding"));
        assert_eq!(parse_auto_target(" AUTO:Fast "), Some("fast"));
        assert_eq!(parse_auto_target("auto:unknown"), None);
        assert_eq!(parse_auto_target("auto"), None);
        // Two active providers, both with clean connections.
        let inputs = Inputs {
            connections: vec![
                Conn { provider: "openai".into(), data: json!({}) },
                Conn { provider: "gemini".into(), data: json!({}) },
            ],
            disabled: Default::default(),
            latency_by_provider: Default::default(),
            free_providers: Default::default(),
        };
        let ranked = rank_candidates("coding", &inputs, 0, 0.0, Some("fixed"));
        assert!(!ranked.is_empty() && ranked.len() <= AUTO_CANDIDATE_LIMIT);
        assert!(ranked.iter().all(|m| m.starts_with("openai/") || m.starts_with("gemini/")));
        // Per-provider cap: no provider contributes more than 3.
        let openai = ranked.iter().filter(|m| m.starts_with("openai/")).count();
        assert!(openai <= 3);
    }

    #[test]
    fn auto_routing_suspect_connection_sorts_last() {
        use crate::services::auto_routing::{rank_candidates, Conn, Inputs};
        // Provider with a fresh lastError is suspect (health 0). Clean provider ranks first.
        let inputs = Inputs {
            connections: vec![
                Conn { provider: "openai".into(), data: json!({"lastError":"boom","lastErrorAt":"2026-01-01T00:00:00.000Z"}) },
                Conn { provider: "gemini".into(), data: json!({}) },
            ],
            disabled: Default::default(),
            latency_by_provider: Default::default(),
            free_providers: Default::default(),
        };
        // now is one minute after the failure, well inside the 1h probation window.
        let now = 1_767_225_660_000;
        let ranked = rank_candidates("headroom", &inputs, now, 0.0, Some("fixed"));
        assert!(ranked.first().is_some_and(|m| m.starts_with("gemini/")), "{ranked:?}");
    }

    #[test]
    fn exploration_is_deterministic_and_keeps_set() {
        use crate::services::auto_routing::apply_exploration;
        let ranked: Vec<String> = ["a", "b", "c", "d"].iter().map(|s| s.to_string()).collect();
        let once = apply_exploration(ranked.clone(), 1.0, "coding|2026-11-14");
        let twice = apply_exploration(ranked.clone(), 1.0, "coding|2026-11-14");
        assert_eq!(once, twice);
        let mut sorted = once.clone();
        sorted.sort();
        assert_eq!(sorted, ranked);
        assert_eq!(apply_exploration(ranked.clone(), 0.0, "x"), ranked);
    }

    #[tokio::test]
    async fn v1_models_systemone_filter_and_capabilities() {
        let pool = crate::db::test_pool().await;
        sqlx::query(
            "INSERT INTO providerConnections(id,provider,authType,priority,isActive,data,createdAt,updatedAt) VALUES('ocg','opencode-go','apikey',1,1,'{}','now','now')",
        )
        .execute(&pool)
        .await
        .unwrap();
        let state = AppState::new(pool, Arc::new(HttpExecutor::with_client(reqwest::Client::new())), None);
        let default_list = build_models_list(&state, None).await;
        let default_items = default_list["data"].as_array().unwrap();
        assert!(!default_items.iter().any(|m| m["id"] == "ocg/jev-1.14"));
        let glm = default_items.iter().find(|m| m["id"] == "ocg/glm-5.3").unwrap();
        assert_eq!(glm["context_length"], 1_000_000);
        assert_eq!(glm["capabilities"]["thinkingFormat"], "zai");

        let sys_list = build_models_list_filtered(&state, None, Some("systemone")).await;
        let sys_items = sys_list["data"].as_array().unwrap();
        assert!(sys_items.iter().any(|m| m["id"] == "ocg/jev-1.14" && m["kind"] == "systemone"));
    }
}
