//! Live CodeBuddy model metadata from `/v3/config` (upstream `services/codebuddyModels.js`).
//! It overrides the bundled capability and thinking level tables once a catalog has been synced.

use std::{
    collections::HashMap,
    sync::{LazyLock, RwLock},
};

use serde_json::{Value, json};

use crate::services::capabilities::ModelCapabilities;

type Live = (ModelCapabilities, Option<Vec<&'static str>>);

static CATALOGS: LazyLock<RwLock<HashMap<String, HashMap<String, Live>>>> = LazyLock::new(Default::default);

/// Listed by the gateway, but its chat endpoint answers 11102 for them.
const UNAVAILABLE: [&str; 3] = ["glm-5.0", "glm-4.7", "hy4-preview-x"];
/// Older ids the gateway still accepts.
const LEGACY_ALIASES: [(&str, &str); 3] = [("hy4", "hy4std"), ("hy4-flash", "hy4flash"), ("hy4-preview", "hy4-preview-x")];

pub fn request(client: &reqwest::Client, conn: &Value) -> reqwest::RequestBuilder {
    let cn = conn["provider"] == "codebuddy-cn";
    let (url, agent) = if cn { ("https://copilot.tencent.com/v3/config", "CLI") } else { ("https://www.codebuddy.ai/v3/config", "IDE") };
    let token = ["accessToken", "apiKey"].iter().find_map(|k| conn[*k].as_str().filter(|s| !s.is_empty())).unwrap_or("");
    client
        .get(url)
        .bearer_auth(token)
        .header("accept", "application/json")
        .header("x-product", "SaaS")
        .header("user-agent", format!("{agent}/2.108.1 CodeBuddy/2.108.1"))
        .header("x-ide-type", agent)
        .header("x-ide-name", agent)
        .header("x-requested-with", "XMLHttpRequest")
        .header("x-codebuddy-request", "1")
}

fn positive(v: &Value) -> Option<u64> {
    v.as_u64().filter(|n| *n > 0)
}

fn is_chat_model(raw: &Value) -> bool {
    raw["id"].as_str().is_some_and(|id| id != "default" && !UNAVAILABLE.contains(&id))
        && raw["supportsToolCall"] == true
        && positive(&raw["maxInputTokens"]).is_some()
        && positive(&raw["maxOutputTokens"]).is_some()
}

/// `(model rows, metadata)`; the metadata is what `restore` takes back after a restart.
pub fn parse(provider: &str, payload: &Value) -> (Vec<Value>, Vec<Value>) {
    let data = if payload["data"].is_object() { &payload["data"] } else { payload };
    let metadata: Vec<Value> = data["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|raw| is_chat_model(raw))
        .map(|raw| {
            let reasoning = &raw["reasoning"];
            // The gateway publishes a 1M ceiling for this model but serves 300K unless asked otherwise.
            let context = if raw["id"] == "kimi-k2.8-preview" { json!(300_000) } else { raw["maxInputTokens"].clone() };
            json!({
                "id": raw["id"],
                "name": raw["name"].as_str().filter(|s| !s.is_empty()).or(raw["id"].as_str()),
                "aliases": raw["aliases"].as_array().cloned().unwrap_or_default(),
                "contextWindow": context,
                "maxOutput": raw["maxOutputTokens"],
                "vision": raw["supportsImages"] == true,
                "reasoning": raw["supportsReasoning"] == true,
                "canDisable": raw["supportsReasoning"] != true
                    || reasoning["canDisableThinking"].as_bool().unwrap_or(raw["onlyReasoning"] != true),
                "levels": reasoning["supportedEfforts"].as_array().cloned().unwrap_or_default(),
            })
        })
        .collect();
    if metadata.is_empty() {
        return (vec![], vec![]);
    }
    let mut rows: Vec<Value> = metadata.iter().map(|m| json!({ "id": m["id"], "name": m["name"] })).collect();
    // Ids published earlier stay listed: users may have selected them.
    for m in crate::providers::all().iter().find(|p| p.id == provider).into_iter().flat_map(|p| &p.models) {
        if !rows.iter().any(|r| r["id"] == m.id.as_str()) && !UNAVAILABLE.contains(&m.id.as_str()) {
            rows.push(json!({ "id": m.id, "name": m.name }));
        }
    }
    (rows, metadata)
}

fn level(v: &Value) -> Option<&'static str> {
    ["none", "minimal", "low", "medium", "high", "xhigh", "max"].into_iter().find(|l| v.as_str().is_some_and(|s| s.trim() == *l))
}

/// Makes a synced catalog the source for `live`.
pub fn restore(provider: &str, metadata: &[Value]) {
    let mut catalog: HashMap<String, Live> = HashMap::new();
    for m in metadata {
        let Some(id) = m["id"].as_str() else { continue };
        let reasoning = m["reasoning"] == true;
        let defaults = ModelCapabilities::default();
        let caps = ModelCapabilities {
            vision: m["vision"] == true,
            reasoning,
            thinking_format: reasoning.then_some("openai"),
            thinking_can_disable: m["canDisable"] != false,
            context_window: positive(&m["contextWindow"]).unwrap_or(defaults.context_window),
            max_output: positive(&m["maxOutput"]).unwrap_or(defaults.max_output),
            ..defaults
        };
        let levels: Vec<_> = m["levels"].as_array().into_iter().flatten().filter_map(level).collect();
        let entry = (caps, (reasoning && !levels.is_empty()).then_some(levels));
        for alias in m["aliases"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            catalog.entry(alias.to_owned()).or_insert_with(|| entry.clone());
        }
        catalog.insert(id.to_owned(), entry);
    }
    for (alias, id) in LEGACY_ALIASES {
        if let Some(entry) = catalog.get(id).cloned() {
            catalog.insert(alias.to_owned(), entry);
        }
    }
    if !catalog.is_empty() {
        CATALOGS.write().unwrap_or_else(|e| e.into_inner()).insert(provider.to_owned(), catalog);
    }
}

/// Live capabilities and levels. The international site mirrors the Chinese catalog, so it is the fallback.
pub fn live(provider: &str, model: &str) -> Option<Live> {
    let provider = match provider {
        "cbcn" | "codebuddy-cn" => "codebuddy-cn",
        "cbai" | "codebuddy-intl" => "codebuddy-intl",
        _ => return None,
    };
    let id = model.rsplit('/').next().unwrap_or(model);
    let id = id.rfind('(').filter(|_| id.ends_with(')')).map_or(id, |i| id[..i].trim_end());
    let catalogs = CATALOGS.read().unwrap_or_else(|e| e.into_inner());
    catalogs.get(provider).or_else(|| catalogs.get("codebuddy-cn"))?.get(id).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synced_metadata_overrides_the_bundled_tables() {
        let raw = |id: &str| json!({"id":id,"supportsToolCall":true,"maxInputTokens":111,"maxOutputTokens":22});
        let mut chat = raw("live-test-model");
        chat["supportsReasoning"] = json!(true);
        chat["aliases"] = json!(["live-test-alias"]);
        chat["reasoning"] = json!({"canDisableThinking":false,"supportedEfforts":["low","high","odd"]});
        let payload = json!({"data":{"models":[chat, raw("glm-5.0"), raw("default"), {"id":"image-only"}]}});

        let (rows, metadata) = parse("codebuddy-intl", &payload);
        assert_eq!(rows[0]["id"], "live-test-model");
        assert!(rows.len() > 1, "earlier ids stay listed");
        assert_eq!(metadata.len(), 1);
        assert!(live("codebuddy-intl", "live-test-model").is_none());

        restore("codebuddy-intl", &metadata);
        for id in ["live-test-model", "live-test-alias(high)", "x/live-test-model"] {
            let caps = crate::services::capabilities::get_capabilities_for_model(Some("cbai"), id, None);
            assert_eq!((caps.context_window, caps.max_output), (111, 22), "{id}");
            let levels = crate::services::thinking_levels::thinking_levels("cbai", id, &caps);
            assert_eq!(levels.unwrap().join(","), "low,high", "{id}");
        }
        assert!(live("openai", "live-test-model").is_none());
        assert_eq!(parse("codebuddy-cn", &json!({"data":{"models":[raw("default")]}})), (vec![], vec![]));
    }
}
