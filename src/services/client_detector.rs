use serde_json::{Value, json};
use std::collections::HashMap;

pub const CLAUDE_COMPACT_HEADER: &str = "x-9router-compact-model";
pub const CLAUDE_COMPACT_TRIGGERS: &[&str] = &["auto", "manual", "reactive"];
const MAX_COMPACT_MODEL_LENGTH: usize = 512;

fn header_ci<'a>(headers: &'a HashMap<String, String>, key: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v.as_str())
}

pub fn is_valid_claude_compact_model(model: &str) -> bool {
    !model.is_empty()
        && model.len() <= MAX_COMPACT_MODEL_LENGTH
        && model
            .bytes()
            .all(|b| (0x20..=0x7E).contains(&b) && b != b',')
        && !crate::services::model_markers::strip_model_context_marker(model.trim())
            .0
            .trim()
            .is_empty()
}

pub fn is_messages_endpoint(endpoint: Option<&str>) -> bool {
    let Some(ep) = endpoint else {
        return false;
    };
    let s = ep.strip_prefix("/api").unwrap_or(ep);
    let Some(s) = s.strip_prefix("/v1") else {
        return false;
    };
    let s = s.strip_prefix("/v1").unwrap_or(s);
    s == "/messages" || s == "/messages/"
}

pub fn get_claude_compact_model(
    endpoint: Option<&str>,
    headers: &HashMap<String, String>,
    body: &Value,
) -> Option<String> {
    let model = header_ci(headers, CLAUDE_COMPACT_HEADER).filter(|m| !m.is_empty())?;
    if !is_valid_claude_compact_model(model) {
        return None;
    }
    if !is_messages_endpoint(endpoint) {
        return None;
    }
    if detect_client_tool(headers, body) != Some("claude") {
        return None;
    }
    let trigger = header_ci(headers, "x-claude-code-compaction")?;
    if !CLAUDE_COMPACT_TRIGGERS.contains(&trigger) {
        return None;
    }
    if let Some(req_class) = header_ci(headers, "x-claude-code-request-class")
        && !req_class.is_empty()
        && req_class != "compaction"
    {
        return None;
    }
    Some(model.trim().to_owned())
}

pub fn read_compact_headers(env: Option<&Value>) -> (String, String) {
    let raw = env
        .and_then(|e| e.get("ANTHROPIC_CUSTOM_HEADERS"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let mut other = Vec::new();
    let mut model = String::new();
    for line in raw.lines() {
        if let Some((name, val)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case(CLAUDE_COMPACT_HEADER)
        {
            model = val.trim().to_owned();
            continue;
        }
        other.push(line);
    }
    (model, other.join("\n"))
}

pub fn apply_compact_model_settings(settings: &mut Value, model: &str) {
    let Some(obj) = settings.as_object_mut() else {
        return;
    };
    if !obj.get("env").is_some_and(Value::is_object) {
        obj.insert("env".into(), json!({}));
    }
    if !model.is_empty() {
        let (_, other) = read_compact_headers(obj.get("env"));
        let prev_hints = obj
            .get("_9routerCompactRestore")
            .and_then(|r| r.get("hints"))
            .cloned()
            .unwrap_or_else(|| {
                obj.get("env")
                    .and_then(|e| e.get("CLAUDE_CODE_GATEWAY_HINT_HEADERS"))
                    .cloned()
                    .unwrap_or(Value::Null)
            });
        let prev_precompute = obj
            .get("_9routerCompactRestore")
            .and_then(|r| r.get("precompute"))
            .cloned()
            .unwrap_or_else(|| {
                obj.get("precomputeCompactionEnabled")
                    .cloned()
                    .unwrap_or(Value::Null)
            });
        let custom_headers = if other.is_empty() {
            format!("{CLAUDE_COMPACT_HEADER}: {model}")
        } else {
            format!("{other}\n{CLAUDE_COMPACT_HEADER}: {model}")
        };
        obj.insert(
            "_9routerCompactRestore".into(),
            json!({ "hints": prev_hints, "precompute": prev_precompute }),
        );
        obj.insert("precomputeCompactionEnabled".into(), json!(false));
        if let Some(env_obj) = obj.get_mut("env").and_then(Value::as_object_mut) {
            env_obj.insert("CLAUDE_CODE_GATEWAY_HINT_HEADERS".into(), json!("1"));
            env_obj.insert("ANTHROPIC_CUSTOM_HEADERS".into(), json!(custom_headers));
        }
        return;
    }

    let (current, other) = read_compact_headers(obj.get("env"));
    let previous = obj.get("_9routerCompactRestore").cloned();
    if current.is_empty() && previous.as_ref().is_none_or(Value::is_null) {
        return;
    }
    if let Some(env_obj) = obj.get_mut("env").and_then(Value::as_object_mut) {
        if other.is_empty() {
            env_obj.remove("ANTHROPIC_CUSTOM_HEADERS");
        } else {
            env_obj.insert("ANTHROPIC_CUSTOM_HEADERS".into(), json!(other));
        }
    }
    let Some(prev) = previous.as_ref().and_then(Value::as_object) else {
        return;
    };
    if let Some(env_obj) = obj.get_mut("env").and_then(Value::as_object_mut)
        && env_obj
            .get("CLAUDE_CODE_GATEWAY_HINT_HEADERS")
            .and_then(Value::as_str)
            == Some("1")
    {
        if let Some(hints) = prev.get("hints").and_then(Value::as_str) {
            env_obj.insert("CLAUDE_CODE_GATEWAY_HINT_HEADERS".into(), json!(hints));
        } else {
            env_obj.remove("CLAUDE_CODE_GATEWAY_HINT_HEADERS");
        }
    }
    if obj.get("precomputeCompactionEnabled").and_then(Value::as_bool) == Some(false) {
        if let Some(pre) = prev.get("precompute").and_then(Value::as_bool) {
            obj.insert("precomputeCompactionEnabled".into(), json!(pre));
        } else {
            obj.remove("precomputeCompactionEnabled");
        }
    }
    obj.remove("_9routerCompactRestore");
}

pub fn detect_client_tool(headers: &HashMap<String, String>, body: &Value) -> Option<&'static str> {
    let get = |key: &str| {
        header_ci(headers, key)
            .map(str::to_lowercase)
            .unwrap_or_default()
    };
    let ua = get("user-agent");
    let x_app = get("x-app");
    let intent = get("openai-intent");
    let initiator = headers
        .get("x-initiator")
        .or_else(|| headers.get("X-Initiator"))
        .map(|s| s.to_lowercase())
        .unwrap_or_default();
    let originator = get("originator");
    if body["userAgent"] == "antigravity" {
        return Some("antigravity");
    }
    if ua.contains("githubcopilotchat") || intent == "conversation-panel" || initiator == "user" {
        return Some("github-copilot");
    }
    if ua.contains("claude-cli") || ua.contains("claude-code") || x_app == "cli" {
        return Some("claude");
    }
    if ua.contains("gemini-cli") {
        return Some("gemini-cli");
    }
    if ["codex-tui", "codex-cli", "codex_cli_rs", "codex desktop"]
        .iter()
        .any(|s| ua.contains(s))
        || originator.starts_with("codex_")
    {
        return Some("codex");
    }
    if ua.contains("deepseek-tui") {
        return Some("deepseek-tui");
    }
    None
}

pub fn is_native_passthrough(client: &str, provider: &str) -> bool {
    let provider = if provider.starts_with("anthropic-compatible") {
        "anthropic"
    } else {
        provider
    };
    matches!(
        (client, provider),
        ("claude", "claude" | "anthropic")
            | ("gemini-cli", "gemini-cli")
            | ("antigravity", "antigravity")
            | ("codex", "codex")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn detects_clients_in_priority_order() {
        let headers = HashMap::from([
            ("user-agent".into(), "Claude-CLI".into()),
            ("x-initiator".into(), "user".into()),
        ]);
        assert_eq!(
            detect_client_tool(&headers, &json!({})),
            Some("github-copilot")
        );
        assert_eq!(
            detect_client_tool(&headers, &json!({"userAgent":"antigravity"})),
            Some("antigravity")
        );
        assert!(is_native_passthrough(
            "claude",
            "anthropic-compatible-custom"
        ));
        assert!(!is_native_passthrough("github-copilot", "github"));
    }

    #[test]
    fn claude_compact_model_validation_and_detection() {
        assert!(is_valid_claude_compact_model("cc/claude-haiku-4-5"));
        assert!(is_valid_claude_compact_model("claude-opus-4-6[1m]"));
        assert!(!is_valid_claude_compact_model("[1m]"));
        assert!(!is_valid_claude_compact_model("a,b"));
        assert!(!is_valid_claude_compact_model("bad\nmodel"));

        assert!(is_messages_endpoint(Some("/v1/messages")));
        assert!(is_messages_endpoint(Some("/api/v1/messages")));
        assert!(!is_messages_endpoint(Some("/v1/chat/completions")));

        let headers = HashMap::from([
            ("user-agent".into(), "claude-cli/2.1.0".into()),
            ("x-claude-code-compaction".into(), "auto".into()),
            ("x-9router-compact-model".into(), "cc/claude-haiku-4-5".into()),
        ]);
        assert_eq!(
            get_claude_compact_model(Some("/v1/messages"), &headers, &json!({})).as_deref(),
            Some("cc/claude-haiku-4-5")
        );

        let mut wrong_class = headers.clone();
        wrong_class.insert("x-claude-code-request-class".into(), "normal".into());
        assert_eq!(
            get_claude_compact_model(Some("/v1/messages"), &wrong_class, &json!({})),
            None
        );

        let mut settings = json!({
            "env": { "ANTHROPIC_CUSTOM_HEADERS": "x-foo: bar", "CLAUDE_CODE_GATEWAY_HINT_HEADERS": "0" },
            "precomputeCompactionEnabled": true
        });
        apply_compact_model_settings(&mut settings, "cc/claude-haiku-4-5");
        assert_eq!(read_compact_headers(settings.get("env")).0, "cc/claude-haiku-4-5");
        assert_eq!(settings["precomputeCompactionEnabled"], false);
        assert_eq!(settings["env"]["CLAUDE_CODE_GATEWAY_HINT_HEADERS"], "1");
        apply_compact_model_settings(&mut settings, "");
        assert_eq!(settings["precomputeCompactionEnabled"], true);
        assert_eq!(settings["env"]["CLAUDE_CODE_GATEWAY_HINT_HEADERS"], "0");
        assert_eq!(settings["env"]["ANTHROPIC_CUSTOM_HEADERS"], "x-foo: bar");
        assert!(settings.get("_9routerCompactRestore").is_none());
    }
}
