use anyhow::Context;
use serde_json::Value;

#[allow(dead_code)]
pub fn parse_azure_deployment_names(names: &str) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for part in names.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        if seen.insert(part.to_owned()) {
            out.push(part.to_owned());
        }
    }
    out
}

pub fn get_azure_deployment_pool(data: Option<&Value>) -> Vec<String> {
    let Some(data) = data else {
        return Vec::new();
    };
    if data.get("deploymentMode").and_then(Value::as_str) != Some("pool") {
        return Vec::new();
    }
    data.get("enabledModels")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn url(endpoint: &str, model: &str, settings: Option<&Value>) -> anyhow::Result<reqwest::Url> {
    let setting = |key: &str| settings.and_then(|v| v.get(key)).and_then(|v| v.as_str()).filter(|v| !s_is_empty(v));
    let is_pool = settings.and_then(|v| v.get("deploymentMode")).and_then(Value::as_str) == Some("pool");
    let env_dep = std::env::var("AZURE_DEPLOYMENT").ok().filter(|s| !s.is_empty());
    let deployment = if is_pool && !model.is_empty() {
        model
    } else {
        setting("deployment")
            .or_else(|| (!model.is_empty()).then_some(model))
            .or(env_dep.as_deref())
            .unwrap_or("gpt-4")
    };
    let mut url = reqwest::Url::parse(endpoint).context("invalid Azure endpoint")?;
    url.path_segments_mut()
        .map_err(|_| anyhow::anyhow!("invalid Azure endpoint"))?
        .pop_if_empty()
        .extend(["openai", "deployments", deployment, "chat", "completions"]);
    let version = setting("apiVersion").map(str::to_owned)
        .or_else(|| std::env::var("AZURE_API_VERSION").ok().filter(|s| !s.is_empty()))
        .unwrap_or_else(|| "2024-10-01-preview".into());
    url.query_pairs_mut().append_pair("api-version", &version);
    Ok(url)
}

fn s_is_empty(v: &str) -> bool {
    v.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_deployment_names_and_pools() {
        assert_eq!(
            parse_azure_deployment_names("gpt-4o, o3-mini, gpt-4o , "),
            vec!["gpt-4o", "o3-mini"]
        );
        assert_eq!(
            get_azure_deployment_pool(Some(&json!({"deploymentMode":"pool","enabledModels":["gpt-4o"," o3-mini ",""]}))),
            vec!["gpt-4o", "o3-mini"]
        );
        assert!(get_azure_deployment_pool(Some(&json!({"deploymentMode":"single","enabledModels":["gpt-4o"]}))).is_empty());
    }

    #[test]
    fn pool_mode_routes_url_to_requested_deployment_model() {
        let psd = json!({"deploymentMode": "pool", "deployment": "fallback-dep", "enabledModels": ["my dep/v1", "o3-mini"]});
        let u = url("https://my-res.openai.azure.com", "o3-mini", Some(&psd)).unwrap();
        assert_eq!(
            u.as_str(),
            "https://my-res.openai.azure.com/openai/deployments/o3-mini/chat/completions?api-version=2024-10-01-preview"
        );
        let single_psd = json!({"deployment": "explicit-dep", "apiVersion": "2025-01-01"});
        let u2 = url("https://my-res.openai.azure.com/", "gpt-4o", Some(&single_psd)).unwrap();
        assert_eq!(
            u2.as_str(),
            "https://my-res.openai.azure.com/openai/deployments/explicit-dep/chat/completions?api-version=2025-01-01"
        );
    }
}
