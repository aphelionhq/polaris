use serde_json::Value;
use sqlx::PgPool;
use std::collections::HashSet;

#[derive(Clone, Debug)]
pub struct KeyAccess {
    combos: HashSet<String>,
    models: HashSet<String>,
    providers: HashSet<String>,
}

fn provider(id: &str) -> String {
    // Upstream LOCAL_PROVIDER_ALIASES, applied on top of the registry.
    if id == "xmtp" { return "xiaomi-tokenplan".to_owned(); }
    crate::providers::lookup(id).map(|p| p.id.as_str()).unwrap_or(id).to_lowercase()
}

pub async fn resolve_model(pool: &PgPool, requested: &str) -> Option<String> {
    if requested.is_empty() { return None; }
    let resolved = if requested.contains('/') { requested.to_owned() } else {
        let raw = crate::db::kv_get(pool, "modelAliases", requested).await.ok().flatten();
        let value = raw.and_then(|s| serde_json::from_str::<Value>(&s).ok());
        value.as_ref().and_then(|v| v.as_str().map(str::to_owned).or_else(|| Some(format!("{}/{}", v["provider"].as_str()?, v["model"].as_str()?))))
            .unwrap_or_else(|| {
                let lower = requested.to_lowercase();
                let p = if lower.starts_with("claude-") { "anthropic" } else if lower.starts_with("gemini-") { "gemini" } else if lower.starts_with("deepseek-") { "openrouter" } else if lower.starts_with("gpt-5.") || lower.starts_with("gpt-6") || lower == "codex-auto-review" { "codex" } else { "openai" };
                format!("{p}/{requested}")
            })
    };
    let (prefix, model) = resolved.split_once('/')?;
    if prefix.is_empty() || model.is_empty() { return None; }
    // Upstream getModelInfo: reserved provider ids/aliases never consult user nodes.
    let id = if is_reserved_prefix(prefix) { provider(prefix) } else { node_for_prefix(pool, prefix).await.unwrap_or_else(|| provider(prefix)) };
    Some(format!("{id}/{}", model.to_lowercase()))
}

/// Built-in provider ids/aliases, plus the local alias overrides. Mirrors RESERVED_PROVIDER_PREFIXES.
fn is_reserved_prefix(prefix: &str) -> bool {
    matches!(prefix, "xmtp" | "xiaomi-tokenplan") || crate::providers::lookup(prefix).is_some()
}

/// First provider node whose prefix matches, in upstream rank order:
/// openai-compatible, then anthropic-compatible, then custom-embedding.
async fn node_for_prefix(pool: &PgPool, prefix: &str) -> Option<String> {
    let rows: Vec<(String, Option<String>, Option<String>)> =
        sqlx::query_as("SELECT id, type, data FROM providerNodes ORDER BY createdAt")
            .fetch_all(pool)
            .await
            .ok()?;
    rows.into_iter().filter_map(|(id, kind, data)| {
        let data: Value = serde_json::from_str(data.as_deref().unwrap_or("{}")).ok()?;
        if data["prefix"].as_str() != Some(prefix) { return None; }
        let rank = match kind.as_deref() { Some("openai-compatible") => 0, Some("anthropic-compatible") => 1, Some("custom-embedding") => 2, _ => return None };
        Some((rank, id.to_lowercase()))
    }).min_by_key(|(rank, _)| *rank).map(|(_, id)| id)
}

async fn combo_exists(pool: &PgPool, name: &str) -> bool {
    if name.contains('/') {
        return false;
    }
    sqlx::query_scalar::<_, i32>("SELECT 1 FROM combos WHERE name = $1")
        .bind(name)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .is_some()
}

impl KeyAccess {
    pub async fn load(pool: &PgPool, raw: Option<String>) -> Self {
        let allow: Vec<String> = raw.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        let mut result = Self { combos: HashSet::new(), models: HashSet::new(), providers: HashSet::new() };
        for entry in allow {
            let is_combo = sqlx::query_scalar::<_, i32>("SELECT 1 FROM combos WHERE lower(name) = lower($1)")
                .bind(&entry)
                .fetch_optional(pool)
                .await
                .ok()
                .flatten()
                .is_some();
            if is_combo { result.combos.insert(entry.to_lowercase()); continue; }
            if let Some(model) = resolve_model(pool, &entry).await { result.models.insert(model); }
            if !entry.contains('/') { result.providers.insert(provider(&entry)); }
        }
        result
    }
    pub async fn allows(&self, pool: &PgPool, requested: &str) -> bool {
        if requested.is_empty() { return false; }
        if combo_exists(pool, requested).await { return self.combos.contains(&requested.to_lowercase()); }
        resolve_model(pool, requested).await.is_some_and(|m| self.models.contains(&m))
    }
    pub async fn allows_provider(&self, pool: &PgPool, requested: &str) -> bool {
        if requested.is_empty() { return false; }
        if combo_exists(pool, requested).await { return self.combos.contains(&requested.to_lowercase()); }
        self.providers.contains(&provider(requested))
    }
    pub async fn allows_entry(&self, pool: &PgPool, entry: &Value) -> bool {
        let Some(id) = entry["id"].as_str() else { return false; };
        if entry["owned_by"] == "combo" { return self.combos.contains(&id.to_lowercase()); }
        if entry["kind"] == "webSearch" || entry["kind"] == "webFetch" {
            return resolve_model(pool, id).await.and_then(|m| m.split_once('/').map(|(p, _)| self.providers.contains(p))).unwrap_or(false);
        }
        resolve_model(pool, id).await.is_some_and(|m| self.models.contains(&m))
    }
}

/// Target a request will route to, as the handler itself derives it. `None` means
/// the target cannot be read (e.g. multipart videos), which a restricted key must
/// be denied on, matching upstream `enforceKeyAccessResolved`.
pub fn request_target(path: &str, value: &Value, multipart_model: Option<String>) -> Option<String> {
    if let Some(name) = path.strip_prefix("/v1beta/models/") {
        return name.strip_suffix(":generateContent").filter(|m| !m.is_empty()).map(str::to_owned);
    }
    if path == "/v1/search" || path == "/v1/web/fetch" {
        return value["provider"].as_str().or_else(|| value["model"].as_str()).filter(|s| !s.is_empty()).map(str::to_owned);
    }
    if path == "/v1/audio/transcriptions" {
        return multipart_model.filter(|s| !s.is_empty());
    }
    if path.starts_with("/v1/videos/") {
        // Upstream reads only the body model; a missing one is denied for restricted keys.
        return value["model"].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
    }
    value["model"].as_str().filter(|s| !s.is_empty()).map(str::to_owned)
}

/// Text field of a multipart body, read with the same parser the handler uses.
pub fn multipart_text_field(headers: &axum::http::HeaderMap, body: &[u8], name: &str) -> Option<String> {
    let boundary = crate::handlers::media::multipart::extract_boundary(headers)?;
    crate::handlers::media::multipart::parse_multipart(body, &boundary).ok()?.get_text(name)
}
