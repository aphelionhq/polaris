//! Model capabilities & modality/limit resolver (port of `providers/capabilities.js` + `visionPatterns.js`).
//! Fallback order:
//!   1. `provider_capabilities(provider, model)` (short-circuits, skips catalog)
//!   2. `model_capabilities(model)` -> `refine` (catalog overlay + vision name heuristic)
//!   3. `pattern_capabilities(model)` -> `refine`
//!   4. `ModelCapabilities::default()` -> `refine`

use std::{collections::HashMap, sync::LazyLock};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::services::catalog_override::{get_catalog_limits, get_catalog_modalities};
use crate::services::pricing::match_pattern;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct ThinkingRange {
    pub min: u64,
    pub max: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ModelCapabilities {
    pub vision: bool,
    pub pdf: bool,
    pub audio_input: bool,
    pub video_input: bool,
    pub image_output: bool,
    pub audio_output: bool,
    pub search: bool,
    pub tools: bool,
    pub reasoning: bool,
    pub thinking_format: Option<&'static str>,
    pub thinking_can_disable: bool,
    pub thinking_off_type: Option<&'static str>,
    pub forced_tool_choice: Option<bool>,
    pub thinking_range: Option<ThinkingRange>,
    /// Exact effort levels the endpoint accepts, when it takes only some of them.
    pub thinking_levels: Option<Vec<&'static str>>,
    pub thinking_effort_supported: bool,
    pub long_decode: bool,
    /// Tokens one non-streaming request returns, when lower than the usual 64K.
    pub non_streaming_hop_tokens: Option<u64>,
    pub context_window: u64,
    pub max_output: u64,
}

impl Default for ModelCapabilities {
    fn default() -> Self {
        Self {
            vision: false,
            pdf: false,
            audio_input: false,
            video_input: false,
            image_output: false,
            audio_output: false,
            search: false,
            tools: true,
            reasoning: false,
            thinking_format: None,
            thinking_can_disable: true,
            thinking_off_type: None,
            forced_tool_choice: None,
            thinking_range: None,
            thinking_levels: None,
            thinking_effort_supported: false,
            long_decode: false,
            non_streaming_hop_tokens: None,
            context_window: 200_000,
            max_output: 64_000,
        }
    }
}

impl ModelCapabilities {
    pub fn has_capability(&self, name: &str) -> bool {
        match name {
            "vision" => self.vision,
            "pdf" => self.pdf,
            "audioInput" => self.audio_input,
            "videoInput" => self.video_input,
            "imageOutput" => self.image_output,
            "audioOutput" => self.audio_output,
            "search" => self.search,
            "tools" => self.tools,
            "reasoning" => self.reasoning,
            _ => false,
        }
    }

    pub fn to_v1_json(&self) -> Value {
        let range = self
            .thinking_range
            .map(|r| json!({ "min": r.min, "max": r.max }))
            .unwrap_or(Value::Null);
        let mut obj = json!({
            "vision": self.vision,
            "pdf": self.pdf,
            "audioInput": self.audio_input,
            "videoInput": self.video_input,
            "imageOutput": self.image_output,
            "audioOutput": self.audio_output,
            "search": self.search,
            "tools": self.tools,
            "reasoning": self.reasoning,
            "thinkingFormat": self.thinking_format,
            "thinkingCanDisable": self.thinking_can_disable,
            "thinkingRange": range,
            "thinkingEffortSupported": self.thinking_effort_supported,
            "contextWindow": self.context_window,
            "maxOutput": self.max_output,
        });
        if let Some(m) = obj.as_object_mut() {
            if let Some(off) = self.thinking_off_type {
                m.insert("thinkingOffType".into(), json!(off));
            }
            if let Some(forced) = self.forced_tool_choice {
                m.insert("forcedToolChoice".into(), json!(forced));
            }
            if let Some(levels) = &self.thinking_levels {
                m.insert("thinkingLevels".into(), json!(levels));
            }
            if self.long_decode {
                m.insert("longDecode".into(), Value::Bool(true));
            }
            if let Some(tokens) = self.non_streaming_hop_tokens {
                m.insert("nonStreamingHopTokens".into(), json!(tokens));
            }
        }
        obj
    }

    #[allow(dead_code)]
    pub fn to_dashboard_json(&self) -> Value {
        json!({
            "vision": self.vision,
            "search": self.search,
            "reasoning": self.reasoning,
            "contextWindow": self.context_window,
            "maxOutput": self.max_output,
        })
    }
}

#[allow(dead_code)]
pub fn capabilities_from_service_kind(kind: &str) -> Option<ModelCapabilities> {
    let mut c = ModelCapabilities::default();
    match kind {
        "imageToText" => c.vision = true,
        "image" => c.image_output = true,
        "stt" => c.audio_input = true,
        "tts" => c.audio_output = true,
        "embedding" => c.tools = false,
        _ => return None,
    }
    Some(c)
}

/// Name-based vision heuristic (last resort when catalog & tables lack the id).
pub fn looks_like_vision_model(model_id: &str) -> bool {
    if model_id.is_empty() {
        return false;
    }
    let id = model_id.to_ascii_lowercase();
    let is_sep = |b: u8| matches!(b, b'-' | b'_' | b'/' | b':' | b'.');
    let has_token = |tok: &str| {
        let bytes = id.as_bytes();
        let mut start = 0usize;
        while let Some(pos) = id[start..].find(tok) {
            let abs = start + pos;
            let left_ok = abs == 0 || is_sep(bytes[abs - 1]);
            let right = abs + tok.len();
            let right_ok = right == bytes.len() || is_sep(bytes[right]);
            if left_ok && right_ok {
                return true;
            }
            start = abs + 1;
        }
        false
    };
    let has_prefix_token = |tok: &str| {
        let bytes = id.as_bytes();
        let mut start = 0usize;
        while let Some(pos) = id[start..].find(tok) {
            let abs = start + pos;
            if abs == 0 || is_sep(bytes[abs - 1]) {
                return true;
            }
            start = abs + 1;
        }
        false
    };

    if has_token("image") || has_token("img") {
        return false;
    }
    for bad in [
        "stable-image",
        "nanobanana",
        "imagine",
        "t2v",
        "i2v",
        "flux",
        "dall",
        "sdxl",
        "diffusion",
        "embed",
        "rerank",
        "guard",
        "moderation",
        "tts",
        "stt",
        "whisper",
        "voice",
        "speech",
        "audio",
    ] {
        if id.contains(bad) {
            return false;
        }
    }
    // gen[0-9]_image
    for (idx, _) in id.match_indices("gen") {
        let rest = &id.as_bytes()[idx + 3..];
        if rest.len() >= 7 && rest[0].is_ascii_digit() && &rest[1..7] == b"_image" {
            return false;
        }
    }

    for word in ["vision", "vl", "vlm", "multimodal", "omni", "visual"] {
        if has_token(word) {
            return true;
        }
    }
    for prefix in [
        "llava", "pixtral", "internvl", "cogvlm", "minicpm-v", "moondream", "idefics", "fuyu",
    ] {
        if has_prefix_token(prefix) {
            return true;
        }
    }
    // [0-9]\.[0-9]+v(-|_|:|/|.|$)
    let bytes = id.as_bytes();
    for i in 0..bytes.len() {
        if bytes[i] == b'.' && i > 0 && bytes[i - 1].is_ascii_digit() {
            let mut j = i + 1;
            let mut digits = 0;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                digits += 1;
                j += 1;
            }
            if digits > 0
                && j < bytes.len()
                && bytes[j] == b'v'
                && (j + 1 == bytes.len() || is_sep(bytes[j + 1]))
            {
                return true;
            }
        }
    }
    // (^|sep)glm-[0-9]+v(sep|$)
    for (idx, _) in id.match_indices("glm-") {
        if idx > 0 && !is_sep(bytes[idx - 1]) {
            continue;
        }
        let mut j = idx + 4;
        let mut digits = 0;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            digits += 1;
            j += 1;
        }
        if digits > 0
            && j < bytes.len()
            && bytes[j] == b'v'
            && (j + 1 == bytes.len() || is_sep(bytes[j + 1]))
        {
            return true;
        }
    }
    false
}

/// Normalize hyphenated GLM ids like `"glm-5-4"` / `"glm-5-3-flash"` -> `"glm-5.4"` / `"glm-5.3-flash"`.
fn normalize_hyphen_glm(model: &str) -> String {
    let lower = model.to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("glm-") else {
        return model.to_string();
    };
    let bytes = rest.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == 0 || i >= bytes.len() || bytes[i] != b'-' {
        return model.to_string();
    }
    let mut j = i + 1;
    while j < bytes.len() && bytes[j].is_ascii_digit() {
        j += 1;
    }
    if j == i + 1 || (j < bytes.len() && bytes[j] != b'-') {
        return model.to_string();
    }
    format!("glm-{}.{}{}", &rest[..i], &rest[i + 1..j], &rest[j..])
}

fn is_commandcode_text_only(model: &str) -> bool {
    const DENYLIST: &[&str] = &[
        "deepseek/deepseek-v4-pro",
        "deepseek/deepseek-v4-flash",
        "deepseek/deepseek-v4-flash-fast",
        "zai-org/glm-5.3",
        "zai-org/glm-5.2",
        "zai-org/glm-5.2-fast",
        "zai-org/glm-5.1",
        "zai-org/glm-5",
        "minimaxai/minimax-m2.7",
        "minimax/minimax-m2.7-free",
        "minimaxai/minimax-m2.5",
        "xiaomi/mimo-v2.5-pro",
        "qwen/qwen3.6-max-preview",
        "qwen/qwen3.7-max",
        "meituan/longcat-2.0:free",
        "stepfun/step-3.5-flash",
        "tencent/hy4-preview",
        "tencent/hy3",
        "tencent/hy3-paid",
        "nvidia/nemotron-3-ultra-550b-a55b",
        "poolside/laguna-s-2.1-free",
        "inclusionai/ling-3.0-flash-free",
        "inclusionai/ling-3.0-flash-sante:free",
    ];
    let key = model.to_ascii_lowercase();
    DENYLIST.iter().any(|id| {
        let base = id.rsplit('/').next().unwrap_or(id);
        key == *id || key == base || key.ends_with(&format!("/{base}"))
    })
}

/// Capability tables generated from upstream `providers/capabilities.js`; regenerate, don't hand-edit.
#[derive(Deserialize)]
struct Tables {
    #[serde(borrow)]
    aliases: HashMap<&'static str, &'static str>,
    #[serde(borrow)]
    providers: HashMap<&'static str, HashMap<&'static str, ModelCapabilities>>,
    #[serde(borrow)]
    models: HashMap<&'static str, ModelCapabilities>,
    #[serde(borrow)]
    patterns: Vec<(&'static str, ModelCapabilities)>,
}

static TABLES: LazyLock<Tables> =
    LazyLock::new(|| serde_json::from_str(include_str!("capabilities.json")).expect("valid capability tables"));

fn canonical_provider(provider: &str) -> &str {
    match provider {
        "cbcn" => "codebuddy-cn",
        "cbai" => "codebuddy-intl",
        "gaip" => "google-ai-plan",
        other => TABLES.aliases.get(other).copied().unwrap_or(other),
    }
}

fn provider_exact(provider: &str, model: &str) -> Option<ModelCapabilities> {
    TABLES.providers.get(canonical_provider(provider))?.get(model).cloned()
}

fn model_exact(id: &str) -> Option<ModelCapabilities> {
    TABLES.models.get(id).cloned()
}

fn pattern_match(normalized_model: &str, model: &str) -> Option<ModelCapabilities> {
    // "Qwen 3.8 Max" and "qwen_3.8_max" are the same family as "qwen-3.8-max".
    let dashed = normalized_model.split(|c: char| c == '_' || c.is_whitespace()).filter(|s| !s.is_empty()).collect::<Vec<_>>().join("-");
    TABLES
        .patterns
        .iter()
        .find(|(pat, _)| [normalized_model, model, dashed.as_str()].iter().any(|m| match_pattern(pat, m)))
        .map(|(_, caps)| caps.clone())
}

fn refine(
    mut caps: ModelCapabilities,
    catalog_provider: Option<&str>,
    provider: Option<&str>,
    model: &str,
    use_catalog: bool,
) -> ModelCapabilities {
    if use_catalog && let Some(prov) = catalog_provider {
        if let Some(modalities) = get_catalog_modalities(prov, model) {
            if modalities["vision"] == true {
                caps.vision = true;
            }
            if modalities["pdf"] == true {
                caps.pdf = true;
            }
            if modalities["audioInput"] == true {
                caps.audio_input = true;
            }
            if modalities["videoInput"] == true {
                caps.video_input = true;
            }
        }
        if let Some(limits) = get_catalog_limits(prov, model) {
            if let Some(ctx) = limits["contextWindow"].as_u64().filter(|&n| n > 0) {
                caps.context_window = ctx;
            }
            if let Some(out) = limits["maxOutput"].as_u64().filter(|&n| n > 0) {
                caps.max_output = out;
            }
        }
    }
    if use_catalog && let Some(decl) = crate::services::custom_caps_override::get_declared_caps(provider, model) {
        caps.vision |= decl.vision;
        caps.pdf |= decl.pdf;
        caps.audio_input |= decl.audio_input;
        caps.video_input |= decl.video_input;
        caps.image_output |= decl.image_output;
        caps.audio_output |= decl.audio_output;
        caps.search |= decl.search;
        caps.tools |= decl.tools;
        caps.reasoning |= decl.reasoning;
    }
    if !caps.vision && looks_like_vision_model(model) {
        caps.vision = true;
    }
    caps
}

/// Static capability table lookup without catalog overlay (used by daily catalog diffing).
pub fn get_static_capabilities_for_model(provider: Option<&str>, model: &str) -> ModelCapabilities {
    get_capabilities_inner(provider, model, provider, false)
}

pub fn get_capabilities_for_model(
    provider: Option<&str>,
    model: &str,
    catalog_provider: Option<&str>,
) -> ModelCapabilities {
    get_capabilities_inner(provider, model, catalog_provider, true)
}

fn get_capabilities_inner(
    provider: Option<&str>,
    model: &str,
    catalog_provider: Option<&str>,
    use_catalog: bool,
) -> ModelCapabilities {
    if model.is_empty() {
        return ModelCapabilities::default();
    }
    let base_model = model.rsplit('/').next().unwrap_or(model);
    let prov = provider.unwrap_or("");

    if prov == "commandcode" || prov == "cmc" {
        if let Some(c) = provider_exact("commandcode", model).or_else(|| provider_exact("commandcode", base_model)) {
            return c;
        }
        return ModelCapabilities {
            reasoning: true,
            thinking_format: Some("commandcode"),
            thinking_effort_supported: true,
            vision: !is_commandcode_text_only(model),
            context_window: 1_000_000,
            max_output: 200_000,
            ..Default::default()
        };
    }

    if use_catalog && let Some((c, _)) = crate::services::codebuddy_models::live(prov, model) {
        return c;
    }

    if !prov.is_empty()
        && let Some(c) = provider_exact(prov, model).or_else(|| provider_exact(prov, base_model))
    {
        return c;
    }

    let normalized = normalize_hyphen_glm(base_model);
    if let Some(c) = model_exact(base_model)
        .or_else(|| model_exact(model))
        .or_else(|| model_exact(&normalized))
    {
        return refine(c, catalog_provider.or(provider), provider, model, use_catalog);
    }

    if let Some(c) = pattern_match(&normalized, model) {
        return refine(c, catalog_provider.or(provider), provider, model, use_catalog);
    }

    refine(ModelCapabilities::default(), catalog_provider.or(provider), provider, model, use_catalog)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Dumps resolved capabilities for `provider|model` keys: CAPS_KEYS=in.json CAPS_OUT=out.json.
    #[test]
    #[ignore = "parity tool, needs an upstream dump"]
    fn dump_static_capabilities() {
        let keys: Vec<String> = serde_json::from_str(&std::fs::read_to_string(std::env::var("CAPS_KEYS").unwrap()).unwrap()).unwrap();
        let out: serde_json::Map<String, Value> = keys
            .into_iter()
            .map(|k| {
                let (p, m) = k.split_once('|').unwrap();
                let v = get_static_capabilities_for_model(Some(p), m).to_v1_json();
                (k.clone(), v)
            })
            .collect();
        std::fs::write(std::env::var("CAPS_OUT").unwrap(), Value::Object(out).to_string()).unwrap();
    }

    #[test]
    fn glm_5_4_and_hyphenated_variants_resolve_1m_locked_zai() {
        for id in ["glm-5.4", "glm-5-4", "zai-org/GLM-5.4"] {
            let c = get_capabilities_for_model(Some("glm"), id, Some("glm"));
            assert_eq!(c.context_window, 1_000_000, "{id}");
            assert_eq!(c.max_output, 128_000, "{id}");
            assert_eq!(c.thinking_format, Some("zai"), "{id}");
            assert!(!c.thinking_can_disable, "{id}");
        }
    }

    #[test]
    fn commandcode_generic_caps_at_200k_and_haiku_5_5_at_128k() {
        let generic = get_capabilities_for_model(Some("cmc"), "zai-org/GLM-5.4", Some("cmc"));
        assert_eq!(generic.max_output, 200_000);
        assert_eq!(generic.context_window, 1_000_000);
        assert_eq!(generic.thinking_format, Some("commandcode"));

        let haiku = get_capabilities_for_model(Some("commandcode"), "claude-haiku-5-5", Some("commandcode"));
        assert_eq!(haiku.max_output, 128_000);
    }

    #[test]
    fn kiro_auto_is_vision_and_nvidia_minimax_m3_1_flash_uses_openai() {
        let kiro = get_capabilities_for_model(Some("kiro"), "auto", Some("kiro"));
        assert!(kiro.vision);

        let nim = get_capabilities_for_model(Some("nvidia"), "minimaxai/minimax-m3.1-flash", Some("nvidia"));
        assert!(nim.tools && nim.vision && nim.reasoning);
        assert_eq!(nim.thinking_format, Some("openai"));
        assert!(!nim.thinking_can_disable);
        assert_eq!(nim.context_window, 262_144);
        assert_eq!(nim.max_output, 131_072);
    }

    #[test]
    fn glm_5_4_and_minimax_m4_and_google_ai_plan_caps() {
        let glm = get_capabilities_for_model(Some("zai"), "glm-5.4", Some("zai"));
        assert_eq!(glm.thinking_format, Some("zai"));
        assert!(!glm.thinking_can_disable);

        let mm4 = get_capabilities_for_model(Some("minimax"), "MiniMax-M4", Some("minimax"));
        assert_eq!(mm4.thinking_format, Some("claude-adaptive"));
        assert_eq!(mm4.context_window, 1_000_000);
        assert_eq!(mm4.max_output, 262_144);

        let gaip = get_capabilities_for_model(Some("google-ai-plan"), "gemini-4-hydrogen", Some("google-ai-plan"));
        assert_eq!(gaip.thinking_format, Some("gemini-level"));
        assert!(!gaip.thinking_can_disable);
    }
}
