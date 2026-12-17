use serde_json::{Value, json};

use crate::services::rtk_system_inject::inject_system_prompt;
use crate::translator::formats::{
    FORMAT_ANTIGRAVITY, FORMAT_CLAUDE, FORMAT_COMMANDCODE, FORMAT_GEMINI, FORMAT_GEMINI_CLI,
    FORMAT_KIRO, FORMAT_VERTEX,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomPromptPair {
    pub user: String,
    pub assistant: String,
}

fn is_truthy(val: Option<&Value>) -> bool {
    match val {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Number(n)) => n.as_f64().is_some_and(|x| x != 0.0),
        Some(_) => true,
    }
}

fn text_of(message: &Value) -> Option<&str> {
    let content = message.get("content").or_else(|| message.get("parts"))?;
    if let Some(s) = content.as_str() {
        return Some(s);
    }
    let arr = content.as_array()?;
    if arr.len() == 1 {
        arr[0].get("text").and_then(Value::as_str)
    } else {
        None
    }
}

fn response_message(role: &str, text: &str) -> Value {
    let kind = if role == "user" {
        "input_text"
    } else {
        "output_text"
    };
    json!({
        "type": "message",
        "role": role,
        "content": [{ "type": kind, "text": text }]
    })
}

fn is_tool_output_item(item: &Value) -> bool {
    if item.get("role").and_then(Value::as_str) == Some("tool") {
        return true;
    }
    if matches!(
        item.get("type").and_then(Value::as_str),
        Some("function_call_output") | Some("custom_tool_call_output")
    ) {
        return true;
    }
    if item
        .get("parts")
        .and_then(Value::as_array)
        .and_then(|p| p.first())
        .is_some_and(|p| p.get("functionResponse").is_some_and(|f| !f.is_null()))
    {
        return true;
    }
    item.get("content")
        .and_then(Value::as_array)
        .and_then(|c| c.first())
        .is_some_and(|c| c.get("type").and_then(Value::as_str) == Some("tool_result"))
}

fn prepend_pairs<F>(
    target: &mut Value,
    key: &str,
    pairs: &[CustomPromptPair],
    make_msg: F,
    assistant_role: &str,
) -> bool
where
    F: Fn(&str, &str) -> Value,
{
    let Some(obj) = target.as_object_mut() else {
        return false;
    };
    if let Some(s) = obj.get(key).and_then(Value::as_str).map(str::to_owned) {
        obj.insert(key.into(), Value::Array(vec![response_message("user", &s)]));
    }
    let Some(items) = obj.get_mut(key).and_then(Value::as_array_mut) else {
        return false;
    };
    let mut start = 0usize;
    while start < items.len()
        && matches!(
            items[start].get("role").and_then(Value::as_str),
            Some("system") | Some("developer")
        )
    {
        start += 1;
    }
    let Some(first) = items.get(start) else {
        return false;
    };
    if is_tool_output_item(first) {
        return false;
    }

    let mut prefix = Vec::with_capacity(pairs.len() * 2);
    for pair in pairs {
        prefix.push(make_msg("user", &pair.user));
        prefix.push(make_msg(assistant_role, &pair.assistant));
    }

    if prefix.len() <= items.len().saturating_sub(start)
        && prefix.iter().enumerate().all(|(i, item)| {
            items[start + i].get("role") == item.get("role")
                && text_of(&items[start + i]) == text_of(item)
        })
    {
        return false;
    }

    items.splice(start..start, prefix);
    true
}

fn inject_custom_pairs(body: &mut Value, format: &str, pairs: &[CustomPromptPair], system: &str) -> bool {
    if pairs.is_empty()
        || !body.is_object()
        || is_truthy(body.get("previous_response_id"))
        || is_truthy(body.get("conversation"))
    {
        return false;
    }

    if body
        .get("conversationState")
        .and_then(|cs| cs.get("currentMessage"))
        .and_then(|cm| cm.get("userInputMessage"))
        .is_some()
    {
        let model_id = body["conversationState"]["currentMessage"]["userInputMessage"]
            .get("modelId")
            .cloned();
        let mut prefix = Vec::with_capacity(pairs.len() * 2);
        for (i, pair) in pairs.iter().enumerate() {
            let content = if i == 0 && !system.trim().is_empty() {
                format!("{system}\n\n{}", pair.user)
            } else {
                pair.user.clone()
            };
            let mut u = serde_json::Map::new();
            u.insert("content".into(), Value::String(content));
            if let Some(mid) = &model_id {
                u.insert("modelId".into(), mid.clone());
            }
            prefix.push(json!({ "userInputMessage": Value::Object(u) }));
            prefix.push(json!({ "assistantResponseMessage": { "content": pair.assistant } }));
        }
        let history = body["conversationState"]
            .get("history")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let matches = prefix.len() <= history.len()
            && prefix.iter().enumerate().all(|(i, turn)| {
                if let Some(u) = turn.get("userInputMessage") {
                    history[i]
                        .get("userInputMessage")
                        .and_then(|h| h.get("content"))
                        == u.get("content")
                } else {
                    history[i]
                        .get("assistantResponseMessage")
                        .and_then(|h| h.get("content"))
                        == turn
                            .get("assistantResponseMessage")
                            .and_then(|a| a.get("content"))
                }
            });
        if !matches {
            let mut next = prefix;
            next.extend(history);
            body["conversationState"]["history"] = Value::Array(next);
        }
        return true;
    }

    if matches!(
        format,
        FORMAT_GEMINI | FORMAT_GEMINI_CLI | FORMAT_VERTEX | FORMAT_ANTIGRAVITY
    ) || body
        .get("request")
        .and_then(|r| r.get("contents"))
        .is_some_and(Value::is_array)
        || body.get("contents").is_some_and(Value::is_array)
    {
        if body
            .get("request")
            .and_then(|r| r.get("contents"))
            .is_some_and(Value::is_array)
            && let Some(req) = body.get_mut("request")
        {
            return prepend_pairs(
                req,
                "contents",
                pairs,
                |role, text| json!({ "role": role, "parts": [{ "text": text }] }),
                "model",
            );
        }
        if body.get("contents").is_some_and(Value::is_array) {
            return prepend_pairs(
                body,
                "contents",
                pairs,
                |role, text| json!({ "role": role, "parts": [{ "text": text }] }),
                "model",
            );
        }
    }

    if format == FORMAT_COMMANDCODE
        && body
            .get("params")
            .and_then(|p| p.get("messages"))
            .is_some_and(Value::is_array)
        && let Some(params) = body.get_mut("params")
    {
        return prepend_pairs(
            params,
            "messages",
            pairs,
            |role, text| json!({ "role": role, "content": [{ "type": "text", "text": text }] }),
            "assistant",
        );
    }

    if body.get("messages").is_some_and(Value::is_array) {
        return prepend_pairs(
            body,
            "messages",
            pairs,
            |role, text| json!({ "role": role, "content": text }),
            "assistant",
        );
    }

    if body
        .get("input")
        .is_some_and(|v| v.is_string() || v.is_array())
    {
        return prepend_pairs(body, "input", pairs, response_message, "assistant");
    }

    false
}

pub fn inject_custom_prompt(
    body: &mut Value,
    format: &str,
    text: &str,
    pairs: &[CustomPromptPair],
) -> bool {
    let has_system = !text.trim().is_empty();
    let applied = if !pairs.is_empty() {
        inject_custom_pairs(body, format, pairs, if has_system { text } else { "" })
    } else {
        false
    };
    if !has_system {
        return applied;
    }
    if applied
        && body
            .get("conversationState")
            .and_then(|cs| cs.get("currentMessage"))
            .and_then(|cm| cm.get("userInputMessage"))
            .is_some()
    {
        return true;
    }
    if format == FORMAT_COMMANDCODE
        && let Some(params) = body.get_mut("params")
        && params.is_object()
    {
        inject_system_prompt(params, FORMAT_CLAUDE, text, "append");
    } else {
        inject_system_prompt(body, format, text, "append");
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::translator::formats::{FORMAT_OPENAI, FORMAT_OPENAI_RESPONSES};

    #[test]
    fn prepends_pairs_across_formats_and_dedups() {
        let pairs = vec![CustomPromptPair {
            user: "example q".into(),
            assistant: "example a".into(),
        }];

        let mut openai = json!({
            "messages": [
                {"role": "system", "content": "base"},
                {"role": "user", "content": "real"}
            ]
        });
        assert!(inject_custom_prompt(&mut openai, FORMAT_OPENAI, "extra", &pairs));
        assert_eq!(openai["messages"][0]["content"], "base\n\nextra");
        assert_eq!(openai["messages"][1], json!({"role": "user", "content": "example q"}));
        assert_eq!(openai["messages"][2], json!({"role": "assistant", "content": "example a"}));
        assert_eq!(openai["messages"][3]["content"], "real");

        // Re-running does not duplicate pairs
        let snapshot = openai["messages"].clone();
        inject_custom_prompt(&mut openai, FORMAT_OPENAI, "extra", &pairs);
        assert_eq!(openai["messages"], snapshot);

        let mut resp = json!({ "input": "hello" });
        assert!(inject_custom_prompt(&mut resp, FORMAT_OPENAI_RESPONSES, "", &pairs));
        assert_eq!(resp["input"][0]["content"][0]["type"], "input_text");
        assert_eq!(resp["input"][1]["content"][0]["type"], "output_text");
        assert_eq!(resp["input"][2]["content"][0]["text"], "hello");

        let mut gemini = json!({ "contents": [{"role": "user", "parts": [{"text": "hi"}]}] });
        assert!(inject_custom_prompt(&mut gemini, FORMAT_GEMINI, "sys", &pairs));
        assert_eq!(gemini["contents"][1]["role"], "model");
        assert_eq!(gemini["systemInstruction"]["parts"][0]["text"], "sys");
    }

    #[test]
    fn skips_pairs_on_continuity_or_tool_output_and_handles_kiro() {
        let pairs = vec![CustomPromptPair {
            user: "q".into(),
            assistant: "a".into(),
        }];

        let mut cont = json!({ "previous_response_id": "resp_1", "input": [{"type": "message", "role": "user", "content": [{"type": "input_text", "text": "next"}]}] });
        assert!(!inject_custom_prompt(&mut cont, FORMAT_OPENAI_RESPONSES, "", &pairs));
        assert_eq!(cont["input"].as_array().unwrap().len(), 1);

        let mut tool_first = json!({ "messages": [{"role": "tool", "content": "out"}] });
        assert!(!inject_custom_prompt(&mut tool_first, FORMAT_OPENAI, "", &pairs));

        let mut kiro = json!({
            "conversationState": {
                "currentMessage": { "userInputMessage": { "content": "now", "modelId": "claude" } }
            }
        });
        assert!(inject_custom_prompt(&mut kiro, FORMAT_KIRO, "rule", &pairs));
        assert_eq!(
            kiro["conversationState"]["history"][0]["userInputMessage"]["content"],
            "rule\n\nq"
        );
        assert_eq!(
            kiro["conversationState"]["currentMessage"]["userInputMessage"]["content"],
            "now"
        );
    }
}
