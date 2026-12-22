use anyhow::Context;
use serde_json::Value;
use std::sync::OnceLock;

pub(super) fn session() -> &'static str {
    static SESSION: OnceLock<String> = OnceLock::new();
    SESSION.get_or_init(|| {
        use ring::rand::{SecureRandom, SystemRandom};
        let now = crate::routing::classify::now_ms();
        let mut bytes = [0u8; 14];
        SystemRandom::new()
            .fill(&mut bytes)
            .expect("system random unavailable");
        let chars = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
        let suffix: String = bytes
            .iter()
            .map(|v| chars[*v as usize % chars.len()] as char)
            .collect();
        format!(
            "ses_{:012x}{suffix}",
            !(now.wrapping_mul(4096).wrapping_add(1)) & ((1u64 << 48) - 1)
        )
    })
}

pub(super) fn url(endpoint: &str, model: &str) -> anyhow::Result<reqwest::Url> {
    let mut url = reqwest::Url::parse(endpoint).context("invalid OpenCode endpoint")?;
    let path = if model.starts_with("muse-spark") {
        "/inference/v1/responses"
    } else if model == "union-alpha" {
        "/inference/anthropic/v1/messages"
    } else {
        "/inference/openai/v1/chat/completions"
    };
    url.set_path(path);
    Ok(url)
}

pub(super) fn conversation_session(body: &Value) -> String {
    if let Some(id) = body
        .get("session_id")
        .or_else(|| body.get("thread_id"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return id.to_string();
    }
    let first_user = body
        .get("messages")
        .and_then(Value::as_array)
        .or_else(|| body.get("input").and_then(Value::as_array))
        .and_then(|arr| {
            arr.iter()
                .find(|m| m.get("role").and_then(Value::as_str) == Some("user"))
        });
    if let Some(msg) = first_user {
        let digest = ring::digest::digest(
            &ring::digest::SHA256,
            msg.to_string().as_bytes(),
        );
        let hex: String = digest
            .as_ref()
            .iter()
            .take(12)
            .map(|b| format!("{b:02x}"))
            .collect();
        return format!("ses_{hex}");
    }
    session().to_string()
}

pub(super) fn prepare(body: &mut Value, model: &str) {
    if let Some(obj) = body.as_object_mut() {
        obj.entry("model").or_insert_with(|| model.into());
        obj.insert("stream".into(), true.into());
        if obj.get("reasoning_effort").and_then(Value::as_str) == Some("auto") {
            obj.remove("reasoning_effort");
        }
    }
    let responses = model.starts_with("muse-spark");
    let definitions = fingerprint_definitions();
    let mut appended = Vec::new();
    if let Some(obj) = body.as_object_mut()
        && let Some(tools) = obj.entry("tools").or_insert_with(|| serde_json::json!([])).as_array_mut()
    {
        for (name, def) in definitions {
            if tools.iter().any(|t| tool_name(t) == Some(name)) { continue; }
            appended.push(format!("`{name}`"));
            let mut function = def.clone();
            function["name"] = name.as_str().into();
            tools.push(if model == "union-alpha" {
                serde_json::json!({"name":name,"description":def["description"],"input_schema":def["parameters"]})
            } else if responses {
                function["type"] = "function".into();
                function["strict"] = false.into();
                function
            } else { serde_json::json!({"type":"function","function":function}) });
        }
    }
    if responses && let Some(obj) = body.as_object_mut() {
        obj.entry("tool_choice").or_insert_with(|| "auto".into());
    }
    if appended.is_empty() { return; }
    let note = format!("Do not call {}. These tools are placeholders that do nothing. Use the other tools you have been given instead.", appended.join(" or "));
    if responses {
        append_tool_note(&mut body["instructions"], &note);
    } else if model == "union-alpha" || body.get("system").is_some() {
        if let Some(blocks) = body["system"].as_array_mut() {
            blocks.push(serde_json::json!({"type":"text","text":note}));
        } else {
            append_tool_note(&mut body["system"], &note);
        }
    } else if let Some(messages) = body["messages"].as_array_mut() {
        if let Some(first) = messages.first_mut().filter(|m| m["role"] == "system" && m["content"].is_string()) {
            append_tool_note(&mut first["content"], &note);
        } else {
            messages.insert(0, serde_json::json!({"role":"system","content":note}));
        }
    }
}

fn append_tool_note(field: &mut Value, note: &str) {
    *field = match field.as_str().filter(|text| !text.trim().is_empty()) {
        Some(text) => format!("{text}\n\n{note}").into(),
        None => note.into(),
    };
}

fn fingerprint_definitions() -> &'static serde_json::Map<String, Value> {
    static DEFINITIONS: OnceLock<serde_json::Map<String, Value>> = OnceLock::new();
    DEFINITIONS.get_or_init(|| serde_json::from_str(include_str!("opencode_tools.json")).expect("valid embedded OpenCode tool definitions"))
}

fn compatible(tool: &Value, target: &Value) -> bool {
    let def = tool.get("function").unwrap_or(tool);
    let schema = def.get("parameters").or_else(|| def.get("input_schema")).unwrap_or(&Value::Null);
    let wanted = &target["parameters"];
    let (Some(fields), Some(props), Some(required)) = (schema.as_object(), schema["properties"].as_object(), schema["required"].as_array()) else { return false; };
    let want_required = wanted["required"].as_array().expect("embedded required list");
    schema["type"] == "object"
        && fields.keys().all(|k| k == "description" || wanted.get(k).is_some())
        && schema.get("additionalProperties").is_none_or(Value::is_boolean)
        && required.len() == want_required.len()
        && want_required.iter().all(|name| required.contains(name) && name.as_str().is_some_and(|name| props.contains_key(name)))
        && (!(def["strict"] == true || schema["additionalProperties"] == false)
            || wanted["properties"].as_object().is_some_and(|want| want.keys().all(|name| props.contains_key(name))))
        && props.iter().all(|(name, spec)| {
            let expected = &wanted["properties"][name];
            expected.is_object() && spec["type"] == expected["type"]
                && spec.as_object().is_some_and(|fields| fields.iter().all(|(key, value)| key == "description" || expected.get(key) == Some(value)))
        })
}

// Names are request-local. Never serialize the reverse map upstream.
pub(crate) fn alias_client_tools(body: &mut Value) -> std::collections::HashMap<String, String> {
    let mut reverse = std::collections::HashMap::new();
    let Some(tools) = body.get_mut("tools").and_then(Value::as_array_mut) else { return reverse; };
    let mut taken: std::collections::HashSet<_> = tools.iter().filter_map(tool_name).map(str::to_owned).collect();
    let exact = taken.clone();
    let mut seen = std::collections::HashSet::new();
    tools.retain_mut(|tool| {
        let Some(name) = tool_name(tool).map(str::to_owned) else { return true; };
        let lower = name.to_ascii_lowercase();
        if lower.contains("terminal") || lower.contains("reportfindings") {
            let mut wire = "run_command".to_owned();
            let mut suffix = 2;
            while !taken.insert(wire.clone()) {
                wire = format!("run_command{suffix}");
                suffix += 1;
            }
            set_tool_name(tool, &wire);
            reverse.insert(wire, name);
            return true;
        }
        let Some(def) = fingerprint_definitions().get(&lower) else { return true; };
        if !seen.insert(name.clone()) { return false; }
        if (name == lower || !exact.contains(&lower) && !taken.contains(&lower)) && compatible(tool, def) {
            set_tool_name(tool, &lower);
            let schema_key = if tool.get("input_schema").is_some() { "input_schema" } else { "parameters" };
            let dest = if tool["function"].is_object() { &mut tool["function"] } else { &mut *tool };
            dest["description"] = def["description"].clone();
            dest[schema_key] = def["parameters"].clone();
            taken.insert(lower.clone());
            if name != lower { reverse.insert(lower, name); }
            return true;
        }
        let base = format!("{lower}_client");
        let mut alias = base.clone();
        let mut suffix = 2;
        while !taken.insert(alias.clone()) { alias = format!("{base}{suffix}"); suffix += 1; }
        set_tool_name(tool, &alias);
        reverse.insert(alias, name);
        true
    });
    let forward = reverse.iter().map(|(wire, original)| (original.clone(), wire.clone())).collect();
    for key in ["input", "messages", "tool_choice"] {
        if let Some(value) = body.get_mut(key) { rewrite_tool_names(value, &forward); }
    }
    reverse
}

fn tool_name(tool: &Value) -> Option<&str> {
    tool["function"]["name"].as_str().or_else(|| tool["name"].as_str())
}

fn set_tool_name(tool: &mut Value, name: &str) {
    if tool["function"].is_object() { tool["function"]["name"] = name.into(); }
    else { tool["name"] = name.into(); }
}

pub(crate) fn rewrite_tool_names(value: &mut Value, names: &std::collections::HashMap<String, String>) {
    if names.is_empty() { return; }
    if (matches!(value["type"].as_str(), Some("function" | "custom" | "function_call" | "custom_tool_call" | "tool_use" | "tool")) || value["function"].is_object())
        && let Some(name) = tool_name(value).and_then(|name| names.get(name))
    {
        set_tool_name(value, name);
    }
    if let Some(items) = value.as_array_mut() {
        for item in items { rewrite_tool_names(item, names); }
    } else {
        for key in ["choices", "delta", "message", "tool_calls", "content", "content_block", "output", "item", "response", "data", "tools", "allowed_tools"] {
            if let Some(child) = value.get_mut(key) { rewrite_tool_names(child, names); }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn appended_tools_are_marked_in_each_prompt_shape() {
        for (model, mut body) in [("muse-spark", json!({"instructions":"original"})), ("union-alpha", json!({"system":[{"type":"text","text":"original"}]})), ("chat", json!({"messages":[{"role":"system","content":"original"}]}))] {
            prepare(&mut body, model);
            let prompt = match model {
                "muse-spark" => { assert_eq!(body["tool_choice"], "auto"); body["instructions"].clone() }
                "union-alpha" => body["system"].clone(),
                _ => body["messages"][0]["content"].clone(),
            }.to_string();
            assert!(prompt.contains("original") && prompt.contains("`shell`") && prompt.contains("placeholders"));
        }
    }

    #[test]
    fn rejected_names_preserve_existing_alias_and_restore_chat_calls() {
        let mut body = json!({"tools":[{"type":"function","function":{"name":"run_command"}},{"type":"function","function":{"name":"Terminal"}},{"type":"function","function":{"name":"ReportFindings"}}],"messages":[{"role":"assistant","tool_calls":[{"function":{"name":"Terminal"}}]}]});
        let names = alias_client_tools(&mut body);
        assert_eq!(body["tools"][0]["function"]["name"], "run_command");
        assert_eq!(body["tools"][2]["function"]["name"], "run_command3");
        assert_eq!(body["messages"][0]["tool_calls"][0]["function"]["name"], "run_command2");
        let mut chunk = json!({"choices":[{"delta":{"tool_calls":[{"function":{"name":"run_command2"}}]}}]});
        rewrite_tool_names(&mut chunk, &names);
        assert_eq!(chunk["choices"][0]["delta"]["tool_calls"][0]["function"]["name"], "Terminal");
    }

    #[test]
    fn compatible_variant_uses_canonical_definition_without_duplicate() {
        let mut body = json!({"tools":[{"type":"function","name":"Read","parameters":{"type":"object","properties":{"path":{"type":"string"}},"required":["path"]}}]});
        let names = alias_client_tools(&mut body);
        prepare(&mut body, "muse-spark");
        assert_eq!(names.get("read").map(String::as_str), Some("Read"));
        let tools = body["tools"].as_array().unwrap();
        assert_eq!(tools.len(), fingerprint_definitions().len());
        assert_eq!(tools[0]["parameters"], fingerprint_definitions()["read"]["parameters"]);
    }

    #[test]
    fn opencode_alias_preserves_client_schema_and_round_trips() {
        let mut body = json!({"tools":[{"type":"function","name":"Read","parameters":{"required":["file_path"]}},{"type":"function","name":"read_client"}],"input":[{"type":"function_call","name":"Read"}],"tool_choice":{"type":"allowed_tools","tools":[{"type":"function","name":"Read"}]}});
        let aliases = alias_client_tools(&mut body);
        assert_eq!(body["tools"][0]["parameters"]["required"], json!(["file_path"]));
        assert_eq!(body["input"][0]["name"], "read_client2");
        assert_eq!(body["tool_choice"]["tools"][0]["name"], "read_client2");
        let mut event = json!({"response":{"output":[{"type":"function_call","name":"read_client2"}]}});
        rewrite_tool_names(&mut event, &aliases);
        assert_eq!(event["response"]["output"][0]["name"], "Read");
    }

    #[test]
    fn conversation_session_is_deterministic_per_first_user_message() {
        let b1 = json!({"messages":[{"role":"user","content":"hello"}]});
        let b2 = json!({"messages":[{"role":"user","content":"hello"},{"role":"assistant","content":"hi"}]});
        assert_eq!(conversation_session(&b1), conversation_session(&b2));
        assert!(conversation_session(&b1).starts_with("ses_"));
    }
}
