//! Ported `/v1/*` media, embeddings, search, fetch, systemone, ollama-chat, and compact routes.
use crate::providers;
use crate::server::AppState;
use axum::{
    Json, Router,
    body::Body,
    extract::{OriginalUri, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::{Value, json};
use std::collections::HashMap;

pub fn router() -> Router<AppState> {
    use crate::handlers::media;
    // Media endpoints use the full ports in handlers::media (provider routing, multipart, TTS voices).
    Router::new()
        .route("/v1/embeddings", post(media::embeddings::create_embeddings))
        .route("/v1/images/generations", post(media::images::image_generations))
        .route("/v1/videos/generations", post(media::videos::video_generations))
        .route("/v1/videos/edits", post(media::videos::video_edits))
        .route("/v1/videos/extensions", post(media::videos::video_extensions))
        .route("/v1/videos/{id}", get(media::videos::video_status))
        .route("/v1/audio/speech", post(media::tts::audio_speech))
        .route("/v1/audio/transcriptions", post(media::stt::audio_transcriptions))
        .route("/v1/audio/voices", get(audio_voices))
        .route("/v1/search", post(web_search))
        .route("/v1/web/fetch", post(web_fetch))
        .route("/v1/systemone", post(media::systemone::handle_systemone))
        .route("/v1/api/chat", post(ollama_chat).options(ollama_preflight))
        .route("/v1/responses/compact", post(responses_compact))
}

async fn ollama_preflight() -> impl IntoResponse {
    [
        (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
        (header::ACCESS_CONTROL_ALLOW_METHODS, "GET, POST, OPTIONS"),
        (header::ACCESS_CONTROL_ALLOW_HEADERS, "*"),
    ]
}

fn err(status: StatusCode, msg: &str, typ: &str) -> Response {
    (status, Json(json!({ "error": { "message": msg, "type": typ } }))).into_response()
}

use crate::handlers::media::common::{AttemptOutcome, for_each_account};

fn provider_base_url(provider: &str, override_url: Option<String>) -> String {
    if let Some(u) = override_url.filter(|s| !s.is_empty()) {
        return u.trim_end_matches('/').to_string();
    }
    if provider == "searxng"
        && let Ok(env_url) = std::env::var("SEARXNG_URL")
        && !env_url.trim().is_empty()
    {
        return env_url.trim().trim_end_matches('/').to_string();
    }
    providers::lookup(provider)
        .and_then(|p| p.base_url.as_deref())
        .unwrap_or("https://api.openai.com/v1")
        .trim_end_matches('/')
        .to_string()
}

fn firecrawl_url(override_url: Option<String>, endpoint: &str) -> String {
    let base = override_url.filter(|s| !s.is_empty()).unwrap_or_else(|| "https://api.firecrawl.dev/v2".to_string());
    format!("{}/{endpoint}", base.trim_end_matches('/'))
}

async fn forward_json_attempt(
    state: &AppState,
    method: reqwest::Method,
    url: &str,
    token: &str,
    body: Option<&Value>,
    trusted_origins: &[String],
) -> AttemptOutcome {
    let mut req_headers = HeaderMap::new();
    if let Ok(hv) = HeaderValue::from_str(&format!("Bearer {token}")) {
        req_headers.insert(header::AUTHORIZATION, hv);
    }
    req_headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    let req_body = body.map(|b| b.to_string().into_bytes());
    match crate::ssrf::send_public(&state.executor.client, method, url, req_headers, req_body, trusted_origins, 5).await {
        Ok(resp) => {
            let status = StatusCode::from_u16(resp.status().as_u16())
                .unwrap_or(StatusCode::BAD_GATEWAY);
            let ct = resp
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("application/json")
                .to_string();
            let bytes = resp.bytes().await.unwrap_or_default();
            let mut out = Response::new(Body::from(bytes.clone()));
            *out.status_mut() = status;
            if let Ok(hv) = HeaderValue::from_str(&ct) {
                out.headers_mut().insert(header::CONTENT_TYPE, hv);
            }
            if status.is_success() {
                AttemptOutcome::Success(out)
            } else {
                AttemptOutcome::Failure {
                    status,
                    message: String::from_utf8_lossy(&bytes).into_owned(),
                    response: out,
                }
            }
        }
        Err(e) => {
            let msg = e.to_string();
            AttemptOutcome::Failure {
                status: StatusCode::BAD_GATEWAY,
                message: msg.clone(),
                response: err(StatusCode::BAD_GATEWAY, &msg, "upstream_error"),
            }
        }
    }
}

async fn audio_voices(Query(q): Query<HashMap<String, String>>) -> Response {
    let allowed = ["elevenlabs", "deepgram", "inworld", "edge-tts", "local-device"];
    let Some(provider) = q.get("provider").map(String::as_str) else {
        return err(
            StatusCode::BAD_REQUEST,
            &format!("provider must be one of: {}", allowed.join(", ")),
            "invalid_request_error",
        );
    };
    if !allowed.contains(&provider) {
        return err(
            StatusCode::BAD_REQUEST,
            &format!("provider must be one of: {}", allowed.join(", ")),
            "invalid_request_error",
        );
    }
    let alias = providers::lookup(provider)
        .filter(|p| !p.alias.is_empty())
        .map(|p| p.alias.clone())
        .unwrap_or_else(|| provider.to_string());
    let voices: Vec<Value> = match provider {
        "deepgram" => vec!["aura-asteria-en", "aura-luna-en", "aura-orion-en"],
        "elevenlabs" => vec!["21m00Tcm4TlvDq8ikWAM", "AZnzlk1XvdvUeBnXmlld"],
        "inworld" => vec!["Ashley", "Dennis", "Alex"],
        _ => vec!["en-US-AriaNeural", "en-US-GuyNeural"],
    }
    .into_iter()
    .map(|v| {
        json!({
            "id": format!("{alias}/{v}"),
            "object": "voice",
            "name": v,
            "provider": provider,
        })
    })
    .collect();
    Json(json!({ "object": "list", "data": voices })).into_response()
}

async fn web_search(State(s): State<AppState>, headers: HeaderMap, Json(body): Json<Value>) -> Response {
    let provider_input = body["provider"]
        .as_str()
        .or_else(|| body["model"].as_str())
        .unwrap_or("");
    let query = body["query"].as_str().unwrap_or("");
    if provider_input.is_empty() {
        return err(StatusCode::BAD_REQUEST, "Missing provider", "invalid_request_error");
    }
    if query.is_empty() {
        return err(StatusCode::BAD_REQUEST, "Missing query", "invalid_request_error");
    }
    let provider = providers::lookup(provider_input)
        .map(|p| p.id.clone())
        .unwrap_or_else(|| provider_input.to_owned());

    for_each_account(
        &s,
        &provider,
        "",
        false,
        || {
            err(
                StatusCode::SERVICE_UNAVAILABLE,
                &format!("No active credentials for search provider: {provider}"),
                "unavailable_error",
            )
        },
        |creds| {
            let s = &s;
            let headers = &headers;
            let body = &body;
            let provider = &provider;
            async move {
                let Some(creds) = creds else {
                    let msg = format!("No active credentials for search provider: {provider}");
                    return AttemptOutcome::Failure {
                        status: StatusCode::SERVICE_UNAVAILABLE,
                        message: msg.clone(),
                        response: err(StatusCode::SERVICE_UNAVAILABLE, &msg, "unavailable_error"),
                    };
                };
                let token = creds
                    .api_key
                    .as_deref()
                    .or(creds.access_token.as_deref())
                    .unwrap_or("");
                if token.is_empty() {
                    let msg = format!("No active credentials for search provider: {provider}");
                    return AttemptOutcome::Failure {
                        status: StatusCode::UNAUTHORIZED,
                        message: msg.clone(),
                        response: err(StatusCode::UNAUTHORIZED, &msg, "unavailable_error"),
                    };
                }
                let base_override = creds
                    .provider_specific_data
                    .get("baseUrl")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let (url, trusted_origins) = match provider.as_str() {
                    "jina-reader" => {
                        let base = base_override.as_deref().unwrap_or("https://s.jina.ai");
                        let Some(url) = jina_search_url(base, body) else {
                            let message = "Invalid Jina search URL".to_owned();
                            return AttemptOutcome::Failure { status: StatusCode::BAD_REQUEST, response: err(StatusCode::BAD_REQUEST, &message, "invalid_request_error"), message };
                        };
                        let trusted: Vec<_> = base_override.as_deref().and_then(crate::ssrf::url_origin).into_iter().collect();
                        let mut request_headers = HeaderMap::new();
                        request_headers.insert(header::ACCEPT, HeaderValue::from_static("application/json"));
                        request_headers.insert("x-respond-with", HeaderValue::from_static("no-content"));
                        match HeaderValue::from_str(&format!("Bearer {token}")) {
                            Ok(value) => request_headers.insert(header::AUTHORIZATION, value),
                            Err(_) => {
                                let message = "Invalid Jina credentials".to_owned();
                                return AttemptOutcome::Failure { status: StatusCode::UNAUTHORIZED, response: err(StatusCode::UNAUTHORIZED, &message, "upstream_error"), message };
                            }
                        };
                        let upstream = async {
                            let response = crate::ssrf::send_public(&s.executor.client, reqwest::Method::GET, url.as_str(), request_headers, None, &trusted, 0).await.ok()?;
                            let status = response.status();
                            if !status.is_success() { return Some(Err(status)); }
                            let bytes = response.bytes().await.ok()?;
                            Some(serde_json::from_slice::<Value>(&bytes).map_err(|_| StatusCode::BAD_GATEWAY))
                        };
                        match tokio::time::timeout(std::time::Duration::from_secs(20), upstream).await {
                            Ok(Some(Ok(payload))) => {
                                let key_id = crate::server::api_key_id(s, headers).await;
                                crate::services::modality_usage::record_search_usage(s, provider, Some(&creds.connection_id), key_id.as_deref(), None).await;
                                return AttemptOutcome::Success(Json(normalize_jina_search(&payload)).into_response());
                            }
                            failure => {
                                let status = match failure { Ok(Some(Err(status))) => status, Err(_) => StatusCode::GATEWAY_TIMEOUT, _ => StatusCode::BAD_GATEWAY };
                                let message = format!("Jina search failed ({status})");
                                return AttemptOutcome::Failure { status, response: err(status, &message, "upstream_error"), message };
                            }
                        }
                    }
                    "desearch" => {
                        if let Some(off) = body.get("offset").filter(|v| !v.is_null()) {
                            let valid = off.as_u64().is_some_and(|n| n <= 100);
                            if !valid {
                                let msg = "Desearch search offset must be an integer between 0 and 100";
                                return AttemptOutcome::Failure {
                                    status: StatusCode::BAD_REQUEST,
                                    message: msg.to_string(),
                                    response: err(StatusCode::BAD_REQUEST, msg, "invalid_request_error"),
                                };
                            }
                        }
                        let base = base_override
                            .as_deref()
                            .filter(|u| !u.is_empty())
                            .unwrap_or("https://api.desearch.ai/web");
                        let trusted: Vec<String> = crate::ssrf::url_origin(base).into_iter().collect();
                        let Ok(mut url) = reqwest::Url::parse(base) else {
                            let msg = "Invalid Desearch URL";
                            return AttemptOutcome::Failure {
                                status: StatusCode::BAD_REQUEST,
                                message: msg.to_string(),
                                response: err(StatusCode::BAD_REQUEST, msg, "invalid_request_error"),
                            };
                        };
                        {
                            let mut qp = url.query_pairs_mut();
                            qp.append_pair("query", body["query"].as_str().unwrap_or(""));
                            if let Some(n) = body.get("offset").and_then(Value::as_u64) {
                                qp.append_pair("start", &n.to_string());
                            }
                        }
                        let mut req_headers = HeaderMap::new();
                        req_headers.insert(header::ACCEPT, HeaderValue::from_static("application/json"));
                        if let Ok(hv) = HeaderValue::from_str(token) {
                            req_headers.insert(header::AUTHORIZATION, hv);
                        }
                        let outcome = match crate::ssrf::send_public(
                            &s.executor.client,
                            reqwest::Method::GET,
                            url.as_str(),
                            req_headers,
                            None,
                            &trusted,
                            0,
                        )
                        .await
                        {
                            Ok(resp) => {
                                let status = StatusCode::from_u16(resp.status().as_u16())
                                    .unwrap_or(StatusCode::BAD_GATEWAY);
                                let bytes = resp.bytes().await.unwrap_or_default();
                                if status.is_success() {
                                    let parsed: Value =
                                        serde_json::from_slice(&bytes).unwrap_or(Value::Null);
                                    let normalized = normalize_desearch_results(&parsed);
                                    AttemptOutcome::Success(Json(normalized).into_response())
                                } else {
                                    let raw = String::from_utf8_lossy(&bytes);
                                    let detail = redact_search_token(&raw, token);
                                    let msg = format!("desearch returned {}: {}", status.as_u16(), detail);
                                    AttemptOutcome::Failure {
                                        status,
                                        message: msg.clone(),
                                        response: err(status, &msg, "upstream_error"),
                                    }
                                }
                            }
                            Err(e) => {
                                let detail = redact_search_token(&e.to_string(), token);
                                let msg = format!("desearch error: {detail}");
                                AttemptOutcome::Failure {
                                    status: StatusCode::BAD_GATEWAY,
                                    message: msg.clone(),
                                    response: err(StatusCode::BAD_GATEWAY, &msg, "upstream_error"),
                                }
                            }
                        };
                        if matches!(outcome, AttemptOutcome::Success(_)) {
                            let key_id = crate::server::api_key_id(s, headers).await;
                            crate::services::modality_usage::record_search_usage(
                                s,
                                provider,
                                Some(&creds.connection_id),
                                key_id.as_deref(),
                                None,
                            )
                            .await;
                        }
                        return outcome;
                    }
                    "tavily" => ("https://api.tavily.com/search".to_string(), Vec::new()),
                    "exa" => ("https://api.exa.ai/search".to_string(), Vec::new()),
                    "serper" => ("https://google.serper.dev/search".to_string(), Vec::new()),
                    "firecrawl" => {
                        let trusted = base_override
                            .as_deref()
                            .and_then(crate::ssrf::url_origin)
                            .into_iter()
                            .collect();
                        (firecrawl_url(base_override, "search"), trusted)
                    }
                    _ => {
                        let resolved = provider_base_url(provider, base_override);
                        let trusted = crate::ssrf::url_origin(&resolved).into_iter().collect();
                        (format!("{resolved}/search"), trusted)
                    }
                };
                let outcome = forward_json_attempt(s, reqwest::Method::POST, &url, token, Some(body), &trusted_origins).await;
                if matches!(outcome, AttemptOutcome::Success(_)) {
                    let cost = match provider.as_str() {
                        "exa" => Some(0.007),
                        "serper" => Some(0.001),
                        "tavily" => Some(0.008),
                        "brave-search" | "google-pse" | "linkup" | "youcom" => Some(0.005),
                        "searxng" | "tinyfish" => Some(0.0),
                        _ => None,
                    };
                    let key_id = crate::server::api_key_id(s, headers).await;
                    crate::services::modality_usage::record_search_usage(
                        s,
                        provider,
                        Some(&creds.connection_id),
                        key_id.as_deref(),
                        cost,
                    ).await;
                }
                outcome
            }
        },
    )
    .await
}

async fn web_fetch(State(s): State<AppState>, Json(body): Json<Value>) -> Response {
    let Some(target) = body["url"].as_str().filter(|u| !u.is_empty()) else {
        return err(StatusCode::BAD_REQUEST, "Missing required field: url", "invalid_request_error");
    };
    if !crate::ssrf::url_is_public(target).await {
        return err(StatusCode::BAD_REQUEST, "URL is invalid or blocked", "invalid_request_error");
    }
    if let Some(provider_input) = body["provider"]
        .as_str()
        .or_else(|| body["model"].as_str())
        .filter(|p| !p.is_empty())
    {
        let provider = providers::lookup(provider_input)
            .map(|p| p.id.clone())
            .unwrap_or_else(|| provider_input.to_owned());
        let forward_body = if provider == "firecrawl" {
            let mut valid = true;
            let requested: Vec<String> = if let Some(arr) = body["formats"].as_array() {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            } else {
                vec![body["format"].as_str().unwrap_or("markdown").to_owned()]
            };
            if requested.is_empty()
                || requested.iter().any(|f| f != "markdown" && f != "html")
            {
                valid = false;
            }
            if !valid {
                return err(
                    StatusCode::BAD_REQUEST,
                    "Unsupported output format for firecrawl (allowed: markdown, html)",
                    "invalid_request_error",
                );
            }
            let mut normalized = body.clone();
            if body["formats"].as_array().is_none()
                && let Some(obj) = normalized.as_object_mut()
            {
                obj.insert("formats".into(), json!(requested));
            }
            normalized
        } else {
            body.clone()
        };
        return for_each_account(
            &s,
            &provider,
            "",
            true,
            || err(StatusCode::SERVICE_UNAVAILABLE, "No credentials", "unavailable_error"),
            |creds| {
                let s = &s;
                let body = &forward_body;
                let provider = &provider;
                async move {
                    if let Some(creds) = creds {
                        let token = creds
                            .api_key
                            .as_deref()
                            .or(creds.access_token.as_deref())
                            .unwrap_or("");
                        if !token.is_empty() {
                            let base_override = creds
                                .provider_specific_data
                                .get("baseUrl")
                                .and_then(Value::as_str)
                                .map(str::to_string);
                            let trusted: Vec<String> = base_override
                                .as_deref()
                                .and_then(crate::ssrf::url_origin)
                                .into_iter()
                                .collect();
                            let url = if provider == "firecrawl" {
                                firecrawl_url(base_override, "scrape")
                            } else {
                                format!("{}/extract", provider_base_url(provider, base_override))
                            };
                            return forward_json_attempt(s, reqwest::Method::POST, &url, token, Some(body), &trusted)
                                .await;
                        }
                    }
                    match crate::ssrf::send_public(&s.executor.client, reqwest::Method::GET, target, HeaderMap::new(), None, &[], 5).await {
                        Ok(resp) => {
                            let status = resp.status().as_u16();
                            let ct = resp
                                .headers()
                                .get(header::CONTENT_TYPE)
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or("text/plain")
                                .to_string();
                            let text = resp.text().await.unwrap_or_default();
                            AttemptOutcome::Success(
                                Json(json!({
                                    "url": target,
                                    "status": status,
                                    "contentType": ct,
                                    "content": text,
                                }))
                                .into_response(),
                            )
                        }
                        Err(e) => {
                            let msg = e.to_string();
                            AttemptOutcome::Failure {
                                status: StatusCode::BAD_GATEWAY,
                                message: msg.clone(),
                                response: err(StatusCode::BAD_GATEWAY, &msg, "upstream_error"),
                            }
                        }
                    }
                }
            },
        )
        .await;
    }
    match crate::ssrf::send_public(&s.executor.client, reqwest::Method::GET, target, HeaderMap::new(), None, &[], 5).await {
        Ok(resp) => {
            let status = resp.status().as_u16();
            let ct = resp
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("text/plain")
                .to_string();
            let text = resp.text().await.unwrap_or_default();
            Json(json!({
                "url": target,
                "status": status,
                "contentType": ct,
                "content": text,
            }))
            .into_response()
        }
        Err(e) => err(StatusCode::BAD_GATEWAY, &e.to_string(), "upstream_error"),
    }
}

fn redact_search_token(text: &str, token: &str) -> String {
    let redacted = if !token.is_empty() {
        text.replace(token, "[redacted]")
    } else {
        text.to_string()
    };
    redacted.chars().take(200).collect()
}

fn jina_search_url(base: &str, body: &Value) -> Option<reqwest::Url> {
    let mut url = reqwest::Url::parse(base).ok()?;
    url.path_segments_mut().ok()?.pop_if_empty().push(body["query"].as_str()?);
    let mut params = url.query_pairs_mut();
    params.append_pair("num", &body["max_results"].as_u64().unwrap_or(5).clamp(1, 20).to_string());
    for domain in body["domain_filter"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        let domain = domain.trim();
        if !domain.is_empty() && !domain.starts_with('-') { params.append_pair("site", domain); }
    }
    if body["search_type"] == "news" { params.append_pair("type", "news"); }
    if let Some(value) = body["country"].as_str() { params.append_pair("gl", &value.to_ascii_lowercase()); }
    if let Some(value) = body["language"].as_str() { params.append_pair("hl", value); }
    drop(params);
    Some(url)
}

fn normalize_jina_search(data: &Value) -> Value {
    let Some(items) = data["data"].as_array() else { return json!({"results":[],"totalResults":null}); };
    let now = crate::db::now_iso();
    let results: Vec<_> = items.iter().enumerate().map(|(idx, item)| json!({
        "title": item["title"], "url": item["url"], "snippet": item["description"],
        "published_at": item["date"], "source": "jina-reader", "position": idx + 1, "fetchedAt": now,
    })).collect();
    json!({"totalResults":results.len(),"results":results})
}

#[test]
fn jina_search_encodes_query_and_normalizes_results() {
    let input = json!({"query":"rust/a b", "max_results":50,"domain_filter":["rust-lang.org","-example.com"],"search_type":"news","country":"US","language":"en"});
    let url = jina_search_url("https://s.jina.ai", &input).unwrap();
    assert_eq!(url.as_str(), "https://s.jina.ai/rust%2Fa%20b?num=20&site=rust-lang.org&type=news&gl=us&hl=en");
    let result = normalize_jina_search(&json!({"data":[{"description":"result","date":"2026-01-01"}]}));
    assert_eq!(result["totalResults"], 1);
    assert_eq!(result["results"][0]["snippet"], "result");
    assert_eq!(result["results"][0]["published_at"], "2026-01-01");
}

fn normalize_desearch_results(data: &Value) -> Value {
    let now = crate::db::now_iso();
    let items = data["data"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    let results: Vec<Value> = items
        .iter()
        .enumerate()
        .map(|(idx, item)| {
            json!({
                "title": item["title"],
                "url": item["link"],
                "snippet": item["snippet"],
                "source": "desearch",
                "position": idx + 1,
                "fetchedAt": now,
            })
        })
        .collect();
    json!({
        "results": results,
        "totalResults": Value::Null,
    })
}

#[cfg(test)]
mod firecrawl_v2_tests {
    use super::*;

    #[test]
    fn firecrawl_uses_v2_search_and_scrape() {
        assert_eq!(firecrawl_url(None, "search"), "https://api.firecrawl.dev/v2/search");
        assert_eq!(firecrawl_url(None, "scrape"), "https://api.firecrawl.dev/v2/scrape");
        assert_eq!(firecrawl_url(Some("https://example.test/v2/".into()), "scrape"), "https://example.test/v2/scrape");
    }

    #[test]
    fn desearch_normalizes_results_and_redacts_token() {
        let raw = json!({
            "data": [
                { "title": "Rust", "link": "https://rust-lang.org", "snippet": "Systems language" }
            ]
        });
        let norm = normalize_desearch_results(&raw);
        assert_eq!(norm["results"][0]["source"], "desearch");
        assert_eq!(norm["results"][0]["url"], "https://rust-lang.org");
        assert_eq!(norm["results"][0]["position"], 1);
        assert!(norm["totalResults"].is_null());
        assert_eq!(redact_search_token("bad secret-key here", "secret-key"), "bad [redacted] here");
    }
}

async fn ollama_chat(
    State(s): State<AppState>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    Json(mut body): Json<Value>,
) -> Response {
    let model_name = body["model"]
        .as_str()
        .filter(|m| !m.is_empty())
        .unwrap_or("llama3.2")
        .to_string();
    body["stream"] = json!(false);
    let resp = crate::server::completion(State(s), OriginalUri(uri), headers, Json(body)).await;
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap_or_default();
    if !status.is_success() {
        return (status, bytes).into_response();
    }
    let Ok(val) = serde_json::from_slice::<Value>(&bytes) else {
        return (status, bytes).into_response();
    };
    let msg = &val["choices"][0]["message"];
    if msg.is_object() {
        return Json(json!({
            "model": model_name,
            "message": {
                "role": msg["role"].as_str().unwrap_or("assistant"),
                "content": msg["content"].as_str().unwrap_or(""),
            },
            "done": true,
            "done_reason": "stop",
            "prompt_eval_count": val["usage"]["prompt_tokens"].as_u64().unwrap_or(0),
            "eval_count": val["usage"]["completion_tokens"].as_u64().unwrap_or(0),
        }))
        .into_response();
    }
    Json(val).into_response()
}

async fn responses_compact(
    State(s): State<AppState>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    Json(mut body): Json<Value>,
) -> Response {
    body["_compact"] = json!(true);
    crate::server::completion(State(s), OriginalUri(uri), headers, Json(body)).await
}

#[cfg(test)]
mod tests {
    use crate::api::routes::test_support::{app, call};
    use axum::{
        body::Body,
        http::{Method, Request, StatusCode},
        response::IntoResponse,
    };
    use serde_json::json;

    #[tokio::test]
    async fn embeddings_records_reported_usage() {
        let (app, db) = app().await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = [0; 8192];
            let _ = stream.read(&mut buf).await;
            let body = r#"{"object":"list","data":[],"usage":{"prompt_tokens":9,"total_tokens":9}}"#;
            stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).as_bytes()).await.unwrap();
        });
        {
            let data = json!({"apiKey":"test","providerSpecificData":{"baseUrl":format!("http://{addr}")}}).to_string();
            sqlx::query("INSERT INTO providerConnections(id,provider,authType,name,isActive,priority,data,createdAt,updatedAt) VALUES('embed-test','openai','apikey','test',1,1,$1,'now','now')")
                .bind(data)
                .execute(&db)
                .await
                .unwrap();
        }
        let (status, _) = call(app, Request::post("/v1/embeddings").header("content-type", "application/json").body(Body::from(r#"{"model":"openai/test","input":"hello"}"#)).unwrap()).await;
        assert_eq!(status, StatusCode::OK);
        let (tokens, meta): (i64, String) = sqlx::query_as("SELECT promptTokens, meta FROM usageHistory WHERE connectionId='embed-test' AND endpoint='/v1/embeddings'")
            .fetch_one(&db)
            .await
            .unwrap();
        assert_eq!(tokens, 9);
        assert_eq!(serde_json::from_str::<serde_json::Value>(&meta).unwrap()["accrual"], "reported");
    }

    #[tokio::test]
    async fn v1_media_routes_validate_and_dispatch() {
        let (app, db) = app().await;

        // /v1/embeddings missing input -> 400
        let (st, _) = call(
            app.clone(),
            Request::builder()
                .method(Method::POST)
                .uri("/v1/embeddings")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"model":"openai/text-embedding-3-small"}"#))
                .unwrap(),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        // /v1/embeddings without provider credentials -> 400 (upstream memberFailover)
        let (st, _) = call(
            app.clone(),
            Request::builder()
                .method(Method::POST)
                .uri("/v1/embeddings")
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"model":"openai/text-embedding-3-small","input":"hello"}"#,
                ))
                .unwrap(),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        // /v1/audio/voices valid provider -> 200 list
        let (st, voices) = call(
            app.clone(),
            Request::get("/v1/audio/voices?provider=deepgram")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert!(voices["data"].as_array().is_some_and(|a| !a.is_empty()));

        // /v1/web/fetch blocks localhost SSRF -> 400
        let (st, _) = call(
            app.clone(),
            Request::builder()
                .method(Method::POST)
                .uri("/v1/web/fetch")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"url":"http://127.0.0.1:8080/secret"}"#))
                .unwrap(),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        // /v1/search missing query -> 400
        let (st, _) = call(
            app.clone(),
            Request::builder()
                .method(Method::POST)
                .uri("/v1/search")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"provider":"tavily"}"#))
                .unwrap(),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        // /v1/systemone missing messages/candidates -> 400
        let (st, _) = call(
            app.clone(),
            Request::builder()
                .method(Method::POST)
                .uri("/v1/systemone")
                .header("content-type", "application/json")
                .body(Body::from(r#"{}"#))
                .unwrap(),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        // Mock upstream test for /v1/embeddings
        let mock = axum::Router::new().route(
            "/embeddings",
            axum::routing::post(|| async {
                axum::Json(json!({ "object": "list", "data": [{ "embedding": [0.1, 0.2] }] }))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, mock).await.unwrap();
        });
        {
            let data = json!({
                "apiKey": "sk-upstream",
                "providerSpecificData": { "baseUrl": format!("http://{addr}") }
            });
            sqlx::query(
                "INSERT INTO providerConnections(id, provider, authType, name, isActive, priority, createdAt, updatedAt, data) VALUES('c1','openai','apikey','mock',1,1,'2026-01-01T00:00:00.000Z','2026-01-01T00:00:00.000Z',$1)",
            )
            .bind(data.to_string())
            .execute(&db)
            .await
            .unwrap();
        }
        let (st, emb) = call(
            app,
            Request::builder()
                .method(Method::POST)
                .uri("/v1/embeddings")
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"model":"openai/text-embedding-3-small","input":"hi"}"#,
                ))
                .unwrap(),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(emb["data"][0]["embedding"][0], 0.1);
    }

    async fn spawn_mock_media_server(
        path: &'static str,
        fail_status: StatusCode,
        ok_body: serde_json::Value,
    ) -> std::net::SocketAddr {
        use axum::http::HeaderMap as ReqHeaders;
        let router = axum::Router::new().route(
            path,
            axum::routing::post(move |headers: ReqHeaders| {
                let ok_body = ok_body.clone();
                async move {
                    let auth = headers
                        .get(axum::http::header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if auth == "Bearer key-1" {
                        (
                            fail_status,
                            axum::Json(json!({ "error": { "message": "account 1 failed" } })),
                        )
                            .into_response()
                    } else {
                        (StatusCode::OK, axum::Json(ok_body)).into_response()
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        addr
    }

    async fn insert_conn(
        db: &sqlx::PgPool,
        id: &str,
        provider: &str,
        priority: i64,
        api_key: &str,
        base_url: &str,
    ) {
        let data = json!({
            "apiKey": api_key,
            "providerSpecificData": { "baseUrl": base_url }
        })
        .to_string();
        sqlx::query(
            "INSERT INTO providerConnections(id,provider,authType,name,isActive,priority,data,createdAt,updatedAt) VALUES($1,$2,'apikey',$1,1,$3,$4,'2026-01-01T00:00:00.000Z','2026-01-01T00:00:00.000Z')",
        )
        .bind(id)
        .bind(provider)
        .bind(priority)
        .bind(data)
        .execute(db)
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn modality_account_fallback_and_single_failure() {
        // 1. Embeddings: 2 accounts (429 -> 200) and single failing account (429 -> 429)
        let addr = spawn_mock_media_server(
            "/embeddings",
            StatusCode::TOO_MANY_REQUESTS,
            json!({ "object": "list", "data": [{ "embedding": [0.42] }] }),
        )
        .await;
        let base = format!("http://{addr}");

        let (app1, db1) = app().await;
        insert_conn(&db1, "emb-1", "openai", 1, "key-1", &base).await;
        let (st, _) = call(
            app1,
            Request::post("/v1/embeddings")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"model":"openai/text-embedding-3-small","input":"hi"}"#))
                .unwrap(),
        )
        .await;
        assert_eq!(st, StatusCode::TOO_MANY_REQUESTS);

        let (app2, db2) = app().await;
        insert_conn(&db2, "emb-1", "openai", 1, "key-1", &base).await;
        insert_conn(&db2, "emb-2", "openai", 2, "key-2", &base).await;
        let (st, body) = call(
            app2,
            Request::post("/v1/embeddings")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"model":"openai/text-embedding-3-small","input":"hi"}"#))
                .unwrap(),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(body["data"][0]["embedding"][0], 0.42);

        // 2. Images: 2 accounts (401 -> 200)
        let addr = spawn_mock_media_server(
            "/v1/images/generations",
            StatusCode::UNAUTHORIZED,
            json!({ "created": 1, "data": [{ "url": "https://img.example/ok.png" }] }),
        )
        .await;
        let (app_img, db_img) = app().await;
        insert_conn(&db_img, "img-1", "openai", 1, "key-1", &format!("http://{addr}")).await;
        insert_conn(&db_img, "img-2", "openai", 2, "key-2", &format!("http://{addr}")).await;
        let (st, body) = call(
            app_img,
            Request::post("/v1/images/generations")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"model":"openai/dall-e-3","prompt":"a cat"}"#))
                .unwrap(),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(body["data"][0]["url"], "https://img.example/ok.png");
        let rows: Vec<(String, i64, i64)> = sqlx::query_as(
            "SELECT connectionId, promptTokens, completionTokens FROM usageHistory WHERE endpoint = '/v1/images/generations'",
        )
        .fetch_all(&db_img)
        .await
        .unwrap();
        assert_eq!(rows, vec![("img-2".to_owned(), 0, 0)]);

        // 3. STT: 2 accounts (429 -> 200)
        let addr = spawn_mock_media_server(
            "/",
            StatusCode::TOO_MANY_REQUESTS,
            json!({ "text": "hello from account 2" }),
        )
        .await;
        let (app_stt, db_stt) = app().await;
        insert_conn(&db_stt, "stt-1", "openai", 1, "key-1", &format!("http://{addr}")).await;
        insert_conn(&db_stt, "stt-2", "openai", 2, "key-2", &format!("http://{addr}")).await;
        let boundary = "----testboundary";
        let multipart_body = format!(
            "--{b}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\nopenai/whisper-1\r\n--{b}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.wav\"\r\nContent-Type: audio/wav\r\n\r\nRIFF\r\n--{b}--\r\n",
            b = boundary
        );
        let (st, body) = call(
            app_stt,
            Request::post("/v1/audio/transcriptions")
                .header("content-type", format!("multipart/form-data; boundary={boundary}"))
                .body(Body::from(multipart_body))
                .unwrap(),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(body["text"], "hello from account 2");

        // 4. TTS: 2 accounts (429 -> 200)
        let addr = spawn_mock_media_server(
            "/v1/audio/speech",
            StatusCode::TOO_MANY_REQUESTS,
            json!({ "ok": true }),
        )
        .await;
        let (app_tts, db_tts) = app().await;
        insert_conn(&db_tts, "tts-1", "openai", 1, "key-1", &format!("http://{addr}")).await;
        insert_conn(&db_tts, "tts-2", "openai", 2, "key-2", &format!("http://{addr}")).await;
        let (st, _) = call(
            app_tts,
            Request::post("/v1/audio/speech")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"model":"openai/tts-1","input":"hi","response_format":"json"}"#))
                .unwrap(),
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        // 5. Videos: 2 accounts (429 -> 200)
        let addr = spawn_mock_media_server(
            "/generations",
            StatusCode::TOO_MANY_REQUESTS,
            json!({ "id": "vid-2", "status": "queued" }),
        )
        .await;
        let (app_vid, db_vid) = app().await;
        insert_conn(&db_vid, "vid-1", "xai", 1, "key-1", &format!("http://{addr}")).await;
        insert_conn(&db_vid, "vid-2", "xai", 2, "key-2", &format!("http://{addr}")).await;
        let (st, body) = call(
            app_vid,
            Request::post("/v1/videos/generations")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"model":"xai/grok-imagine-video","prompt":"sunset"}"#))
                .unwrap(),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(body["id"], "vid-2");

        // 6. SystemOne: 2 accounts (429 -> 200)
        let addr = spawn_mock_media_server(
            "/v1/systemone",
            StatusCode::TOO_MANY_REQUESTS,
            json!({ "answers": ["ok2"] }),
        )
        .await;
        let (app_sys, db_sys) = app().await;
        insert_conn(&db_sys, "sys-1", "openai", 1, "key-1", &format!("http://{addr}")).await;
        insert_conn(&db_sys, "sys-2", "openai", 2, "key-2", &format!("http://{addr}")).await;
        let (st, body) = call(
            app_sys,
            Request::post("/v1/systemone")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"model":"openai/systemone","state":{},"questions":{"q1":{}}}"#))
                .unwrap(),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(body["answers"][0], "ok2");

        // 7. Search: 2 accounts (429 -> 200)
        let addr = spawn_mock_media_server(
            "/search",
            StatusCode::TOO_MANY_REQUESTS,
            json!({ "results": [{ "title": "search-ok-2" }] }),
        )
        .await;
        let (app_srch, db_srch) = app().await;
        insert_conn(&db_srch, "srch-1", "brave-search", 1, "key-1", &format!("http://{addr}")).await;
        insert_conn(&db_srch, "srch-2", "brave-search", 2, "key-2", &format!("http://{addr}")).await;
        let (st, body) = call(
            app_srch,
            Request::post("/v1/search")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"provider":"brave-search","query":"rust"}"#))
                .unwrap(),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(body["results"][0]["title"], "search-ok-2");

        // 8. Fetch: 2 accounts (429 -> 200)
        let addr = spawn_mock_media_server(
            "/extract",
            StatusCode::TOO_MANY_REQUESTS,
            json!({ "content": "fetch-ok-2" }),
        )
        .await;
        let (app_fch, db_fch) = app().await;
        insert_conn(&db_fch, "fch-1", "tavily", 1, "key-1", &format!("http://{addr}")).await;
        insert_conn(&db_fch, "fch-2", "tavily", 2, "key-2", &format!("http://{addr}")).await;
        let (st, body) = call(
            app_fch,
            Request::post("/v1/web/fetch")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"provider":"tavily","url":"https://1.1.1.1/"}"#))
                .unwrap(),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(body["content"], "fetch-ok-2");

        // 9. Firecrawl v2 format validation rejects unsupported "text" locally
        let (app_fc, db_fc) = app().await;
        insert_conn(&db_fc, "fc-1", "firecrawl", 1, "fc-key", "http://127.0.0.1:1").await;
        let (st, _) = call(
            app_fc,
            Request::post("/v1/web/fetch")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"provider":"firecrawl","url":"https://1.1.1.1/","format":"text"}"#))
                .unwrap(),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        // 10. SearXNG loopback deployment endpoint succeeds, while redirect to another internal host is blocked
        let blocked_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let blocked_addr = blocked_listener.local_addr().unwrap();
        let blocked_srv = tokio::spawn(async move {
            axum::serve(blocked_listener, axum::Router::new().fallback(axum::routing::any(|| async { "secret" })))
                .await
                .unwrap();
        });
        let search_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let search_addr = search_listener.local_addr().unwrap();
        let redir_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let redir_addr = redir_listener.local_addr().unwrap();
        let app_mock = axum::Router::new()
            .route("/search", axum::routing::post(|| async { axum::Json(json!({"results":[{"title":"searx-ok"}]})) }));
        let app_redir = axum::Router::new()
            .route("/search", axum::routing::post(move || async move {
                (StatusCode::FOUND, [(axum::http::header::LOCATION, format!("http://{blocked_addr}/"))])
            }));
        let mock_task = tokio::spawn(async move { axum::serve(search_listener, app_mock).await.unwrap() });
        let redir_task = tokio::spawn(async move { axum::serve(redir_listener, app_redir).await.unwrap() });
        let (app_sx, db_sx) = app().await;
        insert_conn(&db_sx, "sx-1", "searxng", 1, "sx-key", &format!("http://{search_addr}")).await;
        let (st, body) = call(
            app_sx,
            Request::post("/v1/search")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"provider":"searxng","query":"rust"}"#))
                .unwrap(),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(body["results"][0]["title"], "searx-ok");

        let (app_rx, db_rx) = app().await;
        insert_conn(&db_rx, "sx-2", "searxng", 1, "sx-key", &format!("http://{redir_addr}")).await;
        let (st_redir, redir_body) = call(
            app_rx,
            Request::post("/v1/search")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"provider":"searxng","query":"rust"}"#))
                .unwrap(),
        )
        .await;
        assert_eq!(st_redir, StatusCode::BAD_GATEWAY);
        assert!(redir_body["error"]["message"].as_str().unwrap_or("").contains("Blocked URL"), "{redir_body}");
        mock_task.abort();
        redir_task.abort();
        blocked_srv.abort();
    }
}
