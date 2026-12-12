//! Model capabilities & modality/limit resolver (port of `providers/capabilities.js` + `visionPatterns.js`).
//! Fallback order:
//!   1. `provider_capabilities(provider, model)` (short-circuits, skips catalog)
//!   2. `model_capabilities(model)` -> `refine` (catalog overlay + vision name heuristic)
//!   3. `pattern_capabilities(model)` -> `refine`
//!   4. `ModelCapabilities::default()` -> `refine`

use serde_json::{Value, json};

use crate::services::catalog_override::{get_catalog_limits, get_catalog_modalities};
use crate::services::pricing::match_pattern;

#[derive(Debug, Clone, PartialEq, Eq)]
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
    pub thinking_range: Option<(u64, u64)>,
    pub thinking_effort_supported: bool,
    pub long_decode: bool,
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
            thinking_effort_supported: false,
            long_decode: false,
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
            .map(|(min, max)| json!({ "min": min, "max": max }))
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
            if self.long_decode {
                m.insert("longDecode".into(), Value::Bool(true));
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

fn claude_1m_adaptive() -> ModelCapabilities {
    ModelCapabilities {
        vision: true,
        pdf: true,
        reasoning: true,
        search: true,
        thinking_format: Some("claude-adaptive"),
        context_window: 1_000_000,
        max_output: 128_000,
        ..Default::default()
    }
}

fn claude_budget_caps() -> ModelCapabilities {
    ModelCapabilities {
        vision: true,
        reasoning: true,
        search: true,
        thinking_format: Some("claude-budget"),
        ..Default::default()
    }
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

fn canonical_provider(provider: &str) -> &str {
    match provider {
        "qoder-cn" => "qoder",
        "cx" => "codex",
        "dv" | "devin" => "devin-cli",
        "minimax-code-global" => "minimax-code",
        "minimax-cn" => "minimax",
        "gaip" => "google-ai-plan",
        other => other,
    }
}

fn provider_exact(provider: &str, model: &str) -> Option<ModelCapabilities> {
    let p = canonical_provider(provider);
    let gpt56_default = || ModelCapabilities {
        vision: true,
        reasoning: true,
        search: true,
        thinking_format: Some("openai"),
        context_window: 272_000,
        max_output: 128_000,
        ..Default::default()
    };
    let gpt56_sol = || ModelCapabilities {
        context_window: 372_000,
        ..gpt56_default()
    };
    let codex_1m = || ModelCapabilities {
        context_window: 872_000,
        ..gpt56_default()
    };
    let devin_gpt = || ModelCapabilities {
        context_window: 200_000,
        ..gpt56_default()
    };
    let sensenova_intl = || ModelCapabilities {
        vision: true,
        reasoning: true,
        thinking_format: Some("openai"),
        context_window: 262_144,
        max_output: 65_536,
        ..Default::default()
    };

    match p {
        "google-ai-plan" => match model {
            "gemini-flash-lite-latest" => Some(ModelCapabilities {
                vision: true,
                audio_input: true,
                video_input: true,
                reasoning: true,
                search: true,
                thinking_format: Some("gemini-level"),
                thinking_can_disable: false,
                context_window: 1_048_576,
                max_output: 65_536,
                ..Default::default()
            }),
            _ => None,
        },
        "minimax" => match model {
            "MiniMax-M4" => Some(ModelCapabilities {
                tools: true,
                vision: true,
                reasoning: true,
                thinking_format: Some("claude-adaptive"),
                thinking_can_disable: false,
                context_window: 1_000_000,
                max_output: 262_144,
                ..Default::default()
            }),
            _ => None,
        },
        "mistral" => match model {
            "mistral-large-latest" | "mistral-large-4" | "mistral-large-4-0" => {
                Some(ModelCapabilities {
                    vision: true,
                    context_window: 1_048_576,
                    ..Default::default()
                })
            }
            _ => None,
        },
        "nvidia" => match model {
            "nvidia/nemotron-3.5-bolt-e4b" => Some(ModelCapabilities {
                tools: true,
                context_window: 128_000,
                max_output: 8_192,
                ..Default::default()
            }),
            "nvidia/nemotron-3.5-lightning-30b-a3b"
            | "nvidia/nemotron-3-nano-omni-30b-a3b-reasoning" => Some(ModelCapabilities {
                tools: false,
                reasoning: true,
                thinking_format: Some("openai"),
                context_window: 128_000,
                max_output: 8_192,
                ..Default::default()
            }),
            "nvidia/nemotron-3-ultra-550b-a55b" => Some(ModelCapabilities {
                tools: true,
                reasoning: true,
                thinking_format: Some("openai"),
                context_window: 1_000_000,
                max_output: 8_192,
                ..Default::default()
            }),
            "poolside/laguna-xs-2.1" => Some(ModelCapabilities {
                tools: true,
                context_window: 200_000,
                max_output: 32_000,
                ..Default::default()
            }),
            "meta/llama-guard-4-12b" | "nvidia/riva-translate-4b-instruct-v2" => {
                Some(ModelCapabilities {
                    tools: false,
                    context_window: 128_000,
                    max_output: 4_096,
                    ..Default::default()
                })
            }
            "meta/llama-3.3-70b-instruct" => Some(ModelCapabilities {
                tools: true,
                context_window: 128_000,
                max_output: 4_096,
                ..Default::default()
            }),
            "minimaxai/minimax-m2.7" => Some(ModelCapabilities {
                tools: false,
                reasoning: true,
                thinking_format: Some("openai"),
                thinking_can_disable: false,
                context_window: 200_000,
                max_output: 131_072,
                ..Default::default()
            }),
            "minimaxai/minimax-m3.1-flash" => Some(ModelCapabilities {
                tools: true,
                vision: true,
                reasoning: true,
                thinking_format: Some("openai"),
                thinking_can_disable: false,
                context_window: 262_144,
                max_output: 131_072,
                ..Default::default()
            }),
            "minimaxai/minimax-m3" => Some(ModelCapabilities {
                tools: false,
                vision: true,
                reasoning: true,
                thinking_format: Some("openai"),
                thinking_can_disable: false,
                context_window: 512_000,
                max_output: 131_072,
                ..Default::default()
            }),
            "z-ai/glm-5.2" => Some(ModelCapabilities {
                tools: false,
                reasoning: true,
                thinking_format: Some("openai"),
                context_window: 200_000,
                max_output: 128_000,
                ..Default::default()
            }),
            "deepseek-ai/deepseek-v4-pro" | "deepseek-ai/deepseek-v4-flash" => {
                Some(ModelCapabilities {
                    tools: true,
                    reasoning: true,
                    thinking_format: Some("openai"),
                    context_window: 1_000_000,
                    max_output: 65_536,
                    ..Default::default()
                })
            }
            _ => None,
        },
        "opencode-go" => match model {
            "glm-5.3-flash" => Some(ModelCapabilities {
                vision: true,
                video_input: true,
                pdf: true,
                reasoning: true,
                thinking_format: Some("openai"),
                thinking_can_disable: false,
                context_window: 1_000_000,
                max_output: 131_072,
                ..Default::default()
            }),
            "claude-haiku-5-5" => Some(ModelCapabilities {
                vision: true,
                reasoning: true,
                search: true,
                thinking_format: Some("claude-adaptive"),
                context_window: 1_000_000,
                max_output: 128_000,
                ..Default::default()
            }),
            _ => None,
        },
        "github" => match model {
            "claude-haiku-5.5" => Some(claude_1m_adaptive()),
            _ => None,
        },
        "opencode" => match model {
            "mimo-v2.6-flash-free" => Some(ModelCapabilities {
                vision: true,
                audio_input: true,
                video_input: true,
                reasoning: true,
                thinking_format: Some("openai"),
                thinking_can_disable: true,
                context_window: 1_048_576,
                max_output: 131_072,
                ..Default::default()
            }),
            "deepseek-v4.1-flash-free" => Some(ModelCapabilities {
                vision: true,
                reasoning: true,
                thinking_format: Some("deepseek"),
                context_window: 330_000,
                max_output: 128_000,
                ..Default::default()
            }),
            _ => None,
        },
        "commandcode" => match model {
            "claude-haiku-5-5" => Some(ModelCapabilities {
                vision: true,
                reasoning: true,
                search: true,
                thinking_format: Some("commandcode"),
                thinking_effort_supported: true,
                context_window: 1_000_000,
                max_output: 128_000,
                ..Default::default()
            }),
            _ => None,
        },
        "codex" => match model {
            "gpt-6-astra" | "gpt-6-sol" | "gpt-6.1-sol" | "gpt-6-luna" => Some(gpt56_default()),
            "gpt-6.1-terra" => Some(ModelCapabilities {
                context_window: 500_000,
                ..gpt56_default()
            }),
            "gpt-6-astra[1m]" | "gpt-6-sol[1m]" | "gpt-6-luna[1m]" | "gpt-5.6-sol[1m]"
            | "gpt-5.6-terra[1m]" | "gpt-5.6-luna[1m]" => Some(codex_1m()),
            "gpt-5.6-sol" | "gpt-5.6-sol-review" => Some(gpt56_sol()),
            "gpt-5.6-terra" | "gpt-5.6-terra-review" | "gpt-5.6-luna"
            | "gpt-5.6-luna-review" => Some(gpt56_default()),
            _ => None,
        },
        "kiro" => match model {
            "auto" => Some(ModelCapabilities {
                vision: true,
                ..Default::default()
            }),
            m if m.starts_with("gpt-5.6-") => Some(gpt56_default()),
            _ => None,
        },
        "devin-cli" => match model {
            "gpt-5.4-high" | "gpt-5.4-medium" | "gpt-5.4-low" | "gpt-5.5-xhigh"
            | "gpt-5.5-high" | "gpt-5.5-medium" | "gpt-5.5-low" => Some(devin_gpt()),
            _ => None,
        },
        "codebuddy-cn" => match model {
            "glm-5.2" | "glm-5.3" | "glm-5.3-flash" => Some(ModelCapabilities {
                vision: true,
                reasoning: true,
                thinking_format: Some("openai"),
                thinking_can_disable: true,
                context_window: 1_000_000,
                max_output: 131_072,
                ..Default::default()
            }),
            "glm-5.1" => Some(ModelCapabilities {
                vision: true,
                reasoning: true,
                thinking_format: Some("openai"),
                thinking_can_disable: false,
                context_window: 200_000,
                max_output: 48_000,
                ..Default::default()
            }),
            "glm-5.0" | "glm-4.7" => Some(ModelCapabilities {
                reasoning: true,
                thinking_format: Some("openai"),
                context_window: 200_000,
                max_output: 48_000,
                ..Default::default()
            }),
            "minimax-m3" => Some(ModelCapabilities {
                vision: true,
                reasoning: true,
                thinking_format: Some("openai"),
                thinking_can_disable: false,
                context_window: 512_000,
                max_output: 524_288,
                ..Default::default()
            }),
            "kimi-k2.5" => Some(ModelCapabilities {
                vision: true,
                reasoning: true,
                thinking_format: Some("openai"),
                thinking_can_disable: false,
                context_window: 164_000,
                max_output: 32_000,
                ..Default::default()
            }),
            "hy3-preview" | "hy3" => Some(ModelCapabilities {
                vision: true,
                reasoning: true,
                thinking_format: Some("openai"),
                thinking_can_disable: false,
                context_window: 192_000,
                max_output: 64_000,
                ..Default::default()
            }),
            "hy4-preview" => Some(ModelCapabilities {
                vision: true,
                reasoning: true,
                thinking_format: Some("openai"),
                thinking_can_disable: false,
                context_window: 1_000_000,
                max_output: 64_000,
                ..Default::default()
            }),
            "deepseek-v4-flash" => Some(ModelCapabilities {
                reasoning: true,
                thinking_format: Some("openai"),
                thinking_can_disable: false,
                context_window: 1_000_000,
                max_output: 50_000,
                ..Default::default()
            }),
            "deepseek-v3-2-volc" => Some(ModelCapabilities {
                reasoning: true,
                thinking_format: Some("openai"),
                thinking_can_disable: false,
                context_window: 96_000,
                max_output: 32_000,
                ..Default::default()
            }),
            "kimi-k3-1" => Some(ModelCapabilities {
                vision: true,
                reasoning: true,
                thinking_format: Some("openai"),
                thinking_can_disable: false,
                context_window: 1_000_000,
                max_output: 1_048_576,
                ..Default::default()
            }),
            "kimi-k2.8-preview" => Some(ModelCapabilities {
                vision: true,
                reasoning: true,
                thinking_format: Some("openai"),
                thinking_can_disable: true,
                context_window: 300_000,
                max_output: 131_072,
                ..Default::default()
            }),
            "deepseek-v4-pro" | "deepseek-v4.1-flash" => Some(ModelCapabilities {
                vision: true,
                reasoning: true,
                thinking_format: Some("openai"),
                thinking_can_disable: true,
                context_window: 1_000_000,
                max_output: 393_216,
                ..Default::default()
            }),
            _ => None,
        },
        "poolside" => match model {
            "laguna-s-2.1" => Some(ModelCapabilities {
                reasoning: true,
                thinking_format: Some("openai"),
                context_window: 1_000_000,
                max_output: 32_000,
                ..Default::default()
            }),
            "laguna-xs-2.1" => Some(ModelCapabilities {
                reasoning: true,
                thinking_format: Some("openai"),
                context_window: 200_000,
                max_output: 32_000,
                ..Default::default()
            }),
            _ => None,
        },
        "ollama" => match model {
            "deepseek-v4.1-flash:cloud" => Some(ModelCapabilities {
                vision: true,
                reasoning: true,
                thinking_format: Some("deepseek"),
                context_window: 1_000_000,
                max_output: 384_000,
                ..Default::default()
            }),
            _ => None,
        },
        "alitp-intl" | "qwencloud" => match model {
            "qwen4-max" | "qwen4-max-preview" => Some(ModelCapabilities {
                vision: true,
                video_input: true,
                reasoning: true,
                thinking_format: Some("qwen"),
                context_window: 1_000_000,
                max_output: 393_216,
                ..Default::default()
            }),
            "qwen3.8-max" => Some(ModelCapabilities {
                vision: true,
                video_input: true,
                reasoning: true,
                thinking_format: Some("qwen"),
                context_window: 1_000_000,
                max_output: 131_072,
                ..Default::default()
            }),
            "qwen3.8-flash" | "qwen3.7-plus" => Some(ModelCapabilities {
                vision: true,
                reasoning: true,
                thinking_format: Some("qwen"),
                context_window: 1_000_000,
                max_output: 131_072,
                ..Default::default()
            }),
            "qwen3.7-max" => Some(ModelCapabilities {
                reasoning: true,
                thinking_format: Some("qwen"),
                context_window: 1_000_000,
                max_output: 131_072,
                ..Default::default()
            }),
            "deepseek-v4-pro-0813" => Some(ModelCapabilities {
                reasoning: true,
                thinking_format: Some("deepseek"),
                thinking_effort_supported: true,
                context_window: 1_000_000,
                max_output: 393_216,
                ..Default::default()
            }),
            _ => None,
        },
        "minimax-code" => match model {
            "MiniMax-M3.1-Flash-Preview" => Some(ModelCapabilities {
                vision: true,
                reasoning: true,
                thinking_format: Some("claude-adaptive"),
                thinking_can_disable: false,
                context_window: 512_000,
                max_output: 128_000,
                ..Default::default()
            }),
            "MiniMax-M3" => Some(ModelCapabilities {
                vision: true,
                reasoning: true,
                thinking_format: Some("claude-adaptive"),
                context_window: 512_000,
                max_output: 128_000,
                ..Default::default()
            }),
            "MiniMax-M2.7" | "MiniMax-M2.7-highspeed" => Some(ModelCapabilities {
                reasoning: true,
                thinking_format: Some("claude-adaptive"),
                thinking_can_disable: false,
                context_window: 200_000,
                max_output: 128_000,
                ..Default::default()
            }),
            _ => None,
        },
        "nous" => match model {
            "meituan/longcat-2.0:free" => Some(ModelCapabilities {
                tools: true,
                reasoning: true,
                thinking_format: Some("nous"),
                context_window: 1_048_756,
                max_output: 262_144,
                ..Default::default()
            }),
            "meituan/longcat-2.5-preview:free" => Some(ModelCapabilities {
                tools: true,
                vision: true,
                reasoning: true,
                thinking_format: Some("nous"),
                context_window: 1_048_576,
                max_output: 131_072,
                ..Default::default()
            }),
            "stepfun/step-5-preview:free" => Some(ModelCapabilities {
                tools: true,
                vision: true,
                video_input: true,
                reasoning: true,
                thinking_format: Some("nous"),
                context_window: 1_000_000,
                max_output: 64_000,
                ..Default::default()
            }),
            "upstage/solar-mini4:free" => Some(ModelCapabilities {
                tools: true,
                reasoning: true,
                thinking_format: Some("nous"),
                context_window: 524_288,
                max_output: 131_072,
                ..Default::default()
            }),
            "stepfun/step-3.7-flash:free" => Some(ModelCapabilities {
                tools: true,
                vision: true,
                video_input: true,
                reasoning: true,
                thinking_format: Some("nous"),
                context_window: 262_144,
                max_output: 256_000,
                ..Default::default()
            }),
            "poolside/laguna-s-2.1:free" | "stealth/missingno" => Some(ModelCapabilities {
                tools: true,
                reasoning: true,
                thinking_format: Some("nous"),
                context_window: 262_144,
                max_output: 131_072,
                ..Default::default()
            }),
            "poolside/laguna-xs-2.1:free" => Some(ModelCapabilities {
                tools: true,
                reasoning: true,
                thinking_format: Some("nous"),
                context_window: 262_144,
                max_output: 32_768,
                ..Default::default()
            }),
            _ => None,
        },
        "qoder" => match model {
            "auto" | "efficient" | "lite" => Some(ModelCapabilities {
                context_window: 200_000,
                max_output: 32_768,
                ..Default::default()
            }),
            "ultimate" | "qmodel_38max" | "qfmodel" | "gmodel" | "gfmodel" | "dmodel"
            | "dfmodel" => Some(ModelCapabilities {
                vision: true,
                reasoning: true,
                context_window: 200_000,
                max_output: 65_536,
                ..Default::default()
            }),
            "performance" | "qmodel_latest" | "qmodel" | "kmodel_latest" | "kmodel" | "mmodel" => {
                Some(ModelCapabilities {
                    vision: true,
                    context_window: 200_000,
                    max_output: 65_536,
                    ..Default::default()
                })
            }
            "smodel" | "cmodel" => Some(ModelCapabilities {
                vision: true,
                reasoning: true,
                context_window: 180_000,
                max_output: 65_536,
                ..Default::default()
            }),
            _ => None,
        },
        "sensenova-intl" => match model {
            "sensenova-6.8-flash" | "sensenova-6.8-flash-lite" | "sensenova-6.7-flash-lite" => {
                Some(sensenova_intl())
            }
            _ => None,
        },
        _ => None,
    }
}

fn model_exact(id: &str) -> Option<ModelCapabilities> {
    let claude_opus55 = || ModelCapabilities {
        thinking_can_disable: false,
        forced_tool_choice: Some(false),
        ..claude_1m_adaptive()
    };
    let claude_sonnet55 = || ModelCapabilities {
        thinking_off_type: Some("between_tools"),
        forced_tool_choice: Some(false),
        ..claude_1m_adaptive()
    };
    let kimi_flagship = || ModelCapabilities {
        vision: true,
        video_input: true,
        reasoning: true,
        thinking_format: Some("kimi"),
        thinking_can_disable: false,
        context_window: 1_048_576,
        max_output: 131_072,
        ..Default::default()
    };
    let kimi_code = || ModelCapabilities {
        vision: true,
        video_input: true,
        reasoning: true,
        thinking_format: Some("kimi"),
        thinking_can_disable: false,
        context_window: 262_144,
        max_output: 65_536,
        ..Default::default()
    };

    match id {
        "sensenova-6.8-flash-lite" => Some(ModelCapabilities {
            vision: true,
            reasoning: true,
            thinking_format: Some("openai"),
            context_window: 1_000_000,
            max_output: 131_072,
            ..Default::default()
        }),
        "claude-fable-5-2" | "claude-fable-5-1" => Some(ModelCapabilities {
            thinking_can_disable: false,
            ..claude_1m_adaptive()
        }),
        "claude-haiku-5-5"
        | "claude-opus-5"
        | "claude-opus-5-thinking"
        | "claude-opus-5-agentic"
        | "claude-opus-5-thinking-agentic"
        | "claude-opus-4.6"
        | "claude-opus-4.7"
        | "claude-opus-4-7"
        | "claude-opus-4.8"
        | "claude-opus-4-6"
        | "claude-opus-4-8"
        | "claude-opus-4.8-thinking"
        | "claude-opus-4-8-thinking"
        | "claude-sonnet-4.6"
        | "claude-sonnet-4-6"
        | "claude-sonnet-5"
        | "claude-sonnet-5-thinking"
        | "claude-sonnet-5-agentic"
        | "claude-sonnet-5-thinking-agentic" => Some(claude_1m_adaptive()),
        "claude-opus-5.5"
        | "claude-opus-5.5-thinking"
        | "claude-opus-5.5-agentic"
        | "claude-opus-5.5-thinking-agentic"
        | "claude-opus-5-5"
        | "claude-opus-5-5-thinking"
        | "claude-opus-5-5-max"
        | "claude-opus-5-5-high"
        | "claude-opus-5-5-medium"
        | "claude-opus-5-5-low" => Some(claude_opus55()),
        "claude-sonnet-5.5"
        | "claude-sonnet-5-5"
        | "claude-sonnet-5-5-thinking"
        | "claude-sonnet-5-5-max"
        | "claude-sonnet-5-5-high"
        | "claude-sonnet-5-5-medium"
        | "claude-sonnet-5-5-low" => Some(claude_sonnet55()),
        "gpt-image-1" => Some(ModelCapabilities {
            image_output: true,
            tools: false,
            ..Default::default()
        }),
        "glm-5.3-flash" => Some(ModelCapabilities {
            vision: true,
            video_input: true,
            pdf: true,
            reasoning: true,
            thinking_format: Some("zai"),
            thinking_can_disable: false,
            context_window: 1_000_000,
            max_output: 131_072,
            ..Default::default()
        }),
        "glm-4.6v" => Some(ModelCapabilities {
            vision: true,
            video_input: true,
            reasoning: true,
            thinking_format: Some("zai"),
            context_window: 128_000,
            max_output: 32_768,
            ..Default::default()
        }),
        "glm-4.5v" => Some(ModelCapabilities {
            vision: true,
            video_input: true,
            reasoning: true,
            thinking_format: Some("zai"),
            context_window: 64_000,
            max_output: 16_384,
            ..Default::default()
        }),
        "glm-5.2" => Some(ModelCapabilities {
            reasoning: true,
            thinking_format: Some("zai"),
            thinking_effort_supported: true,
            thinking_can_disable: false,
            context_window: 1_000_000,
            max_output: 131_072,
            ..Default::default()
        }),
        "glm-5.3-flash-free" => Some(ModelCapabilities {
            vision: true,
            video_input: true,
            pdf: true,
            reasoning: true,
            thinking_format: Some("openai"),
            thinking_can_disable: false,
            context_window: 1_000_000,
            max_output: 128_000,
            ..Default::default()
        }),
        "deepseek-v4-flash-vision-exp" | "deepseek-v4.1-flash" | "deepseek-v4-1-flash" => {
            Some(ModelCapabilities {
                vision: true,
                reasoning: true,
                thinking_format: Some("deepseek"),
                context_window: 1_000_000,
                max_output: 384_000,
                ..Default::default()
            })
        }
        "deepseek-flash" => Some(ModelCapabilities {
            vision: true,
            reasoning: true,
            thinking_format: Some("deepseek"),
            context_window: 128_000,
            max_output: 64_000,
            ..Default::default()
        }),
        "vision-model" => Some(ModelCapabilities {
            vision: true,
            reasoning: true,
            thinking_format: Some("qwen"),
            context_window: 1_000_000,
            ..Default::default()
        }),
        "coder-model" => Some(ModelCapabilities {
            reasoning: true,
            thinking_format: Some("qwen"),
            context_window: 1_000_000,
            ..Default::default()
        }),
        "kimi-k3" | "k3" | "kimi-k3.1-pro" | "k3.1-pro" | "k3.1-pro-highspeed" => {
            Some(kimi_flagship())
        }
        "kimi-for-coding" | "kimi-for-coding-highspeed" | "kimi-k2.7-code"
        | "kimi-k2.7-code-highspeed" => Some(kimi_code()),
        "muse-spark-1.2-contributor-free" | "muse-spark-1.3-contributor-free" => {
            Some(ModelCapabilities {
                vision: true,
                reasoning: true,
                thinking_format: Some("openai"),
                context_window: 1_048_576,
                max_output: 131_072,
                ..Default::default()
            })
        }
        "union-alpha" => Some(ModelCapabilities {
            vision: true,
            context_window: 262_144,
            max_output: 131_072,
            ..Default::default()
        }),
        "space-bunny-free" | "space-bunny" => Some(ModelCapabilities {
            vision: true,
            video_input: true,
            reasoning: true,
            thinking_format: Some("openai"),
            context_window: 1_048_576,
            max_output: 524_288,
            ..Default::default()
        }),
        "big-pickle" => Some(ModelCapabilities {
            reasoning: true,
            thinking_format: Some("openai"),
            context_window: 200_000,
            max_output: 32_000,
            ..Default::default()
        }),
        "exo-free" | "fledge-alpha-free" | "inkling-2-small-free" | "beam-free"
        | "tidepool-alpha-free" => Some(ModelCapabilities {
            vision: !matches!(id, "inkling-2-small-free" | "beam-free" | "tidepool-alpha-free"),
            reasoning: true,
            thinking_format: Some("openai"),
            context_window: 1_048_576,
            max_output: 131_072,
            ..Default::default()
        }),
        "longcat-2.0" | "longcat-2.0-free" => Some(ModelCapabilities {
            reasoning: true,
            thinking_format: Some("openai"),
            context_window: 1_000_000,
            max_output: 131_072,
            ..Default::default()
        }),
        "longcat-2.5-preview-free" => Some(ModelCapabilities {
            vision: true,
            reasoning: true,
            thinking_format: Some("openai"),
            context_window: 1_000_000,
            max_output: 131_072,
            ..Default::default()
        }),
        "north-mini-code-free" => Some(ModelCapabilities {
            reasoning: true,
            thinking_format: Some("openai"),
            context_window: 256_000,
            max_output: 64_000,
            ..Default::default()
        }),
        "ring-2.6-1t-free" => Some(ModelCapabilities {
            reasoning: true,
            thinking_format: Some("openai"),
            context_window: 262_000,
            max_output: 66_000,
            ..Default::default()
        }),
        "x-preview-f-free" => Some(ModelCapabilities {
            vision: true,
            video_input: true,
            reasoning: true,
            thinking_format: Some("openai"),
            context_window: 1_000_000,
            max_output: 131_072,
            ..Default::default()
        }),
        "longcat-2.5-free" => Some(ModelCapabilities {
            reasoning: true,
            thinking_format: Some("openai"),
            context_window: 1_000_000,
            max_output: 262_144,
            ..Default::default()
        }),
        "iceman-free" => Some(ModelCapabilities {
            reasoning: true,
            thinking_format: Some("openai"),
            context_window: 262_144,
            max_output: 131_072,
            ..Default::default()
        }),
        "flint-40b-free" => Some(ModelCapabilities {
            reasoning: true,
            thinking_format: Some("openai"),
            context_window: 262_144,
            max_output: 65_536,
            ..Default::default()
        }),
        "nemotron-3.5-super-vl-free" => Some(ModelCapabilities {
            reasoning: true,
            thinking_format: Some("openai"),
            context_window: 1_048_576,
            max_output: 131_072,
            ..Default::default()
        }),
        "jev-1.13-free" => Some(ModelCapabilities {
            reasoning: false,
            thinking_format: Some("openai"),
            context_window: 64_000,
            max_output: 32_000,
            ..Default::default()
        }),
        "nemotron-3.5-lightning-free" => Some(ModelCapabilities {
            reasoning: true,
            thinking_format: Some("openai"),
            context_window: 262_144,
            max_output: 262_144,
            ..Default::default()
        }),
        "hy4-flash-free" => Some(ModelCapabilities {
            reasoning: true,
            thinking_format: Some("openai"),
            context_window: 1_048_576,
            max_output: 65_536,
            ..Default::default()
        }),
        _ => None,
    }
}

fn pattern_match(normalized_model: &str, model: &str) -> Option<ModelCapabilities> {
    let matches_any = |pat: &str| match_pattern(pat, normalized_model) || match_pattern(pat, model);

    // Claude
    for pat in ["*claude*opus-5*", "*claude*sonnet-5*"] {
        if matches_any(pat) {
            return Some(claude_1m_adaptive());
        }
    }
    for pat in [
        "*claude*opus-4.6*",
        "*claude*opus-4.7*",
        "*claude*opus-4.8*",
        "*claude*sonnet-4.6*",
        "*claude*sonnet-4.7*",
    ] {
        if matches_any(pat) {
            return Some(ModelCapabilities {
                vision: true,
                pdf: true,
                reasoning: true,
                search: true,
                thinking_format: Some("claude-adaptive"),
                ..Default::default()
            });
        }
    }
    for pat in [
        "*claude*haiku-5*",
        "*claude*haiku-4*",
        "*claude*opus-4*",
        "*claude*sonnet-4*",
    ] {
        if matches_any(pat) {
            return Some(ModelCapabilities {
                pdf: true,
                ..claude_budget_caps()
            });
        }
    }
    for pat in ["*claude*haiku*", "*claude*opus*", "*claude*sonnet*"] {
        if matches_any(pat) {
            return Some(claude_budget_caps());
        }
    }
    for pat in ["*claude*fable*", "*claude*mythos*"] {
        if matches_any(pat) {
            return Some(ModelCapabilities {
                pdf: true,
                context_window: 1_000_000,
                max_output: 128_000,
                ..claude_budget_caps()
            });
        }
    }
    if matches_any("*claude-3*") {
        return Some(ModelCapabilities {
            vision: true,
            ..Default::default()
        });
    }
    if matches_any("*claude*") {
        return Some(claude_budget_caps());
    }

    // Gemini
    if matches_any("*gemini*image*") {
        return Some(ModelCapabilities {
            vision: true,
            image_output: true,
            context_window: 1_048_576,
            ..Default::default()
        });
    }
    if matches_any("*gemini-4-hydrogen*") {
        return Some(ModelCapabilities {
            vision: true,
            pdf: true,
            audio_input: true,
            video_input: true,
            reasoning: true,
            search: true,
            thinking_format: Some("gemini-level"),
            thinking_can_disable: false,
            context_window: 1_048_576,
            max_output: 65_536,
            long_decode: true,
            ..Default::default()
        });
    }
    for pat in ["*gemini-4*", "*gemini-3.8*", "*gemini-3.7*"] {
        if matches_any(pat) {
            return Some(ModelCapabilities {
                vision: true,
                audio_input: true,
                video_input: true,
                reasoning: true,
                search: true,
                thinking_format: Some("gemini-level"),
                thinking_can_disable: false,
                context_window: 1_048_576,
                max_output: 65_536,
                ..Default::default()
            });
        }
    }
    if matches_any("*gemini-3*pro*") {
        return Some(ModelCapabilities {
            vision: true,
            audio_input: true,
            video_input: true,
            reasoning: true,
            search: true,
            thinking_format: Some("gemini-level"),
            thinking_can_disable: false,
            context_window: 1_048_576,
            max_output: 65_535,
            ..Default::default()
        });
    }
    if matches_any("*gemini-3*") {
        return Some(ModelCapabilities {
            vision: true,
            audio_input: true,
            video_input: true,
            reasoning: true,
            search: true,
            thinking_format: Some("gemini-level"),
            thinking_can_disable: false,
            context_window: 1_048_576,
            max_output: 65_536,
            ..Default::default()
        });
    }
    if matches_any("*gemini-2.5*") {
        return Some(ModelCapabilities {
            vision: true,
            audio_input: true,
            video_input: true,
            reasoning: true,
            search: true,
            thinking_format: Some("gemini-budget"),
            thinking_range: Some((0, 24_576)),
            context_window: 1_048_576,
            max_output: 65_536,
            ..Default::default()
        });
    }
    if matches_any("*gemini-2*") {
        return Some(ModelCapabilities {
            vision: true,
            audio_input: true,
            video_input: true,
            search: true,
            context_window: 1_048_576,
            max_output: 65_536,
            ..Default::default()
        });
    }
    if matches_any("*gemini*") {
        return Some(ModelCapabilities {
            vision: true,
            search: true,
            context_window: 1_048_576,
            ..Default::default()
        });
    }
    if matches_any("*gemma*") {
        return Some(ModelCapabilities {
            vision: true,
            context_window: 128_000,
            ..Default::default()
        });
    }
    if matches_any("*nanobanana*") {
        return Some(ModelCapabilities {
            vision: true,
            image_output: true,
            ..Default::default()
        });
    }

    // OpenAI GPT
    if matches_any("*gpt-6*image*") || matches_any("*gpt-5*image*") {
        return Some(ModelCapabilities {
            image_output: true,
            ..Default::default()
        });
    }
    if matches_any("*gpt-6*") {
        return Some(ModelCapabilities {
            vision: true,
            reasoning: true,
            search: true,
            thinking_format: Some("openai"),
            context_window: 1_050_000,
            max_output: 128_000,
            ..Default::default()
        });
    }
    if matches_any("*gpt-5*codex*") {
        return Some(ModelCapabilities {
            reasoning: true,
            search: true,
            thinking_format: Some("openai"),
            context_window: 400_000,
            max_output: 128_000,
            ..Default::default()
        });
    }
    if matches_any("*gpt-5.4-mini*") || matches_any("*gpt-5.4-nano*") {
        return Some(ModelCapabilities {
            vision: true,
            reasoning: true,
            search: true,
            thinking_format: Some("openai"),
            context_window: 400_000,
            max_output: 128_000,
            ..Default::default()
        });
    }
    for pat in ["*gpt-5.4*", "*gpt-5.5*", "*gpt-5.6*"] {
        if matches_any(pat) {
            return Some(ModelCapabilities {
                vision: true,
                reasoning: true,
                search: true,
                thinking_format: Some("openai"),
                context_window: 1_050_000,
                max_output: 128_000,
                ..Default::default()
            });
        }
    }
    if matches_any("*gpt-5*") {
        return Some(ModelCapabilities {
            vision: true,
            reasoning: true,
            search: true,
            thinking_format: Some("openai"),
            context_window: 400_000,
            max_output: 128_000,
            ..Default::default()
        });
    }
    if matches_any("*gpt-4o*") {
        return Some(ModelCapabilities {
            vision: true,
            search: true,
            context_window: 128_000,
            max_output: 16_384,
            ..Default::default()
        });
    }
    if matches_any("*gpt-4.1*") {
        return Some(ModelCapabilities {
            vision: true,
            context_window: 1_000_000,
            max_output: 32_768,
            ..Default::default()
        });
    }
    if matches_any("*gpt-4-turbo*") {
        return Some(ModelCapabilities {
            vision: true,
            context_window: 128_000,
            ..Default::default()
        });
    }
    if matches_any("*gpt-4*") {
        return Some(ModelCapabilities {
            context_window: 128_000,
            ..Default::default()
        });
    }
    if matches_any("*gpt-3.5*") {
        return Some(ModelCapabilities {
            context_window: 16_385,
            max_output: 4_096,
            ..Default::default()
        });
    }
    if matches_any("*gpt-oss*") {
        return Some(ModelCapabilities {
            reasoning: true,
            thinking_format: Some("openai"),
            context_window: 128_000,
            ..Default::default()
        });
    }

    // OpenAI o-series
    if matches_any("*o1-mini*") {
        return Some(ModelCapabilities {
            reasoning: true,
            thinking_format: Some("openai"),
            context_window: 128_000,
            ..Default::default()
        });
    }
    for pat in ["*o1*", "*o3*", "*o4*"] {
        if matches_any(pat) {
            return Some(ModelCapabilities {
                vision: true,
                reasoning: true,
                thinking_format: Some("openai"),
                context_window: 200_000,
                max_output: 100_000,
                ..Default::default()
            });
        }
    }

    // Grok
    if matches_any("*grok*image*") {
        return Some(ModelCapabilities {
            image_output: true,
            ..Default::default()
        });
    }
    if matches_any("*grok-code*") {
        return Some(ModelCapabilities {
            reasoning: true,
            thinking_format: Some("openai"),
            context_window: 256_000,
            ..Default::default()
        });
    }
    if matches_any("*grok-4.7*") || matches_any("*grok-4.6*") {
        return Some(ModelCapabilities {
            vision: true,
            reasoning: true,
            search: true,
            thinking_format: Some("openai"),
            context_window: 500_000,
            max_output: 500_000,
            ..Default::default()
        });
    }
    if matches_any("*grok-4.5*") {
        return Some(ModelCapabilities {
            vision: true,
            reasoning: true,
            search: true,
            thinking_format: Some("openai"),
            context_window: 500_000,
            max_output: 64_000,
            ..Default::default()
        });
    }
    if matches_any("*grok-4*") || matches_any("*grok*") {
        return Some(ModelCapabilities {
            vision: true,
            reasoning: true,
            search: true,
            thinking_format: Some("openai"),
            context_window: if matches_any("*grok-3*") { 131_072 } else { 256_000 },
            ..Default::default()
        });
    }

    // Qwen
    if matches_any("*qwen*vl*") {
        return Some(ModelCapabilities {
            vision: true,
            reasoning: true,
            thinking_format: Some("qwen"),
            context_window: 262_144,
            ..Default::default()
        });
    }
    if matches_any("*qwen*omni*") {
        return Some(ModelCapabilities {
            vision: true,
            audio_input: true,
            video_input: true,
            reasoning: true,
            thinking_format: Some("qwen"),
            context_window: 262_144,
            max_output: 65_536,
            ..Default::default()
        });
    }
    if matches_any("*qwen*coder*") {
        return Some(ModelCapabilities {
            reasoning: true,
            thinking_format: Some("qwen"),
            context_window: 1_000_000,
            ..Default::default()
        });
    }
    if matches_any("*qwen*max*") || matches_any("*qwen*plus*") {
        return Some(ModelCapabilities {
            vision: true,
            reasoning: true,
            thinking_format: Some("qwen"),
            context_window: 1_000_000,
            max_output: 65_536,
            ..Default::default()
        });
    }
    for pat in ["*qwen3.5*", "*qwen3.6*", "*qwen3.7*"] {
        if matches_any(pat) {
            return Some(ModelCapabilities {
                vision: true,
                video_input: true,
                reasoning: true,
                thinking_format: Some("qwen"),
                context_window: 1_000_000,
                max_output: 65_536,
                ..Default::default()
            });
        }
    }
    if matches_any("*qwq*") {
        return Some(ModelCapabilities {
            reasoning: true,
            thinking_format: Some("qwen"),
            thinking_can_disable: false,
            context_window: 131_072,
            ..Default::default()
        });
    }
    if matches_any("*qwen*") {
        return Some(ModelCapabilities {
            reasoning: true,
            thinking_format: Some("qwen"),
            context_window: 262_144,
            ..Default::default()
        });
    }

    // Kimi
    if matches_any("*kimi*k3*") {
        return Some(ModelCapabilities {
            vision: true,
            video_input: true,
            reasoning: true,
            thinking_format: Some("kimi"),
            thinking_can_disable: false,
            context_window: 1_048_576,
            max_output: 131_072,
            ..Default::default()
        });
    }
    if matches_any("*kimi*for-coding*") || matches_any("*kimi*k2.7*code*") {
        return Some(ModelCapabilities {
            vision: true,
            video_input: true,
            reasoning: true,
            thinking_format: Some("kimi"),
            thinking_can_disable: false,
            context_window: 262_144,
            max_output: 65_536,
            ..Default::default()
        });
    }
    if matches_any("*kimi*k2*") {
        return Some(ModelCapabilities {
            vision: true,
            reasoning: true,
            thinking_format: Some("kimi"),
            context_window: 262_144,
            max_output: 262_144,
            ..Default::default()
        });
    }
    if matches_any("*kimi*") {
        return Some(ModelCapabilities {
            reasoning: true,
            thinking_format: Some("kimi"),
            context_window: 262_144,
            ..Default::default()
        });
    }

    // GLM / Z.ai
    if matches_any("*glm-5.4*") {
        return Some(ModelCapabilities {
            vision: true,
            video_input: true,
            pdf: true,
            reasoning: true,
            thinking_format: Some("zai"),
            thinking_effort_supported: true,
            thinking_can_disable: false,
            context_window: 1_000_000,
            max_output: 128_000,
            ..Default::default()
        });
    }
    if matches_any("*glm-5.3*") {
        return Some(ModelCapabilities {
            reasoning: true,
            thinking_format: Some("zai"),
            thinking_effort_supported: true,
            thinking_can_disable: false,
            context_window: 1_000_000,
            max_output: 128_000,
            ..Default::default()
        });
    }
    if matches_any("*glm-5.2*") {
        return Some(ModelCapabilities {
            reasoning: true,
            thinking_format: Some("zai"),
            thinking_effort_supported: true,
            context_window: 1_000_000,
            max_output: 128_000,
            ..Default::default()
        });
    }
    if matches_any("*glm-5*") || matches_any("*glm-4.7*") {
        return Some(ModelCapabilities {
            reasoning: true,
            thinking_format: Some("zai"),
            context_window: 200_000,
            max_output: 128_000,
            ..Default::default()
        });
    }
    if matches_any("*glm*") {
        return Some(ModelCapabilities {
            reasoning: true,
            thinking_format: Some("zai"),
            context_window: 200_000,
            ..Default::default()
        });
    }

    // DeepSeek
    if matches_any("*deepseek-v4.*") {
        return Some(ModelCapabilities {
            vision: true,
            reasoning: true,
            thinking_format: Some("deepseek"),
            thinking_effort_supported: true,
            context_window: 1_000_000,
            max_output: 128_000,
            ..Default::default()
        });
    }
    if matches_any("*deepseek-v4*") {
        return Some(ModelCapabilities {
            reasoning: true,
            thinking_format: Some("deepseek"),
            thinking_effort_supported: true,
            context_window: 1_000_000,
            max_output: 384_000,
            ..Default::default()
        });
    }
    if matches_any("*reasoner*") || matches_any("*deepseek-r*") {
        return Some(ModelCapabilities {
            reasoning: true,
            thinking_format: Some("deepseek"),
            thinking_can_disable: false,
            context_window: 128_000,
            ..Default::default()
        });
    }
    if matches_any("*deepseek-chat*") {
        return Some(ModelCapabilities {
            context_window: 128_000,
            ..Default::default()
        });
    }
    if matches_any("*deepseek*") {
        return Some(ModelCapabilities {
            reasoning: true,
            thinking_format: Some("deepseek"),
            context_window: 128_000,
            ..Default::default()
        });
    }

    // MiniMax
    if matches_any("*minimax*image*") {
        return Some(ModelCapabilities {
            image_output: true,
            ..Default::default()
        });
    }
    if matches_any("*minimax-m3*") {
        return Some(ModelCapabilities {
            vision: true,
            reasoning: true,
            thinking_format: Some("minimax"),
            context_window: 1_000_000,
            max_output: 131_072,
            ..Default::default()
        });
    }
    if matches_any("*minimax-m2.7*") || matches_any("*minimax-m2.5*") {
        return Some(ModelCapabilities {
            vision: true,
            reasoning: true,
            thinking_format: Some("minimax"),
            thinking_can_disable: false,
            context_window: 204_800,
            max_output: 131_072,
            ..Default::default()
        });
    }
    if matches_any("*minimax*") {
        return Some(ModelCapabilities {
            reasoning: true,
            thinking_format: Some("minimax"),
            thinking_can_disable: false,
            context_window: 200_000,
            max_output: 131_072,
            ..Default::default()
        });
    }

    // Xiaomi MiMo
    if matches_any("*mimo*v2.6*") || matches_any("*mimo*v2.5*") {
        return Some(ModelCapabilities {
            vision: true,
            audio_input: true,
            video_input: true,
            reasoning: true,
            thinking_format: Some("deepseek"),
            thinking_can_disable: false,
            context_window: 1_048_576,
            max_output: 131_072,
            ..Default::default()
        });
    }
    if matches_any("*mimo*") {
        return Some(ModelCapabilities {
            vision: true,
            audio_input: matches_any("*mimo*omni*"),
            reasoning: true,
            thinking_format: Some("deepseek"),
            thinking_can_disable: false,
            context_window: 262_144,
            max_output: 131_072,
            ..Default::default()
        });
    }

    // Llama / Mistral / Cohere / Perplexity / Laguna / Muse Spark / Others
    if matches_any("*llama-4*") {
        return Some(ModelCapabilities {
            vision: true,
            context_window: 1_000_000,
            ..Default::default()
        });
    }
    if matches_any("*llama*") {
        return Some(ModelCapabilities {
            context_window: 128_000,
            ..Default::default()
        });
    }
    if matches_any("*codestral*") {
        return Some(ModelCapabilities {
            context_window: 256_000,
            ..Default::default()
        });
    }
    if matches_any("*mistral-large*") {
        return Some(ModelCapabilities {
            vision: true,
            context_window: 256_000,
            ..Default::default()
        });
    }
    if matches_any("*mistral*") {
        return Some(ModelCapabilities {
            context_window: 128_000,
            ..Default::default()
        });
    }
    if matches_any("*command-a-vision*") {
        return Some(ModelCapabilities {
            vision: true,
            context_window: 128_000,
            ..Default::default()
        });
    }
    if matches_any("*command*") {
        return Some(ModelCapabilities {
            context_window: 128_000,
            ..Default::default()
        });
    }
    if matches_any("*sonar*") || matches_any("*pplx*") || matches_any("*perplexity*") {
        return Some(ModelCapabilities {
            search: true,
            context_window: 128_000,
            ..Default::default()
        });
    }
    if matches_any("*laguna-s-2.1*free*") {
        return Some(ModelCapabilities {
            reasoning: true,
            thinking_format: Some("openai"),
            context_window: 200_000,
            max_output: 32_000,
            ..Default::default()
        });
    }
    if matches_any("*laguna-s-2.1*") {
        return Some(ModelCapabilities {
            reasoning: true,
            thinking_format: Some("openai"),
            context_window: 1_000_000,
            max_output: 32_000,
            ..Default::default()
        });
    }
    if matches_any("*laguna*") {
        return Some(ModelCapabilities {
            reasoning: true,
            thinking_format: Some("openai"),
            context_window: 200_000,
            max_output: 32_000,
            ..Default::default()
        });
    }
    if matches_any("*muse*spark*") {
        return Some(ModelCapabilities {
            vision: true,
            reasoning: true,
            thinking_format: Some("openai"),
            context_window: 1_048_576,
            max_output: 131_072,
            ..Default::default()
        });
    }
    if matches_any("*hunyuan*") || matches_any("hy3*") {
        return Some(ModelCapabilities {
            reasoning: true,
            thinking_format: Some("hunyuan"),
            context_window: 262_144,
            max_output: 262_144,
            ..Default::default()
        });
    }
    if matches_any("*step-*") {
        return Some(ModelCapabilities {
            reasoning: true,
            thinking_format: Some("step"),
            context_window: 128_000,
            ..Default::default()
        });
    }
    if matches_any("*nemotron*") || matches_any("*ling-*") {
        return Some(ModelCapabilities {
            reasoning: true,
            context_window: 128_000,
            ..Default::default()
        });
    }

    None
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
