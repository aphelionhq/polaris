use std::collections::{HashMap, VecDeque};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use reqwest::Client;
use ring::digest::{SHA256, digest};
use serde_json::{Value, json};

const FULL_TTL: Duration = Duration::from_secs(10 * 60);
const PARTIAL_TTL: Duration = Duration::from_secs(30);
const MAX_CACHE: usize = 128;
const TIMEOUT: Duration = Duration::from_secs(5);

const DEFAULT_OPENAI_URL: &str = "https://api.minimax.io/v1/models";
const DEFAULT_ANTHROPIC_URL: &str = "https://api.minimax.io/anthropic/v1/models";

#[derive(Clone)]
struct CacheEntry {
    expires_at: Instant,
    openai_ids: Vec<(String, String)>,
    anthropic_ids: Vec<(String, String)>,
    merged: Vec<Value>,
}

static CACHE: LazyLock<Mutex<(HashMap<String, CacheEntry>, VecDeque<String>)>> =
    LazyLock::new(|| Mutex::new((HashMap::new(), VecDeque::new())));

fn key_hash(api_key: &str) -> String {
    let d = digest(&SHA256, api_key.as_bytes());
    let mut hex = String::with_capacity(d.as_ref().len() * 2);
    for b in d.as_ref() {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

fn parse_models_list(v: &Value) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let Some(arr) = v.get("data").and_then(Value::as_array) else {
        return out;
    };
    for item in arr {
        let Some(id) = item.get("id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let name = item
            .get("display_name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(id);
        out.push((id.to_owned(), name.to_owned()));
    }
    out
}

async fn fetch_endpoint(client: &Client, url: &str, bearer: bool, api_key: &str) -> Option<Vec<(String, String)>> {
    let mut req = client.get(url).timeout(TIMEOUT);
    if bearer {
        req = req.bearer_auth(api_key);
    } else {
        req = req
            .header("x-api-key", api_key)
            .header("anthropic-version", "2023-06-01");
    }
    let resp = req.send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let bytes = resp.bytes().await.ok()?;
    let v: Value = serde_json::from_slice(&bytes).ok()?;
    Some(parse_models_list(&v))
}

fn merge_minimax_models(
    openai_ids: &[(String, String)],
    anthropic_ids: &[(String, String)],
) -> Option<Vec<Value>> {
    let mut names: HashMap<String, String> = HashMap::new();
    for (id, name) in openai_ids.iter().chain(anthropic_ids.iter()) {
        names
            .entry(id.clone())
            .and_modify(|cur| {
                if cur == id && name != id {
                    *cur = name.clone();
                }
            })
            .or_insert_with(|| name.clone());
    }
    if names.is_empty() {
        return None;
    }

    let static_models = crate::providers::lookup("minimax")
        .map(|p| p.models.as_slice())
        .unwrap_or(&[]);
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();

    for m in static_models {
        let is_non_chat = matches!(
            m.metadata.get("kind").and_then(Value::as_str),
            Some("tts" | "image" | "video" | "music")
        );
        if is_non_chat || names.contains_key(&m.id) {
            let mut obj = serde_json::Map::new();
            for (k, v) in &m.metadata {
                obj.insert(k.clone(), v.clone());
            }
            obj.insert("id".into(), json!(m.id));
            let name = names
                .get(&m.id)
                .filter(|n| n.as_str() != m.id.as_str())
                .cloned()
                .or_else(|| m.name.clone())
                .unwrap_or_else(|| m.id.clone());
            obj.insert("name".into(), json!(name));
            seen.insert(m.id.clone());
            out.push(Value::Object(obj));
        }
    }
    let mut extra: Vec<(String, String)> = names
        .into_iter()
        .filter(|(id, _)| !seen.contains(id))
        .collect();
    extra.sort_by(|a, b| a.0.cmp(&b.0));
    for (id, name) in extra {
        out.push(json!({ "id": id, "name": name }));
    }
    Some(out)
}

pub async fn resolve_minimax_models_at(
    client: &Client,
    api_key: &str,
    openai_url: &str,
    anthropic_url: &str,
) -> Option<Vec<Value>> {
    if api_key.trim().is_empty() {
        return None;
    }
    let key = format!("{}|{openai_url}|{anthropic_url}", key_hash(api_key));
    let prev = {
        let guard = CACHE.lock().ok()?;
        if let Some(entry) = guard.0.get(&key)
            && Instant::now() < entry.expires_at
        {
            return Some(entry.merged.clone());
        }
        guard.0.get(&key).cloned()
    };

    let (oa_res, an_res) = tokio::join!(
        fetch_endpoint(client, openai_url, true, api_key),
        fetch_endpoint(client, anthropic_url, false, api_key),
    );
    let both_ok = oa_res.is_some() && an_res.is_some();
    let oa_list = oa_res.or_else(|| prev.as_ref().map(|p| p.openai_ids.clone()))?;
    let an_list = an_res.or_else(|| prev.as_ref().map(|p| p.anthropic_ids.clone()))?;
    let merged = merge_minimax_models(&oa_list, &an_list)?;

    let ttl = if both_ok { FULL_TTL } else { PARTIAL_TTL };
    if let Ok(mut guard) = CACHE.lock() {
        if !guard.0.contains_key(&key) {
            guard.1.push_back(key.clone());
        }
        guard.0.insert(
            key,
            CacheEntry {
                expires_at: Instant::now() + ttl,
                openai_ids: oa_list,
                anthropic_ids: an_list,
                merged: merged.clone(),
            },
        );
        while guard.0.len() > MAX_CACHE {
            if let Some(old) = guard.1.pop_front() {
                guard.0.remove(&old);
            } else {
                break;
            }
        }
    }
    Some(merged)
}

pub async fn resolve_minimax_models(client: &Client, api_key: &str) -> Option<Vec<Value>> {
    resolve_minimax_models_at(client, api_key, DEFAULT_OPENAI_URL, DEFAULT_ANTHROPIC_URL).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, routing::get};

    #[tokio::test]
    async fn resolve_minimax_models_merges_and_retains_partial() {
        let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let h_clone = hits.clone();
        let app = Router::new()
            .route(
                "/v1/models",
                get(|| async { Json(json!({ "data": [{ "id": "MiniMax-M4" }, { "id": "MiniMax-Live-New", "display_name": "Live New" }] })) }),
            )
            .route(
                "/anthropic/v1/models",
                get(move || {
                    let n = h_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    async move {
                        if n == 0 {
                            (axum::http::StatusCode::OK, Json(json!({ "data": [{ "id": "MiniMax-M4", "display_name": "MiniMax M4 Live" }] })))
                        } else {
                            (axum::http::StatusCode::INTERNAL_SERVER_ERROR, Json(json!({})))
                        }
                    }
                }),
            );
        use axum::Json;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let list = resolve_minimax_models_at(
            &client,
            "mm-test-key-1",
            &format!("http://{addr}/v1/models"),
            &format!("http://{addr}/anthropic/v1/models"),
        )
        .await
        .unwrap();
        assert!(list.iter().any(|m| m["id"] == "MiniMax-Live-New" && m["name"] == "Live New"));
        srv.abort();
    }
}
