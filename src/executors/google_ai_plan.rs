use std::collections::HashMap;
use std::time::Duration;

use reqwest::Client;
use serde_json::{Map, Value, json};

pub const GOOGLE_AI_PLAN_INTERACTIONS_URL: &str =
    "https://generativelanguage.googleapis.com/v1beta/interactions:createPerUserQuota";
pub const GOOGLE_AI_PLAN_USER_AGENT: &str = "opencode/2.5.1";
pub const HEAD_BUFFER_MAX_MS: u64 = 15_000;
const SKIP_THOUGHT_SIGNATURE: &str = "skip_thought_signature_validator";
const PACKED_SIGNATURE_PREFIX: &str = "gaip1:";
const FORBIDDEN_HEADERS: [&str; 4] = ["x-goog-api-key", "x-goog-user-project", "dpop", "authorization"];
const PROP_DELAYS_MS: [u64; 4] = [2_000, 4_000, 8_000, 15_000];

pub fn rpc_status_http(code: &str) -> u16 {
    match code {
        "INVALID_ARGUMENT" | "FAILED_PRECONDITION" => 400,
        "UNAUTHENTICATED" => 401,
        "PERMISSION_DENIED" => 403,
        "NOT_FOUND" => 404,
        "RESOURCE_EXHAUSTED" => 429,
        "INTERNAL" => 500,
        "UNAVAILABLE" => 503,
        "DEADLINE_EXCEEDED" => 504,
        _ => 502,
    }
}

pub fn is_real_signature(sig: &str) -> bool {
    let t = sig.trim();
    !t.is_empty()
        && t != SKIP_THOUGHT_SIGNATURE
        && !t.starts_with(PACKED_SIGNATURE_PREFIX)
        && !crate::services::thought_signature_store::is_placeholder_signature(t)
}

pub fn pack_signature(thoughts: &[String], own: Option<&str>) -> String {
    let clean_thoughts: Vec<&str> = thoughts
        .iter()
        .map(String::as_str)
        .filter(|s| is_real_signature(s))
        .collect();
    let clean_own = own.filter(|s| is_real_signature(s)).unwrap_or("");
    if clean_thoughts.is_empty() && clean_own.is_empty() {
        return SKIP_THOUGHT_SIGNATURE.to_string();
    }
    format!(
        "{PACKED_SIGNATURE_PREFIX}{}:{clean_own}",
        clean_thoughts.join(",")
    )
}

pub fn unpack_signature(sig: Option<&str>) -> (Vec<String>, Option<String>) {
    let Some(raw) = sig.map(str::trim).filter(|s| !s.is_empty()) else {
        return (Vec::new(), None);
    };
    if let Some(rest) = raw.strip_prefix(PACKED_SIGNATURE_PREFIX)
        && let Some((th, own)) = rest.split_once(':')
    {
        let thoughts = th
            .split(',')
            .map(str::trim)
            .filter(|s| is_real_signature(s))
            .map(str::to_string)
            .collect();
        let own_sig = is_real_signature(own).then(|| own.to_string());
        return (thoughts, own_sig);
    }
    if is_real_signature(raw) {
        (Vec::new(), Some(raw.to_string()))
    } else {
        (Vec::new(), None)
    }
}

fn unwrap_result(resp: &Value) -> Value {
    if let Some(obj) = resp.as_object()
        && obj.len() == 1
        && let Some(inner) = obj.get("result")
    {
        return inner.clone();
    }
    resp.clone()
}

pub fn gemini_to_interactions_body(model: &str, body: &Value) -> Value {
    let src = body.get("request").filter(|v| v.is_object()).unwrap_or(body);
    let clean_model = model.strip_prefix("models/").unwrap_or(model);
    let mut out = Map::new();
    out.insert("model".into(), json!(clean_model));
    out.insert("store".into(), json!(false));
    out.insert("stream".into(), json!(true));

    if let Some(sys) = src.get("systemInstruction") {
        let txt = match sys {
            Value::String(s) => s.clone(),
            Value::Object(o) => o
                .get("parts")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|p| p.get("text").and_then(Value::as_str))
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .unwrap_or_default(),
            _ => String::new(),
        };
        if !txt.trim().is_empty() {
            out.insert("system_instruction".into(), json!(txt));
        }
    }

    if let Some(tools) = src.get("tools").and_then(Value::as_array) {
        let mut flat = Vec::new();
        for t in tools {
            if let Some(decls) = t.get("functionDeclarations").and_then(Value::as_array) {
                for fn_decl in decls {
                    let Some(name) = fn_decl.get("name").and_then(Value::as_str) else {
                        continue;
                    };
                    let params = fn_decl
                        .get("parameters")
                        .or_else(|| fn_decl.get("parametersJsonSchema"))
                        .cloned()
                        .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
                    let mut entry = json!({
                        "type": "function",
                        "name": name,
                        "parameters": params,
                    });
                    if let Some(desc) = fn_decl.get("description").and_then(Value::as_str) {
                        entry["description"] = json!(desc);
                    }
                    flat.push(entry);
                }
            }
        }
        if !flat.is_empty() {
            out.insert("tools".into(), Value::Array(flat));
        }
    }

    let mut gen_cfg = Map::new();
    if let Some(gc) = src.get("generationConfig").and_then(Value::as_object) {
        if let Some(tc) = gc.get("thinkingConfig").and_then(Value::as_object) {
            if let Some(lvl) = tc.get("thinkingLevel").and_then(Value::as_str) {
                gen_cfg.insert("thinking_level".into(), json!(lvl.to_ascii_lowercase()));
            }
            if tc.get("includeThoughts").and_then(Value::as_bool) != Some(false) {
                gen_cfg.insert("thinking_summaries".into(), json!("auto"));
            }
        }
        for (src_k, dst_k) in [
            ("maxOutputTokens", "max_output_tokens"),
            ("temperature", "temperature"),
            ("topP", "top_p"),
            ("stopSequences", "stop_sequences"),
        ] {
            if let Some(v) = gc.get(src_k) {
                gen_cfg.insert(dst_k.into(), v.clone());
            }
        }
    }
    if let Some(fcc) = src.pointer("/toolConfig/functionCallingConfig").and_then(Value::as_object) {
        let mode = fcc.get("mode").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
        let allowed = fcc.get("allowedFunctionNames").and_then(Value::as_array);
        if mode == "any" && allowed.is_some_and(|a| !a.is_empty()) {
            gen_cfg.insert(
                "tool_choice".into(),
                json!({ "allowed_tools": { "mode": "any", "tools": allowed.unwrap() } }),
            );
        } else if matches!(mode.as_str(), "any" | "none") {
            gen_cfg.insert("tool_choice".into(), json!(mode));
        }
    }
    if !gen_cfg.is_empty() {
        out.insert("generation_config".into(), Value::Object(gen_cfg));
    }

    let mut input_turns: Vec<Value> = Vec::new();
    let mut unanswered_by_name: HashMap<String, Vec<String>> = HashMap::new();
    let mut call_seq = 0usize;

    if let Some(contents) = src.get("contents").and_then(Value::as_array) {
        for turn in contents {
            let role = turn.get("role").and_then(Value::as_str).unwrap_or("user");
            let parts = turn.get("parts").and_then(Value::as_array).cloned().unwrap_or_default();
            if role == "model" {
                let mut thoughts: Vec<Value> = Vec::new();
                let mut rest: Vec<Value> = Vec::new();
                for part in parts {
                    let raw_sig = part.get("thoughtSignature").and_then(Value::as_str);
                    if let Some(fc) = part.get("functionCall") {
                        let (packed_thoughts, own_sig) = unpack_signature(raw_sig);
                        for ts in packed_thoughts {
                            thoughts.push(json!({ "type": "thought", "signature": ts }));
                        }
                        let name = fc.get("name").and_then(Value::as_str).unwrap_or("tool");
                        let call_id = fc
                            .get("id")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .unwrap_or_else(|| {
                                call_seq += 1;
                                format!("call_{call_seq}")
                            });
                        unanswered_by_name
                            .entry(name.to_owned())
                            .or_default()
                            .push(call_id.clone());
                        let mut call_obj = json!({
                            "type": "function_call",
                            "id": call_id,
                            "name": name,
                            "arguments": fc.get("args").cloned().unwrap_or_else(|| json!({})),
                        });
                        if let Some(sig) = own_sig {
                            call_obj["signature"] = json!(sig);
                        } else if !thoughts.is_empty() {
                            // signed via thoughts
                        } else {
                            call_obj["signature"] = json!(SKIP_THOUGHT_SIGNATURE);
                        }
                        rest.push(call_obj);
                    } else if part.get("thought").and_then(Value::as_bool) == Some(true)
                        || (part.get("text").and_then(Value::as_str).is_none_or(str::is_empty)
                            && raw_sig.is_some_and(is_real_signature))
                    {
                        if let Some(sig) = raw_sig.filter(|s| is_real_signature(s)) {
                            let mut th = json!({ "type": "thought", "signature": sig });
                            if let Some(txt) = part.get("text").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                                th["summary"] = json!([txt]);
                            }
                            thoughts.push(th);
                        }
                    } else if let Some(txt) = part.get("text").and_then(Value::as_str) {
                        if let Some(last) = rest.last_mut()
                            && last.get("type").and_then(Value::as_str) == Some("model_output")
                            && let Some(prev) = last.get("text").and_then(Value::as_str)
                        {
                            last["text"] = json!(format!("{prev}{txt}"));
                        } else {
                            rest.push(json!({ "type": "model_output", "text": txt }));
                        }
                    }
                }
                let mut turn_items = thoughts;
                turn_items.extend(rest);
                if !turn_items.is_empty() {
                    input_turns.push(json!({ "role": "model", "content": turn_items }));
                }
            } else {
                let mut user_content: Vec<Value> = Vec::new();
                let flush_user = |items: &mut Vec<Value>, turns: &mut Vec<Value>| {
                    if !items.is_empty() {
                        turns.push(json!({ "role": "user", "content": std::mem::take(items) }));
                    }
                };
                for part in parts {
                    if let Some(fr) = part.get("functionResponse") {
                        flush_user(&mut user_content, &mut input_turns);
                        let name = fr.get("name").and_then(Value::as_str).unwrap_or("tool");
                        let call_id = fr
                            .get("id")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .or_else(|| {
                                unanswered_by_name
                                    .get_mut(name)
                                    .and_then(|q| (!q.is_empty()).then(|| q.remove(0)))
                            })
                            .unwrap_or_else(|| {
                                call_seq += 1;
                                format!("call_{call_seq}")
                            });
                        let res_val = unwrap_result(fr.get("response").unwrap_or(&Value::Null));
                        input_turns.push(json!({
                            "type": "function_result",
                            "call_id": call_id,
                            "name": name,
                            "result": res_val,
                            "is_error": false,
                        }));
                    } else if let Some(txt) = part.get("text").and_then(Value::as_str) {
                        user_content.push(json!({ "type": "text", "text": txt }));
                    } else if let Some(inline) = part.get("inlineData") {
                        let mime = inline.get("mimeType").and_then(Value::as_str).unwrap_or("application/octet-stream");
                        let b64 = inline.get("data").and_then(Value::as_str).unwrap_or("");
                        let kind = if mime.starts_with("image/") {
                            "image"
                        } else if mime.starts_with("audio/") {
                            "audio"
                        } else if mime.starts_with("video/") {
                            "video"
                        } else {
                            "document"
                        };
                        user_content.push(json!({ "type": kind, "data": b64, "mime_type": mime }));
                    } else if let Some(fd) = part.get("fileData") {
                        let mime = fd.get("mimeType").and_then(Value::as_str).unwrap_or("application/octet-stream");
                        let uri = fd.get("fileUri").and_then(Value::as_str).unwrap_or("");
                        let kind = if mime.starts_with("image/") {
                            "image"
                        } else if mime.starts_with("audio/") {
                            "audio"
                        } else if mime.starts_with("video/") {
                            "video"
                        } else {
                            "document"
                        };
                        user_content.push(json!({ "type": kind, "uri": uri, "mime_type": mime }));
                    }
                }
                flush_user(&mut user_content, &mut input_turns);
            }
        }
    }

    out.insert("input".into(), Value::Array(input_turns));
    Value::Object(out)
}

#[derive(Default)]
struct OpenStep {
    kind: String,
    name: String,
    id: String,
    args_buf: String,
    signature: String,
}

#[derive(Default)]
pub struct InteractionsToGemini {
    steps: HashMap<u64, OpenStep>,
    pending_thoughts: Vec<String>,
    completed: bool,
    emitted_output: bool,
}

impl InteractionsToGemini {
    pub fn push_event(&mut self, ev: &Value) -> Result<Vec<Value>, (u16, String)> {
        let mut out = Vec::new();
        let ev_type = ev
            .get("event_type")
            .or_else(|| ev.get("type"))
            .and_then(Value::as_str)
            .unwrap_or("");
        match ev_type {
            "error" => {
                let code = ev
                    .pointer("/error/code")
                    .or_else(|| ev.get("code"))
                    .and_then(Value::as_str)
                    .unwrap_or("INTERNAL");
                let msg = ev
                    .pointer("/error/message")
                    .or_else(|| ev.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("Interactions upstream error")
                    .to_string();
                return Err((rpc_status_http(code), msg));
            }
            "step.start" => {
                let idx = ev.get("step_index").and_then(Value::as_u64).unwrap_or(0);
                let step = ev.get("step").unwrap_or(ev);
                let kind = step.get("type").and_then(Value::as_str).unwrap_or("").to_string();
                let mut open = OpenStep {
                    kind: kind.clone(),
                    name: step.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
                    id: step.get("id").and_then(Value::as_str).unwrap_or("").to_string(),
                    args_buf: String::new(),
                    signature: step.get("signature").and_then(Value::as_str).unwrap_or("").to_string(),
                };
                if kind == "thought" {
                    if let Some(sum) = step.get("summary").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                        self.emitted_output = true;
                        out.push(gemini_chunk(vec![json!({ "text": sum, "thought": true })], None, None));
                    }
                } else if kind == "model_output"
                    && let Some(txt) = step.get("text").and_then(Value::as_str).filter(|s| !s.is_empty())
                {
                    self.emitted_output = true;
                    out.push(gemini_chunk(vec![json!({ "text": txt })], None, None));
                } else if kind == "function_call"
                    && let Some(args) = step.get("arguments")
                    && !args.is_null()
                {
                    open.args_buf = if let Some(s) = args.as_str() {
                        s.to_string()
                    } else {
                        args.to_string()
                    };
                }
                self.steps.insert(idx, open);
            }
            "step.delta" => {
                let idx = ev.get("step_index").and_then(Value::as_u64).unwrap_or(0);
                let delta = ev.get("delta").unwrap_or(ev);
                let entry = self.steps.entry(idx).or_insert_with(|| {
                    let kind = if delta.get("arguments_delta").is_some() {
                        "function_call"
                    } else if delta.get("thought_summary").is_some() || delta.get("thought_signature").is_some() {
                        "thought"
                    } else {
                        "model_output"
                    };
                    OpenStep {
                        kind: kind.to_string(),
                        ..Default::default()
                    }
                });
                if let Some(txt) = delta.get("text").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    self.emitted_output = true;
                    out.push(gemini_chunk(vec![json!({ "text": txt })], None, None));
                }
                if let Some(sum) = delta.get("thought_summary").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    self.emitted_output = true;
                    out.push(gemini_chunk(vec![json!({ "text": sum, "thought": true })], None, None));
                }
                if let Some(sig) = delta.get("thought_signature").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    entry.signature = sig.to_string();
                }
                if let Some(sig) = delta.get("signature").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    entry.signature = sig.to_string();
                }
                if let Some(ad) = delta.get("arguments_delta").and_then(Value::as_str) {
                    entry.args_buf.push_str(ad);
                }
            }
            "step.stop" => {
                let idx = ev.get("step_index").and_then(Value::as_u64).unwrap_or(0);
                if let Some(entry) = self.steps.remove(&idx) {
                    if entry.kind == "thought" {
                        if is_real_signature(&entry.signature) {
                            self.pending_thoughts.push(entry.signature);
                        }
                    } else if entry.kind == "function_call" {
                        let args: Value = serde_json::from_str(&entry.args_buf).unwrap_or_else(|_| json!({}));
                        let packed = pack_signature(&self.pending_thoughts, Some(&entry.signature));
                        self.pending_thoughts.clear();
                        let mut fc = json!({ "name": entry.name, "args": args });
                        if !entry.id.is_empty() {
                            fc["id"] = json!(entry.id);
                        }
                        self.emitted_output = true;
                        out.push(gemini_chunk(
                            vec![json!({ "functionCall": fc, "thoughtSignature": packed })],
                            None,
                            None,
                        ));
                    }
                }
            }
            "interaction.completed" => {
                self.completed = true;
                let inter = ev.get("interaction").unwrap_or(ev);
                let st = inter.get("status").and_then(Value::as_str).unwrap_or("completed");
                let finish = match st {
                    "completed" | "requires_action" => "STOP",
                    "incomplete" => "MAX_TOKENS",
                    other => {
                        let code = inter
                            .pointer("/error/code")
                            .and_then(Value::as_str)
                            .unwrap_or(other);
                        let msg = inter
                            .pointer("/error/message")
                            .and_then(Value::as_str)
                            .unwrap_or("Interaction did not complete");
                        return Err((rpc_status_http(code), msg.to_string()));
                    }
                };
                let mut parts = Vec::new();
                for sig in self.pending_thoughts.drain(..) {
                    parts.push(json!({ "thoughtSignature": sig }));
                }
                let usage = inter.get("usage").and_then(Value::as_object).map(|u| {
                    json!({
                        "promptTokenCount": u.get("total_input_tokens").and_then(Value::as_u64).unwrap_or(0),
                        "cachedContentTokenCount": u.get("total_cached_tokens").and_then(Value::as_u64).unwrap_or(0),
                        "candidatesTokenCount": u.get("total_output_tokens").and_then(Value::as_u64).unwrap_or(0),
                        "thoughtsTokenCount": u.get("total_thought_tokens").and_then(Value::as_u64).unwrap_or(0),
                        "totalTokenCount": u.get("total_tokens").and_then(Value::as_u64).unwrap_or(0),
                    })
                });
                self.emitted_output = true;
                out.push(gemini_chunk(parts, Some(finish), usage.as_ref()));
            }
            _ => {}
        }
        Ok(out)
    }

    pub fn is_completed(&self) -> bool {
        self.completed
    }

    pub fn has_emitted_output(&self) -> bool {
        self.emitted_output
    }
}

fn gemini_chunk(parts: Vec<Value>, finish_reason: Option<&str>, usage: Option<&Value>) -> Value {
    let mut cand = json!({
        "content": { "role": "model", "parts": parts },
        "index": 0,
    });
    if let Some(fr) = finish_reason {
        cand["finishReason"] = json!(fr);
    }
    let mut root = json!({ "candidates": [cand] });
    if let Some(u) = usage {
        root["usageMetadata"] = u.clone();
    }
    root
}

pub fn fold_gemini_chunks(chunks: &[Value]) -> Value {
    let mut merged_parts: Vec<Value> = Vec::new();
    let mut finish_reason: Option<String> = None;
    let mut usage: Option<Value> = None;
    for chunk in chunks {
        if let Some(u) = chunk.get("usageMetadata") {
            usage = Some(u.clone());
        }
        if let Some(cand) = chunk.pointer("/candidates/0") {
            if let Some(fr) = cand.get("finishReason").and_then(Value::as_str) {
                finish_reason = Some(fr.to_string());
            }
            if let Some(parts) = cand.pointer("/content/parts").and_then(Value::as_array) {
                for p in parts {
                    let is_text = p.get("text").and_then(Value::as_str).is_some()
                        && p.get("functionCall").is_none()
                        && p.get("thoughtSignature").is_none();
                    let is_thought = p.get("thought").and_then(Value::as_bool) == Some(true);
                    if is_text
                        && let Some(last) = merged_parts.last_mut()
                        && last.get("text").and_then(Value::as_str).is_some()
                        && (last.get("thought").and_then(Value::as_bool) == Some(true)) == is_thought
                        && last.get("functionCall").is_none()
                        && last.get("thoughtSignature").is_none()
                    {
                        let prev = last["text"].as_str().unwrap_or("");
                        let cur = p["text"].as_str().unwrap_or("");
                        last["text"] = json!(format!("{prev}{cur}"));
                        continue;
                    }
                    merged_parts.push(p.clone());
                }
            }
        }
    }
    gemini_chunk(merged_parts, finish_reason.as_deref(), usage.as_ref())
}

pub fn should_retry_permission_propagation(status: u16, body: &str) -> bool {
    status == 403
        && body
            .to_ascii_lowercase()
            .contains("propagation of the new permission may take a few minutes")
}

pub fn parse_interactions_error(status: u16, body: &str, retry_after: Option<&str>) -> (u16, String, Option<u64>) {
    let raw = serde_json::from_str::<Value>(body).ok();
    let err_obj = raw.as_ref().and_then(|v| {
        if let Some(arr) = v.as_array()
            && arr.len() == 1
        {
            arr[0].get("error").or_else(|| Some(&arr[0]))
        } else {
            v.get("error").or(Some(v))
        }
    });
    let message = err_obj
        .and_then(|e| e.get("message").and_then(Value::as_str))
        .unwrap_or(body)
        .to_string();

    if status == 429 {
        let mut wait_ms: Option<u64> = None;
        if let Some(details) = err_obj.and_then(|e| e.get("details").and_then(Value::as_array)) {
            for d in details {
                if d.get("@type").and_then(Value::as_str) == Some("type.googleapis.com/google.rpc.RetryInfo")
                    && let Some(delay) = d.get("retryDelay").and_then(Value::as_str)
                    && let Some(secs) = delay.strip_suffix('s').and_then(|s| s.parse::<f64>().ok())
                {
                    wait_ms = Some((secs * 1000.0) as u64);
                }
            }
        }
        if wait_ms.is_none()
            && let Some(ra) = retry_after.and_then(|s| s.trim().parse::<u64>().ok())
        {
            wait_ms = Some(ra * 1000);
        }
        if let Some(ms) = wait_ms.filter(|&m| m >= 300_000) {
            let resets_at = crate::routing::classify::now_ms().saturating_add(ms);
            return (429, message, Some(resets_at));
        }
        return (429, message, None);
    }

    if should_retry_permission_propagation(status, body) {
        return (503, message, None);
    }

    (status, message, None)
}

pub async fn execute_interactions(
    client: &Client,
    endpoint: &str,
    model: &str,
    body: &Value,
    access_token: Option<&str>,
    raw_headers: &HashMap<String, String>,
) -> Result<reqwest::Response, String> {
    let token = access_token
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Google AI Plan requires OAuth access token".to_string())?;
    let wire_body = gemini_to_interactions_body(model, body);
    let url = if endpoint.is_empty() {
        GOOGLE_AI_PLAN_INTERACTIONS_URL.to_string()
    } else if endpoint.ends_with(":createPerUserQuota") {
        endpoint.to_string()
    } else {
        format!("{}/interactions:createPerUserQuota", endpoint.trim_end_matches('/'))
    };

    let mut attempt = 0usize;
    loop {
        let mut builder = client
            .post(&url)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .header(reqwest::header::ACCEPT, "text/event-stream")
            .header(reqwest::header::USER_AGENT, GOOGLE_AI_PLAN_USER_AGENT)
            .bearer_auth(token);
        for (k, v) in raw_headers {
            if !FORBIDDEN_HEADERS.contains(&k.to_ascii_lowercase().as_str()) {
                builder = builder.header(k, v);
            }
        }
        let resp = builder
            .body(wire_body.to_string())
            .send()
            .await
            .map_err(|e| e.without_url().to_string())?;
        let status = resp.status().as_u16();
        if status == 403 && attempt < PROP_DELAYS_MS.len() {
            let text = resp.text().await.unwrap_or_default();
            if should_retry_permission_propagation(status, &text) {
                let delay = PROP_DELAYS_MS[attempt];
                attempt += 1;
                tokio::time::sleep(Duration::from_millis(delay)).await;
                continue;
            }
            return Err(format!("HTTP 403: {text}"));
        }
        if matches!(status, 502 | 503 | 504) && attempt < 2 {
            attempt += 1;
            tokio::time::sleep(Duration::from_millis(2000)).await;
            continue;
        }
        return Ok(resp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_and_unpack_signatures_and_interactions_roundtrip() {
        let packed = pack_signature(&["realSig1".into()], Some("ownSig2"));
        assert_eq!(packed, "gaip1:realSig1:ownSig2");
        let (th, own) = unpack_signature(Some(&packed));
        assert_eq!(th, vec!["realSig1"]);
        assert_eq!(own.as_deref(), Some("ownSig2"));
        assert_eq!(
            pack_signature(&[SKIP_THOUGHT_SIGNATURE.into()], None),
            SKIP_THOUGHT_SIGNATURE
        );

        let body = json!({
            "contents": [
                { "role": "user", "parts": [{ "text": "hello" }] },
                { "role": "model", "parts": [{ "functionCall": { "name": "ping", "args": { "a": 1 } }, "thoughtSignature": "gaip1:t1:o1" }] },
                { "role": "user", "parts": [{ "functionResponse": { "name": "ping", "response": { "result": "ok" } } }] }
            ]
        });
        let wire = gemini_to_interactions_body("models/gemini-4-hydrogen", &body);
        assert_eq!(wire["model"], "gemini-4-hydrogen");
        assert_eq!(wire["input"][1]["content"][0]["type"], "thought");
        assert_eq!(wire["input"][1]["content"][1]["type"], "function_call");
        assert_eq!(wire["input"][2]["type"], "function_result");
        assert_eq!(wire["input"][2]["result"], "ok");
    }

    #[test]
    fn interactions_to_gemini_streams_and_folds_chunks() {
        let mut conv = InteractionsToGemini::default();
        let c1 = conv
            .push_event(&json!({ "event_type": "step.start", "step_index": 0, "step": { "type": "model_output", "text": "hi " } }))
            .unwrap();
        let c2 = conv
            .push_event(&json!({ "event_type": "step.delta", "step_index": 0, "delta": { "text": "there" } }))
            .unwrap();
        let c3 = conv
            .push_event(&json!({
                "event_type": "interaction.completed",
                "interaction": { "status": "completed", "usage": { "total_input_tokens": 10, "total_output_tokens": 2, "total_tokens": 12 } }
            }))
            .unwrap();
        let mut all = Vec::new();
        all.extend(c1);
        all.extend(c2);
        all.extend(c3);
        let folded = fold_gemini_chunks(&all);
        assert_eq!(folded["candidates"][0]["content"]["parts"][0]["text"], "hi there");
        assert_eq!(folded["candidates"][0]["finishReason"], "STOP");
        assert_eq!(folded["usageMetadata"]["totalTokenCount"], 12);
    }
}
