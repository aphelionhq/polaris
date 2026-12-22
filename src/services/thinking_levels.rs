//! Reasoning levels a model accepts (upstream `providers/thinkingLevels.js`).

use std::{collections::HashMap, sync::LazyLock};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::services::{
    capabilities::{ModelCapabilities, get_capabilities_for_model},
    pricing::match_pattern,
};

/// Generated from upstream; regenerate, don't hand-edit.
#[derive(Deserialize)]
struct Tables {
    #[serde(borrow)]
    base: Vec<&'static str>,
    /// Full OpenAI set including `max`, for GPT-5.6 and GPT-6 on compatible nodes.
    #[serde(borrow)]
    max: Vec<&'static str>,
    #[serde(borrow)]
    formats: HashMap<&'static str, Vec<&'static str>>,
    #[serde(borrow)]
    codebuddy: HashMap<&'static str, Vec<&'static str>>,
    #[serde(borrow)]
    patterns: Vec<(Option<&'static str>, &'static str, Vec<&'static str>)>,
}

static TABLES: LazyLock<Tables> =
    LazyLock::new(|| serde_json::from_str(include_str!("thinking_levels.json")).expect("valid thinking level tables"));

fn strip_suffix(model: &str) -> &str {
    match model.rfind('(') {
        Some(i) if model.ends_with(')') => model[..i].trim_end(),
        _ => model,
    }
}

/// `gpt-5.6` or `gpt-6` as a whole version segment, optionally after a vendor prefix.
fn openai_max_effort_model(model: &str) -> bool {
    let id = model.to_ascii_lowercase();
    let base = id.rsplit('/').next().unwrap_or(&id);
    ["gpt-5.6", "gpt-6"]
        .iter()
        .any(|p| base.strip_prefix(p).is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '-'])))
}

/// Kiro only takes an effort for GPT-5.6 and Claude newer than 4.5.
fn kiro_accepts_effort(model: &str) -> bool {
    let id = model.to_ascii_lowercase().replace('-', ".");
    if id.rsplit('/').next().is_some_and(|b| b.contains("gpt.5.6")) {
        return true;
    }
    let Some(rest) = id.split("claude").nth(1) else { return false };
    let mut nums = rest.split('.').skip_while(|s| s.parse::<u32>().is_err()).map_while(|s| s.parse::<u32>().ok());
    match (nums.next(), nums.next()) {
        (Some(4), minor) => minor.is_some_and(|m| m > 5 && m < 1000),
        (Some(major), _) => major > 4,
        _ => false,
    }
}

/// Levels a client may pick for this model, or `None` when it does not reason.
pub fn thinking_levels(provider: &str, model: &str, caps: &ModelCapabilities) -> Option<Vec<String>> {
    let provider = match provider {
        "cbcn" => "codebuddy-cn",
        "cbai" => "codebuddy-intl",
        "ag" => "antigravity",
        "cx" => "codex",
        p => p,
    };
    if !caps.reasoning || (provider == "kiro" && !kiro_accepts_effort(model)) {
        return None;
    }
    let base = strip_suffix(model);
    let codebuddy = provider.starts_with("codebuddy-");
    let owned = |l: &Vec<&'static str>| l.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();

    let from_registry = (provider == "codex")
        .then(|| crate::providers::lookup("codex")?.models.iter().find(|m| m.id == base)?.metadata.get("thinkingLevels")?.as_array())
        .flatten()
        .map(|l| l.iter().filter_map(Value::as_str).map(str::to_owned).collect::<Vec<_>>());
    let mut levels = from_registry
        .or_else(|| crate::services::codebuddy_models::live(provider, base)?.1.as_ref().map(owned))
        .or_else(|| codebuddy.then(|| TABLES.codebuddy.get(base.rsplit('/').next()?)).flatten().map(owned))
        .or_else(|| caps.thinking_levels.as_ref().map(owned))
        .or_else(|| {
            TABLES
                .patterns
                .iter()
                .find(|(p, pattern, _)| {
                    p.is_none_or(|p| p == provider || (codebuddy && p.starts_with("codebuddy-"))) && match_pattern(pattern, model)
                })
                .map(|(_, _, l)| owned(l))
        })
        .or_else(|| (provider.starts_with("openai-compatible-") && openai_max_effort_model(base)).then(|| owned(&TABLES.max)))
        .unwrap_or_else(|| owned(caps.thinking_format.and_then(|f| TABLES.formats.get(f)).unwrap_or(&TABLES.base)));
    if !caps.thinking_can_disable {
        levels.retain(|l| l != "none");
    }
    Some(levels)
}

/// Some endpoints reject effort levels outside a short list. Move the requested effort to the
/// nearest level the model accepts instead of letting the request fail.
pub fn clamp_effort(provider: &str, model: &str, body: &mut Value) {
    let caps = get_capabilities_for_model(Some(provider), model, None);
    if caps.thinking_levels.is_none() {
        return;
    }
    let Some(levels) = thinking_levels(provider, model, &caps).filter(|l| !l.is_empty()) else { return };
    for path in ["/reasoning_effort", "/reasoning/effort", "/output_config/effort"] {
        let Some(slot) = body.pointer_mut(path) else { continue };
        let Some(level) = slot.as_str().map(str::to_ascii_lowercase) else { continue };
        if level == "auto" || levels.contains(&level) || (level == "none" && caps.thinking_can_disable) {
            continue;
        }
        let nearest = match level.as_str() {
            "none" | "minimal" => "low",
            "xhigh" | "max" | "ultra" => levels.last().map_or("high", String::as_str),
            _ => "high",
        };
        *slot = json!(nearest);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn levels(provider: &str, model: &str) -> Option<String> {
        let caps = get_capabilities_for_model(Some(provider), model, None);
        thinking_levels(provider, model, &caps).map(|l| l.join(","))
    }

    #[test]
    fn levels_follow_provider_model_then_format() {
        for (provider, model, want) in [
            ("codex", "gpt-6.3-astra", Some("low,medium,high,xhigh,max,persistent")),
            ("openai", "gpt-6.3-astra", Some("low,medium,high,xhigh,max")),
            ("openai-compatible-x", "gpt-6-sol", Some("none,minimal,low,medium,high,xhigh,max")),
            ("antigravity", "claude-opus-5-5", Some("low,medium,high,max")),
            ("codebuddy-cn", "kimi-k2.8-preview", Some("low,high,max")),
            ("kiro", "claude-sonnet-4.5", None),
        ] {
            assert_eq!(levels(provider, model).as_deref(), want, "{provider}/{model}");
        }
    }

    #[test]
    fn effort_moves_to_an_accepted_level() {
        for (model, sent, want) in [
            ("glm-5.4", "xhigh", "max"),
            ("glm-5.4", "medium", "high"),
            ("glm-5.4", "minimal", "low"),
            ("glm-5.4", "none", "low"),
            ("glm-5.4", "low", "low"),
            ("qwen4-max", "none", "none"),
            ("qwen4-max", "max", "xhigh"),
            ("kimi-k3", "medium", "medium"),
        ] {
            let mut body = json!({ "reasoning_effort": sent, "reasoning": { "effort": sent } });
            clamp_effort("opencode-go", model, &mut body);
            assert_eq!(body["reasoning_effort"], want, "{model} {sent}");
            assert_eq!(body["reasoning"]["effort"], want, "{model} {sent}");
        }
    }

    /// LEVELS_ORACLE is a `{"provider|model": levels}` dump from upstream.
    #[test]
    #[ignore = "parity tool, needs an upstream dump"]
    fn levels_match_upstream_dump() {
        let raw = std::fs::read_to_string(std::env::var("LEVELS_ORACLE").unwrap()).unwrap();
        let want: std::collections::BTreeMap<String, Option<Vec<String>>> = serde_json::from_str(&raw).unwrap();
        let bad: Vec<_> = want
            .iter()
            .filter_map(|(k, want)| {
                let (p, m) = k.split_once('|')?;
                let got = levels(p, m);
                let want = want.as_ref().map(|l| l.join(","));
                (got != want).then(|| format!("{k}: got {got:?} want {want:?}"))
            })
            .collect();
        assert!(bad.is_empty(), "{} of {}\n{}", bad.len(), want.len(), bad.join("\n"));
    }
}
