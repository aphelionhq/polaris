#![allow(dead_code)]

use axum::body::Body;
use axum::http::{HeaderName, HeaderValue, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::mpsc;

use crate::handlers::sse::{SseLine, parse_sse_line};
use crate::handlers::{
    BoxFuture, Credentials, Executor, ExecutorBody, ExecutorRequest, ExecutorResponse,
    RefreshedCredentials,
};
use crate::providers;
use crate::translator::formats::{
    FORMAT_ANTIGRAVITY, FORMAT_CLAUDE, FORMAT_GEMINI, FORMAT_GEMINI_CLI, FORMAT_OPENAI,
    FORMAT_OPENAI_RESPONSES, FORMAT_VERTEX, detect_format_by_endpoint,
};
use crate::translator::{needs_translation, normalize_format, translate_request};

pub type RefreshHook =
    Arc<dyn Fn(RefreshedCredentials) -> BoxFuture<'static, Result<(), String>> + Send + Sync>;
pub type SuccessHook = Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>;
/// Called once per completed upstream call with the canonical token counts (cache and
/// reasoning included), so the usage writer prices the call like upstream `calculateCost`.
/// Streaming reports the last usage seen in the SSE stream, sent when the stream ends.
pub type UsageHook = Arc<dyn Fn(crate::services::pricing::TokenCounts) -> BoxFuture<'static, ()> + Send + Sync>;

#[derive(Default, Clone)]
pub struct ChatCoreHooks {
    pub on_credentials_refreshed: Option<RefreshHook>,
    pub on_request_success: Option<SuccessHook>,
    pub on_usage: Option<UsageHook>,
}

/// Canonical token counts (cache and reasoning kept) from a raw upstream body. `None` when absent.
pub fn usage_counts_from_body(body: &Value) -> Option<crate::services::pricing::TokenCounts> {
    let u = body.get("usage").filter(|v| v.is_object())
        .or_else(|| body.pointer("/message/usage").filter(|v| v.is_object()))
        .or_else(|| body.pointer("/response/usage").filter(|v| v.is_object()))
        .or_else(|| body.get("usageMetadata"))?;
    let c = crate::services::pricing::canonicalize_usage(u);
    if c == Default::default() {
        return None;
    }
    Some(c)
}

/// Token counts from a raw upstream body (OpenAI, Claude, Gemini, Responses shapes).
pub fn usage_from_body(body: &Value) -> Option<(u64, u64)> {
    let u = body.get("usage").or_else(|| body.get("usageMetadata"))?;
    let pick = |keys: &[&str]| keys.iter().find_map(|k| u.get(*k).and_then(Value::as_u64));
    let input = pick(&["prompt_tokens", "input_tokens", "promptTokenCount"]);
    let output = pick(&["completion_tokens", "output_tokens", "candidatesTokenCount"]);
    if input.is_none() && output.is_none() {
        return None;
    }
    Some((input.unwrap_or(0), output.unwrap_or(0)))
}

#[derive(Debug, Clone, Default)]
pub struct TokenSaverConfig {
    pub token_saver_enabled: bool,
    pub rtk_enabled: bool,
    pub headroom_enabled: bool,
    pub headroom_url: String,
    pub headroom_timeout_ms: u64,
    pub headroom_compress_user_messages: bool,
    pub caveman_enabled: bool,
    pub caveman_level: Option<String>,
    pub brief_level: Option<String>,
    pub ponytail_enabled: bool,
    pub ponytail_level: Option<String>,
    pub custom_prompt_enabled: bool,
    pub custom_prompt: String,
    pub custom_prompt_pairs: Vec<crate::services::rtk_custom_prompt::CustomPromptPair>,
}

#[derive(Debug, Clone)]
pub struct ChatCoreOptions {
    pub body: Value,
    pub provider: String,
    pub model: String,
    pub credentials: Credentials,
    pub source_format_override: Option<String>,
    pub endpoint_path: Option<String>,
    pub accept_header: Option<String>,
    pub user_agent: Option<String>,
    pub client_tool: Option<String>,
    pub provider_session_id: Option<String>,
    pub replay: Option<crate::services::replay::ReplayContext>,
    /// Upper bound for upstream response headers. Exceeding it returns status 504.
    pub first_response_timeout: Option<std::time::Duration>,
    pub token_saver: Option<TokenSaverConfig>,
    pub prompt_injections: Vec<Value>,
}

pub enum ChatCoreResult {
    Success(Response),
    Error {
        status: u16,
        message: String,
        headers: Vec<(String, String)>,
        /// Upstream `retry-after` header, in seconds.
        retry_after: Option<u64>,
        model_quota: bool,
    },
}

// Only Google quota violations explicitly scoped to this model may release other models.
fn model_quota_only(body: &Value, model: &str) -> bool {
    if body.pointer("/error/resets_at").is_some() || body.pointer("/error/resets_in_seconds").is_some() {
        return false;
    }
    let Some(details) = body.pointer("/error/details").and_then(Value::as_array) else { return false };
    let violations: Vec<_> = details.iter().filter(|d| d["@type"].as_str() == Some("type.googleapis.com/google.rpc.QuotaFailure"))
        .flat_map(|d| d["violations"].as_array().into_iter().flatten()).collect();
    !violations.is_empty() && violations.iter().all(|v| v.pointer("/quotaDimensions/model").and_then(Value::as_str) == Some(model))
}

#[test]
fn model_quota_requires_every_violation_to_match_and_no_account_reset() {
    let mut body = serde_json::json!({"error":{"details":[{"@type":"type.googleapis.com/google.rpc.QuotaFailure","violations":[{"quotaDimensions":{"model":"first"}}]}]}});
    assert!(model_quota_only(&body, "first"));
    assert!(!model_quota_only(&body, "other"));
    body["error"]["details"][0]["violations"].as_array_mut().unwrap().push(serde_json::json!({"quotaDimensions":{}}));
    assert!(!model_quota_only(&body, "first"));
    body["error"]["details"][0]["violations"].as_array_mut().unwrap().pop();
    body["error"]["resets_in_seconds"] = serde_json::json!(60);
    assert!(!model_quota_only(&body, "first"));
    assert!(!model_quota_only(&serde_json::json!({"error":{"message":"rate limit"}}), "first"));
}

/// Detect request format from body structure (port of `detectFormat` in `open-sse/services/provider.js`).
pub fn detect_format(body: &Value) -> &'static str {
    if let Some(input) = body.get("input")
        && (input.is_array() || input.is_string())
        && body.get("messages").is_none()
    {
        return FORMAT_OPENAI_RESPONSES;
    }

    if body.get("request").and_then(|r| r.get("contents")).is_some()
        && body.get("userAgent").and_then(|v| v.as_str()) == Some("antigravity")
    {
        return FORMAT_ANTIGRAVITY;
    }

    if body.get("contents").is_some_and(|v| v.is_array()) {
        return FORMAT_GEMINI;
    }

    // OpenAI-specific indicators (checked BEFORE Claude)
    let has_openai_field = body.get("stream_options").is_some_and(|v| !v.is_null())
        || body.get("response_format").is_some_and(|v| !v.is_null())
        || body.get("logprobs").is_some()
        || body.get("top_logprobs").is_some()
        || body.get("n").is_some()
        || body.get("presence_penalty").is_some()
        || body.get("frequency_penalty").is_some()
        || body.get("logit_bias").is_some_and(|v| !v.is_null())
        || body.get("user").is_some_and(|v| !v.is_null());

    if has_openai_field {
        return FORMAT_OPENAI;
    }

    if let Some(messages) = body.get("messages").and_then(|v| v.as_array()) {
        if let Some(first_content) = messages
            .first()
            .and_then(|m| m.get("content"))
            .and_then(|c| c.as_array())
        {
            let first_type = first_content
                .first()
                .and_then(|c| c.get("type"))
                .and_then(|t| t.as_str());
            let model_has_slash = body
                .get("model")
                .and_then(|m| m.as_str())
                .is_some_and(|m| m.contains('/'));

            if first_type == Some("text") && !model_has_slash {
                if body.get("system").is_some_and(|v| !v.is_null())
                    || body.get("anthropic_version").is_some_and(|v| !v.is_null())
                {
                    return FORMAT_CLAUDE;
                }

                let has_claude_image = first_content.iter().any(|c| {
                    c.get("type").and_then(|t| t.as_str()) == Some("image")
                        && c.get("source")
                            .and_then(|s| s.get("type"))
                            .and_then(|t| t.as_str())
                            == Some("base64")
                });
                if has_claude_image {
                    return FORMAT_CLAUDE;
                }

                let has_openai_image = first_content.iter().any(|c| {
                    c.get("type").and_then(|t| t.as_str()) == Some("image_url")
                        && c.get("image_url")
                            .and_then(|u| u.get("url"))
                            .is_some_and(|v| !v.is_null())
                });
                if has_openai_image {
                    return FORMAT_OPENAI;
                }

                let has_claude_tool = first_content.iter().any(|c| {
                    matches!(
                        c.get("type").and_then(|t| t.as_str()),
                        Some("tool_use") | Some("tool_result")
                    )
                });
                if has_claude_tool {
                    return FORMAT_CLAUDE;
                }
            }
        }

        if body.get("system").is_some()
            || body
                .get("anthropic_version")
                .is_some_and(|v| !v.is_null() && v.as_str() != Some(""))
        {
            return FORMAT_CLAUDE;
        }
    }

    FORMAT_OPENAI
}

/// Detect source format from endpoint path first, falling back to body inspection.
pub fn detect_source_format(endpoint_path: Option<&str>, body: &Value) -> &'static str {
    if let Some(path) = endpoint_path {
        let by_ep = detect_format_by_endpoint(path);
        if by_ep != FORMAT_OPENAI {
            return by_ep;
        }
    }
    detect_format(body)
}

/// Resolve target wire format for a provider/model pair.
pub fn get_target_format(
    provider: &str,
    model: &str,
    source_format: &str,
    credentials: Option<&Credentials>,
) -> String {
    if provider.starts_with("openai-compatible-") {
        let api_type = credentials
            .and_then(|c| c.provider_specific_data.get("apiType"))
            .and_then(|v| v.as_str())
            .unwrap_or_else(|| {
                if provider.contains("responses") {
                    "responses"
                } else {
                    "chat"
                }
            });
        return if api_type == "responses" {
            FORMAT_OPENAI_RESPONSES.to_string()
        } else {
            FORMAT_OPENAI.to_string()
        };
    }

    if provider.starts_with("anthropic-compatible-") {
        return FORMAT_CLAUDE.to_string();
    }

    if let Some(p) = providers::lookup(provider) {
        if let Some(m) = p.models.iter().find(|m| m.id == model) {
            if let Some(supported) = m
                .metadata
                .get("supportedFormats")
                .and_then(|v| v.as_array())
                && supported
                    .iter()
                    .any(|f| f.as_str() == Some(source_format))
            {
                return source_format.to_string();
            }
            if let Some(tf) = m.metadata.get("targetFormat").and_then(|v| v.as_str()) {
                return tf.to_string();
            }
        }
        if let Some(fmt) = &p.format {
            return fmt.clone();
        }
    }

    FORMAT_OPENAI.to_string()
}

/// Remove translator-internal continuity fields from outbound `messages`.
pub fn strip_continuity_fields(body: &mut Value) {
    if let Some(messages) = body.get_mut("messages").and_then(|m| m.as_array_mut()) {
        for msg in messages {
            if let Some(obj) = msg.as_object_mut() {
                obj.remove("encrypted_content");
                obj.remove("reasoning_encrypted_content");
            }
        }
    }
}

fn strip_thinking_suffix(model: &str) -> &str {
    // Strip trailing "(high)", "(medium)", "(low)", "(none)" thinking suffix if present.
    if let Some(idx) = model.rfind('(')
        && model.ends_with(')')
    {
        return model[..idx].trim_end();
    }
    model
}

fn now_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Translate a non-streaming response body from `target_format` (provider) -> `source_format` (client).
pub fn translate_non_streaming_response(
    response_body: &Value,
    target_format: &str,
    source_format: &str,
) -> Value {
    let tgt = normalize_format(target_format);
    let src = normalize_format(source_format);
    if tgt == src {
        return response_body.clone();
    }

    // Step 1: Convert provider format -> OpenAI chat.completion
    let openai_body = match tgt {
        FORMAT_OPENAI => response_body.clone(),
        FORMAT_CLAUDE => claude_body_to_openai(response_body),
        FORMAT_GEMINI | FORMAT_ANTIGRAVITY | FORMAT_GEMINI_CLI | FORMAT_VERTEX => {
            gemini_body_to_openai(response_body)
        }
        FORMAT_OPENAI_RESPONSES => responses_body_to_openai(response_body),
        _ => response_body.clone(),
    };

    // Step 2: Convert OpenAI chat.completion -> client source_format
    match src {
        FORMAT_OPENAI => openai_body,
        FORMAT_CLAUDE => openai_body_to_claude(&openai_body),
        FORMAT_OPENAI_RESPONSES => openai_body_to_responses(&openai_body),
        _ => openai_body,
    }
}

fn claude_body_to_openai(body: &Value) -> Value {
    if body.get("choices").is_some() {
        return body.clone();
    }
    let mut text_content = String::new();
    let mut thinking_content = String::new();
    let mut tool_calls = Vec::new();

    if let Some(blocks) = body.get("content").and_then(|v| v.as_array()) {
        for block in blocks {
            match block.get("type").and_then(|v| v.as_str()) {
                Some("text") => {
                    if let Some(t) = block.get("text").and_then(|v| v.as_str()) {
                        text_content.push_str(t);
                    }
                }
                Some("thinking") => {
                    if let Some(t) = block.get("thinking").and_then(|v| v.as_str()) {
                        thinking_content.push_str(t);
                    }
                }
                Some("tool_use") => {
                    let id = block.get("id").and_then(|v| v.as_str()).unwrap_or("");
                    let name = block.get("name").and_then(|v| v.as_str()).unwrap_or("");
                    let input = block.get("input").cloned().unwrap_or_else(|| json!({}));
                    tool_calls.push(json!({
                        "id": id,
                        "type": "function",
                        "function": {
                            "name": name,
                            "arguments": serde_json::to_string(&input).unwrap_or_else(|_| "{}".to_string()),
                        }
                    }));
                }
                _ => {}
            }
        }
    }

    let mut message = json!({ "role": "assistant" });
    if !text_content.is_empty() {
        message["content"] = json!(text_content);
    }
    if !thinking_content.is_empty() {
        message["reasoning_content"] = json!(thinking_content);
    }
    if !tool_calls.is_empty() {
        message["tool_calls"] = Value::Array(tool_calls);
    }
    if message.get("content").is_none() && message.get("tool_calls").is_none() {
        message["content"] = json!("");
    }

    let finish_reason = match body.get("stop_reason").and_then(|v| v.as_str()) {
        Some("end_turn") | None => "stop",
        Some("tool_use") => "tool_calls",
        Some("max_tokens") => "length",
        Some(other) => other,
    };

    let id = body
        .get("id")
        .and_then(|v| v.as_str())
        .map(|s| format!("chatcmpl-{s}"))
        .unwrap_or_else(|| format!("chatcmpl-{}", now_unix_secs()));

    let mut out = json!({
        "id": id,
        "object": "chat.completion",
        "created": now_unix_secs(),
        "model": body.get("model").and_then(|v| v.as_str()).unwrap_or("claude"),
        "choices": [{
            "index": 0,
            "message": message,
            "finish_reason": finish_reason,
        }]
    });

    // sseToJsonHandler.js: input_tokens excludes cache on Anthropic, so fold cache
    // read/creation into prompt_tokens and expose them in prompt_tokens_details.
    if let Some(u) = body.get("usage")
        && let Some(usage) = crate::translator::concerns::to_openai_usage(FORMAT_CLAUDE, Some(u))
    {
        out["usage"] = usage;
    }
    out
}

fn openai_body_to_claude(body: &Value) -> Value {
    if body.get("type").and_then(|v| v.as_str()) == Some("message") {
        return body.clone();
    }
    let choice = body
        .get("choices")
        .and_then(|c| c.as_array())
        .and_then(|a| a.first());
    let message = choice.and_then(|c| c.get("message"));
    let mut content = Vec::new();

    if let Some(msg) = message {
        if let Some(reasoning) = msg
            .get("reasoning_content")
            .or_else(|| msg.get("reasoning"))
            .and_then(|v| v.as_str())
            && !reasoning.is_empty()
        {
            content.push(json!({ "type": "thinking", "thinking": reasoning }));
        }
        if let Some(text) = msg.get("content").and_then(|v| v.as_str())
            && !text.is_empty()
        {
            content.push(json!({ "type": "text", "text": text }));
        }
        if let Some(tcs) = msg.get("tool_calls").and_then(|v| v.as_array()) {
            for tc in tcs {
                let id = tc.get("id").and_then(|v| v.as_str()).unwrap_or("");
                let func = tc.get("function");
                let name = func
                    .and_then(|f| f.get("name"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let args_val = func.and_then(|f| f.get("arguments"));
                let input = match args_val {
                    Some(Value::String(s)) => {
                        serde_json::from_str::<Value>(s).unwrap_or_else(|_| json!({}))
                    }
                    Some(v) if v.is_object() => v.clone(),
                    _ => json!({}),
                };
                content.push(json!({
                    "type": "tool_use",
                    "id": id,
                    "name": name,
                    "input": input,
                }));
            }
        }
    }

    let stop_reason = match choice
        .and_then(|c| c.get("finish_reason"))
        .and_then(|v| v.as_str())
    {
        Some("tool_calls") => "tool_use",
        Some("length") => "max_tokens",
        _ => "end_turn",
    };

    let usage = body.get("usage");
    json!({
        "id": body.get("id").and_then(|v| v.as_str()).unwrap_or("msg_0"),
        "type": "message",
        "role": "assistant",
        "model": body.get("model").and_then(|v| v.as_str()).unwrap_or("unknown"),
        "content": content,
        "stop_reason": stop_reason,
        "stop_sequence": null,
        "usage": {
            "input_tokens": usage.and_then(|u| u.get("prompt_tokens")).and_then(|v| v.as_u64()).unwrap_or(0),
            "output_tokens": usage.and_then(|u| u.get("completion_tokens")).and_then(|v| v.as_u64()).unwrap_or(0),
        }
    })
}

fn gemini_body_to_openai(body: &Value) -> Value {
    let response = body.get("response").unwrap_or(body);
    let Some(candidate) = response
        .get("candidates")
        .and_then(|c| c.as_array())
        .and_then(|a| a.first())
    else {
        return body.clone();
    };

    let mut text_content = String::new();
    let mut reasoning_content = String::new();
    let mut tool_calls = Vec::new();
    let mut images = Vec::new();

    if let Some(parts) = candidate
        .get("content")
        .and_then(|c| c.get("parts"))
        .and_then(|p| p.as_array())
    {
        for (i, part) in parts.iter().enumerate() {
            if let Some(inline) = part.get("inlineData") {
                let url = crate::translator::concerns::encode_data_uri(inline.get("mimeType").and_then(Value::as_str), inline.get("data").and_then(Value::as_str).unwrap_or(""));
                images.push(json!({"type":"image_url", "image_url":{"url":url}}));
            }
            if part.get("thought").and_then(|v| v.as_bool()) == Some(true)
                && let Some(t) = part.get("text").and_then(|v| v.as_str())
            {
                reasoning_content.push_str(t);
            } else if let Some(t) = part.get("text").and_then(|v| v.as_str()) {
                text_content.push_str(t);
            }
            if let Some(fc) = part.get("functionCall") {
                let name = fc.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let args = fc.get("args").cloned().unwrap_or_else(|| json!({}));
                tool_calls.push(json!({
                    "id": fc["id"].as_str().filter(|id| !id.is_empty()).map_or_else(|| format!("call_{name}_{i}"), str::to_owned),
                    "type": "function",
                    "function": {
                        "name": name,
                        "arguments": serde_json::to_string(&args).unwrap_or_else(|_| "{}".to_string()),
                    }
                }));
            }
        }
    }

    let mut message = json!({ "role": "assistant" });
    if !images.is_empty() { message["images"] = json!(images); }
    if !text_content.is_empty() {
        message["content"] = json!(text_content);
    }
    if !reasoning_content.is_empty() {
        message["reasoning_content"] = json!(reasoning_content);
    }
    if !tool_calls.is_empty() {
        message["tool_calls"] = Value::Array(tool_calls);
    }
    if message.get("content").is_none() && message.get("tool_calls").is_none() {
        message["content"] = json!("");
    }

    let mut finish_reason = candidate
        .get("finishReason")
        .and_then(|v| v.as_str())
        .unwrap_or("stop")
        .to_lowercase();
    if finish_reason == "stop" && message.get("tool_calls").is_some() {
        finish_reason = "tool_calls".to_string();
    }

    let mut out = json!({
        "id": format!("chatcmpl-{}", response.get("responseId").and_then(|v| v.as_str()).unwrap_or("0")),
        "object": "chat.completion",
        "created": now_unix_secs(),
        "model": response.get("modelVersion").and_then(|v| v.as_str()).unwrap_or("gemini"),
        "choices": [{
            "index": 0,
            "message": message,
            "finish_reason": finish_reason,
        }]
    });

    if let Some(u) = response
        .get("usageMetadata")
        .or_else(|| body.get("usageMetadata"))
    {
        let prompt = u["promptTokenCount"].as_u64().unwrap_or(0);
        let thoughts = u["thoughtsTokenCount"].as_u64().unwrap_or(0);
        out["usage"] = json!({"prompt_tokens": prompt + thoughts, "completion_tokens": u["candidatesTokenCount"].as_u64().unwrap_or(0), "total_tokens": u["totalTokenCount"].as_u64().unwrap_or(0)});
        if thoughts > 0 {
            out["usage"]["completion_tokens_details"] = json!({"reasoning_tokens": thoughts});
        }
    }
    out
}

fn responses_body_to_openai(body: &Value) -> Value {
    if body.get("choices").is_some() {
        return body.clone();
    }
    let mut text = String::new();
    let mut tool_calls = Vec::new();
    if let Some(output) = body.get("output").and_then(|v| v.as_array()) {
        for item in output {
            match item.get("type").and_then(|v| v.as_str()) {
                Some("message") => {
                    if let Some(parts) = item.get("content").and_then(|v| v.as_array()) {
                        for p in parts {
                            if let Some(t) = p.get("text").and_then(|v| v.as_str()) {
                                text.push_str(t);
                            }
                        }
                    }
                }
                Some("function_call") => {
                    let call_id = item.get("call_id").and_then(|v| v.as_str()).unwrap_or("");
                    let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("");
                    let args = item
                        .get("arguments")
                        .and_then(|v| v.as_str())
                        .unwrap_or("{}");
                    tool_calls.push(json!({
                        "id": call_id,
                        "type": "function",
                        "function": { "name": name, "arguments": args }
                    }));
                }
                _ => {}
            }
        }
    }
    let mut message = json!({ "role": "assistant", "content": text });
    if !tool_calls.is_empty() {
        message["tool_calls"] = Value::Array(tool_calls);
    }
    let mut result = json!({
        "id": body.get("id").and_then(|v| v.as_str()).unwrap_or("chatcmpl-0"),
        "object": "chat.completion",
        "created": body.get("created_at").and_then(|v| v.as_u64()).unwrap_or_else(now_unix_secs),
        "model": body.get("model").and_then(|v| v.as_str()).unwrap_or("unknown"),
        "choices": [{
            "index": 0,
            "message": message,
            "finish_reason": if message.get("tool_calls").is_some() { "tool_calls" } else { "stop" }
        }]
    });
    if let Some(usage) = crate::translator::concerns::to_openai_usage(FORMAT_OPENAI_RESPONSES, body.get("usage")) {
        result["usage"] = usage;
    }
    result
}

fn openai_body_to_responses(body: &Value) -> Value {
    let Some(choice) = body
        .get("choices")
        .and_then(|c| c.as_array())
        .and_then(|a| a.first())
    else {
        return body.clone();
    };
    let msg = choice.get("message").cloned().unwrap_or_else(|| json!({}));
    let mut output = Vec::new();
    if let Some(text) = msg.get("content").and_then(|v| v.as_str())
        && !text.is_empty()
    {
        output.push(json!({
            "type": "message",
            "role": "assistant",
            "content": [{ "type": "output_text", "text": text, "annotations": [] }]
        }));
    }
    if let Some(tcs) = msg.get("tool_calls").and_then(|v| v.as_array()) {
        for tc in tcs {
            let id = tc.get("id").and_then(|v| v.as_str()).unwrap_or("");
            let fn_obj = tc.get("function");
            let name = fn_obj
                .and_then(|f| f.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let args = fn_obj
                .and_then(|f| f.get("arguments"))
                .and_then(|v| v.as_str())
                .unwrap_or("{}");
            output.push(json!({
                "type": "function_call",
                "id": format!("fc_{id}"),
                "call_id": id,
                "name": name,
                "arguments": args,
            }));
        }
    }
    json!({
        "id": format!("resp_{}", body.get("id").and_then(|v| v.as_str()).unwrap_or("0")),
        "object": "response",
        "created_at": body.get("created").and_then(|v| v.as_u64()).unwrap_or_else(now_unix_secs),
        "model": body.get("model").and_then(|v| v.as_str()).unwrap_or("unknown"),
        "status": "completed",
        "output": output,
    })
}

async fn read_body_bytes(body: ExecutorBody) -> Result<Vec<u8>, String> {
    match body {
        ExecutorBody::Json(v) => serde_json::to_vec(&v).map_err(|e| e.to_string()),
        ExecutorBody::Bytes(b) => Ok(b),
        ExecutorBody::Stream(mut rx) => {
            let mut out = Vec::new();
            while let Some(chunk) = rx.recv().await {
                out.extend_from_slice(&chunk?);
            }
            Ok(out)
        }
    }
}

async fn read_body_bytes_with_idle_timeout(
    body: ExecutorBody,
    idle_ms: u64,
) -> Result<Vec<u8>, (u16, String)> {
    match body {
        ExecutorBody::Json(v) => serde_json::to_vec(&v).map_err(|e| (502, e.to_string())),
        ExecutorBody::Bytes(b) => Ok(b),
        ExecutorBody::Stream(mut rx) => {
            let mut out = Vec::new();
            let idle = std::time::Duration::from_millis(idle_ms);
            loop {
                match tokio::time::timeout(idle, rx.recv()).await {
                    Ok(Some(Ok(chunk))) => out.extend_from_slice(&chunk),
                    Ok(Some(Err(e))) => return Err((502, e)),
                    Ok(None) => return Ok(out),
                    Err(_) => {
                        drop(rx);
                        return Err((
                            504,
                            "Upstream Responses stream stalled while preparing JSON".to_owned(),
                        ));
                    }
                }
            }
        }
    }
}

/// Merge usage snapshots across SSE events (`message_start` input/cache + `message_delta` output).
fn merge_token_counts(
    prev: crate::services::pricing::TokenCounts,
    next: crate::services::pricing::TokenCounts,
) -> crate::services::pricing::TokenCounts {
    crate::services::pricing::TokenCounts {
        prompt_tokens: if next.prompt_tokens > 0 { next.prompt_tokens } else { prev.prompt_tokens },
        completion_tokens: if next.completion_tokens > 0 { next.completion_tokens } else { prev.completion_tokens },
        cached_tokens: if next.cached_tokens > 0 { next.cached_tokens } else { prev.cached_tokens },
        cache_creation_tokens: if next.cache_creation_tokens > 0 { next.cache_creation_tokens } else { prev.cache_creation_tokens },
        cache_creation_1h_tokens: if next.cache_creation_1h_tokens > 0 { next.cache_creation_1h_tokens } else { prev.cache_creation_1h_tokens },
        reasoning_tokens: if next.reasoning_tokens > 0 { next.reasoning_tokens } else { prev.reasoning_tokens },
        reasoning_included_in_output: next.reasoning_included_in_output || prev.reasoning_included_in_output,
    }
}

/// Forwards upstream chunks unchanged and reports the last usage found in the SSE JSON lines
/// once the stream ends. Lines are reassembled across chunk boundaries.
fn tap_usage(
    mut upstream: mpsc::Receiver<Result<Vec<u8>, String>>,
    hook: UsageHook,
) -> mpsc::Receiver<Result<Vec<u8>, String>> {
    let (tx, rx) = mpsc::channel(64);
    tokio::spawn(async move {
        let mut buf: Vec<u8> = Vec::new();
        let mut usage: Option<crate::services::pricing::TokenCounts> = None;
        let mut fired = false;
        let scan = |line: &[u8], usage: &mut Option<crate::services::pricing::TokenCounts>| -> bool {
            match parse_sse_line(&String::from_utf8_lossy(line)) {
                Some(SseLine::Json(v)) => {
                    if let Some(found) = usage_counts_from_body(&v) {
                        *usage = Some(match usage.take() {
                            Some(prev) => merge_token_counts(prev, found),
                            None => found,
                        });
                    }
                    false
                }
                Some(SseLine::Done) => true,
                None => false,
            }
        };
        while let Some(chunk) = upstream.recv().await {
            let mut saw_done = false;
            if let Ok(bytes) = &chunk {
                buf.extend_from_slice(bytes);
                while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                    let line: Vec<u8> = buf.drain(..=pos).collect();
                    saw_done |= scan(&line, &mut usage);
                }
            }
            if saw_done && !fired {
                fired = true;
                hook(usage.unwrap_or_default()).await;
            }
            if tx.send(chunk.clone()).await.is_err() {
                break;
            }
            if chunk.is_err() {
                break;
            }
        }
        if !buf.is_empty() {
            scan(&buf, &mut usage);
        }
        if !fired {
            hook(usage.unwrap_or_default()).await;
        }
    });
    rx
}

/// Port of upstream `convertResponsesStreamToJson`: collects `output_item.done` items by
/// `output_index`, takes id/created_at/usage/status from `response.created`/`response.completed`.
fn responses_stream_to_json(text: &str, model: &str) -> Value {
    let mut id = String::new();
    let mut created = now_unix_secs();
    let mut status = "in_progress".to_string();
    let mut usage = json!({"input_tokens":0,"output_tokens":0,"total_tokens":0});
    let mut items: std::collections::BTreeMap<u64, Value> = std::collections::BTreeMap::new();
    for line in text.lines() {
        let Some(SseLine::Json(v)) = parse_sse_line(line) else { continue };
        match v["type"].as_str().unwrap_or("") {
            "response.created" => {
                if let Some(s) = v["response"]["id"].as_str() { id = s.to_owned(); }
                if let Some(c) = v["response"]["created_at"].as_u64() { created = c; }
            }
            "response.output_item.done" => {
                items.insert(v["output_index"].as_u64().unwrap_or(0), v["item"].clone());
            }
            "response.completed" | "response.done" => {
                status = "completed".into();
                if let Some(u) = v["response"]["usage"].as_object() {
                    usage = Value::Object(u.clone());
                }
            }
            "response.failed" => status = "failed".into(),
            _ => {}
        }
    }
    let max = items.keys().next_back().copied();
    let output: Vec<Value> = match max {
        Some(max) => (0..=max).map(|i| items.remove(&i).unwrap_or_else(|| json!({"type":"message","content":[],"role":"assistant"}))).collect(),
        None => Vec::new(),
    };
    json!({
        "id": if id.is_empty() { format!("resp_{}", now_unix_secs()) } else { id },
        "model": model,
        "object": "response",
        "created_at": created,
        "status": if status == "in_progress" { "completed".to_string() } else { status },
        "output": output,
        "usage": usage,
    })
}

/// Upstream sseToJsonHandler.js parseSSEToOpenAIResponse. `{"error":..}` when the stream carried one.
fn parse_sse_to_openai_response(raw: &str, fallback_model: &str) -> Option<Value> {
    let mut chunks = Vec::new();
    for line in raw.split('\n') {
        let Some(payload) = line.trim().strip_prefix("data:").map(str::trim) else { continue };
        if payload.is_empty() || payload == "[DONE]" { continue; }
        let Ok(chunk) = serde_json::from_str::<Value>(payload) else { continue };
        if !chunk["error"].is_null() { return Some(json!({"error": chunk["error"]})); }
        chunks.push(chunk);
    }
    let first = chunks.first()?;
    let (mut content, mut reasoning, mut finish, mut usage) = (String::new(), String::new(), json!("stop"), Value::Null);
    let mut calls = std::collections::BTreeMap::<i64, Value>::new();
    let mut images = Vec::new();
    for chunk in &chunks {
        let choice = &chunk["choices"][0];
        let delta = &choice["delta"];
        if let Some(items) = delta["images"].as_array() { images.extend(items.iter().cloned()); }
        if let Some(s) = delta["content"].as_str() { content.push_str(s); }
        let r = delta["reasoning_content"].as_str().filter(|s| !s.is_empty()).or_else(|| delta["reasoning"].as_str().filter(|s| !s.is_empty())).map(str::to_owned)
            .or_else(|| delta["reasoning_details"].as_array().map(|d| d.iter().map(|x| x.as_str().or_else(|| x["text"].as_str()).or_else(|| x["content"].as_str()).unwrap_or("")).collect()));
        if let Some(r) = r { reasoning.push_str(&r); }
        if choice["finish_reason"].as_str().is_some_and(|s| !s.is_empty()) { finish = choice["finish_reason"].clone(); }
        if chunk["usage"].is_object() { usage = chunk["usage"].clone(); }
        for tc in delta["tool_calls"].as_array().into_iter().flatten() {
            let e = calls.entry(tc["index"].as_i64().unwrap_or(0)).or_insert_with(|| json!({"id": tc["id"].as_str().unwrap_or(""), "type":"function", "function":{"name":"","arguments":""}}));
            if let Some(id) = tc["id"].as_str().filter(|s| !s.is_empty()) { e["id"] = json!(id); }
            for k in ["name", "arguments"] {
                if let Some(v) = tc["function"][k].as_str() { e["function"][k] = json!(format!("{}{v}", e["function"][k].as_str().unwrap_or(""))); }
            }
        }
    }
    let mut message = json!({"role":"assistant", "content": if content.is_empty() && !calls.is_empty() { Value::Null } else { json!(content) }});
    if !images.is_empty() { message["images"] = json!(images); }
    if !reasoning.is_empty() { message["reasoning_content"] = json!(reasoning); }
    if !calls.is_empty() { message["tool_calls"] = json!(calls.into_values().collect::<Vec<_>>()); }
    let mut out = json!({
        "id": first["id"].as_str().filter(|s| !s.is_empty()).map(str::to_owned).unwrap_or_else(|| format!("chatcmpl-{}", crate::routing::classify::now_ms())),
        "object": "chat.completion",
        "created": if first["created"].is_null() { json!(now_unix_secs()) } else { first["created"].clone() },
        "model": first["model"].as_str().filter(|s| !s.is_empty()).unwrap_or(if fallback_model.is_empty() { "unknown" } else { fallback_model }),
        "choices": [{"index":0, "message": message, "finish_reason": finish}],
    });
    if !usage.is_null() { out["usage"] = usage; }
    Some(out)
}

#[test]
fn forced_sse_folds_like_upstream() {
    let sse = "data: {\"id\":\"c1\",\"created\":5,\"model\":\"m\",\"choices\":[{\"delta\":{\"reasoning_content\":\"th\",\"role\":\"assistant\"}}]}\n\n\
               data: {\"choices\":[{\"delta\":{\"content\":\"Hi\"}}]}\n\n\
               data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"total_tokens\":3}}\n\ndata: [DONE]\n\n";
    let v = parse_sse_to_openai_response(sse, "fb").unwrap();
    assert_eq!(v["model"], "m");
    assert_eq!(v["choices"][0]["message"]["content"], "Hi");
    assert_eq!(v["choices"][0]["message"]["reasoning_content"], "th");
    assert_eq!(v["usage"]["total_tokens"], 3);
    assert!(parse_sse_to_openai_response("data: {\"error\":{\"message\":\"x\"}}\n", "m").unwrap()["error"].is_object());
}

#[test]
fn gemini_images_survive_nonstream_conversion() {
    let image = json!({"type":"image_url","image_url":{"url":"data:image/png;base64,YWJj"}});
    let sse = format!("data: {}\n\ndata: {}\n\n", json!({"choices":[{"delta":{"content":"Here", "images":[image.clone()]}}]}), json!({"choices":[{"delta":{"images":[image.clone()]},"finish_reason":"stop"}]}));
    let folded = parse_sse_to_openai_response(&sse, "m").unwrap();
    assert_eq!(folded["choices"][0]["message"]["images"], json!([image.clone(), image.clone()]));
    assert_eq!(openai_stream_to_json(&sse, "m")["choices"][0]["message"]["images"], json!([image.clone(), image.clone()]));
    let direct = gemini_body_to_openai(&json!({"candidates":[{"content":{"parts":[{"inlineData":{"mimeType":"image/png","data":"YWJj"}}]}}]}));
    assert_eq!(direct["choices"][0]["message"]["images"], json!([image]));
}

fn openai_stream_to_json(text: &str, model: &str) -> Value {
    let mut content = String::new();
    let mut calls = std::collections::BTreeMap::<u64, Value>::new();
    let mut images = Vec::new();
    let mut result = json!({"id":"", "object":"chat.completion", "model":model, "choices":[{"index":0,"message":{"role":"assistant","content":""},"finish_reason":"stop"}]});
    for line in text.lines() {
        let Some(SseLine::Json(chunk)) = parse_sse_line(line) else { continue };
        if let Some(items) = chunk["choices"][0]["delta"]["images"].as_array() { images.extend(items.iter().cloned()); }
        if let Some(s) = chunk["choices"][0]["delta"]["content"].as_str() { content.push_str(s); }
        if let Some(deltas) = chunk["choices"][0]["delta"]["tool_calls"].as_array() {
            for delta in deltas {
                let index = delta["index"].as_u64().unwrap_or(0);
                let call = calls.entry(index).or_insert_with(|| json!({"id":"","type":"function","function":{"name":"","arguments":""}}));
                for key in ["id", "type"] { if let Some(value) = delta[key].as_str() { call[key] = json!(value); } }
                for key in ["name", "arguments"] {
                    if let Some(value) = delta["function"][key].as_str() {
                        let current = call["function"][key].as_str().unwrap_or("");
                        call["function"][key] = json!(format!("{current}{value}"));
                    }
                }
            }
        }
        for key in ["id", "created", "model", "usage"] { if !chunk[key].is_null() { result[key] = chunk[key].clone(); } }
        if !chunk["choices"][0]["finish_reason"].is_null() { result["choices"][0]["finish_reason"] = chunk["choices"][0]["finish_reason"].clone(); }
    }
    result["choices"][0]["message"]["content"] = json!(content);
    if !images.is_empty() { result["choices"][0]["message"]["images"] = json!(images); }
    if !calls.is_empty() {
        if content.is_empty() { result["choices"][0]["message"]["content"] = Value::Null; }
        result["choices"][0]["message"]["tool_calls"] = json!(calls.into_values().collect::<Vec<_>>());
        if result["choices"][0]["finish_reason"] == "stop" { result["choices"][0]["finish_reason"] = json!("tool_calls"); }
    }
    result
}

#[test]
fn zed_non_stream_folds_tool_calls() {
    let text = concat!(
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"lookup\",\"arguments\":\"{\\\"q\\\":\"}}]}}]}\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"1}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n"
    );
    let result = openai_stream_to_json(text, "test");
    assert_eq!(result["choices"][0]["message"]["tool_calls"][0], json!({"id":"call_1","type":"function","function":{"name":"lookup","arguments":"{\"q\":1}"}}));
    assert_eq!(result["choices"][0]["finish_reason"], "tool_calls");
}

#[cfg(test)]
#[test]
fn zed_non_stream_folds_content_and_usage() {
    let text = "data: {\"choices\":[{\"delta\":{\"content\":\"po\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"ng\"}}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"completion_tokens\":2}}\n\n";
    let result = openai_stream_to_json(text, "test");
    assert_eq!(result["choices"][0]["message"]["content"], "pong");
    assert_eq!(result["usage"]["completion_tokens"], 2);
}

fn parse_sse_text_to_last_json(text: &str) -> Option<Value> {
    let mut last = None;
    for line in text.lines() {
        if let Some(SseLine::Json(v)) = parse_sse_line(line) {
            last = Some(v);
        }
    }
    last
}

/// Upstream headers we may copy onto our own response. Framing, hop-by-hop and encoding
/// headers describe the upstream connection; forwarding them (e.g. `transfer-encoding:
/// chunked` on a fixed-length JSON body) makes the HTTP layer drop the response.
fn forwardable_header(name: &str) -> bool {
    const SKIP: &[&str] = &[
        "content-type", "content-length", "transfer-encoding", "connection", "keep-alive",
        "content-encoding", "upgrade", "proxy-connection", "te", "trailer",
        "access-control-allow-origin", "cache-control", "date",
    ];
    !SKIP.iter().any(|h| name.eq_ignore_ascii_case(h))
}

fn build_json_response(status: u16, headers: &[(String, String)], body: &Value) -> Response {
    let bytes = serde_json::to_vec(body).unwrap_or_else(|_| b"{}".to_vec());
    let mut builder = Response::builder()
        .status(StatusCode::from_u16(status).unwrap_or(StatusCode::OK))
        .header("content-type", "application/json")
        .header("access-control-allow-origin", "*");
    for (k, v) in headers {
        if forwardable_header(k)
            && let (Ok(name), Ok(val)) = (
                HeaderName::from_bytes(k.as_bytes()),
                HeaderValue::from_str(v),
            )
        {
            builder = builder.header(name, val);
        }
    }
    builder
        .body(Body::from(bytes))
        .unwrap_or_else(|_| Response::new(Body::empty()))
}

fn build_sse_response(headers: &[(String, String)], body: Body) -> Response {
    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "text/event-stream; charset=utf-8")
        .header("cache-control", "no-cache")
        .header("connection", "keep-alive")
        .header("access-control-allow-origin", "*");
    for (k, v) in headers {
        if forwardable_header(k)
            && let (Ok(name), Ok(val)) = (
                HeaderName::from_bytes(k.as_bytes()),
                HeaderValue::from_str(v),
            )
        {
            builder = builder.header(name, val);
        }
    }
    builder
        .body(body)
        .unwrap_or_else(|_| Response::new(Body::empty()))
}

async fn try_refresh_and_retry(
    executor: &dyn Executor,
    exec_req: &ExecutorRequest,
    credentials: &mut Credentials,
    hooks: &ChatCoreHooks,
) -> Option<ExecutorResponse> {
    let mut refreshed = None;
    for _ in 0..3 {
        match executor.refresh_credentials(credentials).await {
            Ok(Some(new_creds))
                if new_creds.access_token.is_some() || new_creds.copilot_token.is_some() =>
            {
                if let Some(at) = &new_creds.access_token {
                    credentials.access_token = Some(at.clone());
                }
                if let Some(rt) = &new_creds.refresh_token {
                    credentials.refresh_token = Some(rt.clone());
                }
                if let Some(exp) = &new_creds.expires_at {
                    credentials.expires_at = Some(exp.clone());
                }
                refreshed = Some(new_creds);
                break;
            }
            Ok(_) => continue,
            Err(_) => continue,
        }
    }

    let new_creds = refreshed?;
    if let Some(hook) = &hooks.on_credentials_refreshed {
        let _ = hook(new_creds).await;
    }

    let mut retry_req = exec_req.clone();
    retry_req.credentials = credentials.clone();
    executor.execute(retry_req).await.ok()
}

/// Let the replay store read a copy of the provider response. The client gets the original bytes.
async fn observe_replay(body: ExecutorBody, headers: &[(String, String)], replay: Arc<crate::services::replay::ReplayScope>) -> ExecutorBody {
    match body {
        ExecutorBody::Json(value) => {
            let mut observer = replay.observer(true);
            observer.push(value.to_string().as_bytes());
            if let Some(turn) = observer.finish() { replay.remember(turn).await; }
            ExecutorBody::Json(value)
        }
        ExecutorBody::Bytes(bytes) => {
            let json = bytes.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'{');
            let mut observer = replay.observer(json);
            if let Some(turn) = observer.push(&bytes).or_else(|| observer.finish()) { replay.remember(turn).await; }
            ExecutorBody::Bytes(bytes)
        }
        ExecutorBody::Stream(mut upstream) => {
            let json = headers.iter().any(|(k, v)| k.eq_ignore_ascii_case("content-type") && v.contains("application/json"));
            let mut observer = replay.observer(json);
            let (tx, rx) = tokio::sync::mpsc::channel(16);
            tokio::spawn(async move {
                loop {
                    let item = tokio::select! {
                        _ = tx.closed() => break,
                        item = upstream.recv() => item,
                    };
                    // Save before the last event leaves, so a fast next turn finds this one.
                    let turn = match &item {
                        Some(Ok(chunk)) => observer.push(chunk),
                        Some(Err(_)) => None,
                        None => observer.finish(),
                    };
                    if let Some(turn) = turn { replay.remember(turn).await; }
                    let Some(item) = item else { break };
                    if tx.send(item).await.is_err() { break; }
                }
            });
            ExecutorBody::Stream(rx)
        }
    }
}

/// Core chat handler: source-format detection, request translation, executor dispatch,
/// 401/403 token refresh + retry, and streaming/non-streaming response translation.
pub async fn handle_chat_core(
    mut options: ChatCoreOptions,
    executor: &dyn Executor,
    hooks: &ChatCoreHooks,
) -> ChatCoreResult {
    let source_format = options
        .source_format_override
        .clone()
        .unwrap_or_else(|| {
            detect_source_format(options.endpoint_path.as_deref(), &options.body).to_string()
        });

    let target_format = get_target_format(
        &options.provider,
        &options.model,
        &source_format,
        Some(&options.credentials),
    );

    let body_stream_flag = options.body.get("stream").and_then(|v| v.as_bool());
    // Upstream chatCore.js: forceStream providers always stream upstream; a client that did not
    // explicitly ask for streaming gets the SSE folded into one JSON (handleForcedSSEToJson).
    let force_stream = matches!(options.provider.as_str(), "codebuddy-intl" | "codex" | "commandcode" | "grok-cli" | "opencode" | "zed");
    let client_requested_stream = body_stream_flag == Some(true)
        || matches!(source_format.as_str(), FORMAT_ANTIGRAVITY | FORMAT_GEMINI | FORMAT_GEMINI_CLI);
    let fold_forced = force_stream && !client_requested_stream;
    let mut stream = force_stream || body_stream_flag != Some(false);
    if let Some(accept) = &options.accept_header {
        let wants_json = accept.contains("application/json");
        let wants_sse = accept.contains("text/event-stream");
        if wants_json && !wants_sse && body_stream_flag != Some(true) && !force_stream {
            stream = false;
        }
    }

    let ts_cfg = options.token_saver.clone().unwrap_or_default();
    let rtk_active = ts_cfg.token_saver_enabled && ts_cfg.rtk_enabled;

    // Cursor translator rewrites tool_result shapes, so RTK runs pre-translate for cursor.
    let pre_translate_rtk = if options.provider == "cursor" {
        crate::services::rtk_index::compress_messages(&mut options.body, rtk_active)
    } else {
        None
    };

    let creds_val = options.credentials.to_translator_value();
    if source_format == FORMAT_ANTIGRAVITY
        && let Err(msg) = crate::translator::gemini::validate_antigravity_inline_data(&options.body)
    {
        return ChatCoreResult::Error {
            status: 400,
            message: msg,
            headers: vec![],
            retry_after: None, model_quota: false,
        };
    }
    let upstream_model = strip_thinking_suffix(&options.model).to_string();
    let passthrough = options.client_tool.as_deref().is_some_and(|client| {
        crate::services::client_detector::is_native_passthrough(client, &options.provider)
    });
    // Registry alias -> wire id (e.g. gemini-3.1-pro-high -> gemini-pro-agent), antigravity only.
    let wire_model = if options.provider == "antigravity" {
        strip_thinking_suffix(&crate::providers::upstream_model_id(&options.provider, &options.model, &options.body)).to_string()
    } else { upstream_model.clone() };
    let mut replay = crate::services::replay::ReplayScope::new(crate::services::replay::ScopeInput {
        provider: &options.provider, model: &wire_model, source: &source_format, target: &target_format,
        body: &options.body, credentials: &options.credentials, client_tool: options.client_tool.as_deref(),
        context: options.replay.as_ref(),
    });
    replay.isolate(&mut options.body).await;
    let mut request_body = options.body.clone();
    let namespace_tools = if source_format == FORMAT_OPENAI_RESPONSES && source_format != target_format && !passthrough {
        match crate::translator::openai_responses::flatten_namespace_tools(&mut request_body) {
            Ok(map) => map,
            Err(message) => return ChatCoreResult::Error {
                status: 400, message: message.into(), headers: vec![], retry_after: None, model_quota: false,
            },
        }
    } else {
        Default::default()
    };
    let mut translated_body = if passthrough {
        let mut body = options.body.clone();
        if target_format == FORMAT_CLAUDE {
            crate::translator::claude::normalize_claude_passthrough(
                &mut body,
                &upstream_model,
                &options.provider,
            );
        }
        body
    } else { translate_request(
        &source_format,
        &target_format,
        &upstream_model,
        &request_body,
        stream,
        Some(&creds_val),
        Some(&options.provider),
    ) };
    if let Some(obj) = translated_body.as_object_mut() {
        obj.insert("model".to_string(), json!(upstream_model));
        // Upstream chatCore getModelUpstreamId: registry alias -> wire id (e.g. gemini-3.8-flash ->
        // gemini-3.8-flash-medium, gemini-3.1-pro-high -> gemini-pro-agent). The "(level)" preset is
        // stripped from body.model; the executor still derives thinking from the registry id.
        // ponytail: antigravity only for now; other providers already map inside their executors.
        if options.provider == "antigravity" {
            obj.insert("model".to_string(), json!(wire_model));
        }
        if stream && source_format == FORMAT_CLAUDE && target_format == FORMAT_OPENAI {
            obj.entry("stream_options").or_insert_with(|| json!({"include_usage": true}));
        }
    }
    let tool_name_map = crate::services::claude_cloak::cloak_tools_on_oauth(
        &mut translated_body,
        &options.provider,
        options.credentials.access_token.as_deref().filter(|s| !s.is_empty()).or(options.credentials.api_key.as_deref()),
    );
    crate::services::thinking_levels::clamp_effort(&options.provider, &upstream_model, &mut translated_body);
    let opencode_aliases = if options.provider == "opencode" { crate::executors::opencode::alias_client_tools(&mut translated_body) } else { Default::default() };
    strip_continuity_fields(&mut translated_body);
    if let Some(tools) = translated_body.get_mut("tools").and_then(Value::as_array_mut) {
        let (deduped, _) = crate::services::tool_deduper::dedupe_tools(
            tools, options.client_tool.as_deref().unwrap_or(""), &options.model,
        );
        *tools = deduped;
    }
    let rtk_stats = pre_translate_rtk.or_else(|| {
        crate::services::rtk_index::compress_messages(&mut translated_body, rtk_active)
    });
    if let Some(stats) = &rtk_stats
        && let Some(line) = crate::services::rtk_index::format_rtk_log(stats)
    {
        tracing::debug!("{line}");
    }

    // Headroom rewrites history and its output drifts between turns (e.g. delta 4195 vs 5678 on the
    // same session), which breaks the prompt-cache prefix: one drift turns a ~320K cached read into
    // a ~290K cache write to save ~5K tokens. Skip it when the request relies on prompt caching.
    let uses_prompt_cache = translated_body.to_string().contains("\"cache_control\"");
    if ts_cfg.token_saver_enabled && ts_cfg.headroom_enabled && !uses_prompt_cache
        && let Err(reason) = crate::services::headroom::compress_with_headroom(
            &mut translated_body, &ts_cfg.headroom_url, &upstream_model, &target_format,
            ts_cfg.headroom_timeout_ms, ts_cfg.headroom_compress_user_messages,
        ).await
    {
        tracing::warn!(target: "headroom", "skipped: {reason}");
    }

    let effective_caveman = ts_cfg.brief_level.as_deref().or_else(|| {
        if ts_cfg.caveman_enabled {
            ts_cfg.caveman_level.as_deref()
        } else {
            None
        }
    });
    if ts_cfg.token_saver_enabled
        && let Some(level) = effective_caveman
    {
        crate::services::rtk_caveman::inject_caveman(&mut translated_body, &target_format, level);
    }
    if ts_cfg.token_saver_enabled
        && ts_cfg.ponytail_enabled
        && let Some(level) = ts_cfg.ponytail_level.as_deref()
    {
        crate::services::rtk_caveman::inject_ponytail(&mut translated_body, &target_format, level);
    }
    if ts_cfg.token_saver_enabled && ts_cfg.custom_prompt_enabled {
        let has_continuity = options
            .body
            .get("previous_response_id")
            .is_some_and(|v| !v.is_null() && v != false && v.as_str().is_none_or(|s| !s.is_empty()))
            || options
                .body
                .get("conversation")
                .is_some_and(|v| !v.is_null() && v != false && v.as_str().is_none_or(|s| !s.is_empty()));
        let pairs: &[crate::services::rtk_custom_prompt::CustomPromptPair] = if has_continuity {
            &[]
        } else {
            &ts_cfg.custom_prompt_pairs
        };
        let (prev_input, pre_seed) = if options.provider == "codex"
            && !pairs.is_empty()
            && translated_body.get("prompt_cache_key").is_none()
        {
            let seed = crate::services::systemone_router::client_session_id(&Default::default(), &options.body)
                .or_else(|| {
                    crate::services::systemone_router::client_session_id(
                        &Default::default(),
                        &translated_body,
                    )
                })
                .unwrap_or_else(|| {
                    crate::services::systemone_router::session_id(&Default::default(), &translated_body)
                });
            (translated_body.get("input").cloned(), seed)
        } else {
            (None, String::new())
        };
        let applied = crate::services::rtk_custom_prompt::inject_custom_prompt(
            &mut translated_body,
            &target_format,
            &ts_cfg.custom_prompt,
            pairs,
        );
        if applied
            && options.provider == "codex"
            && !pairs.is_empty()
            && translated_body.get("input") != prev_input.as_ref()
            && translated_body.get("prompt_cache_key").is_none()
            && !pre_seed.is_empty()
            && pre_seed != options.credentials.connection_id
        {
            translated_body["prompt_cache_key"] = json!(pre_seed);
        }
    }
    for position in ["append", "prepend"] {
        let prompt = options.prompt_injections.iter()
            .filter(|p| p["mode"] != "chat" && (p["position"] == "prepend") == (position == "prepend"))
            .filter_map(|p| p["text"].as_str().or_else(|| p["content"].as_str())).filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n\n");
        crate::services::rtk_system_inject::inject_system_prompt(&mut translated_body, &target_format, &prompt, position);
    }
    let turns: Vec<Value> = options.prompt_injections.iter().filter(|p| p["mode"] == "chat")
        .filter_map(|p| p["turns"].as_array()).flatten().cloned().collect();
    crate::services::rtk_system_inject::inject_chat_turns(&mut translated_body, &target_format, &turns);

    // Restore after every prompt and tool transform, so changed history cannot match an old turn.
    if !(options.provider == "antigravity" && crate::executors::is_antigravity_image_model(&options.model)) {
        replay.prepare(&mut translated_body).await;
    }
    let replay = Arc::new(replay);

    let exec_req = ExecutorRequest {
        provider: options.provider.clone(),
        model: options.model.clone(),
        body: translated_body,
        stream,
        client_requested_streaming: client_requested_stream,
        credentials: options.credentials.clone(),
        provider_session_id: options.provider_session_id.clone(),
        replay: Some(Arc::clone(&replay)),
        client_tool: options.client_tool.clone(),
    };

    let first = executor.execute(exec_req.clone());
    let first = match options.first_response_timeout.or(Some(std::time::Duration::from_millis(crate::config::TOTAL_REQUEST_TIMEOUT_MS))) {
        Some(limit) => match tokio::time::timeout(limit, first).await {
            Ok(r) => r,
            Err(_) => {
                return ChatCoreResult::Error {
                    status: 504,
                    message: format!("No first response within {}s", limit.as_secs()),
                    headers: vec![],
                    retry_after: None, model_quota: false,
                };
            }
        },
        None => first.await,
    };
    let mut provider_resp = match first {
        Ok(r) => r,
        Err(err) => {
            return ChatCoreResult::Error {
                status: 502,
                message: err,
                headers: vec![],
                retry_after: None, model_quota: false,
            };
        }
    };

    if !executor.no_auth() && (provider_resp.status == 401 || provider_resp.status == 403)
        && let Some(retried) =
            try_refresh_and_retry(executor, &exec_req, &mut options.credentials, hooks).await
    {
        provider_resp = retried;
    }

    let resp_format = provider_resp
        .response_format
        .clone()
        .unwrap_or_else(|| target_format.clone());

    if !(200..300).contains(&provider_resp.status) {
        let status = provider_resp.status;
        let headers = provider_resp.headers;
        let header_retry = headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("retry-after"))
            .and_then(|(_, v)| v.trim().parse::<u64>().ok());
        let bytes = read_body_bytes(provider_resp.body).await.unwrap_or_default();
        let body_json = serde_json::from_slice::<Value>(&bytes).ok();
        let retry_after = header_retry.or_else(|| {
            if status != 429 {
                return None;
            }
            match options.provider.as_str() {
                // Gemini CLI carries the wait in google.rpc.RetryInfo inside the body.
                "gemini-cli" => body_json
                    .as_ref()
                    .and_then(crate::executors::gemini_cli::parse_retry_info_ms)
                    .map(|ms| ms.div_ceil(1000)),
                // CodeBuddy 6004 frequency limit: reset instant in body text or structured fields.
                "codebuddy-cn" | "codebuddy-intl" => body_json.as_ref().and_then(|b| {
                    crate::executors::codebuddy_cn::parse_code_6004_reset_ms(b, crate::routing::classify::now_ms())
                        .map(|ms| ms.div_ceil(1000))
                }),
                // Orcarouter also sends x-ratelimit-reset(-after) and HTTP-date Retry-After.
                "orcarouter" => {
                    let mut map = reqwest::header::HeaderMap::new();
                    for (k, v) in &headers {
                        if let (Ok(name), Ok(val)) = (
                            reqwest::header::HeaderName::from_bytes(k.as_bytes()),
                            reqwest::header::HeaderValue::from_str(v),
                        ) {
                            map.append(name, val);
                        }
                    }
                    crate::executors::orcarouter::parse_retry_after_ms(&map, crate::routing::classify::now_ms())
                        .map(|ms| ms.div_ceil(1000))
                }
                _ => None,
            }
        });
        let message = body_json
            .as_ref()
            .and_then(|v| {
                v.get("error")
                    .and_then(|e| e.get("message").or(Some(e)))
                    .and_then(|m| m.as_str().map(str::to_string))
                    .or_else(|| v.get("message").and_then(|m| m.as_str()).map(str::to_string))
            })
            .unwrap_or_else(|| {
                let txt = String::from_utf8_lossy(&bytes).trim().to_string();
                if txt.is_empty() {
                    format!("Upstream HTTP {status}")
                } else {
                    txt
                }
            });
        return ChatCoreResult::Error {
            status,
            message,
            headers,
            retry_after,
            model_quota: status == 429 && body_json.as_ref().is_some_and(|body| model_quota_only(body, &options.model)),
        };
    }

    if replay.observes() && resp_format == target_format {
        provider_resp.body = observe_replay(provider_resp.body, &provider_resp.headers, Arc::clone(&replay)).await;
    }

    if fold_forced && let ExecutorBody::Stream(_) | ExecutorBody::Bytes(_) = &provider_resp.body {
        let b = if resp_format == FORMAT_OPENAI_RESPONSES {
            match read_body_bytes_with_idle_timeout(
                provider_resp.body,
                crate::config::responses_json_idle_timeout_ms(),
            )
            .await
            {
                Ok(b) => b,
                Err((err_status, message)) => {
                    return ChatCoreResult::Error {
                        status: err_status,
                        message,
                        headers: provider_resp.headers,
                        retry_after: None, model_quota: false,
                    };
                }
            }
        } else {
            read_body_bytes(provider_resp.body).await.unwrap_or_default()
        };
        let text = String::from_utf8_lossy(&b);
        // Codex/Responses keeps its dedicated fold below; chat SSE uses upstream parseSSEToOpenAIResponse.
        if resp_format != FORMAT_OPENAI_RESPONSES && let Some(folded) = parse_sse_to_openai_response(&text, &options.model) {
            if let Some(err) = folded.get("error").filter(|_| folded.get("choices").is_none()) {
                let message = err["message"].as_str().map(str::to_owned).unwrap_or_else(|| err.to_string());
                return ChatCoreResult::Error { status: 502, message, headers: provider_resp.headers, retry_after: None, model_quota: false };
            }
            provider_resp.body = ExecutorBody::Json(folded);
        } else {
            provider_resp.body = ExecutorBody::Bytes(b);
        }
    }

    if !stream || fold_forced {
        let raw_json = match provider_resp.body {
            ExecutorBody::Json(v) => v,
            ExecutorBody::Bytes(b) if options.provider == "cursor" => {
                // ConnectRPC frames: collect the decoded stream into one chat.completion (cursor.js non-stream path).
                let decoded = crate::executors::cursor::decode_non_stream(&b, &options.model);
                serde_json::from_slice::<Value>(&decoded).unwrap_or(Value::Null)
            }
            ExecutorBody::Stream(rx) if options.provider == "cursor" => {
                let b = read_body_bytes(ExecutorBody::Stream(rx)).await.unwrap_or_default();
                let decoded = crate::executors::cursor::decode_non_stream(&b, &options.model);
                serde_json::from_slice::<Value>(&decoded).unwrap_or(Value::Null)
            }
            ExecutorBody::Bytes(b) => {
                if let Ok(v) = serde_json::from_slice::<Value>(&b) {
                    v
                } else if options.provider == "zed"
                    || (resp_format == FORMAT_OPENAI && !namespace_tools.is_empty())
                {
                    openai_stream_to_json(&String::from_utf8_lossy(&b), &options.model)
                } else if resp_format == FORMAT_OPENAI_RESPONSES {
                    // Upstream streamToJsonConverter.js: forced-stream Responses (codex) is folded, not last-line.
                    responses_stream_to_json(&String::from_utf8_lossy(&b), &options.model)
                } else if let Some(v) = parse_sse_text_to_last_json(&String::from_utf8_lossy(&b)) {
                    v
                } else {
                    return ChatCoreResult::Error {
                        status: 502,
                        message: "Invalid JSON response from upstream".to_string(),
                        headers: provider_resp.headers,
                        retry_after: None, model_quota: false,
                    };
                }
            }
            ExecutorBody::Stream(rx) => {
                let b = if resp_format == FORMAT_OPENAI_RESPONSES {
                    match read_body_bytes_with_idle_timeout(
                        ExecutorBody::Stream(rx),
                        crate::config::responses_json_idle_timeout_ms(),
                    )
                    .await
                    {
                        Ok(b) => b,
                        Err((err_status, message)) => {
                            return ChatCoreResult::Error {
                                status: err_status,
                                message,
                                headers: provider_resp.headers,
                                retry_after: None, model_quota: false,
                            };
                        }
                    }
                } else {
                    read_body_bytes(ExecutorBody::Stream(rx))
                        .await
                        .unwrap_or_default()
                };
                if let Ok(v) = serde_json::from_slice::<Value>(&b) {
                    v
                } else if options.provider == "zed"
                    || (resp_format == FORMAT_OPENAI && !namespace_tools.is_empty())
                {
                    openai_stream_to_json(&String::from_utf8_lossy(&b), &options.model)
                } else if resp_format == FORMAT_OPENAI_RESPONSES {
                    responses_stream_to_json(&String::from_utf8_lossy(&b), &options.model)
                } else if let Some(v) = parse_sse_text_to_last_json(&String::from_utf8_lossy(&b)) {
                    v
                } else {
                    return ChatCoreResult::Error {
                        status: 502,
                        message: "Invalid streaming body for non-stream request".to_string(),
                        headers: provider_resp.headers,
                        retry_after: None, model_quota: false,
                    };
                }
            }
        };

        if let Some(hook) = &hooks.on_request_success {
            hook().await;
        }

        let mut raw_json = raw_json;
        crate::executors::opencode::rewrite_tool_names(&mut raw_json, &opencode_aliases);
        if let Some(map) = &tool_name_map {
            crate::services::claude_cloak::decloak_tool_names(&mut raw_json, map);
        }
        let usage = hooks.on_usage.as_ref().map(|_| usage_counts_from_body(&raw_json).unwrap_or_default());
        let mut translated = if needs_translation(&resp_format, &source_format) {
            translate_non_streaming_response(&raw_json, &resp_format, &source_format)
        } else {
            raw_json
        };

        crate::translator::openai_responses::restore_namespace_tools(&mut translated, &namespace_tools);

        if source_format == FORMAT_OPENAI
            && let Some(obj) = translated.as_object_mut()
        {
            obj.entry("object").or_insert_with(|| json!("chat.completion"));
            obj.entry("created")
                .or_insert_with(|| json!(now_unix_secs()));
        }

        if let (Some(hook), Some(counts)) = (&hooks.on_usage, usage) {
            hook(counts).await;
        }
        return ChatCoreResult::Success(build_json_response(
            200,
            &provider_resp.headers,
            &translated,
        ));
    }

    if let Some(hook) = &hooks.on_request_success {
        hook().await;
    }

    // A streaming client can receive a complete JSON response from generateContent.
    if options.provider == "antigravity" && provider_resp.headers.iter().any(|(name, value)| name.eq_ignore_ascii_case("content-type") && value.split(';').next().is_some_and(|v| v.trim().eq_ignore_ascii_case("application/json"))) {
        let bytes = match read_body_bytes(provider_resp.body).await {
            Ok(bytes) => bytes,
            Err(message) => return ChatCoreResult::Error { status: 502, message, headers: provider_resp.headers, retry_after: None, model_quota: false },
        };
        provider_resp.body = match serde_json::from_slice(&bytes) {
            Ok(value) => ExecutorBody::Json(value),
            Err(_) => return ChatCoreResult::Error { status: 502, message: "Invalid JSON response from upstream".to_string(), headers: provider_resp.headers, retry_after: None, model_quota: false },
        };
    }

    if let Some((_, ct)) = provider_resp
        .headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
    {
        let ct_lower = ct.trim().to_ascii_lowercase();
        let is_ollama_ndjson = ct_lower.contains("application/x-ndjson")
            && crate::providers::lookup(&options.provider)
                .is_some_and(|p| p.format.as_deref() == Some("ollama"));
        if !ct_lower.is_empty()
            && !is_ollama_ndjson
            && !ct_lower.contains("text/event-stream")
            && !ct_lower.contains("application/json")
        {
            return ChatCoreResult::Error {
                status: 502,
                message: format!("upstream non-SSE ({}): {ct_lower}", provider_resp.status),
                headers: provider_resp.headers,
                retry_after: None, model_quota: false,
            };
        }
    }

    // Streaming path
    let rx = match provider_resp.body {
        ExecutorBody::Stream(rx) => rx,
        ExecutorBody::Bytes(b) => {
            let (tx, rx) = mpsc::channel(1);
            let _ = tx.send(Ok(b)).await;
            rx
        }
        ExecutorBody::Json(v) => {
            let (tx, rx) = mpsc::channel(1);
            let line = format!("data: {}\n\n", serde_json::to_string(&v).unwrap_or_default());
            let _ = tx.send(Ok(line.into_bytes())).await;
            rx
        }
    };

    let rx = match &hooks.on_usage {
        Some(hook) => tap_usage(rx, hook.clone()),
        None => rx,
    };
    let body = crate::handlers::sse::translate_sse_with_tool_maps(rx, resp_format, source_format, tool_name_map, namespace_tools, opencode_aliases);
    ChatCoreResult::Success(build_sse_response(&provider_resp.headers, body))
}

#[cfg(test)]
mod header_tests {
    use super::*;

    #[tokio::test]
    async fn antigravity_image_json_reaches_stream_and_nonstream_clients() {
        struct Image;
        impl Executor for Image {
            fn execute<'a>(&'a self, _: ExecutorRequest) -> BoxFuture<'a, Result<ExecutorResponse, String>> {
                Box::pin(async move {
                    let payload = json!({"response":{"candidates":[{"content":{"role":"model","parts":[{"text":"Here"},{"inlineData":{"mimeType":"image/png","data":"YWJj"}}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":1,"candidatesTokenCount":2,"totalTokenCount":3}}});
                    let (tx, rx) = mpsc::channel(2);
                    let bytes = serde_json::to_vec_pretty(&payload).unwrap();
                    let mid = bytes.len() / 2;
                    tx.send(Ok(bytes[..mid].to_vec())).await.unwrap();
                    tx.send(Ok(bytes[mid..].to_vec())).await.unwrap();
                    Ok(ExecutorResponse { status: 200, headers: vec![("content-type".into(), "application/json".into())], body: ExecutorBody::Stream(rx), url: None, response_format: None })
                })
            }
        }
        for stream in [false, true] {
            let options = ChatCoreOptions {
                body: json!({"stream":stream,"modalities":["text","image"],"messages":[{"role":"user","content":"draw"}]}),
                provider: "antigravity".into(), model: "gemini-3.1-flash-image".into(),
                credentials: Credentials::default(), source_format_override: None, endpoint_path: None, accept_header: None, user_agent: None,
                client_tool: None, provider_session_id: None, replay: None, first_response_timeout: None, token_saver: None, prompt_injections: vec![],
            };
            let ChatCoreResult::Success(response) = handle_chat_core(options, &Image, &ChatCoreHooks::default()).await else { panic!("request failed") };
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let text = String::from_utf8(bytes.to_vec()).unwrap();
            assert!(text.contains("data:image/png;base64,YWJj"), "{text}");
            if stream { assert!(text.contains("data: [DONE]"), "{text}"); }
            else { assert_eq!(serde_json::from_str::<Value>(&text).unwrap()["choices"][0]["message"]["images"][0]["image_url"]["url"], "data:image/png;base64,YWJj"); }
        }
    }

    #[tokio::test]
    async fn headroom_skipped_when_prompt_cache_in_use() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static HITS: AtomicUsize = AtomicUsize::new(0);
        let app = axum::Router::new().route("/v1/compress", axum::routing::post(|axum::Json(b): axum::Json<Value>| async move {
            HITS.fetch_add(1, Ordering::SeqCst);
            axum::Json(json!({"messages": b["messages"], "tokens_saved": 0}))
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        struct Ok200;
        impl Executor for Ok200 {
            fn execute<'a>(&'a self, _: ExecutorRequest) -> BoxFuture<'a, Result<ExecutorResponse, String>> {
                Box::pin(async { Ok(ExecutorResponse { status: 200, headers: vec![], body: ExecutorBody::Json(json!({})), url: None, response_format: None }) })
            }
        }
        let tool_log = "line\n".repeat(500);
        for (provider, model, expect) in [("claude", "claude-opus-5-5", 0), ("codex", "gpt-6.1-terra", 1)] {
            let before = HITS.load(Ordering::SeqCst);
            let options = ChatCoreOptions {
                body: json!({"stream":false,"messages":[{"role":"user","content":"run"},{"role":"assistant","content":null,"tool_calls":[{"id":"c","type":"function","function":{"name":"bash","arguments":"{}"}}]},{"role":"tool","tool_call_id":"c","content":tool_log},{"role":"user","content":"next"}]}),
                provider: provider.into(), model: model.into(),
                credentials: Credentials { access_token: Some("synthetic".into()), ..Default::default() },
                source_format_override: None, endpoint_path: None, accept_header: None, user_agent: None,
                client_tool: None, provider_session_id: None, replay: None, first_response_timeout: None,
                token_saver: Some(TokenSaverConfig { token_saver_enabled: true, headroom_enabled: true, headroom_url: url.clone(), headroom_timeout_ms: 3000, ..Default::default() }),
                prompt_injections: vec![],
            };
            let _ = handle_chat_core(options, &Ok200, &ChatCoreHooks::default()).await;
            assert_eq!(HITS.load(Ordering::SeqCst) - before, expect, "{provider}");
        }
    }

    #[tokio::test]
    async fn production_prompt_stack_reaches_claude_and_antigravity() {
        struct Capture(std::sync::Mutex<Option<Value>>);
        impl Executor for Capture {
            fn execute<'a>(&'a self, req: ExecutorRequest) -> BoxFuture<'a, Result<ExecutorResponse, String>> {
                Box::pin(async move {
                    *self.0.lock().unwrap() = Some(req.body);
                    Ok(ExecutorResponse { status: 200, headers: vec![], body: ExecutorBody::Json(json!({})), url: None, response_format: None })
                })
            }
        }
        let caveman = crate::services::rtk_caveman_prompts::get_caveman_prompt("ultra").unwrap();
        let ponytail = crate::services::rtk_ponytail_prompt::get_ponytail_prompt("ultra").unwrap();
        for (provider, model) in [("claude", "claude-haiku-5-5"), ("antigravity", "gemini-4-hydrogen-high")] {
            let capture = Capture(std::sync::Mutex::new(None));
            let options = ChatCoreOptions {
                body: json!({"stream":false,"max_tokens":200,"messages":[{"role":"user","content":"Reply with exactly: pong"}]}),
                provider: provider.into(), model: model.into(),
                credentials: Credentials { access_token: Some("sk-ant-oat-synthetic".into()), ..Default::default() },
                source_format_override: None, endpoint_path: None, accept_header: None, user_agent: None,
                client_tool: None, provider_session_id: None, replay: None, first_response_timeout: None,
                token_saver: Some(TokenSaverConfig { token_saver_enabled:true, rtk_enabled:true, caveman_enabled:true, caveman_level:Some("full".into()), brief_level:Some("ultra".into()), ponytail_enabled:true, ponytail_level:Some("ultra".into()), ..Default::default() }),
                prompt_injections: vec![json!({"mode":"chat","turns":[{"role":"user","content":"example question"},{"role":"assistant","content":"example answer"}]})],
            };
            let _ = handle_chat_core(options, &capture, &ChatCoreHooks::default()).await;
            let mut body = capture.0.lock().unwrap().clone().unwrap();
            if provider == "claude" {
                crate::services::claude_cloak::finalize_claude_request(
                    &mut body,
                    "claude",
                    "claude",
                    Some("sk-ant-oat-synthetic"),
                    None,
                    None,
                    &Default::default(),
                    None,
                );
                let system = body["system"].as_array().unwrap();
                assert!(system[0]["text"].as_str().unwrap().starts_with("x-anthropic-billing-header:"));
                assert_eq!(system[1]["text"], "You are Claude Code, Anthropic's official CLI for Claude.");
                assert_eq!(system[1]["cache_control"]["ttl"], "1h");
                assert_eq!(system[2]["text"], ponytail);
                assert_eq!(system[3]["text"], caveman);
                assert_eq!(body["messages"][0], json!({"role":"user","content":"example question"}));
                assert_eq!(body["messages"][1], json!({"role":"assistant","content":"example answer"}));
                assert_eq!(body["messages"][2]["content"][0]["text"], "Reply with exactly: pong");
                assert!(body["metadata"]["user_id"].is_string());
            } else {
                assert_eq!(body["request"]["systemInstruction"]["parts"], json!([{"text":caveman},{"text":ponytail}]));
                assert_eq!(body["request"]["contents"], json!([
                    {"role":"user","parts":[{"text":"example question"}]},
                    {"role":"model","parts":[{"text":"example answer"}]},
                    {"role":"user","parts":[{"text":"Reply with exactly: pong"}]}
                ]));
            }
        }
    }

    #[test]
    fn gemini_non_stream_usage_matches_upstream() {
        let body = json!({"candidates":[{"content":{"parts":[{"text":"pong"}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":100,"candidatesTokenCount":5,"thoughtsTokenCount":20,"totalTokenCount":125}});
        let result = gemini_body_to_openai(&body);
        assert_eq!(result["usage"]["prompt_tokens"], 120);
        assert_eq!(result["usage"]["completion_tokens"], 5);
        assert_eq!(result["usage"]["completion_tokens_details"]["reasoning_tokens"], 20);
    }

    #[test]
    fn hop_by_hop_headers_are_not_forwarded() {
        let upstream = vec![
            ("transfer-encoding".to_string(), "chunked".to_string()),
            ("connection".to_string(), "keep-alive".to_string()),
            ("x-request-id".to_string(), "abc".to_string()),
        ];
        let res = build_json_response(200, &upstream, &json!({"ok": true}));
        assert!(res.headers().get("transfer-encoding").is_none());
        assert!(res.headers().get("connection").is_none());
        assert_eq!(res.headers().get("x-request-id").unwrap(), "abc");
    }

    #[tokio::test]
    async fn tap_usage_merges_message_start_and_message_delta() {
        let (tx, rx) = mpsc::channel(8);
        let seen = Arc::new(tokio::sync::Mutex::new(None));
        let seen_hook = Arc::clone(&seen);
        let hook: UsageHook = Arc::new(move |counts| {
            let s = Arc::clone(&seen_hook);
            Box::pin(async move {
                *s.lock().await = Some(counts);
            })
        });
        let mut out = tap_usage(rx, hook);
        tx.send(Ok(b"event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":100,\"cache_read_input_tokens\":40,\"cache_creation_input_tokens\":20,\"cache_creation\":{\"ephemeral_1h_input_tokens\":5},\"output_tokens\":0}}}\n\n".to_vec())).await.unwrap();
        tx.send(Ok(b"event: message_delta\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":35}}\n\n".to_vec())).await.unwrap();
        drop(tx);
        while out.recv().await.is_some() {}
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        let counts = seen.lock().await.unwrap();
        assert_eq!(counts.prompt_tokens, 160);
        assert_eq!(counts.cached_tokens, 40);
        assert_eq!(counts.cache_creation_tokens, 20);
        assert_eq!(counts.cache_creation_1h_tokens, 5);
        assert_eq!(counts.completion_tokens, 35);
    }

    // Synthetic Responses SSE shaped like a forced-stream codex upstream. No real ids or tokens.
    // Codex answers a non-stream request with ExecutorBody::Bytes, so this drives the real Bytes path.
    #[test]
    fn codex_forced_stream_bytes_fold_into_chat_content() {
        let sse = concat!(
            "event: response.created\n",
            "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_test\",\"created_at\":1700000000}}\n\n",
            "event: response.output_item.done\n",
            "data: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"pong\"}]}}\n\n",
            "event: response.completed\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":3,\"output_tokens\":1,\"total_tokens\":4,\"input_tokens_details\":{\"cached_tokens\":2}}}}\n\n",
        );
        let body = responses_stream_to_json(sse, "gpt-test");
        let openai = translate_non_streaming_response(&body, FORMAT_OPENAI_RESPONSES, FORMAT_OPENAI);
        assert_eq!(openai["choices"][0]["message"]["content"], "pong");
        assert_eq!(openai["model"], "gpt-test");
        assert_eq!(openai["usage"]["prompt_tokens"], 3);
        assert_eq!(openai["usage"]["prompt_tokens_details"]["cached_tokens"], 2);
        // The Bytes branch must not fall back to last-line parsing (which loses output).
        let last_line = parse_sse_text_to_last_json(sse).unwrap();
        assert!(last_line.get("output").is_none());
    }
}

#[cfg(test)]
mod usage_cache_tests {
    use super::*;

    #[test]
    fn claude_non_stream_prompt_tokens_include_cache() {
        // sseToJsonHandler.js: prompt = input + cache_read + cache_creation.
        let out = claude_body_to_openai(&json!({
            "id":"m","type":"message","role":"assistant","content":[{"type":"text","text":"pong"}],
            "stop_reason":"end_turn",
            "usage":{"input_tokens":6,"cache_read_input_tokens":2000,"cache_creation_input_tokens":560,"output_tokens":4}
        }));
        assert_eq!(out["usage"]["prompt_tokens"], 2566);
        assert_eq!(out["usage"]["total_tokens"], 2570);
        assert_eq!(out["usage"]["prompt_tokens_details"]["cached_tokens"], 2000);
        assert_eq!(out["usage"]["prompt_tokens_details"]["cache_creation_tokens"], 560);
    }

    #[tokio::test]
    async fn antigravity_bad_inline_data_returns_400_and_ollama_ndjson_is_allowed() {
        struct StubNdjson(&'static str, &'static [u8]);
        impl Executor for StubNdjson {
            fn execute<'a>(&'a self, _: ExecutorRequest) -> BoxFuture<'a, Result<ExecutorResponse, String>> {
                Box::pin(async move {
                    Ok(ExecutorResponse {
                        status: 200,
                        headers: vec![("content-type".into(), self.0.into())],
                        body: ExecutorBody::Bytes(self.1.to_vec()),
                        url: None,
                        response_format: None,
                    })
                })
            }
        }
        let bad_inline = ChatCoreOptions {
            body: json!({"request":{"contents":[{"role":"user","parts":[{"inlineData":{"mimeType":"application/octet-stream","data":"QQ=="}}]}]}}),
            provider: "claude".into(),
            model: "claude-sonnet-4-6".into(),
            credentials: Credentials::default(),
            source_format_override: Some(FORMAT_ANTIGRAVITY.into()),
            endpoint_path: None,
            accept_header: None,
            user_agent: None,
            client_tool: None,
            provider_session_id: None, replay: None,
            first_response_timeout: None,
            token_saver: None,
            prompt_injections: vec![],
        };
        assert!(matches!(
            handle_chat_core(bad_inline, &StubNdjson("text/event-stream", b""), &ChatCoreHooks::default()).await,
            ChatCoreResult::Error { status: 400, .. }
        ));

        let ndjson = br#"{"model":"qwen3","message":{"role":"assistant","content":"OK"},"done":true}"#;
        let ok_ollama = ChatCoreOptions {
            body: json!({"stream":true,"messages":[{"role":"user","content":"hi"}]}),
            provider: "ollama".into(),
            model: "qwen3".into(),
            credentials: Credentials::default(),
            source_format_override: None,
            endpoint_path: None,
            accept_header: None,
            user_agent: None,
            client_tool: None,
            provider_session_id: None, replay: None,
            first_response_timeout: None,
            token_saver: None,
            prompt_injections: vec![],
        };
        assert!(matches!(
            handle_chat_core(ok_ollama, &StubNdjson("application/x-ndjson", ndjson), &ChatCoreHooks::default()).await,
            ChatCoreResult::Success(_)
        ));

        let html_err = ChatCoreOptions {
            body: json!({"stream":true,"messages":[{"role":"user","content":"hi"}]}),
            provider: "ollama".into(),
            model: "qwen3".into(),
            credentials: Credentials::default(),
            source_format_override: None,
            endpoint_path: None,
            accept_header: None,
            user_agent: None,
            client_tool: None,
            provider_session_id: None, replay: None,
            first_response_timeout: None,
            token_saver: None,
            prompt_injections: vec![],
        };
        assert!(matches!(
            handle_chat_core(html_err, &StubNdjson("text/html", b"<html>bad</html>"), &ChatCoreHooks::default()).await,
            ChatCoreResult::Error { status: 502, .. }
        ));
    }
}
