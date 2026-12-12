//! Strip/normalize unsupported request parameters per provider & model before sending upstream.
//! Port of `open-sse/translator/concerns/paramSupport.js`.

use serde_json::{Map, Value, Number};

use crate::services::capabilities::get_capabilities_for_model;

fn contains_ci(haystack: &str, needle: &str) -> bool {
    haystack.to_ascii_lowercase().contains(&needle.to_ascii_lowercase())
}

fn is_numeric_schema_keyword(key: &str) -> bool {
    matches!(
        key,
        "minimum"
            | "maximum"
            | "minLength"
            | "maxLength"
            | "minItems"
            | "maxItems"
            | "minProperties"
            | "maxProperties"
            | "multipleOf"
    )
}

fn coerce_schema_numbers(node: &mut Value) {
    match node {
        Value::Array(items) => {
            for item in items {
                coerce_schema_numbers(item);
            }
        }
        Value::Object(map) => {
            for (k, v) in map.iter_mut() {
                if is_numeric_schema_keyword(k)
                    && let Value::String(s) = v
                    && !s.trim().is_empty()
                    && let Ok(n) = s.trim().parse::<f64>()
                    && n.is_finite()
                {
                    if let Ok(i) = s.trim().parse::<i64>() {
                        *v = Value::Number(Number::from(i));
                    } else if let Some(num) = Number::from_f64(n) {
                        *v = Value::Number(num);
                    }
                    continue;
                }
                coerce_schema_numbers(v);
            }
        }
        _ => {}
    }
}

fn rename_param(obj: &mut Map<String, Value>, from: &str, to: &str) {
    if let Some(val) = obj.remove(from)
        && !obj.contains_key(to)
    {
        obj.insert(to.to_owned(), val);
    }
}

fn drop_keys(obj: &mut Map<String, Value>, keys: &[&str]) {
    for k in keys {
        obj.remove(*k);
    }
}

fn normalize_assistant_messages(
    obj: &mut Map<String, Value>,
    rename: &[(&str, &str)],
    drop: &[&str],
) {
    let Some(msgs) = obj.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    for msg in msgs {
        let Some(mobj) = msg.as_object_mut() else {
            continue;
        };
        if mobj.get("role").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        for (from, to) in rename {
            if let Some(val) = mobj.remove(*from) {
                let keep_existing = mobj.get(*to).is_some_and(|existing| match existing {
                    Value::Null => false,
                    Value::String(s) => !s.trim().is_empty(),
                    _ => true,
                });
                if !keep_existing {
                    mobj.insert((*to).to_owned(), val);
                }
            }
        }
        for key in drop {
            mobj.remove(*key);
        }
    }
}

fn clamp_number(obj: &mut Map<String, Value>, key: &str, ceiling: u64) {
    if let Some(val) = obj.get_mut(key)
        && let Some(n) = val.as_u64()
        && n > ceiling
    {
        *val = Value::Number(Number::from(ceiling));
    }
}

fn clamp_max_output(obj: &mut Map<String, Value>, provider: &str, model: &str, cap: Option<u64>) {
    let model_ceiling = get_capabilities_for_model(Some(provider), model, Some(provider)).max_output;
    let ceiling = match cap {
        Some(c) if model_ceiling > 0 => Some(model_ceiling.min(c)),
        Some(c) => Some(c),
        None if model_ceiling > 0 => Some(model_ceiling),
        None => None,
    };
    if let Some(limit) = ceiling {
        clamp_number(obj, "max_tokens", limit);
        clamp_number(obj, "max_completion_tokens", limit);
        clamp_number(obj, "max_output_tokens", limit);
    }
}

/// Remove or coerce provider-rejected request params in place.
pub fn strip_unsupported_params(provider: &str, model: &str, body: &mut Value) {
    if model.is_empty() {
        return;
    }
    let Some(obj) = body.as_object_mut() else {
        return;
    };
    let lower_model = model.to_ascii_lowercase();

    // All Claude models reject temperature upstream.
    if lower_model.contains("claude") {
        obj.remove("temperature");
    }

    match provider {
        "github" => {
            if lower_model.contains("gpt-5.4") {
                obj.remove("temperature");
            }
            if lower_model.contains("claude")
                && !((lower_model.contains("opus") || lower_model.contains("sonnet"))
                    && lower_model.contains("4.6"))
            {
                drop_keys(obj, &["thinking", "reasoning_effort"]);
            }
        }
        "cloudflare-ai" => {
            if let Some(msgs) = obj.get_mut("messages").and_then(Value::as_array_mut) {
                for msg in msgs {
                    if let Some(mobj) = msg.as_object_mut()
                        && let Some(parts) = mobj.get("content").and_then(Value::as_array)
                    {
                        let flat: String = parts
                            .iter()
                            .filter(|p| p["type"].as_str() == Some("text"))
                            .filter_map(|p| p["text"].as_str())
                            .collect();
                        mobj.insert("content".into(), Value::String(flat));
                    }
                }
            }
        }
        "volcengine-ark" => {
            if lower_model.contains("glm-5") {
                clamp_max_output(obj, provider, model, None);
            }
            if lower_model.contains("kimi") {
                clamp_max_output(obj, provider, model, Some(32_768));
            }
        }
        "groq" | "mistral" | "cerebras" => {
            normalize_assistant_messages(
                obj,
                &[],
                &["reasoning_content", "reasoning", "reasoning_details"],
            );
        }
        "nvidia" => {
            drop_keys(
                obj,
                &[
                    "client_metadata",
                    "prompt_cache_key",
                    "service_tier",
                    "anthropic_beta",
                    "thinking_budget",
                    "user_id",
                    "custom_field",
                ],
            );
            normalize_assistant_messages(obj, &[("reasoning", "reasoning_content")], &[]);
            if let Some(tools) = obj.get_mut("tools").filter(|t| t.is_array()) {
                coerce_schema_numbers(tools);
            }
            if contains_ci(model, "minimax") {
                obj.remove("thinking");
            }
        }
        "opencode-go" => {
            if lower_model.starts_with("deepseek") {
                obj.remove("response_format");
            }
            if is_muse_ember_11_free(&lower_model) {
                obj.remove("stop");
            }
        }
        "openai" => {
            rename_param(obj, "max_tokens", "max_completion_tokens");
        }
        _ => {}
    }
}

fn is_muse_ember_11_free(lower_model: &str) -> bool {
    if lower_model == "muse-ember-1.1-free" {
        return true;
    }
    let Some(rest) = lower_model.strip_prefix("muse-ember-1.1-free(") else {
        return false;
    };
    let Some(inner) = rest.strip_suffix(')') else {
        return false;
    };
    !inner.contains(['(', ')'])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn nvidia_coerces_string_schema_numbers_and_drops_minimax_thinking() {
        let mut body = json!({
            "client_metadata": "drop-me",
            "thinking": { "type": "enabled" },
            "messages": [
                { "role": "assistant", "reasoning": "chain" }
            ],
            "tools": [{
                "type": "function",
                "function": {
                    "name": "list",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "items": {
                                "type": "array",
                                "minItems": "1",
                                "maxItems": "12",
                                "exclusiveMinimum": true
                            }
                        }
                    }
                }
            }]
        });
        strip_unsupported_params("nvidia", "minimaxai/minimax-m3.1-flash", &mut body);
        assert!(body.get("client_metadata").is_none());
        assert!(body.get("thinking").is_none());
        assert_eq!(body["messages"][0]["reasoning_content"], "chain");
        assert!(body["messages"][0].get("reasoning").is_none());
        let items = &body["tools"][0]["function"]["parameters"]["properties"]["items"];
        assert_eq!(items["minItems"], 1);
        assert_eq!(items["maxItems"], 12);
        assert_eq!(items["exclusiveMinimum"], true);
    }

    #[test]
    fn nvidia_keeps_thinking_on_glm_and_drops_opencode_deepseek_response_format() {
        let mut glm_body = json!({ "thinking": { "type": "enabled" } });
        strip_unsupported_params("nvidia", "z-ai/glm-5.2", &mut glm_body);
        assert!(glm_body.get("thinking").is_some());

        let mut ds_body = json!({ "response_format": { "type": "json_object" } });
        strip_unsupported_params("opencode-go", "deepseek-v4.1-flash", &mut ds_body);
        assert!(ds_body.get("response_format").is_none());
    }

    #[test]
    fn opencode_go_muse_ember_drops_stop() {
        let mut body = json!({ "stop": ["END"], "temperature": 0.5 });
        strip_unsupported_params("opencode-go", "muse-ember-1.1-free", &mut body);
        assert!(body.get("stop").is_none());
        assert_eq!(body["temperature"], 0.5);
    }
}
