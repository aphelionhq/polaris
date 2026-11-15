//! Snapshot of the upstream provider registry and model metadata.
use serde::Deserialize;
use std::sync::OnceLock;

#[derive(Debug, Deserialize)]
pub struct Provider {
    pub id: String,
    pub alias: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default, rename = "uiAlias")]
    pub ui_alias: String,
    #[serde(default, rename = "noAuthFree")]
    pub no_auth_free: bool,
    pub base_url: Option<String>,
    pub format: Option<String>,
    pub models: Vec<Model>,
}

#[derive(Debug, Deserialize)]
pub struct Model {
    pub id: String,
    pub name: Option<String>,
    #[serde(flatten)]
    pub metadata: std::collections::HashMap<String, serde_json::Value>,
}

pub fn all() -> &'static [Provider] {
    static PROVIDERS: OnceLock<Vec<Provider>> = OnceLock::new();
    PROVIDERS.get_or_init(|| {
        serde_json::from_str(include_str!("registry.json"))
            .expect("valid provider registry snapshot")
    })
}

pub fn lookup(id_or_alias: &str) -> Option<&'static Provider> {
    all()
        .iter()
        .find(|p| p.id == id_or_alias)
        .or_else(|| all().iter().find(|p| p.alias == id_or_alias || p.ui_alias == id_or_alias || p.aliases.iter().any(|a| a == id_or_alias)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_catalog_matches_upstream_0_5_119() {
        let provider = lookup("cx").unwrap();
        assert_eq!(provider.id, "codex");
        let mut actual: Vec<_> = provider.models.iter().map(|m| m.id.as_str()).collect();
        let mut expected = vec![
            "gpt-6.1-sol", "gpt-6.1-terra", "gpt-6-astra", "gpt-6-astra[1m]",
            "gpt-6-sol", "gpt-6-sol[1m]", "gpt-6-luna", "gpt-6-luna[1m]",
            "gpt-5.6-sol", "gpt-5.6-sol[1m]", "gpt-5.6-sol-review",
            "gpt-5.6-terra", "gpt-5.6-terra[1m]", "gpt-5.6-terra-review",
            "gpt-5.6-luna", "gpt-5.6-luna[1m]", "gpt-5.6-luna-review",
            "gpt-daybreak-blue-latest", "gpt-reserve", "codex-auto-review",
            "gpt-image-2.5", "gpt-image-2.5-flare", "gpt-image-2.5-sunburst",
            "gpt-image-2.6-flare", "gpt-image-2.6-sunburst", "gpt-image-2",
            "gpt-image-1.5", "gpt-6-sol-image", "transcribe",
            // ponytail: kept for prod (9router-pro) parity; drop when prod drops them.
            "gpt-5.6-sol-image", "gpt-5.6-terra-image", "gpt-5.6-luna-image",
        ];
        actual.sort_unstable();
        expected.sort_unstable();
        assert_eq!(actual, expected);

        for id in ["gpt-image-2.6-flare", "gpt-image-2.6-sunburst"] {
            let model = provider.models.iter().find(|m| m.id == id).unwrap();
            assert_eq!(model.name.as_deref(), Some(if id.ends_with("flare") {
                "GPT Image 2.6 Flare"
            } else {
                "GPT Image 2.6 Sunburst"
            }));
            assert_eq!(model.metadata["kind"], "image");
            assert_eq!(model.metadata["capabilities"], serde_json::json!(["text2img", "edit", "multiImage"]));
            assert_eq!(model.metadata["params"], serde_json::json!([
                "size", "quality", "background", "image_detail", "output_format"
            ]));
        }
    }

    #[test]
    fn claude_catalog_includes_both_upstream_snapshots() {
        let provider = lookup("cc").unwrap();
        assert_eq!(provider.id, "claude");
        let expected = [
            ("claude-fable-5-2", "Claude Fable 5.2"),
            ("claude-fable-5-1", "Claude Fable 5.1"),
            ("claude-fable-5", "Claude Fable 5"),
            ("claude-opus-5-5", "Claude Opus 5.5"),
            ("claude-opus-5", "Claude Opus 5"),
            ("claude-sonnet-5-5", "Claude Sonnet 5.5"),
            ("claude-sonnet-5", "Claude Sonnet 5"),
            ("claude-haiku-5-5", "Claude Haiku 5.5"),
            ("claude-haiku-4-5-20251001", "Claude 4.5 Haiku"),
        ];
        assert_eq!(provider.models.len(), expected.len());
        for (id, name) in expected {
            assert_eq!(provider.models.iter().find(|m| m.id == id).and_then(|m| m.name.as_deref()), Some(name), "{id}");
        }
    }

    #[test]
    fn antigravity_and_gemini_catalogs_include_latest_upstream_models() {
        let ag = lookup("ag").unwrap();
        assert_eq!(ag.id, "antigravity");
        for expected in [
            "gemini-4-hydrogen-xhigh",
            "gemini-4-hydrogen-high",
            "gemini-4-hydrogen-medium",
            "gemini-4-hydrogen-low",
            "gemini-4-argon-high",
            "gemini-4-argon-medium",
            "gemini-4-argon-low",
            "gemini-3.8-flash-high",
            "gemini-3.8-flash-medium",
            "gemini-3.8-flash-low",
            "gemini-3.8-flash",
        ] {
            assert!(ag.models.iter().any(|m| m.id == expected), "missing ag model: {expected}");
        }

        let gemini = lookup("gemini").unwrap();
        assert_eq!(gemini.id, "gemini");
        for expected in [
            "gemini-4-hydrogen",
            "gemini-4-carbon",
            "gemini-4-argon",
            "gemini-3.8-flash",
        ] {
            assert!(gemini.models.iter().any(|m| m.id == expected), "missing gemini model: {expected}");
        }
    }
    #[test]
    fn aliases_and_model_counts_match_snapshot() {
        let source: Vec<serde_json::Value> =
            serde_json::from_str(include_str!("registry.json")).unwrap();
        assert_eq!(all().len(), source.len());
        for (provider, original) in all().iter().zip(source.iter()) {
            assert_eq!(lookup(&provider.id).unwrap().id, provider.id);
            let expected = all()
                .iter()
                .find(|p| p.id == provider.alias)
                .or_else(|| all().iter().find(|p| p.alias == provider.alias))
                .unwrap();
            assert_eq!(lookup(&provider.alias).unwrap().id, expected.id);
            assert_eq!(
                provider.models.len(),
                original["models"].as_array().unwrap().len(),
                "{}",
                provider.id
            );
        }
    }

    #[test]
    fn upstream_aliases_resolve_with_id_precedence() {
        for provider in all() {
            for alias in provider.aliases.iter().chain(std::iter::once(&provider.ui_alias)).filter(|a| !a.is_empty()) {
                let expected = all().iter().find(|p| p.id == *alias).or_else(|| all().iter().find(|p| p.alias == *alias || p.ui_alias == *alias || p.aliases.contains(alias))).unwrap();
                assert_eq!(lookup(alias).unwrap().id, expected.id, "{alias}");
                assert_eq!(crate::handlers::chat::parse_model_target(&format!("{alias}/model")).unwrap().provider, expected.id);
            }
        }
        assert_eq!(lookup("cmc").unwrap().id, "commandcode");
    }

    #[test]
    fn kimi_k3_1_pro_has_1m_context_window() {
        let kimi = lookup("kimi").unwrap();
        let k3_1 = kimi.models.iter().find(|m| m.id == "k3.1-pro").unwrap();
        assert_eq!(k3_1.metadata.get("contextLength").unwrap(), 1048576);
        let kimi_k3_1 = kimi.models.iter().find(|m| m.id == "kimi-k3.1-pro").unwrap();
        assert_eq!(kimi_k3_1.metadata.get("contextLength").unwrap(), 1048576);
    }
}
