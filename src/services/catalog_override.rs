//! Read/build side of `model-catalog.json` synced from models.dev (schema v3).
//! Keeps only modalities/limits that differ from the static tables plus per-provider list prices.

use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

pub const CATALOG_VERSION: u64 = 3;
const LIMIT_TOLERANCE: f64 = 0.1;
const MTIME_CHECK_INTERVAL: Duration = Duration::from_secs(1);

/// Polaris provider id -> models.dev provider id.
pub fn provider_alias(provider: &str) -> &str {
    match provider {
        "github" => "github-copilot",
        "glm" => "zai",
        "glm-cn" => "zhipuai",
        "claude" => "anthropic",
        "gemini" => "google",
        "kimi" => "moonshotai",
        "kimi-cn" => "moonshotai-cn",
        "qwen" => "alibaba",
        "qwen-cn" => "alibaba-cn",
        "zhipu" => "zhipuai",
        "hunyuan" => "tencent",
        "doubao" => "volcengine",
        "cloudflare-ai" => "cloudflare-workers-ai",
        other => other,
    }
}

#[derive(Debug, Clone, Default)]
pub struct CatalogData {
    pub models: HashMap<String, Value>,
    pub providers: HashMap<String, HashMap<String, Value>>,
    pub prices: HashMap<String, Value>,
}

struct CachedCatalog {
    path: PathBuf,
    mtime: Option<SystemTime>,
    checked_at: Instant,
    data: Arc<CatalogData>,
}

fn cache() -> &'static Mutex<Option<CachedCatalog>> {
    static CACHE: OnceLock<Mutex<Option<CachedCatalog>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

pub fn catalog_file() -> PathBuf {
    let dir = match std::env::var("DATA_DIR") {
        Ok(d) if !d.trim().is_empty() => PathBuf::from(d),
        _ => std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".9router"),
    };
    dir.join("model-catalog.json")
}

/// `"zai-org/GLM-4.6V:free"` -> `"glm-4.6v"`
pub fn base_id(model: &str) -> String {
    if model.is_empty() {
        return String::new();
    }
    let without_vendor = model.rsplit('/').next().unwrap_or(model);
    without_vendor
        .to_ascii_lowercase()
        .split(':')
        .next()
        .unwrap_or("")
        .to_string()
}

pub fn invalidate_catalog() {
    if let Ok(mut guard) = cache().lock() {
        *guard = None;
    }
}

pub fn read_etag_and_version(path: &Path) -> (Option<String>, Option<u64>) {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return (None, None);
    };
    let Ok(parsed) = serde_json::from_str::<Value>(&raw) else {
        return (None, None);
    };
    let etag = parsed["etag"].as_str().map(str::to_owned);
    let version = parsed["v"].as_u64().or(Some(1));
    (etag, version)
}

fn parse_catalog_value(parsed: &Value) -> CatalogData {
    let mut data = CatalogData::default();
    if let Some(m) = parsed["models"].as_object() {
        for (k, v) in m {
            data.models.insert(k.clone(), v.clone());
        }
    }
    if let Some(p) = parsed["providers"].as_object() {
        for (prov, entries) in p {
            if let Some(obj) = entries.as_object() {
                let mut inner = HashMap::with_capacity(obj.len());
                for (model, limits) in obj {
                    inner.insert(model.clone(), limits.clone());
                }
                data.providers.insert(prov.clone(), inner);
            }
        }
    }
    if let Some(pr) = parsed["prices"].as_object() {
        for (k, v) in pr {
            data.prices.insert(k.clone(), v.clone());
        }
    }
    data
}

pub fn load_catalog_at(path: &Path) -> Arc<CatalogData> {
    if let Ok(guard) = cache().lock()
        && let Some(c) = guard.as_ref()
        && c.path == path
        && c.mtime.is_some()
        && c.checked_at.elapsed() < MTIME_CHECK_INTERVAL
    {
        return Arc::clone(&c.data);
    }

    let mtime = std::fs::metadata(path).and_then(|m| m.modified()).ok();
    if let Ok(mut guard) = cache().lock()
        && let Some(c) = guard.as_mut()
        && c.path == path
        && c.mtime == mtime
        && mtime.is_some()
    {
        c.checked_at = Instant::now();
        return Arc::clone(&c.data);
    }

    let parsed = if mtime.is_some() {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            .map(|v| parse_catalog_value(&v))
            .unwrap_or_default()
    } else {
        CatalogData::default()
    };
    let data = Arc::new(parsed);

    if let Ok(mut guard) = cache().lock() {
        *guard = Some(CachedCatalog {
            path: path.to_path_buf(),
            mtime,
            checked_at: Instant::now(),
            data: Arc::clone(&data),
        });
    }
    data
}

pub fn get_catalog_modalities_at(path: &Path, provider: &str, model: &str) -> Option<Value> {
    if provider.is_empty() || model.is_empty() {
        return None;
    }
    let key = format!("{provider}:{}", base_id(model));
    load_catalog_at(path).models.get(&key).cloned()
}

pub fn get_catalog_limits_at(path: &Path, provider: &str, model: &str) -> Option<Value> {
    if provider.is_empty() || model.is_empty() {
        return None;
    }
    let data = load_catalog_at(path);
    let by_provider = data.providers.get(provider)?;
    by_provider
        .get(model)
        .or_else(|| by_provider.get(&base_id(model)))
        .cloned()
}

pub fn get_catalog_pricing_at(path: &Path, provider: &str, model: &str) -> Option<Value> {
    if provider.is_empty() || model.is_empty() {
        return None;
    }
    let key = format!("{provider}:{}", base_id(model));
    load_catalog_at(path).prices.get(&key).cloned()
}

pub fn get_catalog_modalities(provider: &str, model: &str) -> Option<Value> {
    get_catalog_modalities_at(&catalog_file(), provider, model)
}

pub fn get_catalog_limits(provider: &str, model: &str) -> Option<Value> {
    get_catalog_limits_at(&catalog_file(), provider, model)
}

pub fn get_catalog_pricing(provider: &str, model: &str) -> Option<Value> {
    get_catalog_pricing_at(&catalog_file(), provider, model)
}

fn rate_fields(cost: &Value) -> Option<Map<String, Value>> {
    let input = cost.get("input").and_then(Value::as_f64).filter(|v| v.is_finite())?;
    let output = cost.get("output").and_then(Value::as_f64).filter(|v| v.is_finite())?;
    let reasoning = cost
        .get("reasoning")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .unwrap_or(output);
    let mut map = Map::new();
    map.insert("input".into(), json!(input));
    map.insert("output".into(), json!(output));
    map.insert("reasoning".into(), json!(reasoning));
    if let Some(cached) = cost.get("cache_read").and_then(Value::as_f64).filter(|v| v.is_finite()) {
        map.insert("cached".into(), json!(cached));
    }
    if let Some(cache_write) = cost.get("cache_write").and_then(Value::as_f64).filter(|v| v.is_finite()) {
        map.insert("cache_creation".into(), json!(cache_write));
    }
    Some(map)
}

/// Convert models.dev `cost` object (USD / 1M tokens) into Polaris pricing JSON.
pub fn to_pricing(cost: &Value) -> Option<Value> {
    if !cost.is_object() {
        return None;
    }
    let mut pricing = rate_fields(cost)?;
    if let Some(tiers) = cost.get("tiers").and_then(Value::as_array) {
        for tier in tiers {
            if tier["tier"]["type"].as_str() == Some("context")
                && let Some(size) = tier["tier"]["size"].as_f64().filter(|s| s.is_finite())
                && let Some(mut tier_rates) = rate_fields(tier)
            {
                tier_rates.insert("threshold".into(), json!(size as i64));
                pricing.insert("long_context".into(), Value::Object(tier_rates));
                break;
            }
        }
    }
    Some(Value::Object(pricing))
}

pub struct StaticCatalogEntry {
    pub provider: String,
    pub model: String,
    pub has_context_length: bool,
    pub context_window: u64,
    pub max_output: u64,
}

/// Build the v3 catalog sections `{ models, providers, prices }` from a models.dev snapshot
/// and the registry's un-overlayed static capabilities.
pub fn build_catalog_v3(catalog: &Value, entries: &[StaticCatalogEntry]) -> Value {
    let mut local_ids: HashMap<String, Vec<String>> = HashMap::new();
    let mut registry_ids: HashSet<String> = HashSet::new();
    for entry in entries {
        registry_ids.insert(entry.provider.clone());
        let upstream = provider_alias(&entry.provider).to_string();
        let list = local_ids.entry(upstream).or_default();
        if !list.contains(&entry.provider) {
            list.push(entry.provider.clone());
        }
    }

    let mut by_provider: HashMap<String, HashMap<String, Value>> = HashMap::new();
    let mut providers_out: Map<String, Value> = Map::new();
    let mut models_out: Map<String, Value> = Map::new();
    let mut prices_out: Map<String, Value> = Map::new();

    if let Some(catalog_obj) = catalog.as_object() {
        for (provider_id, provider_val) in catalog_obj {
            let locals = local_ids
                .get(provider_id)
                .cloned()
                .unwrap_or_else(|| vec![provider_id.clone()]);
            let mut models_by_id: HashMap<String, Value> = HashMap::new();
            let mut seen = HashSet::new();

            if let Some(model_map) = provider_val.get("models").and_then(Value::as_object) {
                for (model_id, model_val) in model_map {
                    let id = base_id(model_id);
                    models_by_id.insert(id.clone(), model_val.clone());

                    if !registry_ids.contains(provider_id) {
                        let context = model_val["limit"]["context"].as_f64().filter(|n| n.is_finite() && *n > 0.0);
                        let output = model_val["limit"]["output"].as_f64().filter(|n| n.is_finite() && *n > 0.0);
                        let mut limits = Map::new();
                        if let Some(c) = context {
                            limits.insert("contextWindow".into(), json!(c as u64));
                        }
                        if let Some(o) = output {
                            limits.insert("maxOutput".into(), json!(o as u64));
                        }
                        if !limits.is_empty() {
                            let p_entry = providers_out
                                .entry(provider_id.clone())
                                .or_insert_with(|| Value::Object(Map::new()));
                            if let Some(obj) = p_entry.as_object_mut() {
                                obj.insert(model_id.clone(), Value::Object(limits));
                            }
                        }
                    }

                    if !seen.insert(id.clone()) {
                        continue;
                    }
                    if let Some(pricing) = to_pricing(&model_val["cost"]) {
                        for local in &locals {
                            prices_out.insert(format!("{local}:{id}"), pricing.clone());
                        }
                        if !locals.contains(provider_id) {
                            prices_out.insert(format!("{provider_id}:{id}"), pricing);
                        }
                    }

                    let mut declared = Map::new();
                    if let Some(inputs) = model_val["modalities"]["input"].as_array() {
                        for input in inputs {
                            let key = match input.as_str() {
                                Some("image") => Some("vision"),
                                Some("pdf") => Some("pdf"),
                                Some("audio") => Some("audioInput"),
                                Some("video") => Some("videoInput"),
                                _ => None,
                            };
                            if let Some(k) = key {
                                declared.insert(k.into(), Value::Bool(true));
                            }
                        }
                    }
                    if !declared.is_empty() {
                        let declared_val = Value::Object(declared);
                        for local in &locals {
                            models_out.insert(format!("{local}:{id}"), declared_val.clone());
                        }
                        if !locals.contains(provider_id) {
                            models_out.insert(format!("{provider_id}:{id}"), declared_val);
                        }
                    }
                }
            }
            by_provider.insert(provider_id.clone(), models_by_id);
        }
    }

    for entry in entries {
        let alias = provider_alias(&entry.provider);
        let upstream = if by_provider.contains_key(&entry.provider) {
            Some(entry.provider.as_str())
        } else if alias != entry.provider && by_provider.contains_key(alias) {
            Some(alias)
        } else {
            None
        };
        let Some(upstream_id) = upstream else { continue };
        let Some(model_val) = by_provider
            .get(upstream_id)
            .and_then(|m| m.get(&base_id(&entry.model)))
        else {
            continue;
        };

        let mut delta = Map::new();
        if let Some(ctx) = model_val["limit"]["context"].as_f64().filter(|c| c.is_finite() && *c > 0.0)
            && !entry.has_context_length
            && entry.context_window > 0
            && ((ctx - entry.context_window as f64).abs() / entry.context_window as f64) > LIMIT_TOLERANCE
        {
            delta.insert("contextWindow".into(), json!(ctx as u64));
        }
        if let Some(out) = model_val["limit"]["output"].as_f64().filter(|o| o.is_finite() && *o > 0.0)
            && entry.max_output > 0
            && ((out - entry.max_output as f64).abs() / entry.max_output as f64) > LIMIT_TOLERANCE
        {
            delta.insert("maxOutput".into(), json!(out as u64));
        }
        if !delta.is_empty() {
            let p_entry = providers_out
                .entry(entry.provider.clone())
                .or_insert_with(|| Value::Object(Map::new()));
            if let Some(obj) = p_entry.as_object_mut() {
                obj.insert(entry.model.clone(), Value::Object(delta));
            }
        }
    }

    if let Some(mm_catalog) = by_provider.get("minimax") {
        let registered: HashSet<String> = entries
            .iter()
            .filter(|e| e.provider == "minimax")
            .map(|e| base_id(&e.model))
            .collect();
        for (model_id, model_val) in mm_catalog {
            if registered.contains(model_id) {
                continue;
            }
            let mut delta = Map::new();
            if let Some(ctx) = model_val["limit"]["context"].as_f64().filter(|c| c.is_finite() && *c > 0.0) {
                delta.insert("contextWindow".into(), json!(ctx as u64));
            }
            if let Some(out) = model_val["limit"]["output"].as_f64().filter(|o| o.is_finite() && *o > 0.0) {
                delta.insert("maxOutput".into(), json!(out as u64));
            }
            if !delta.is_empty() {
                let p_entry = providers_out
                    .entry("minimax".to_string())
                    .or_insert_with(|| Value::Object(Map::new()));
                if let Some(obj) = p_entry.as_object_mut() {
                    obj.insert(model_id.clone(), Value::Object(delta));
                }
            }
        }
    }

    json!({
        "models": Value::Object(models_out),
        "providers": Value::Object(providers_out),
        "prices": Value::Object(prices_out),
    })
}

pub fn write_atomic(file: &Path, contents: &str) -> Result<(), String> {
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create catalog dir: {e}"))?;
    }
    let tmp = file.with_extension("json.tmp");
    std::fs::write(&tmp, contents).map_err(|e| format!("write catalog tmp: {e}"))?;
    std::fs::rename(&tmp, file).map_err(|e| format!("rename catalog: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v3_catalog_records_custom_gateway_limits_and_pricing() {
        let upstream = json!({
            "custom-gw": {
                "models": {
                    "vendor/Alpha-1:free": {
                        "modalities": { "input": ["text", "image"] },
                        "limit": { "context": 300000, "output": 32000 },
                        "cost": {
                            "input": 0.1,
                            "output": 0.5,
                            "cache_read": 0.01,
                            "cache_write": 0.125,
                            "tiers": [
                                { "tier": { "type": "context", "size": 100000 }, "input": 0.5, "output": 2.5 }
                            ]
                        }
                    }
                }
            }
        });
        let entries = vec![StaticCatalogEntry {
            provider: "claude".into(),
            model: "claude-haiku-5-5".into(),
            has_context_length: false,
            context_window: 1_000_000,
            max_output: 128_000,
        }];
        let built = build_catalog_v3(&upstream, &entries);
        assert_eq!(built["providers"]["custom-gw"]["vendor/Alpha-1:free"]["contextWindow"], 300000);
        assert_eq!(built["models"]["custom-gw:alpha-1"]["vision"], true);
        let price = &built["prices"]["custom-gw:alpha-1"];
        assert_eq!(price["cached"], 0.01);
        assert_eq!(price["long_context"]["threshold"], 100000);
        assert_eq!(price["long_context"]["input"], 0.5);
    }

    #[test]
    fn path_loaders_read_and_invalidate() {
        let dir = std::env::temp_dir().join(format!("polaris_cat_test_{}", std::process::id()));
        let file = dir.join("model-catalog.json");
        let payload = json!({
            "v": 3,
            "models": { "custom:demo": { "vision": true } },
            "providers": { "custom": { "demo": { "contextWindow": 512000, "maxOutput": 65536 } } },
            "prices": { "custom:demo": { "input": 1.2, "output": 4.8 } }
        });
        write_atomic(&file, &payload.to_string()).unwrap();
        let first = load_catalog_at(&file);
        let second = load_catalog_at(&file);
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(get_catalog_modalities_at(&file, "custom", "org/Demo:free").unwrap()["vision"], true);
        assert_eq!(get_catalog_limits_at(&file, "custom", "org/Demo:free").unwrap()["contextWindow"], 512000);
        assert_eq!(get_catalog_pricing_at(&file, "custom", "org/Demo:free").unwrap()["input"], 1.2);
        invalidate_catalog();
        let reloaded = load_catalog_at(&file);
        assert!(!Arc::ptr_eq(&first, &reloaded));
        invalidate_catalog();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
