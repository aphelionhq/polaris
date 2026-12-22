use crate::server::AppState;
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::{
    digest::{SHA256, digest},
    rand::{SecureRandom, SystemRandom},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgPool;
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

#[derive(Clone)]
struct OAuthSession {
    provider: String,
    code_verifier: String,
    redirect_uri: String,
    created_at: Instant,
    config: Option<crate::oauth::Config>,
    nonce: Option<String>,
    retained_client_id: Option<String>,
    google_result: std::sync::Arc<tokio::sync::OnceCell<(StatusCode, Value)>>,
    reconnect_id: Option<String>,
    google_code: std::sync::Arc<OnceLock<ring::digest::Digest>>,
}

static OAUTH_SESSIONS: OnceLock<Mutex<HashMap<String, OAuthSession>>> = OnceLock::new();

fn sessions() -> &'static Mutex<HashMap<String, OAuthSession>> {
    OAUTH_SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn router() -> Router<AppState> {
    Router::new().route(
        "/api/oauth/{provider}/{action}",
        get(oauth_get).post(oauth_post),
    )
}

pub fn public_router() -> Router<AppState> {
    Router::new().route("/api/oauth/{provider}/callback", get(oauth_callback))
}

pub(crate) fn random_b64_pub(bytes: usize) -> String {
    random_b64(bytes)
}

pub(crate) fn pkce_challenge_pub(verifier: &str) -> String {
    pkce_challenge(verifier)
}

fn random_b64(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    SystemRandom::new().fill(&mut buf).ok();
    URL_SAFE_NO_PAD.encode(buf)
}

fn pkce_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(digest(&SHA256, verifier.as_bytes()).as_ref())
}

fn store_session(state: String, session: OAuthSession) {
    if let Ok(mut map) = sessions().lock() {
        map.retain(|_, s| s.created_at.elapsed() < Duration::from_secs(900));
        map.insert(state, session);
    }
}

fn take_verified_session(state: &str, provider: &str) -> Option<OAuthSession> {
    let mut map = sessions().lock().ok()?;
    let sess = map.get(state)?;
    if sess.provider != provider || sess.created_at.elapsed() >= Duration::from_secs(900) {
        return None;
    }
    map.remove(state)
}

fn canonical_oauth_provider(provider: &str) -> &str {
    if provider == "kimi-coding" { "kimi" } else { provider }
}

async fn reconnect_lookup_error(
    db: &PgPool,
    provider: &str,
    reconnect_id: Option<&str>,
) -> Option<Response> {
    let target_id = reconnect_id?;
    let expected = canonical_oauth_provider(provider);
    let found = sqlx::query_scalar::<_, String>(
        "SELECT provider FROM providerConnections WHERE id = $1",
    )
    .bind(target_id)
    .fetch_optional(db)
    .await
    .ok()
    .flatten();
    if found.as_deref() == Some(expected) {
        None
    } else {
        Some(
            (
                StatusCode::NOT_FOUND,
                Json(json!({ "error": "Connection to reconnect not found for this provider" })),
            )
                .into_response(),
        )
    }
}

#[allow(clippy::too_many_arguments)]
async fn reconnect_oauth_connection(
    db: &PgPool,
    connection_id: &str,
    provider: &str,
    access_token: Option<&str>,
    refresh_token: Option<&str>,
    expires_in: Option<i64>,
    email: Option<&str>,
    display_name: Option<&str>,
    provider_specific: Value,
) -> sqlx::Result<Value> {
    let canonical = canonical_oauth_provider(provider);
    let (row_provider, raw_data, row_email): (String, String, Option<String>) =
        sqlx::query_as("SELECT provider, data, email FROM providerConnections WHERE id = $1")
            .bind(connection_id)
            .fetch_one(db)
            .await?;
    if row_provider != canonical {
        return Err(sqlx::Error::RowNotFound);
    }
    let now = crate::db::now_iso();
    let expires_at = expires_in.map(crate::db::iso_offset_secs);
    let mut data = crate::crypto::parse_data(&raw_data).unwrap_or_else(|| json!({}));
    let Some(obj) = data.as_object_mut() else {
        return Err(sqlx::Error::Protocol("invalid connection data".into()));
    };
    obj.retain(|k, _| !k.starts_with("modelLock_"));
    for k in ["lastError", "errorCode", "lastErrorAt", "rateLimitedUntil", "quarantinedAt", "quarantineReason"] {
        obj.remove(k);
    }
    obj.insert("testStatus".into(), json!("active"));
    obj.insert("backoffLevel".into(), json!(0));
    obj.insert("consecutiveAuthFailures".into(), json!(0));
    if let Some(at) = access_token {
        obj.insert("accessToken".into(), json!(at));
    }
    if let Some(rt) = refresh_token {
        obj.insert("refreshToken".into(), json!(rt));
    }
    if let Some(ea) = &expires_at {
        obj.insert("expiresAt".into(), json!(ea));
    }
    let next_email = email.filter(|s| !s.is_empty());
    if let Some(em) = next_email {
        obj.insert("email".into(), json!(em));
    }
    let next_display = display_name.filter(|s| !s.is_empty());
    if let Some(dn) = next_display {
        obj.insert("displayName".into(), json!(dn));
    }
    if let Some(new_psd) = provider_specific.as_object()
        && !new_psd.is_empty()
    {
        let merged = obj
            .entry("providerSpecificData")
            .or_insert_with(|| json!({}));
        if let Some(merged_obj) = merged.as_object_mut() {
            for (k, v) in new_psd {
                if !v.is_null() {
                    merged_obj.insert(k.clone(), v.clone());
                }
            }
        }
    }
    let final_email = next_email
        .map(str::to_owned)
        .or(row_email)
        .or_else(|| obj.get("email").and_then(Value::as_str).map(str::to_owned));
    let final_display = obj
        .get("displayName")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let mut stored = data;
    crate::crypto::encrypt_fields(&mut stored);
    sqlx::query("UPDATE providerConnections SET email = $1, updatedAt = $2, data = $3 WHERE id = $4")
        .bind(&final_email)
        .bind(&now)
        .bind(stored.to_string())
        .bind(connection_id)
        .execute(db)
        .await?;
    Ok(json!({
        "id": connection_id,
        "provider": canonical,
        "email": final_email,
        "displayName": final_display,
    }))
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn save_oauth_connection(
    db: &PgPool,
    provider: &str,
    auth_type: &str,
    access_token: Option<&str>,
    refresh_token: Option<&str>,
    expires_in: Option<i64>,
    email: Option<&str>,
    display_name: Option<&str>,
    provider_specific: Value,
) -> sqlx::Result<Value> {
    let id = format!("conn-{}", random_b64(9));
    let now = crate::db::now_iso();
    let expires_at = expires_in.map(crate::db::iso_offset_secs);
    let pool_size: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM providerConnections WHERE provider = $1",
    )
    .bind(provider)
    .fetch_one(db)
    .await?;
    let fallback_name = format!("Account {}", pool_size + 1);
    let name = if provider == "github" {
        provider_specific["githubLogin"]
            .as_str()
            .or(provider_specific["githubEmail"].as_str())
            .or(email)
    } else {
        email
    }
    .filter(|s| !s.is_empty())
    .unwrap_or(&fallback_name);
    let priority: i64 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(priority), 0)::bigint + 1 FROM providerConnections WHERE provider = $1",
    )
    .bind(provider)
    .fetch_one(db)
    .await?;
    let mut data = json!({
        "id": id,
        "provider": provider,
        "authType": auth_type,
        "testStatus": "active",
        "isActive": true,
        "name": name,
        "priority": priority,
        "providerSpecificData": provider_specific,
    });
    if let Some(at) = access_token {
        data["accessToken"] = json!(at);
    }
    if let Some(rt) = refresh_token {
        data["refreshToken"] = json!(rt);
    }
    if let Some(ea) = &expires_at {
        data["expiresAt"] = json!(ea);
    }
    if let Some(em) = email {
        data["email"] = json!(em);
    }
    if let Some(dn) = display_name {
        data["displayName"] = json!(dn);
    }

    crate::crypto::encrypt_fields(&mut data);
    sqlx::query(
        "INSERT INTO providerConnections(id, provider, authType, name, email, isActive, createdAt, updatedAt, data, priority)
         VALUES($1, $2, $3, $4, $5, 1, $6, $6, $7, $8)",
    )
    .bind(&id)
    .bind(provider)
    .bind(auth_type)
    .bind(name)
    .bind(email)
    .bind(&now)
    .bind(data.to_string())
    .bind(priority)
    .execute(db)
    .await?;

    Ok(json!({
        "id": id,
        "provider": provider,
        "email": email,
        "displayName": display_name,
    }))
}

#[derive(Deserialize)]
struct CallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
}

async fn complete_google_callback(app: &AppState, state: &str, code: &str, reconnect: Option<&str>) -> Response {
    let session = sessions().lock().ok().and_then(|map| {
        map.get(state).filter(|session| session.provider == "google-ai-plan" && session.created_at.elapsed() < Duration::from_secs(900)).cloned()
    });
    let Some(session) = session else {
        return (StatusCode::BAD_REQUEST, Json(json!({"error":"Invalid or expired OAuth state"}))).into_response();
    };
    if code.is_empty() || reconnect.is_some_and(|id| session.reconnect_id.as_deref().is_some_and(|retained| retained != id)) {
        return (StatusCode::BAD_REQUEST, Json(json!({"error":"Invalid Google AI callback fields"}))).into_response();
    }
    let fingerprint = digest(&SHA256, code.as_bytes());
    let retained = session.google_code.get_or_init(|| fingerprint);
    if retained.as_ref() != fingerprint.as_ref() {
        return (StatusCode::BAD_REQUEST, Json(json!({"error":"OAuth code does not match the original callback"}))).into_response();
    }
    let app = app.clone();
    let code = code.to_owned();
    let reconnect = session.reconnect_id.clone().or_else(|| reconnect.map(str::to_owned));
    // Keep the exchange alive if either HTTP caller disconnects.
    let task = tokio::spawn(async move {
        session.google_result.get_or_init(|| async {
            if let Some(response) = reconnect_lookup_error(&app.db, "google-ai-plan", reconnect.as_deref()).await {
                return google_callback_json(response).await;
            }
            match crate::oauth::google_ai_plan::complete_exchange(&code, &session.code_verifier, &session.redirect_uri, session.nonce.as_deref()).await {
                Ok(tokens) => google_callback_json(finish_tokens_with_reconnect(&app, "google-ai-plan", tokens, reconnect.as_deref()).await).await,
                Err(error) => (StatusCode::BAD_GATEWAY, json!({"error":error})),
            }
        }).await.clone()
    });
    let (status, body) = task.await.unwrap_or_else(|_| (StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"OAuth exchange failed"})));
    (status, Json(body)).into_response()
}

async fn google_callback_json(response: Response) -> (StatusCode, Value) {
    let status = response.status();
    match axum::body::to_bytes(response.into_body(), 64 * 1024).await.ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()) {
        Some(body) => (status, body),
        None => (StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Invalid OAuth exchange response"})),
    }
}

async fn oauth_callback(
    State(state_app): State<AppState>,
    Path(provider): Path<String>,
    Query(q): Query<CallbackQuery>,
) -> Response {
    if let Some(err) = q.error {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": err,
                "errorDescription": q.error_description
            })),
        )
            .into_response();
    }
    let Some(state_val) = q.state.as_deref().filter(|s| !s.is_empty()) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Missing OAuth state" })),
        )
            .into_response();
    };
    let Some(code) = q.code.as_deref().filter(|s| !s.is_empty()) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Missing authorization code" })),
        )
            .into_response();
    };
    if provider == "google-ai-plan" {
        return complete_google_callback(&state_app, state_val, code, None).await;
    }
    let Some(session) = take_verified_session(state_val, &provider) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Invalid or expired OAuth state" })),
        )
            .into_response();
    };
    let Some(cfg) = crate::oauth::provider(&provider) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Unknown or unconfigured OAuth provider" })),
        )
            .into_response();
    };
    if matches!(provider.as_str(), "chatgpt" | "chatgpt-plan" | "siwc") {
        return match crate::oauth::chatgpt::complete_exchange(
            code,
            &session.code_verifier,
            &session.redirect_uri,
            session.nonce.as_deref(),
            session.retained_client_id.as_deref(),
        )
        .await
        {
            Ok(tokens) => finish_tokens(&state_app, "chatgpt", tokens).await,
            Err(e) => (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "error": e })),
            )
                .into_response(),
        };
    }
    let verifier = cfg.pkce.then_some(session.code_verifier.as_str());
    match crate::oauth::exchange_code(&cfg, code, &session.redirect_uri, verifier, state_val).await
    {
        Ok(tokens) => {
            finish_tokens(
                &state_app,
                &provider,
                serde_json::to_value(tokens).unwrap_or(json!({})),
            )
            .await
        }
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn oauth_get(
    State(_state_app): State<AppState>,
    Path((provider, action)): Path<(String, String)>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    match action.as_str() {
        "authorize" => {
            let cfg = if matches!(provider.as_str(), "cline" | "gitlab") {
                crate::oauth::authorize_custom::config(&provider, &json!(params)).ok()
            } else {
                crate::oauth::provider(&provider)
            };
            let Some(cfg) = cfg else {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": format!("Unknown or unconfigured OAuth provider: {provider}") })),
                )
                    .into_response();
            };
            let redirect_uri = params
                .get("redirect_uri")
                .cloned()
                .unwrap_or_else(|| "http://localhost:8080/callback".to_string());
            let state = random_b64(24);
            let verifier = random_b64(32);
            let challenge = pkce_challenge(&verifier);
            let nonce = matches!(provider.as_str(), "google-ai-plan" | "chatgpt" | "chatgpt-plan" | "siwc")
                .then(|| random_b64(32));
            let force_consent = params
                .get("force_consent")
                .or_else(|| params.get("forceConsent"))
                .is_some_and(|v| v == "true" || v == "1")
                || params.get("prompt").is_some_and(|v| v == "consent");
            let login_hint = params.get("login_hint").map(String::as_str);
            let retained_client_id = params
                .get("client_id")
                .or_else(|| params.get("clientId"))
                .cloned();
            let result = if matches!(provider.as_str(), "cline" | "gitlab") {
                crate::oauth::authorize_custom::authorize(
                    &cfg,
                    &provider,
                    &redirect_uri,
                    &state,
                    &challenge,
                )
            } else {
                crate::oauth::authorization_url_with_options(
                    &cfg,
                    &redirect_uri,
                    &state,
                    Some(&challenge),
                    nonce.as_deref(),
                    force_consent,
                    login_hint,
                    retained_client_id.as_deref(),
                )
            };
            match result {
                Ok(authorize_url) => {
                    store_session(
                        state.clone(),
                        OAuthSession {
                            provider,
                            code_verifier: verifier.clone(),
                            redirect_uri: redirect_uri.clone(),
                            created_at: Instant::now(),
                            config: Some(cfg.clone()),
                            nonce: nonce.clone(),
                            retained_client_id,
                            google_result: Default::default(),
                            google_code: Default::default(),
                            reconnect_id: params.get("reconnectConnectionId").cloned(),
                        },
                    );
                    Json(json!({
                        "authorizeUrl": authorize_url,
                        "authUrl": authorize_url,
                        "state": state,
                        "codeChallenge": challenge,
                        "codeVerifier": verifier,
                        "redirectUri": redirect_uri,
                    }))
                    .into_response()
                }
                Err(e) => (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "error": e.to_string() })),
                )
                    .into_response(),
            }
        }
        "device-code" => {
            if crate::oauth::device::supports(&provider) {
                return match crate::oauth::device::start(&provider, &json!(params)).await {
                    Ok(v) => Json(v).into_response(),
                    Err(e) => (
                        StatusCode::BAD_GATEWAY,
                        Json(json!({"error":e.to_string()})),
                    )
                        .into_response(),
                };
            }
            let Some(cfg) = crate::oauth::provider(&provider) else {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": format!("Unknown or unconfigured OAuth provider: {provider}") })),
                )
                    .into_response();
            };
            if cfg.device_url.is_none() {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": "Provider does not support device code flow" })),
                )
                    .into_response();
            }
            match crate::oauth::device_code(&cfg).await {
                Ok(v) => Json(v).into_response(),
                Err(e) => (
                    StatusCode::BAD_GATEWAY,
                    Json(json!({ "error": e.to_string() })),
                )
                    .into_response(),
            }
        }
        "poll-status" => {
            let Some(st) = params.get("state").filter(|s| !s.is_empty()) else {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": "Missing state" })),
                )
                    .into_response();
            };
            let known = sessions()
                .lock()
                .ok()
                .and_then(|m| m.get(st).map(|s| s.provider == provider))
                .unwrap_or(false);
            Json(json!({ "status": if known { "pending" } else { "unknown" } })).into_response()
        }
        "start-proxy" | "stop-proxy" => {
            if !matches!(
                provider.as_str(),
                "codex" | "xai" | "trae" | "windsurf" | "zed" | "xiaomi-mimo"
            ) {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": "Proxy only supported for codex/xai/trae/windsurf/zed/xiaomi-mimo" })),
                )
                    .into_response();
            }
            Json(json!({ "success": true })).into_response()
        }
        "ide-status" => {
            if provider != "trae" && provider != "windsurf" {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": "ide-status only supported for trae/windsurf" })),
                )
                    .into_response();
            }
            Json(json!({ "installed": false })).into_response()
        }
        "lease-status" => {
            if provider != "minimax-code" && provider != "minimax-code-global" {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": "lease-status only supported for minimax-code/minimax-code-global" })),
                )
                    .into_response();
            }
            Json(json!({ "found": false, "error": "UNAVAILABLE" })).into_response()
        }
        _ => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Unknown action" })),
        )
            .into_response(),
    }
}

fn decode_jwt_payload(jwt: &str) -> Option<Value> {
    let part = jwt.split('.').nth(1)?;
    let decoded = URL_SAFE_NO_PAD.decode(part).ok()?;
    serde_json::from_slice(&decoded).ok()
}

#[cfg(test)]
async fn save_device_result(app: &AppState, provider: &str, v: Value) -> Response {
    save_device_result_with_reconnect(app, provider, v, None).await
}

async fn save_device_result_with_reconnect(
    app: &AppState,
    provider: &str,
    v: Value,
    reconnect_id: Option<&str>,
) -> Response {
    if let Some(error) = v["error"].as_str() {
        return Json(json!({"success":false,"error":error,"errorDescription":v["error_description"],"pending":matches!(error,"authorization_pending"|"slow_down")})).into_response();
    }
    let Some(access) = v["access_token"].as_str().filter(|s| !s.is_empty()) else {
        return Json(json!({"success":false,"error":"no_access_token","pending":false}))
            .into_response();
    };
    let pid = canonical_oauth_provider(provider);
    let psd = v["providerSpecificData"]
        .as_object()
        .map(|m| Value::Object(m.clone()))
        .unwrap_or(json!({}));
    let save_res = match reconnect_id {
        Some(target_id) => {
            reconnect_oauth_connection(
                &app.db,
                target_id,
                pid,
                Some(access),
                v["refresh_token"].as_str(),
                v["expires_in"].as_i64(),
                v["email"].as_str().filter(|s| !s.is_empty()),
                v["displayName"].as_str().filter(|s| !s.is_empty()),
                psd,
            )
            .await
        }
        None => {
            save_oauth_connection(
                &app.db,
                pid,
                "oauth",
                Some(access),
                v["refresh_token"].as_str(),
                v["expires_in"].as_i64(),
                v["email"].as_str().filter(|s| !s.is_empty()),
                v["displayName"].as_str().filter(|s| !s.is_empty()),
                psd,
            )
            .await
        }
    };
    match save_res {
        Ok(connection) => {
            let result: sqlx::Result<()> = async {
                let id = connection["id"].as_str().unwrap();
                let raw: String = sqlx::query_scalar(
                    "SELECT data FROM providerConnections WHERE id = $1",
                )
                .bind(id)
                .fetch_one(&app.db)
                .await?;
                let mut data = crate::crypto::parse_data(&raw).unwrap_or(json!({}));
                for (from, to) in [
                    ("projectId", "projectId"),
                    ("apiKey", "apiKey"),
                    ("scope", "scope"),
                    ("id_token", "idToken"),
                    ("token_type", "tokenType"),
                    ("expires_in", "expiresIn"),
                ] {
                    if !v[from].is_null() {
                        data[to] = v[from].clone();
                    }
                }
                if pid == "codex" {
                    data["lastRefreshAt"] = json!(crate::db::now_iso());
                }
                crate::crypto::encrypt_fields(&mut data);
                sqlx::query("UPDATE providerConnections SET data = $1 WHERE id = $2")
                    .bind(data.to_string())
                    .bind(id)
                    .execute(&app.db)
                    .await?;
                Ok(())
            }
            .await;
            match result {
                Ok(()) => Json(json!({"success":true,"connection":connection})).into_response(),
                Err(_) => (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({"error":"OAuth metadata save failed"})),
                )
                    .into_response(),
            }
        }
        Err(sqlx::Error::RowNotFound) => (
            StatusCode::NOT_FOUND,
            Json(json!({"error":"Connection to reconnect not found for this provider"})),
        )
            .into_response(),
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error":"OAuth connection save failed"})),
        )
            .into_response(),
    }
}

async fn finish_tokens(app: &AppState, provider: &str, v: Value) -> Response {
    finish_tokens_with_reconnect(app, provider, v, None).await
}

async fn finish_tokens_with_reconnect(
    app: &AppState,
    provider: &str,
    v: Value,
    reconnect_id: Option<&str>,
) -> Response {
    if v["error"].is_string() {
        return save_device_result_with_reconnect(app, provider, v, reconnect_id).await;
    }
    match crate::oauth::identity::enrich(provider,v).await {
        Ok(v) => save_device_result_with_reconnect(app, provider, v, reconnect_id).await,
        Err(e) => (StatusCode::BAD_GATEWAY,Json(json!({"success":false,"error":"exchange_failed","errorDescription":e.to_string(),"fatal":true}))).into_response(),
    }
}

async fn oauth_post(
    State(state_app): State<AppState>,
    Path((provider, action)): Path<(String, String)>,
    body: axum::body::Bytes,
) -> Response {
    let Ok(payload) = serde_json::from_slice::<Value>(&body) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Invalid or empty request body" })),
        )
            .into_response();
    };

    let reconnect_id = payload
        .get("reconnectConnectionId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    match action.as_str() {
        "exchange" => {
            if let Some(target_id) = reconnect_id
                && let Some(err_resp) =
                    reconnect_lookup_error(&state_app.db, &provider, Some(target_id)).await
            {
                return err_resp;
            }
            let code = payload.get("code").and_then(Value::as_str).unwrap_or("").trim();
            let strict = matches!(provider.as_str(), "google-ai-plan" | "antigravity");
            let callback_code;
            let code = if provider == "google-ai-plan" && code.contains("://") {
                let parsed = reqwest::Url::parse(code).ok();
                let pairs: Vec<_> = parsed.iter().flat_map(|url| url.query_pairs()).collect();
                let states: Vec<_> = pairs.iter().filter(|(key, _)| key == "state").collect();
                let codes: Vec<_> = pairs.iter().filter(|(key, _)| key == "code").collect();
                if states.len() != 1 || codes.len() != 1 || payload["state"].as_str() != Some(states[0].1.as_ref()) || codes[0].1.is_empty() {
                    return (StatusCode::BAD_REQUEST, Json(json!({"error":"Invalid OAuth callback URL or state"}))).into_response();
                }
                callback_code = codes[0].1.to_string();
                callback_code.as_str()
            } else { code };
            if !strict && code.starts_with("eyJ") && code.contains('.') {
                let claims = decode_jwt_payload(code).unwrap_or(json!({}));
                let email = claims.get("email").and_then(Value::as_str);
                let mut psd = json!({ "authMethod": "access_token" });
                if let Some(acc) = claims.get("account_id").and_then(Value::as_str) {
                    psd["chatgptAccountId"] = json!(acc);
                }
                if let Some(plan) = claims.get("plan_type").and_then(Value::as_str) {
                    psd["chatgptPlanType"] = json!(plan);
                }
                let res = match reconnect_id {
                    Some(target_id) => {
                        reconnect_oauth_connection(
                            &state_app.db,
                            target_id,
                            &provider,
                            Some(code),
                            None,
                            None,
                            email,
                            None,
                            psd,
                        )
                        .await
                    }
                    None => {
                        save_oauth_connection(
                            &state_app.db,
                            canonical_oauth_provider(&provider),
                            "access_token",
                            Some(code),
                            None,
                            None,
                            email,
                            None,
                            psd,
                        )
                        .await
                    }
                };
                return match res {
                    Ok(conn) => {
                        Json(json!({ "success": true, "connection": conn })).into_response()
                    }
                    Err(sqlx::Error::RowNotFound) => (
                        StatusCode::NOT_FOUND,
                        Json(json!({ "error": "Connection to reconnect not found for this provider" })),
                    )
                        .into_response(),
                    Err(e) => (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(json!({ "error": e.to_string() })),
                    )
                        .into_response(),
                };
            }

            let state_val = payload.get("state").and_then(Value::as_str);
            if provider == "google-ai-plan" {
                return complete_google_callback(&state_app, state_val.unwrap_or(""), code, reconnect_id).await;
            }
            let session = match state_val {
                Some(st) if !st.is_empty() => match take_verified_session(st, &provider) {
                    Some(s) => Some(s),
                    None if sessions()
                        .lock()
                        .ok()
                        .is_some_and(|m| m.get(st).is_some_and(|s| s.provider != provider)) =>
                    {
                        return (
                            StatusCode::BAD_REQUEST,
                            Json(json!({ "error": "Invalid or expired OAuth state" })),
                        )
                            .into_response();
                    }
                    None => None,
                },
                _ => None,
            };

            if strict && session.is_none() {
                return (StatusCode::BAD_REQUEST, Json(json!({"error":"Invalid or expired OAuth state"}))).into_response();
            }
            let redirect_uri = if strict { session.as_ref().map(|s| s.redirect_uri.clone()).unwrap_or_default() } else { payload
                .get("redirectUri")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| session.as_ref().map(|s| s.redirect_uri.clone()))
                .unwrap_or_default() };
            let verifier = session
                .as_ref()
                .map(|s| s.code_verifier.clone())
                .or_else(|| {
                    payload
                        .get("codeVerifier")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                });
            if code.is_empty() || redirect_uri.is_empty() {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": "Missing required fields" })),
                )
                    .into_response();
            }
            let cfg = session.as_ref().and_then(|s| s.config.clone()).or_else(|| {
                if matches!(provider.as_str(), "cline" | "gitlab") {
                    crate::oauth::authorize_custom::config(
                        &provider,
                        payload.get("meta").unwrap_or(&payload),
                    )
                    .ok()
                } else {
                    crate::oauth::provider(&provider)
                }
            });
            let Some(cfg) = cfg else {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"error":"Unknown or unconfigured OAuth provider"})),
                )
                    .into_response();
            };
            if cfg.pkce && verifier.as_deref().unwrap_or("").is_empty() {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": "Missing required fields" })),
                )
                    .into_response();
            }
            let state_str = state_val.unwrap_or("");
            if matches!(provider.as_str(), "cline" | "gitlab") {
                return match crate::oauth::authorize_custom::exchange(
                    &provider,
                    &cfg,
                    code,
                    &redirect_uri,
                    verifier.as_deref(),
                    state_str,
                )
                .await
                {
                    Ok(v) => save_device_result_with_reconnect(&state_app, &provider, v, reconnect_id).await,
                    Err(e) => (
                        StatusCode::BAD_GATEWAY,
                        Json(json!({"error":e.to_string()})),
                    )
                        .into_response(),
                };
            }
            if matches!(provider.as_str(), "chatgpt" | "chatgpt-plan" | "siwc") {
                let Some(v_str) = verifier.as_deref().filter(|s| !s.is_empty()) else {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(json!({ "error": "Missing PKCE codeVerifier" })),
                    )
                        .into_response();
                };
                let client_id = payload.get("clientId").and_then(Value::as_str);
                let expected_nonce = payload.get("nonce").and_then(Value::as_str);
                return match crate::oauth::chatgpt::complete_exchange(
                    code,
                    v_str,
                    &redirect_uri,
                    expected_nonce,
                    client_id,
                )
                .await
                {
                    Ok(tokens) => {
                        finish_tokens_with_reconnect(
                            &state_app,
                            "chatgpt",
                            tokens,
                            reconnect_id,
                        )
                        .await
                    }
                    Err(e) => (
                        StatusCode::BAD_GATEWAY,
                        Json(json!({ "error": e })),
                    )
                        .into_response(),
                };
            }
            match crate::oauth::exchange_code(
                &cfg,
                code,
                &redirect_uri,
                verifier.as_deref(),
                state_str,
            )
            .await
            {
                Ok(tokens) => {
                    finish_tokens_with_reconnect(
                        &state_app,
                        &provider,
                        serde_json::to_value(tokens).unwrap_or(json!({})),
                        reconnect_id,
                    )
                    .await
                }
                Err(e) => (
                    StatusCode::BAD_GATEWAY,
                    Json(json!({ "error": e.to_string() })),
                )
                    .into_response(),
            }
        }
        "poll" => {
            if let Some(target_id) = reconnect_id
                && let Some(err_resp) =
                    reconnect_lookup_error(&state_app.db, &provider, Some(target_id)).await
            {
                return err_resp;
            }
            let device_code = payload
                .get("deviceCode")
                .and_then(Value::as_str)
                .unwrap_or("");
            if device_code.is_empty() {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": "Missing device code" })),
                )
                    .into_response();
            }
            if crate::oauth::device::supports(&provider) {
                return match crate::oauth::device::poll(&provider, &payload).await {
                    Ok(v) => finish_tokens_with_reconnect(&state_app, &provider, v, reconnect_id).await,
                    Err(e) => {
                        let fatal = e.to_string().contains("exchange_failed");
                        Json(json!({"success":false,"error":if fatal {"exchange_failed"} else {"poll_failed"},"errorDescription":e.to_string(),"pending":false,"fatal":fatal})).into_response()
                    }
                };
            }
            let Some(cfg) = crate::oauth::provider(&provider) else {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": format!("Unknown or unconfigured OAuth provider: {provider}") })),
                )
                    .into_response();
            };
            match crate::oauth::poll_device(&cfg, device_code).await {
                Ok(tokens) => {
                    finish_tokens_with_reconnect(
                        &state_app,
                        &provider,
                        serde_json::to_value(tokens).unwrap_or(json!({})),
                        reconnect_id,
                    )
                    .await
                }
                Err(e) => {
                    let msg = e.to_string();
                    let pending =
                        msg.contains("authorization_pending") || msg.contains("slow_down");
                    Json(json!({
                        "success": false,
                        "error": msg,
                        "pending": pending
                    }))
                    .into_response()
                }
            }
        }
        "register-session" => {
            if !matches!(provider.as_str(), "trae" | "windsurf" | "zed") {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(
                        json!({ "error": "register-session only supported for trae/windsurf/zed" }),
                    ),
                )
                    .into_response();
            }
            let st = payload.get("state").and_then(Value::as_str).unwrap_or("");
            if st.is_empty() {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": "Missing state" })),
                )
                    .into_response();
            }
            Json(json!({ "success": true })).into_response()
        }
        "lease-connect" => {
            if provider != "minimax-code" && provider != "minimax-code-global" {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": "lease-connect only supported for minimax-code/minimax-code-global" })),
                )
                    .into_response();
            }
            (
                StatusCode::CONFLICT,
                Json(json!({ "error": "MiniMax desktop lease broker unavailable", "code": "UNAVAILABLE" })),
            )
                .into_response()
        }
        "manual-code" => {
            if provider != "xai" {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": "Manual code only supported for xai" })),
                )
                    .into_response();
            }
            (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "xAI OAuth session not found; restart the login flow and paste the code again" })),
            )
                .into_response()
        }
        _ => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Unknown action" })),
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::executor::HttpExecutor;
    use axum::{body::Body, body::to_bytes, http::Request};
    use std::sync::Arc;
    use tower::ServiceExt;

    #[tokio::test]
    async fn google_ai_manual_exchange_rejects_unknown_or_mismatched_state() {
        let (app, db) = test_app().await;
        for code in ["authorization-code", "http://localhost/callback?code=authorization-code&state=other"] {
            let request = Request::post("/api/oauth/google-ai-plan/exchange")
                .header("content-type", "application/json")
                .body(Body::from(json!({"code":code,"state":"unknown","redirectUri":"http://localhost/callback","codeVerifier":"untrusted"}).to_string()))
                .unwrap();
            assert_eq!(app.clone().oneshot(request).await.unwrap().status(), StatusCode::BAD_REQUEST);
        }
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM providerConnections").fetch_one(&db).await.unwrap();
        assert_eq!(count, 0);
    }

    #[tokio::test]
    async fn google_ai_reconnect_preserves_connection_and_refresh_token() {
        let (_, db) = test_app().await;
        let created = save_oauth_connection(&db, "google-ai-plan", "oauth", Some("old"), Some("refresh"), None, None, None, json!({})).await.unwrap();
        let id = created["id"].as_str().unwrap();
        reconnect_oauth_connection(&db, id, "google-ai-plan", Some("new"), None, None, None, None, json!({})).await.unwrap();
        let rows: Vec<(String, String)> = sqlx::query_as("SELECT id, data FROM providerConnections").fetch_all(&db).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].0, id);
        let data = crate::crypto::parse_data(&rows[0].1).unwrap();
        assert_eq!(data["accessToken"], "new");
        assert_eq!(data["refreshToken"], "refresh");
    }

    #[tokio::test]
    async fn cline_exchange_survives_missing_session_and_keeps_identity() {
        let (app, db) = test_app().await;
        let code = base64::engine::general_purpose::STANDARD.encode(r#"{"accessToken":"test-token","refreshToken":"test-refresh","email":"u@example.com","firstName":"User"}"#);
        let response = app.oneshot(Request::post("/api/oauth/cline/exchange").header("content-type","application/json").body(Body::from(json!({"code":code,"state":"session-lost-after-restart","redirectUri":"http://localhost/callback"}).to_string())).unwrap()).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let (name, email, priority, raw): (String, String, i64, String) = sqlx::query_as(
            "SELECT name, email, priority, data FROM providerConnections",
        )
        .fetch_one(&db)
        .await
        .unwrap();
        assert_eq!(name, "u@example.com");
        assert_eq!(email, "u@example.com");
        assert_eq!(priority, 1);
        let data = crate::crypto::parse_data(&raw).unwrap();
        assert_eq!(data["providerSpecificData"]["firstName"], "User");
        assert!(data["expiresAt"].as_str().unwrap().contains('T'));
    }

    #[tokio::test]
    async fn mapped_project_api_key_and_priority_are_persisted() {
        let (_, db) = test_app().await;
        let state = AppState::new(
            db.clone(),
            Arc::new(HttpExecutor::with_client(reqwest::Client::new())),
            None,
        );
        for _ in 0..2 {
            let response = save_device_result(
                &state,
                "antigravity",
                json!({"access_token":"test-token","email":"u@example.com","projectId":"project","apiKey":"test-key","expires_in":3600,"scope":"scope","providerSpecificData":{"tierId":"tier"}}),
            )
            .await;
            assert_eq!(response.status(), StatusCode::OK);
        }
        let (priority, raw): (i64, String) = sqlx::query_as(
            "SELECT priority, data FROM providerConnections ORDER BY priority DESC LIMIT 1",
        )
        .fetch_one(&db)
        .await
        .unwrap();
        assert_eq!(priority, 2);
        let v = crate::crypto::parse_data(&raw).unwrap();
        assert_eq!(v["projectId"], "project");
        assert_eq!(v["apiKey"], "test-key");
        assert_eq!(v["scope"], "scope");
        assert_eq!(v["providerSpecificData"]["tierId"], "tier");
    }

    async fn test_app() -> (Router, PgPool) {
        let db = crate::db::test_pool().await;
        let state = AppState::new(
            db.clone(),
            Arc::new(HttpExecutor::with_client(reqwest::Client::new())),
            None,
        );
        let app = Router::new()
            .merge(public_router())
            .merge(router())
            .with_state(state);
        (app, db)
    }

    #[tokio::test]
    async fn authorize_generates_state_and_callback_rejects_mismatch() {
        let (app, _db) = test_app().await;
        let res = app
            .clone()
            .oneshot(
                Request::get("/api/oauth/codex/authorize?redirect_uri=http://localhost:8080/cb")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let v: Value =
            serde_json::from_slice(&to_bytes(res.into_body(), 65536).await.unwrap()).unwrap();
        assert!(
            v["authorizeUrl"]
                .as_str()
                .unwrap()
                .contains("code_challenge=")
        );
        assert!(!v["state"].as_str().unwrap().is_empty());

        let bad_cb = app
            .clone()
            .oneshot(
                Request::get("/api/oauth/codex/callback?code=abc&state=wrong-state")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_cb.status(), StatusCode::BAD_REQUEST);

        let bad_ex = app
            .oneshot(
                Request::post("/api/oauth/codex/exchange")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"code":"abc","state":"wrong-state"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_ex.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn exchange_jwt_creates_access_token_connection() {
        let (app, db) = test_app().await;
        let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"none"}"#);
        let payload = URL_SAFE_NO_PAD.encode(r#"{"email":"u@example.com","account_id":"acc-1"}"#);
        let jwt = format!("{header}.{payload}.sig");
        let body = json!({ "code": jwt }).to_string();

        let res = app
            .oneshot(
                Request::post("/api/oauth/codex/exchange")
                    .header("content-type", "application/json")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let v: Value =
            serde_json::from_slice(&to_bytes(res.into_body(), 65536).await.unwrap()).unwrap();
        assert_eq!(v["success"], true);
        assert_eq!(v["connection"]["email"], "u@example.com");

        let count: i64 = sqlx::query_scalar("SELECT COUNT(*)::bigint FROM providerConnections")
            .fetch_one(&db)
            .await
            .unwrap();
        assert_eq!(count, 1);
    }

    #[tokio::test]
    async fn reconnect_updates_connection_in_place_and_rejects_cross_provider() {
        let (app, db) = test_app().await;
        let state_app = AppState::new(
            db.clone(),
            Arc::new(HttpExecutor::with_client(reqwest::Client::new())),
            None,
        );
        {
            let seed = json!({
                "id": "conn-keep-1",
                "provider": "codex",
                "authType": "oauth",
                "name": "my-codex-main",
                "priority": 7,
                "isActive": true,
                "testStatus": "unavailable",
                "errorCode": 401,
                "lastError": "token revoked",
                "modelLock_gpt-5": "2099-01-01T00:00:00Z",
                "accessToken": "old-access",
                "providerSpecificData": { "proxyPoolId": "pool-a" }
            })
            .to_string();
            sqlx::query(
                "INSERT INTO providerConnections(id,provider,authType,name,email,isActive,createdAt,updatedAt,data,priority)
                 VALUES('conn-keep-1','codex','oauth','my-codex-main','old@example.com',1,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z',$1,7)",
            )
            .bind(seed)
            .execute(&db)
            .await
            .unwrap();
            let kimi_seed = json!({
                "id": "conn-kimi-1",
                "provider": "kimi",
                "authType": "oauth",
                "name": "my-kimi",
                "priority": 2,
                "isActive": true,
                "errorCode": 429,
                "modelLock___all": "2099-01-01T00:00:00Z",
                "accessToken": "old-kimi"
            })
            .to_string();
            sqlx::query(
                "INSERT INTO providerConnections(id,provider,authType,name,email,isActive,createdAt,updatedAt,data,priority)
                 VALUES('conn-kimi-1','kimi','oauth','my-kimi','k@example.com',1,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z',$1,2)",
            )
            .bind(kimi_seed)
            .execute(&db)
            .await
            .unwrap();
        }

        // Cross-provider reconnect must return 404 without hitting upstream or mutating the row.
        let bad = app
            .clone()
            .oneshot(
                Request::post("/api/oauth/claude/exchange")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"code":"x","reconnectConnectionId":"conn-keep-1"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad.status(), StatusCode::NOT_FOUND);

        let bad_poll = app
            .clone()
            .oneshot(
                Request::post("/api/oauth/github/poll")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"deviceCode":"d","reconnectConnectionId":"conn-keep-1"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_poll.status(), StatusCode::NOT_FOUND);

        // JWT exchange with reconnectConnectionId updates in-place and clears health/locks.
        let hdr = URL_SAFE_NO_PAD.encode(r#"{"alg":"none"}"#);
        let pay = URL_SAFE_NO_PAD.encode(r#"{"email":"new@example.com","account_id":"acc-new"}"#);
        let jwt = format!("{hdr}.{pay}.sig");
        let res = app
            .clone()
            .oneshot(
                Request::post("/api/oauth/codex/exchange")
                    .header("content-type", "application/json")
                    .body(Body::from(json!({"code": jwt, "reconnectConnectionId": "conn-keep-1"}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        {
            let count: i64 = sqlx::query_scalar(
                "SELECT COUNT(*)::bigint FROM providerConnections WHERE provider='codex'",
            )
            .fetch_one(&db)
            .await
            .unwrap();
            assert_eq!(count, 1);
            let (name, prio, raw): (String, i64, String) = sqlx::query_as(
                "SELECT name, priority, data FROM providerConnections WHERE id='conn-keep-1'",
            )
            .fetch_one(&db)
            .await
            .unwrap();
            assert_eq!(name, "my-codex-main");
            assert_eq!(prio, 7);
            let parsed = crate::crypto::parse_data(&raw).unwrap();
            assert_eq!(parsed["testStatus"], "active");
            assert!(parsed.get("errorCode").is_none());
            assert!(parsed.get("modelLock_gpt-5").is_none());
            assert_eq!(parsed["providerSpecificData"]["proxyPoolId"], "pool-a");
            assert_eq!(parsed["providerSpecificData"]["chatgptAccountId"], "acc-new");
        }

        // Device poll save helper canonicalizes kimi-coding -> kimi and reconnects in place.
        let poll_resp = save_device_result_with_reconnect(
            &state_app,
            "kimi-coding",
            json!({"access_token": "kimi-fresh", "refresh_token": "kimi-r2", "expires_in": 3600}),
            Some("conn-kimi-1"),
        )
        .await;
        assert_eq!(poll_resp.status(), StatusCode::OK);
        let kimi_raw: String = sqlx::query_scalar(
            "SELECT data FROM providerConnections WHERE id='conn-kimi-1'",
        )
        .fetch_one(&db)
        .await
        .unwrap();
        let kimi_parsed = crate::crypto::parse_data(&kimi_raw).unwrap();
        assert_eq!(kimi_parsed["accessToken"], "kimi-fresh");
        assert!(kimi_parsed.get("modelLock___all").is_none());
        assert_eq!(kimi_parsed["name"], "my-kimi");
    }
}
