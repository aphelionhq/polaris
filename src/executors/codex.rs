/// Upstream open-sse/config/codexInstructions.js, verbatim.
const CODEX_DEFAULT_INSTRUCTIONS: &str = include_str!("codex_default_instructions.txt");
use serde_json::{Map, Value, json};
use std::collections::HashSet;

pub(crate) const CODEX_CLI_VERSION: &str = "0.177.1";

const RESPONSES_API_ALLOWLIST: &[&str] = &[
    "model",
    "input",
    "instructions",
    "tools",
    "tool_choice",
    "stream",
    "store",
    "reasoning",
    "service_tier",
    "include",
    "prompt_cache_key",
    "client_metadata",
    "text",
    "parallel_tool_calls",
];

const CODEX_HOSTED_TOOL_TYPES: &[&str] = &[
    "image_generation",
    "web_search",
    "web_search_preview",
    "file_search",
    "computer",
    "computer_use_preview",
    "code_interpreter",
    "mcp",
    "local_shell",
    "tool_search",
    "custom",
];

fn is_server_id(s: &str) -> bool {
    s.starts_with("rs_")
        || s.starts_with("fc_")
        || s.starts_with("resp_")
        || s.starts_with("msg_")
}

pub fn convert_system_to_developer_role(body: &mut Map<String, Value>) {
    let Some(input) = body.get_mut("input").and_then(Value::as_array_mut) else {
        return;
    };
    for item in input {
        let Some(obj) = item.as_object_mut() else {
            continue;
        };
        let is_msg = obj
            .get("type")
            .and_then(Value::as_str)
            .map(|t| t == "message")
            .unwrap_or(true);
        if is_msg && obj.get("role").and_then(Value::as_str) == Some("system") {
            obj.insert("role".into(), json!("developer"));
        }
    }
}

pub fn strip_stored_item_references(body: &mut Map<String, Value>) {
    let Some(input) = body.get_mut("input").and_then(Value::as_array_mut) else {
        return;
    };
    input.retain_mut(|item| {
        if let Some(s) = item.as_str() {
            return !is_server_id(s);
        }
        if let Some(obj) = item.as_object_mut() {
            if obj.get("type").and_then(Value::as_str) == Some("item_reference") {
                return false;
            }
            if let Some(id) = obj.get("id").and_then(Value::as_str)
                && is_server_id(id)
            {
                obj.remove("id");
            }
        }
        true
    });
}

fn has_unicode_property_escape(pattern: &str) -> bool {
    let bytes = pattern.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            let mut slashes = 0usize;
            while i + slashes < bytes.len() && bytes[i + slashes] == b'\\' {
                slashes += 1;
            }
            let after = i + slashes;
            if slashes % 2 == 1
                && after + 1 < bytes.len()
                && matches!(bytes[after], b'p' | b'P')
                && bytes[after + 1] == b'{'
            {
                return true;
            }
            i = after + 1;
        } else {
            i += 1;
        }
    }
    false
}

fn has_lookaround(pattern: &str) -> bool {
    let bytes = pattern.as_bytes();
    let mut i = 0usize;
    let mut in_char_class = false;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' {
            i += 2;
            continue;
        }
        if b == b'[' {
            in_char_class = true;
            i += 1;
            continue;
        }
        if b == b']' && in_char_class {
            in_char_class = false;
            i += 1;
            continue;
        }
        if !in_char_class && b == b'(' && bytes.get(i + 1) == Some(&b'?') {
            if matches!(bytes.get(i + 2), Some(b'=' | b'!')) {
                return true;
            }
            if bytes.get(i + 2) == Some(&b'<') && matches!(bytes.get(i + 3), Some(b'=' | b'!')) {
                return true;
            }
        }
        i += 1;
    }
    false
}

pub fn strip_codex_unsupported_constraints(node: &mut Value) {
    match node {
        Value::Array(arr) => {
            for item in arr {
                strip_codex_unsupported_constraints(item);
            }
        }
        Value::Object(obj) => {
            if let Some(pat) = obj.get("pattern").and_then(Value::as_str)
                && (has_unicode_property_escape(pat) || has_lookaround(pat))
            {
                obj.remove("pattern");
            }
            obj.remove("uniqueItems");

            for key in ["properties", "$defs", "definitions"] {
                if let Some(Value::Object(sub_map)) = obj.get_mut(key) {
                    for v in sub_map.values_mut() {
                        strip_codex_unsupported_constraints(v);
                    }
                }
            }
            for (k, v) in obj.iter_mut() {
                if matches!(k.as_str(), "properties" | "$defs" | "definitions" | "default" | "enum") {
                    continue;
                }
                strip_codex_unsupported_constraints(v);
            }
        }
        _ => {}
    }
}

pub fn normalize_codex_tools(body: &mut Map<String, Value>) {
    let mut valid_names = HashSet::new();
    if let Some(tools) = body.get_mut("tools").and_then(Value::as_array_mut) {
        let mut out = Vec::with_capacity(tools.len());
        for tool in tools.drain(..) {
            let Some(mut obj) = tool.as_object().cloned() else {
                continue;
            };
            let tool_type = obj.get("type").and_then(Value::as_str).unwrap_or("");
            if tool_type == "namespace" {
                if let Some(sub) = obj.get_mut("tools").and_then(Value::as_array_mut) {
                    for st in sub {
                        if let Some(name) = st.get("name").and_then(Value::as_str) {
                            let trimmed = name.trim();
                            if !trimmed.is_empty() {
                                valid_names.insert(trimmed.chars().take(128).collect::<String>());
                            }
                        }
                        if let Some(params) = st.get_mut("parameters") {
                            strip_codex_unsupported_constraints(params);
                        }
                    }
                }
                out.push(Value::Object(obj));
                continue;
            }
            if tool_type != "function" {
                if CODEX_HOSTED_TOOL_TYPES.contains(&tool_type) {
                    out.push(Value::Object(obj));
                }
                continue;
            }
            let fn_obj = obj.get("function").and_then(Value::as_object).cloned();
            let raw_name = obj
                .get("name")
                .and_then(Value::as_str)
                .or_else(|| fn_obj.as_ref()?.get("name").and_then(Value::as_str))
                .unwrap_or("")
                .trim();
            if raw_name.is_empty() {
                continue;
            }
            let name: String = raw_name.chars().take(128).collect();
            let description = obj
                .get("description")
                .and_then(Value::as_str)
                .or_else(|| fn_obj.as_ref()?.get("description").and_then(Value::as_str))
                .map(str::to_string);
            let mut parameters = obj
                .get("parameters")
                .and_then(Value::as_object)
                .cloned()
                .or_else(|| fn_obj.as_ref()?.get("parameters").and_then(Value::as_object).cloned())
                .map(Value::Object)
                .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
            strip_codex_unsupported_constraints(&mut parameters);
            let strict = obj
                .get("strict")
                .and_then(Value::as_bool)
                .or_else(|| fn_obj.as_ref()?.get("strict").and_then(Value::as_bool));

            let mut flat = Map::new();
            flat.insert("type".into(), json!("function"));
            flat.insert("name".into(), json!(name));
            if let Some(desc) = description
                && !desc.is_empty()
            {
                flat.insert("description".into(), json!(desc));
            }
            flat.insert("parameters".into(), parameters);
            if let Some(s) = strict {
                flat.insert("strict".into(), json!(s));
            }
            valid_names.insert(name);
            out.push(Value::Object(flat));
        }
        *tools = out;
    }

    if let Some(tc) = body.get("tool_choice").and_then(Value::as_object)
        && tc.get("type").and_then(Value::as_str) == Some("function")
    {
        let name = tc.get("name").and_then(Value::as_str).unwrap_or("").trim();
        if name.is_empty() || !valid_names.contains(name) {
            body.remove("tool_choice");
        }
    }
}

pub const CODEX_SSE_BOOTSTRAP_MAX_EVENTS: usize = 16;
const CODEX_SSE_BOOTSTRAP_MAX_WAIT_MS: u64 = 4 * 60 * 1000;
const CODEX_SSE_PEEK_BYTES: usize = 2 * 1024 * 1024;
const CODEX_MODEL_CAPACITY_MESSAGE: &str = "Selected model is at capacity";

const CODEX_SSE_HANDSHAKE_TYPES: &[&str] = &[
    "response.created",
    "response.in_progress",
    "response.metadata",
    "codex.rate_limits",
    "codex.response.metadata",
];
const CODEX_SSE_HEARTBEAT_TYPES: &[&str] = &["keepalive"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BootstrapFrameKind {
    InvalidReasoning,
    Comment,
    Heartbeat,
    Handshake,
    Overload { matched: String, message: String },
    Terminal,
    Output,
}

pub enum CodexPeekResult {
    Overload { message: String, account_fallback: bool },
    Timeout(String),
    Stream { buffered: Vec<u8>, response: reqwest::Response },
    /// The provider refused encrypted reasoning before producing output.
    InvalidReasoning,
    Error(String),
}

pub const INVALID_REASONING: &str = "invalid_encrypted_content";

/// True when an error body says encrypted reasoning belongs elsewhere or cannot be read.
pub fn rejected_reasoning(error: &Value) -> bool {
    if error["code"] == INVALID_REASONING { return true; }
    let Some(message) = error.as_str().or_else(|| error["message"].as_str()) else { return false };
    let message: String = message.chars().take(2000).collect::<String>().to_ascii_lowercase();
    ["encrypted content", "encrypted_content"].iter().filter_map(|p| message.find(p).map(|at| &message[at + p.len()..])).any(|rest| {
        ["could not be verified", "could not be decrypted", "was not issued to this caller"].iter()
            .any(|p| rest.find(p).is_some_and(|at| at <= 200))
    })
}

pub fn split_sse_frames(pending: &mut String, decoded: &str) -> Vec<String> {
    pending.push_str(decoded);
    let tail_cr = pending.ends_with('\r');
    let body = if tail_cr {
        &pending[..pending.len() - 1]
    } else {
        pending.as_str()
    };
    let normalized = body.replace("\r\n", "\n").replace('\r', "\n");
    let mut parts: Vec<String> = normalized.split("\n\n").map(str::to_owned).collect();
    let last = parts.pop().unwrap_or_default();
    *pending = if tail_cr { format!("{last}\r") } else { last };
    parts
}

const CODEX_OVERLOAD_PATTERNS: &[&str] = &[
    "selected model is at capacity",
    "model_at_capacity",
    "server_is_overloaded",
    "service_unavailable_error",
    "servers are currently overloaded",
    "currently overloaded",
    "server is overloaded",
    "temporarily overloaded",
    "system is overloaded",
];

fn codex_overload_pattern(error_body: Option<&Value>) -> Option<String> {
    let eb = error_body?;
    if let Some(s) = eb.as_str() {
        let lower = s.to_ascii_lowercase();
        for p in CODEX_OVERLOAD_PATTERNS {
            if lower.contains(p) {
                return Some((*p).to_owned());
            }
        }
        return None;
    }
    let typ = eb.get("type").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
    let code = eb.get("code").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
    if typ == "service_unavailable_error" || code == "server_is_overloaded" {
        return Some(if !code.is_empty() { code } else { typ });
    }
    if typ == "rate_limit_error" || code == "rate_limit_exceeded" {
        return Some(if !code.is_empty() { code } else { typ });
    }
    let msg = eb.get("message").and_then(Value::as_str).unwrap_or("");
    let combined = format!("{typ} {code} {msg}").to_ascii_lowercase();
    if code == "server_error" && combined.contains("overloaded") {
        return Some("server_is_overloaded".to_owned());
    }
    for p in CODEX_OVERLOAD_PATTERNS {
        if combined.contains(p) {
            return Some((*p).to_owned());
        }
    }
    None
}

pub fn classify_bootstrap_frame(frame: &str) -> BootstrapFrameKind {
    let normalized = frame.replace("\r\n", "\n").replace('\r', "\n");
    let mut data_lines = Vec::new();
    let mut header_event = "";
    for line in normalized.split('\n') {
        if let Some(rest) = line.strip_prefix("data:") {
            data_lines.push(rest.trim_start());
        } else if let Some(rest) = line.strip_prefix("event:") {
            header_event = rest.trim();
        }
    }
    if data_lines.is_empty() {
        return BootstrapFrameKind::Comment;
    }
    let data = data_lines.join("\n");
    if data.trim().is_empty() {
        return BootstrapFrameKind::Comment;
    }
    let Ok(payload) = serde_json::from_str::<Value>(&data) else {
        return BootstrapFrameKind::Output;
    };
    let event_type = if !header_event.is_empty() {
        header_event
    } else {
        payload.get("type").and_then(Value::as_str).unwrap_or("")
    };
    let error_body = if event_type == "response.failed" {
        payload
            .get("response")
            .and_then(|r| r.get("error"))
            .or_else(|| payload.get("error"))
    } else {
        payload
            .get("error")
            .or_else(|| (payload.get("type").and_then(Value::as_str) == Some("error")).then_some(&payload))
    };
    if error_body.is_some_and(rejected_reasoning) {
        return BootstrapFrameKind::InvalidReasoning;
    }
    if error_body.is_some() || event_type == "error" || event_type == "response.failed" {
        if let Some(matched) = codex_overload_pattern(error_body) {
            let message = error_body
                .and_then(|eb| {
                    eb.as_str()
                        .map(str::to_owned)
                        .or_else(|| eb.get("message").and_then(Value::as_str).map(str::to_owned))
                })
                .filter(|m| !m.trim().is_empty())
                .unwrap_or_else(|| matched.clone());
            return BootstrapFrameKind::Overload { matched, message };
        }
        return BootstrapFrameKind::Terminal;
    }
    if CODEX_SSE_HANDSHAKE_TYPES.contains(&event_type) {
        return BootstrapFrameKind::Handshake;
    }
    if CODEX_SSE_HEARTBEAT_TYPES.contains(&event_type) {
        return BootstrapFrameKind::Heartbeat;
    }
    BootstrapFrameKind::Output
}

pub(crate) async fn peek_startup_overload(
    mut response: reqwest::Response,
    buffers_json: bool,
) -> CodexPeekResult {
    let mut buffered = Vec::new();
    let mut pending = String::new();
    let mut utf8_tail: Vec<u8> = Vec::new();
    let mut buffered_handshakes = 0usize;
    let started = std::time::Instant::now();
    let idle = std::time::Duration::from_millis(crate::config::responses_json_idle_timeout_ms());

    while buffered.len() < CODEX_SSE_PEEK_BYTES {
        let next = if buffers_json {
            match tokio::time::timeout(idle, response.chunk()).await {
                Ok(r) => r,
                Err(_) => {
                    return CodexPeekResult::Timeout(
                        "Upstream Responses stream stalled while preparing JSON".to_owned(),
                    );
                }
            }
        } else {
            response.chunk().await
        };
        match next {
            Ok(Some(chunk)) => {
                if chunk.is_empty() {
                    continue;
                }
                buffered.extend_from_slice(&chunk);
                utf8_tail.extend_from_slice(&chunk);
                let decoded = match std::str::from_utf8(&utf8_tail) {
                    Ok(s) => {
                        let out = s.to_owned();
                        utf8_tail.clear();
                        out
                    }
                    Err(e) => {
                        let valid_up_to = e.valid_up_to();
                        if e.error_len().is_none() {
                            let out = String::from_utf8_lossy(&utf8_tail[..valid_up_to]).into_owned();
                            utf8_tail.drain(..valid_up_to);
                            out
                        } else {
                            let out = String::from_utf8_lossy(&utf8_tail).into_owned();
                            utf8_tail.clear();
                            out
                        }
                    }
                };
                let mut release = false;
                for frame in split_sse_frames(&mut pending, &decoded) {
                    if frame.trim().is_empty() {
                        continue;
                    }
                    match classify_bootstrap_frame(&frame) {
                        BootstrapFrameKind::Overload { matched, message } => {
                            let account_fallback = matches!(
                                matched.as_str(),
                                "selected model is at capacity" | "model_at_capacity"
                            );
                            return CodexPeekResult::Overload {
                                message: if message.is_empty() {
                                    CODEX_MODEL_CAPACITY_MESSAGE.to_owned()
                                } else {
                                    message
                                },
                                account_fallback,
                            };
                        }
                        BootstrapFrameKind::InvalidReasoning => return CodexPeekResult::InvalidReasoning,
                        BootstrapFrameKind::Comment | BootstrapFrameKind::Heartbeat => {
                            if started.elapsed().as_millis() as u64 >= CODEX_SSE_BOOTSTRAP_MAX_WAIT_MS {
                                release = true;
                                break;
                            }
                        }
                        BootstrapFrameKind::Handshake => {
                            buffered_handshakes += 1;
                            if buffered_handshakes > CODEX_SSE_BOOTSTRAP_MAX_EVENTS
                                || started.elapsed().as_millis() as u64 >= CODEX_SSE_BOOTSTRAP_MAX_WAIT_MS
                            {
                                release = true;
                                break;
                            }
                        }
                        BootstrapFrameKind::Terminal | BootstrapFrameKind::Output => {
                            release = true;
                            break;
                        }
                    }
                }
                if release {
                    break;
                }
            }
            Ok(None) => {
                if matches!(classify_bootstrap_frame(&pending), BootstrapFrameKind::InvalidReasoning) {
                    return CodexPeekResult::InvalidReasoning;
                }
                if !pending.trim().is_empty()
                    && let BootstrapFrameKind::Overload { matched, message } =
                        classify_bootstrap_frame(&pending)
                {
                    let account_fallback = matches!(
                        matched.as_str(),
                        "selected model is at capacity" | "model_at_capacity"
                    );
                    return CodexPeekResult::Overload {
                        message: if message.is_empty() {
                            CODEX_MODEL_CAPACITY_MESSAGE.to_owned()
                        } else {
                            message
                        },
                        account_fallback,
                    };
                }
                break;
            }
            Err(e) => return CodexPeekResult::Error(e.to_string()),
        }
    }

    CodexPeekResult::Stream { buffered, response }
}

pub fn prepare(
    body: &mut Value,
    provider_specific_data: Option<&Value>,
) -> anyhow::Result<Vec<(&'static str, String)>> {
    let obj = body
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("Codex request body must be an object"))?;

    convert_system_to_developer_role(obj);
    strip_stored_item_references(obj);
    normalize_codex_tools(obj);

    let model = obj.get("model").and_then(Value::as_str).unwrap_or("").to_owned();
    // ponytail: use ordinary Responses for 6.1 Sol until upstream Lite tool arguments are reliable.
    let lite = matches!(model.split('[').next().unwrap_or(""), "gpt-6.3-astra" | "gpt-6.1-terra" | "gpt-6-sol" | "gpt-6-luna")
        && !obj.get("tools").and_then(Value::as_array).is_some_and(|tools| tools.iter().any(|t| t["type"] == "web_search"));
    let session_body = Value::Object(obj.clone());
    let session = crate::services::systemone_router::client_session_id(&Default::default(), &session_body)
        .or_else(|| provider_specific_data.and_then(|d| d.get("workspaceId").or_else(|| d.get("connectionId"))).and_then(Value::as_str).map(str::to_owned))
        .unwrap_or_else(|| crate::services::systemone_router::session_id(&Default::default(), &session_body));
    obj.entry("prompt_cache_key").or_insert_with(|| json!(session));

    obj.insert("stream".into(), json!(true));
    obj.insert("store".into(), json!(false));
    if lite {
        // codex.js: blank instructions fall back to CODEX_DEFAULT_INSTRUCTIONS in the lite prefix.
        let instructions = Some(obj.get("instructions").and_then(Value::as_str).filter(|s| !s.trim().is_empty()).unwrap_or(CODEX_DEFAULT_INSTRUCTIONS).to_owned());
        let tools = obj.get("tools").and_then(Value::as_array).cloned().unwrap_or_default();
        let input = obj.entry("input").or_insert_with(|| json!([]));
        if let Some(input) = input.as_array_mut() {
            if !input.iter().any(|item| item["type"] == "additional_tools") {
                if let Some(text) = instructions { input.insert(0, json!({"type":"message","role":"developer","content":[{"type":"input_text","text":text}]})); }
                input.insert(0, json!({"type":"additional_tools","role":"developer","tools":tools}));
            }
        }
        obj.insert("instructions".into(), json!(""));
        obj.insert("tools".into(), Value::Null);
        obj.entry("tool_choice").or_insert_with(|| json!("auto"));
        obj.insert("parallel_tool_calls".into(), json!(false));
        let reasoning = obj.entry("reasoning").or_insert_with(|| json!({"effort":"medium"}));
        if let Some(reasoning) = reasoning.as_object_mut() {
            reasoning.entry("effort").or_insert_with(|| json!("medium"));
            reasoning.insert("context".into(), json!("all_turns"));
        }
    } else {
        if obj.get("instructions").and_then(Value::as_str).is_none_or(|s| s.trim().is_empty()) {
            obj.insert("instructions".into(), json!(CODEX_DEFAULT_INSTRUCTIONS));
        }
    }

    if let Some(reasoning) = obj.get_mut("reasoning").and_then(Value::as_object_mut)
        && reasoning.get("effort").and_then(Value::as_str) == Some("persistent")
    {
        if matches!(model.as_str(), "gpt-6.3-astra" | "gpt-6.3-astra[1m]") {
            reasoning.insert("effort".into(), json!("disabled"));
        } else {
            reasoning.remove("effort");
        }
    }

    // ponytail: gpt-6.2 rejects none/minimal (400 "Supported values are: low..max"); clamp to low.
    // Extend the prefix list if other models start rejecting them too.
    if model.starts_with("gpt-6.2")
        && let Some(effort) = obj.get_mut("reasoning").and_then(|r| r.get_mut("effort"))
        && matches!(effort.as_str(), Some("none" | "minimal"))
    {
        *effort = json!("low");
    }

    if obj.get("reasoning").is_some_and(Value::is_object) {
        let include = obj
            .entry("include")
            .or_insert_with(|| json!([]))
            .as_array_mut();
        if let Some(arr) = include
            && !arr
                .iter()
                .any(|v| v.as_str() == Some("reasoning.encrypted_content"))
        {
            arr.push(json!("reasoning.encrypted_content"));
        }
    }

    obj.retain(|k, _| RESPONSES_API_ALLOWLIST.contains(&k.as_str()));

    let mut headers = vec![
        ("originator", "codex_cli_rs".to_string()),
        ("session_id", session),
        ("user-agent", format!("codex_cli_rs/{CODEX_CLI_VERSION}")),
        ("version", CODEX_CLI_VERSION.to_string()),
        ("accept-language", "*".to_string()),
        ("sec-fetch-mode", "cors".to_string()),
    ];
    if lite { headers.push(("x-openai-internal-codex-responses-lite", "true".to_string())); }
    if let Some(account_id) = provider_specific_data.and_then(|d| {
        d.get("workspaceId")
            .or_else(|| d.get("chatgptAccountId"))
            .or_else(|| d.get("accountId"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    }) {
        headers.push(("ChatGPT-Account-ID", account_id.to_string()));
    }
    Ok(headers)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_identity_matches_upstream_for_standard_and_lite_requests() {
        for model in ["gpt-6.1-sol", "gpt-6.1-terra", "gpt-6-astra"] {
            let mut body = json!({"model": model, "input": []});
            let headers = prepare(&mut body, None).unwrap();
            for (key, expected) in [
                ("originator", "codex_cli_rs"),
                ("version", "0.177.1"),
                ("user-agent", "codex_cli_rs/0.177.1"),
            ] {
                let values: Vec<_> = headers.iter()
                    .filter(|(name, _)| *name == key)
                    .map(|(_, value)| value.as_str())
                    .collect();
                assert_eq!(values, [expected], "{model}: {key}");
            }
        }
    }

    #[test]
    fn sol_uses_ordinary_responses_to_avoid_lite_argument_corruption() {
        let mut body = json!({"model":"gpt-6.1-sol","instructions":"policy","input":[],"tools":[{"type":"function","name":"skill_view","parameters":{"type":"object"}}]});
        let headers = prepare(&mut body, None).unwrap();
        assert_eq!(body["instructions"], "policy");
        assert_eq!(body["tools"][0]["name"], "skill_view");
        assert!(!headers.iter().any(|(key, _)| *key == "x-openai-internal-codex-responses-lite"));
    }

    #[test]
    fn persistent_effort_is_only_sent_for_astra() {
        for model in ["gpt-6.3-astra", "gpt-6.3-astra[1m]", "gpt-6.1-terra"] {
            let mut body = json!({"model":model,"input":[],"reasoning":{"effort":"persistent"}});
            prepare(&mut body, None).unwrap();
            assert_eq!(body["reasoning"]["effort"].as_str(), model.starts_with("gpt-6.3-astra").then_some("disabled"));
        }
    }

    #[test]
    fn gpt_6_2_clamps_unsupported_low_efforts() {
        for (model, effort, want) in [("gpt-6.2-sol", "none", "low"), ("gpt-6.2-sol", "minimal", "low"), ("gpt-6.2-sol", "xhigh", "xhigh"), ("gpt-6.1-sol", "minimal", "minimal")] {
            let mut body = json!({"model":model,"input":[],"reasoning":{"effort":effort}});
            prepare(&mut body, None).unwrap();
            assert_eq!(body["reasoning"]["effort"], want, "{model} {effort}");
        }
    }

    #[test]
    fn lite_wire_request_matches_codex_cli() {
        let mut body = json!({"model":"gpt-6.1-terra","instructions":"policy", "input":[{"type":"message","role":"user","content":[{"type":"input_text","text":"pong"}]}]});
        let headers = prepare(&mut body, None).unwrap();
        assert_eq!(body["input"][0], json!({"type":"additional_tools","role":"developer","tools":[]}));
        assert_eq!(body["input"][1], json!({"type":"message","role":"developer","content":[{"type":"input_text","text":"policy"}]}));
        assert_eq!(body["instructions"], "");
        assert_eq!(body["tools"], Value::Null);
        assert_eq!(body["tool_choice"], "auto");
        assert_eq!(body["parallel_tool_calls"], false);
        assert_eq!(body["reasoning"], json!({"effort":"medium","context":"all_turns"}));
        assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));
        assert!(headers.iter().any(|(k,v)| *k == "session_id" && body["prompt_cache_key"] == *v));
        assert!(headers.iter().any(|(k,v)| *k == "x-openai-internal-codex-responses-lite" && v == "true"));
        assert!(headers.iter().any(|(k,v)| *k == "user-agent" && v == "codex_cli_rs/0.177.1"));
    }

    #[test]
    fn codex_prepare_shapes_input_tools_and_headers() {
        let mut body = json!({
            "model": "gpt-5.3-codex",
            "input": [
                {"role": "system", "content": "Be concise"},
                {"id": "rs_123", "role": "user", "content": "Hi"},
                {"type": "item_reference", "id": "fc_456"},
                "msg_789"
            ],
            "tools": [
                {"type": "function", "function": {"name": "read_file", "description": "Read", "parameters": {"type": "object"}, "strict": true}},
                {"type": "web_search"}
            ],
            "tool_choice": {"type": "function", "name": "missing_tool"},
            "temperature": 0.5,
            "reasoning": {"effort": "high"}
        });
        let psd = json!({"chatgptAccountId": "acct_42"});
        let headers = prepare(&mut body, Some(&psd)).unwrap();

        assert_eq!(body["stream"], true);
        assert_eq!(body["store"], false);
        assert_eq!(body["instructions"], CODEX_DEFAULT_INSTRUCTIONS);
        assert!(body.get("temperature").is_none());
        assert!(body.get("tool_choice").is_none());
        assert_eq!(body["input"].as_array().unwrap().len(), 2);
        assert_eq!(body["input"][0]["role"], "developer");
        assert!(body["input"][1].get("id").is_none());
        assert_eq!(body["tools"][0]["name"], "read_file");
        assert!(body["tools"][0].get("function").is_none());
        assert_eq!(body["tools"][1]["type"], "web_search");
        assert_eq!(body["include"][0], "reasoning.encrypted_content");
        assert!(headers.iter().any(|(k, v)| *k == "originator" && v == "codex_cli_rs"));
        assert!(headers.iter().any(|(k, v)| *k == "ChatGPT-Account-ID" && v == "acct_42"));
    }

    #[test]
    fn bootstrap_classifier_separates_handshake_overload_terminal_and_output() {
        assert_eq!(
            classify_bootstrap_frame(": keepalive\n"),
            BootstrapFrameKind::Comment
        );
        assert_eq!(
            classify_bootstrap_frame("event: keepalive\ndata: {\"type\":\"keepalive\"}"),
            BootstrapFrameKind::Heartbeat
        );
        assert_eq!(
            classify_bootstrap_frame("event: response.created\ndata: {\"type\":\"response.created\"}"),
            BootstrapFrameKind::Handshake
        );
        assert!(matches!(
            classify_bootstrap_frame("data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"code\":\"server_is_overloaded\",\"message\":\"busy\"}}}"),
            BootstrapFrameKind::Overload { .. }
        ));
        assert_eq!(
            classify_bootstrap_frame("data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"code\":\"invalid_request\",\"message\":\"bad\"}}}"),
            BootstrapFrameKind::Terminal
        );
        assert_eq!(
            classify_bootstrap_frame("event: response.output_text.delta\ndata: {\"delta\":\"hi\"}"),
            BootstrapFrameKind::Output
        );

        let mut pending = String::new();
        let f1 = split_sse_frames(&mut pending, "data: 1\n\r\ndata: 2\r");
        assert_eq!(f1, vec!["data: 1"]);
        assert_eq!(pending, "data: 2\r");
    }

    #[tokio::test]
    async fn peek_startup_overload_holds_handshake_including_response_metadata() {
        let sse = "event: response.metadata\ndata: {\"type\":\"response.metadata\"}\n\nevent: response.failed\ndata: {\"type\":\"response.failed\",\"response\":{\"error\":{\"code\":\"model_at_capacity\",\"message\":\"Selected model is at capacity\"}}}\n\n";
        let resp = reqwest::Response::from(
            axum::http::Response::builder()
                .status(200)
                .header("content-type", "text/event-stream")
                .body(reqwest::Body::from(sse))
                .unwrap(),
        );
        assert!(matches!(
            peek_startup_overload(resp, false).await,
            CodexPeekResult::Overload { account_fallback: true, .. }
        ));
    }

    #[test]
    fn bootstrap_classifier_matches_server_error_currently_overloaded() {
        let frame = "event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"server_error\",\"code\":\"server_error\",\"message\":\"Our servers are currently overloaded. Please try again later.\"}}";
        assert!(matches!(
            classify_bootstrap_frame(frame),
            BootstrapFrameKind::Overload { .. }
        ));
    }

    #[tokio::test]
    async fn peek_startup_overload_handles_large_handshake_over_64kb() {
        let pad = "x".repeat(70 * 1024);
        let sse = format!(
            "event: response.created\ndata: {{\"type\":\"response.created\",\"pad\":\"{pad}\"}}\n\nevent: response.in_progress\ndata: {{\"type\":\"response.in_progress\",\"pad\":\"{pad}\"}}\n\nevent: error\ndata: {{\"type\":\"error\",\"error\":{{\"type\":\"server_error\",\"code\":\"server_error\",\"message\":\"Our servers are currently overloaded. Please try again later.\"}}}}\n\n"
        );
        let resp = reqwest::Response::from(
            axum::http::Response::builder()
                .status(200)
                .header("content-type", "text/event-stream")
                .body(reqwest::Body::from(sse))
                .unwrap(),
        );
        assert!(matches!(
            peek_startup_overload(resp, false).await,
            CodexPeekResult::Overload { account_fallback: false, .. }
        ));
    }

    #[test]
    fn tool_schema_sanitizer_strips_unicode_escapes_lookarounds_and_unique_items() {
        let mut body = serde_json::json!({
            "tools": [{
                "type": "function",
                "name": "search",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "name": { "type": "string", "pattern": "^\\p{L}+$" },
                        "look": { "type": "string", "pattern": "^(?=a)b$" },
                        "safe": { "type": "string", "pattern": "^[(?=!<]+$" },
                        "tags": { "type": "array", "uniqueItems": true },
                        "pattern": { "type": "string", "default": "\\p{L}", "enum": ["a"] }
                    }
                }
            }]
        });
        normalize_codex_tools(body.as_object_mut().unwrap());
        let props = &body["tools"][0]["parameters"]["properties"];
        assert!(props["name"].get("pattern").is_none());
        assert!(props["look"].get("pattern").is_none());
        assert_eq!(props["safe"]["pattern"], "^[(?=!<]+$");
        assert!(props["tags"].get("uniqueItems").is_none());
        assert_eq!(props["pattern"]["default"], "\\p{L}");
    }
}
