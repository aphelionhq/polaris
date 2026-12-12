use std::collections::HashMap;
use std::sync::{LazyLock, OnceLock, RwLock};
use std::time::{Duration, Instant};

use serde_json::Value;
use sqlx::PgPool;

const CACHE_TTL: Duration = Duration::from_secs(5);
const CAP_KEYS: [&str; 9] = [
    "vision",
    "pdf",
    "audioInput",
    "videoInput",
    "imageOutput",
    "audioOutput",
    "search",
    "tools",
    "reasoning",
];

#[derive(Debug, Clone, Default)]
pub struct DeclaredCaps {
    pub vision: bool,
    pub pdf: bool,
    pub audio_input: bool,
    pub video_input: bool,
    pub image_output: bool,
    pub audio_output: bool,
    pub search: bool,
    pub tools: bool,
    pub reasoning: bool,
}

#[derive(Default)]
struct CacheState {
    loaded_at: Option<Instant>,
    refreshing: bool,
    by_provider_model: HashMap<String, DeclaredCaps>,
}

static POOL: OnceLock<PgPool> = OnceLock::new();
static CACHE: LazyLock<RwLock<CacheState>> = LazyLock::new(|| RwLock::new(CacheState::default()));

pub fn init(pool: PgPool) {
    let _ = POOL.set(pool.clone());
    tokio::spawn(async move {
        reload_custom_caps(&pool).await;
    });
}

fn cache_key(provider: &str, model: &str) -> String {
    format!("{}\0{}", provider.trim().to_ascii_lowercase(), model.trim())
}

fn merge_caps_into(target: &mut DeclaredCaps, caps_obj: &serde_json::Map<String, Value>) {
    if caps_obj.get("vision").and_then(Value::as_bool) == Some(true) {
        target.vision = true;
    }
    if caps_obj.get("pdf").and_then(Value::as_bool) == Some(true) {
        target.pdf = true;
    }
    if caps_obj.get("audioInput").and_then(Value::as_bool) == Some(true) {
        target.audio_input = true;
    }
    if caps_obj.get("videoInput").and_then(Value::as_bool) == Some(true) {
        target.video_input = true;
    }
    if caps_obj.get("imageOutput").and_then(Value::as_bool) == Some(true) {
        target.image_output = true;
    }
    if caps_obj.get("audioOutput").and_then(Value::as_bool) == Some(true) {
        target.audio_output = true;
    }
    if caps_obj.get("search").and_then(Value::as_bool) == Some(true) {
        target.search = true;
    }
    if caps_obj.get("tools").and_then(Value::as_bool) == Some(true) {
        target.tools = true;
    }
    if caps_obj.get("reasoning").and_then(Value::as_bool) == Some(true) {
        target.reasoning = true;
    }
}

pub async fn reload_custom_caps(pool: &PgPool) {
    let Ok(custom_rows) =
        sqlx::query_as::<_, (String, String)>("SELECT key, value FROM kv WHERE scope = 'customModels'")
            .fetch_all(pool)
            .await
    else {
        if let Ok(mut st) = CACHE.write() {
            st.loaded_at = Some(Instant::now());
            st.refreshing = false;
        }
        return;
    };
    let node_rows =
        sqlx::query_as::<_, (String, String)>("SELECT id, data FROM providerNodes")
            .fetch_all(pool)
            .await
            .unwrap_or_default();

    let mut prefixes_by_node: HashMap<String, String> = HashMap::new();
    for (id, raw) in node_rows {
        if let Ok(v) = serde_json::from_str::<Value>(&raw)
            && let Some(prefix) = v.get("prefix").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
        {
            prefixes_by_node.insert(id, prefix.to_owned());
        }
    }

    let mut next_map: HashMap<String, DeclaredCaps> = HashMap::new();
    for (kv_key, raw) in custom_rows {
        let Ok(v) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        let Some(caps_obj) = v.get("caps").and_then(Value::as_object) else {
            continue;
        };
        if !CAP_KEYS.iter().any(|k| caps_obj.get(*k).and_then(Value::as_bool) == Some(true)) {
            continue;
        }
        let provider_alias = v
            .get("providerAlias")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| kv_key.split('|').next().filter(|s| !s.is_empty()));
        let model_id = v
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| kv_key.rsplit('|').next().filter(|s| !s.is_empty()));
        let (Some(alias), Some(mid)) = (provider_alias, model_id) else {
            continue;
        };
        let e = next_map.entry(cache_key(alias, mid)).or_default();
        merge_caps_into(e, caps_obj);
        if let Some(prefix) = prefixes_by_node.get(alias) {
            let pe = next_map.entry(cache_key(prefix, mid)).or_default();
            merge_caps_into(pe, caps_obj);
        }
    }

    if let Ok(mut st) = CACHE.write() {
        st.by_provider_model = next_map;
        st.loaded_at = Some(Instant::now());
        st.refreshing = false;
    }
}

pub fn get_declared_caps(provider: Option<&str>, model: &str) -> Option<DeclaredCaps> {
    let prov = provider?.trim();
    if prov.is_empty() || model.trim().is_empty() {
        return None;
    }
    let needs_refresh = {
        let st = CACHE.read().ok()?;
        let expired = st.loaded_at.is_none_or(|t| t.elapsed() >= CACHE_TTL);
        expired && !st.refreshing
    };
    if needs_refresh && let Some(pool) = POOL.get().cloned() {
        if let Ok(mut st) = CACHE.write()
            && !st.refreshing
        {
            st.refreshing = true;
            tokio::spawn(async move {
                reload_custom_caps(&pool).await;
            });
        }
    }
    let st = CACHE.read().ok()?;
    st.by_provider_model.get(&cache_key(prov, model)).cloned()
}
