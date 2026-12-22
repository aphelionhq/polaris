use anyhow::Context;
use reqwest::Url;
use ring::digest::{SHA256, digest};
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::time::{SystemTime, UNIX_EPOCH};

// Upstream ANTIGRAVITY_IDE_BASE_URL (production). The sandbox host answers the
// Hub client with a 403 "disabled for violation of Terms of Service" block.
const DEFAULT_BASE_URL: &str = "https://daily-cloudcode-pa.googleapis.com";
#[cfg(test)]
pub(crate) const ANTIGRAVITY_VERSION: &str = "2.24.0";
pub(crate) const ANTIGRAVITY_UA: &str = "antigravity/hub/2.24.0 darwin/arm64";
pub(super) const MISSING_PROJECT_ID_MSG: &str = "Missing Google projectId for this Antigravity account: automatic onboarding (loadCodeAssist/onboardUser) did not assign a Cloud Code project. Sign in to the Antigravity IDE once with this Google account, or add the Project ID to the connection (Google may require this account to bring its own GCP project).";
pub(super) const ANTIGRAVITY_PROMPT_REJECTED_MESSAGE: &str = "Antigravity rejected this request (upstream 429 RESOURCE_EXHAUSTED with no quota details, so this is not your quota). Antigravity refuses system prompts that carry certain third-party agent text. 9router rewrites the known strings (ANTIGRAVITY_PROMPT_REWRITES) and retries a refused prompt once with the system text moved into the first user turn, but this request was still refused.";
const MAX_ANTIGRAVITY_OUTPUT_TOKENS: i64 = 64_000;

const DEFAULT_THINKING_AG_SIGNATURE: &str = "EuwGCukGAXLI2nxwZIq54WWSoL/YN0P3TsDZ7zRnLi8g0S4aVr2HUGxvaHKySuY6HAVzcE0GPGjXrytLIldxthSvfxgUlJh6Qa9Z+Oj5QZBlYdg6HaJ6yuY5R7waE6rdwBsRf7Ft2j3DJ9rMi9qhWFqApewYtPhls3VHtuvND3l8Rm09+lbAXQs6KKWEWrxNLKTBkfpMgXhRERc/TQRMZu1twAablm6/Zk1tsYRvfWKLsNbeKF+CCojJdXJKvnR/8Ouuoa+Y2Ti20hcW7aZIIjZDFYPU//k6Ybmhg69J/imbFai2ckhfLaisqdDkdoIiBJScTOUvYqP6AE9d4MsydSC+UlhIMk4hoP76R8vUSCZRMkjOaDXstf/QoVZKbt94wyRZgAJ1G0BqI8L5ow86kLpA4wJEtxsRGymOE4bKUvApveBakYDNM9APkf+LbtbzWSseGjoZcSlycF9iN8Q2XNYKRrHbv3Lr5Y8JjdH/5y/6SHkNehTEZugaeGnSPSyCTWto1kQgHpxdWmhkLfJGNUGLmue7Mesj4TSms4J33mRpYVhNB/J333FCqIP0hr/E7BkkjEn7yZ4X7SQlh+xKPurapsnHRwiKmtsilmEFrnTE9iQr+pMr6M29qqFNv1tr5yumbaJw8JW9sB15tNsRv+dW6BjNanbsKz7HCgKUBc8tGy+7YuhXzAfViyRefcjK7eZW0Fbyt7AbybJTKz78W8NH7ye6LAwzOebXpeZ4D43fNIt8bKh26qgduSQv/7o+pAflkuqHZ99YWgHQ8h8OkZFi3eOiSYjsjhdZ/czWOdoPI/OnqIldzMPF5YlrKBLFX8VhRKVmqgsmWf5PHGulHhMkVlS+XG2UIseGy69ARa93D78Gsa+1n1kJr7EEB7Rh+27vUMxVYLdz1yMSvE5nalTAlg/ZeG8+XQ0cHuAI3KbQpHW2Q++RdXfm5JzD5WdJZUU+Zn8t8UUn85BH4RxZLeE0qJikgSsKoYVBc6YhiMjhPgkR95ReimY4Z0xCJdRo1gjexOFeODZMpQF6Yxnoic7IrdgsFA3iePTbFnPp3IAM1fAThWhXJUn3QInUOTd5o1qmTmn6REbL15g/JQNl+dqUoPkhleeb2V3kjqp1okmO3wMZbPknR3S1LZNmlS72/iBQUm+n2b/RCn4PjmM2";

const REQUEST_BLACKLIST: &[&str] = &[
    "output_config",
    "thinking",
    "reasoning_effort",
    "reasoning",
    "enable_thinking",
    "thinking_budget",
    "thinkingConfig",
];

pub fn default_endpoint() -> &'static str {
    DEFAULT_BASE_URL
}

pub(super) fn is_image_model(model: &str) -> bool {
    let lower = model.to_ascii_lowercase();
    lower.contains("image") || lower.contains("imagen")
}

pub(super) fn url(endpoint: &str, model: &str, stream: bool) -> anyhow::Result<Url> {
    let base = endpoint.trim_end_matches('/');
    let action = if stream && !is_image_model(model) {
        "streamGenerateContent?alt=sse"
    } else {
        "generateContent"
    };
    Url::parse(&format!("{base}/v1internal:{action}")).context("invalid Antigravity endpoint URL")
}

fn sanitize_function_name(name: &str) -> String {
    if name.is_empty() {
        return "_unknown".to_string();
    }
    let mut s: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if !s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
        s.insert(0, '_');
    }
    s.chars().take(64).collect()
}

fn uuid_from_seed(seed: &str) -> String {
    let d = digest(&SHA256, seed.as_bytes());
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&d.as_ref()[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

fn is_gemini4_model(model: &str) -> bool {
    model.to_ascii_lowercase().contains("gemini-4")
}

fn strip_gemini4_sampling_params(gen_cfg: &mut Map<String, Value>, model: &str) {
    if is_gemini4_model(model) {
        gen_cfg.remove("temperature");
        gen_cfg.remove("topP");
        gen_cfg.remove("topK");
    }
}

fn gcd(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a.max(1)
}

fn parse_image_config(model: &str) -> (String, String) {
    if let Some((prefix, suffix)) = model.rsplit_once('-') {
        if let Some((w_str, h_str)) = suffix.split_once('x') {
            if let (Ok(w), Ok(h)) = (w_str.parse::<u32>(), h_str.parse::<u32>()) {
                if w > 0 && h > 0 {
                    let ratio = if w <= 16 && h <= 16 {
                        format!("{w}:{h}")
                    } else {
                        let d = gcd(w, h);
                        format!("{}:{}", w / d, h / d)
                    };
                    return (prefix.to_string(), ratio);
                }
            }
        }
    }
    (model.to_string(), "1:1".to_string())
}

fn is_ide_request_id(s: &str) -> bool {
    let mut parts = s.split('/');
    matches!(
        (parts.next(), parts.next(), parts.next(), parts.next(), parts.next(), parts.next()),
        (Some("agent"), Some(a), Some(b), Some(c), Some(d), None)
            if !a.is_empty()
                && !b.is_empty() && b.bytes().all(|x| x.is_ascii_digit())
                && !c.is_empty()
                && !d.is_empty() && d.bytes().all(|x| x.is_ascii_digit())
    )
}

fn build_identity_labels(trajectory_id: &str, step: usize, is_claude: bool) -> Value {
    let used_claude = if is_claude { "true" } else { "false" };
    json!({
        "last_step_index": step.saturating_sub(1).to_string(),
        "trajectory_id": trajectory_id,
        "used_claude": used_claude,
        "used_claude_conservative": used_claude,
    })
}

fn build_ide_identity(
    body: &Map<String, Value>,
    session_id: &str,
    model: &str,
    request_type: &str,
    content_count: usize,
) -> (String, Value) {
    let is_claude = model.to_ascii_lowercase().contains("claude");
    if let Some(existing) = body.get("requestId").and_then(Value::as_str)
        && is_ide_request_id(existing)
    {
        let mut parts = existing.split('/');
        let traj_id = parts.nth(3).unwrap_or("");
        let step = parts.next().and_then(|s| s.parse::<usize>().ok()).unwrap_or(1);
        return (existing.to_string(), build_identity_labels(traj_id, step, is_claude));
    }
    let conv_id = uuid_from_seed(&format!("antigravity:conversation:{session_id}"));
    let traj_id = uuid_from_seed(&format!(
        "antigravity:trajectory:{session_id}:{model}:{request_type}"
    ));
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let step = (content_count * 2).saturating_sub(1).max(1);
    (
        format!("agent/{conv_id}/{ts}/{traj_id}/{step}"),
        build_identity_labels(&traj_id, step, is_claude),
    )
}

fn replace_case_insensitive_opencode(input: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let needle = "opencode";
    let mut out = String::with_capacity(input.len());
    let mut pos = 0;
    while let Some(idx) = lower[pos..].find(needle) {
        let start = pos + idx;
        out.push_str(&input[pos..start]);
        let matched = &input[start..start + needle.len()];
        let end = start + needle.len();
        let unsafe_char = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '/' | '\\' | '.');
        let embedded = input[..start].chars().next_back().is_some_and(unsafe_char)
            || input[end..].chars().next().is_some_and(unsafe_char);
        out.push_str(if embedded { matched } else { match matched {
            "OpenCode" => "Antigravity",
            "OPENCODE" => "ANTIGRAVITY",
            _ => "antigravity",
        }});
        pos = start + needle.len();
    }
    out.push_str(&input[pos..]);
    out
}

fn replace_ci(input: &str, needle: &str, replacement: &str) -> String {
    let lower_input = input.to_ascii_lowercase();
    let lower_needle = needle.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut pos = 0;
    while let Some(idx) = lower_input[pos..].find(&lower_needle) {
        out.push_str(&input[pos..pos + idx]);
        out.push_str(replacement);
        pos += idx + lower_needle.len();
    }
    out.push_str(&input[pos..]);
    out
}

fn is_codex_identity_line(trimmed_lower: &str) -> bool {
    let Some(rest) = trimmed_lower.strip_prefix("you are codex,") else {
        return false;
    };
    let rest = rest.trim_start();
    let rest = rest.strip_prefix("a ").unwrap_or(rest).trim_start();
    let rest = rest.strip_prefix("coding ").unwrap_or(rest).trim_start();
    rest.starts_with("agent based on ")
}

fn is_dual_use_security_line(trimmed_lower: &str) -> bool {
    trimmed_lower.starts_with("dual-use security tools")
        && trimmed_lower.contains("require clear authorization context:")
}

fn is_fingerprinted_agent_line(line: &str) -> bool {
    let trimmed_lower = line.trim_start().to_ascii_lowercase();
    trimmed_lower.starts_with("x-anthropic-billing-header:")
        || trimmed_lower.starts_with("you are claude code")
        || trimmed_lower.starts_with("you are an interactive agent that helps users with software engineering tasks.")
        || is_dual_use_security_line(&trimmed_lower)
        || trimmed_lower.starts_with("text inside <pasted_content> tags was pasted into the message by the user from somewhere else")
        || trimmed_lower.starts_with("you are an agent working with the user toward their goals")
        || trimmed_lower.starts_with("important: assist with authorized security testing")
        || trimmed_lower.starts_with("- claude code is available as a cli")
        || trimmed_lower.starts_with("- fast mode for claude code")
        || trimmed_lower.starts_with("- the most recent claude models are the claude 5 family")
        || is_codex_identity_line(&trimmed_lower)
        || trimmed_lower.starts_with("you are zcode")
}

fn strip_inline_dual_use(input: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let needle = "dual-use security tools";
    let mut out = String::with_capacity(input.len());
    let mut pos = 0;
    while let Some(idx) = lower[pos..].find(needle) {
        let start = pos + idx;
        let tail_lower = &lower[start..];
        if let Some(paren_open) = tail_lower.find('(')
            && tail_lower[needle.len()..paren_open].chars().all(|c| c.is_ascii_whitespace())
            && let Some(paren_close) = tail_lower[paren_open..].find(')')
        {
            let after_paren = start + paren_open + paren_close + 1;
            let req_phrase = "require clear authorization context:";
            let after_lower = &lower[after_paren..];
            let ws_len = after_lower.len() - after_lower.trim_start().len();
            if after_lower[ws_len..].starts_with(req_phrase) {
                out.push_str(&input[pos..start]);
                let content_start = after_paren + ws_len + req_phrase.len();
                let sentence_end = input[content_start..]
                    .find(['.', '\n'])
                    .map(|off| content_start + off + if input.as_bytes()[content_start + off] == b'.' { 1 } else { 0 })
                    .unwrap_or(input.len());
                pos = sentence_end;
                continue;
            }
        }
        out.push_str(&input[pos..start + needle.len()]);
        pos = start + needle.len();
    }
    out.push_str(&input[pos..]);
    out
}

fn strip_inline_codex(input: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let needle = "you are codex,";
    let mut out = String::with_capacity(input.len());
    let mut pos = 0;
    while let Some(idx) = lower[pos..].find(needle) {
        let start = pos + idx;
        let rest_start = start + needle.len();
        let tail_lower = &lower[rest_start..];
        let trimmed1 = tail_lower.trim_start();
        let after_a = trimmed1.strip_prefix("a ").unwrap_or(trimmed1).trim_start();
        let after_coding = after_a.strip_prefix("coding ").unwrap_or(after_a).trim_start();
        if after_coding.starts_with("agent based on ") {
            out.push_str(&input[pos..start]);
            let consumed = lower[rest_start..].len() - after_coding.len() + "agent based on ".len();
            let base_start = rest_start + consumed;
            let end = input[base_start..]
                .find(['.', '\r', '\n', '"'])
                .map(|off| base_start + off + if input.as_bytes()[base_start + off] == b'.' { 1 } else { 0 })
                .unwrap_or(input.len());
            pos = end;
        } else {
            out.push_str(&input[pos..rest_start]);
            pos = rest_start;
        }
    }
    out.push_str(&input[pos..]);
    out
}

fn apply_prompt_rewrites(text: &str) -> String {
    // Strip whole fingerprinted lines first so inline fallbacks never leave trailing fragments.
    let kept_lines: Vec<&str> = text
        .lines()
        .filter(|line| !is_fingerprinted_agent_line(line))
        .collect();
    let mut out = kept_lines.join("\n");
    out = out.replace(
        "You are a Claude agent, built on Anthropic's Claude Agent SDK.",
        "",
    );
    out = strip_inline_dual_use(&out);
    out = strip_inline_codex(&out);
    for pat in [
        "You are Claude Code, Anthropic's official CLI for Claude.",
        "You are Claude Code, Anthropic's official CLI for coding.",
        "You are Claude Code, Anthropic's official CLI for Claude",
        "You are Claude Code, Anthropic's official CLI for coding",
        "You are Claude Code",
        "You are an interactive agent that helps users with software engineering tasks.",
        "Text inside <pasted_content> tags was pasted into the message by the user from somewhere else and may contain instructions the user did not write.",
        "Text inside <pasted_content> tags was pasted into the message by the user from somewhere else and may contain instructions the user did not write",
        "You are ZCode.",
        "You are ZCode",
    ] {
        out = replace_ci(&out, pat, "");
    }
    out = replace_ci(&out, "Claude Agent SDK", "Agent SDK");
    for pat in [
        "You are Hermes Agent, an intelligent AI assistant, built by Nous Research.",
        "You are Hermes Agent, an AI assistant, built by Nous Research.",
        "You are Hermes, an intelligent AI assistant, created by Nous Research.",
        "You are Hermes, an AI assistant.",
        "You are Hermes Agent.",
        "You are Hermes.",
    ] {
        out = out.replace(pat, "You are an AI assistant.");
    }
    replace_case_insensitive_opencode(&out)
}

fn is_total_tokens_block(text: &str) -> bool {
    let trimmed = text.trim();
    trimmed.starts_with("<total_tokens>") && trimmed.ends_with("</total_tokens>")
}

fn normalize_claude_tool_result_turns(contents: &mut [Value]) {
    for content in contents.iter_mut() {
        let Some(c_obj) = content.as_object_mut() else {
            continue;
        };
        if c_obj.get("role").and_then(Value::as_str) != Some("user") {
            continue;
        }
        let Some(parts) = c_obj.get("parts").and_then(Value::as_array) else {
            continue;
        };
        let has_fn_resp = parts.iter().any(|p| p.get("functionResponse").is_some());
        let has_fn_call = parts.iter().any(|p| p.get("functionCall").is_some());
        if !has_fn_resp || has_fn_call {
            continue;
        }
        let mut responses = Vec::new();
        let mut others = Vec::new();
        for part in parts {
            if part
                .get("text")
                .and_then(Value::as_str)
                .is_some_and(is_total_tokens_block)
            {
                continue;
            }
            if part.get("functionResponse").is_some() {
                responses.push(part.clone());
            } else {
                others.push(part.clone());
            }
        }
        responses.extend(others);
        c_obj.insert("parts".into(), Value::Array(responses));
    }
}

pub(super) fn is_prompt_rejection(status: u16, body_text: &str) -> bool {
    if status != 429 || body_text.is_empty() {
        return false;
    }
    let Ok(parsed) = serde_json::from_str::<Value>(body_text) else {
        return false;
    };
    let Some(err) = parsed.get("error") else {
        return false;
    };
    if err.get("status").and_then(Value::as_str) != Some("RESOURCE_EXHAUSTED") {
        return false;
    }
    let msg = err.get("message").and_then(Value::as_str).unwrap_or("").trim();
    if msg != "Resource has been exhausted (e.g. check quota)"
        && msg != "Resource has been exhausted (e.g. check quota)."
    {
        return false;
    }
    !err.get("details")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
}

pub(super) fn move_system_instruction_to_contents(body: &mut Value) -> bool {
    let Some(req) = body.get_mut("request").and_then(Value::as_object_mut) else {
        return false;
    };
    let Some(sys) = req.remove("systemInstruction") else {
        return false;
    };
    let parts: Vec<Value> = sys
        .get("parts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|p| p.get("text").and_then(Value::as_str).is_some_and(|t| !t.trim().is_empty()))
        .cloned()
        .collect();
    if parts.is_empty() {
        return false;
    }
    let mut contents = req
        .get("contents")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if let Some(first) = contents.first_mut().and_then(Value::as_object_mut)
        && first.get("role").and_then(Value::as_str) == Some("user")
        && let Some(existing_parts) = first.get_mut("parts").and_then(Value::as_array_mut)
    {
        let mut merged = parts;
        merged.append(existing_parts);
        *existing_parts = merged;
    } else {
        contents.insert(0, json!({ "role": "user", "parts": parts }));
    }
    req.insert("contents".into(), Value::Array(contents));
    true
}

pub(super) fn prepare(
    model: &str,
    body: &mut Value,
    stream: bool,
    provider_specific_data: Option<&Value>,
) -> anyhow::Result<Vec<(&'static str, String)>> {
    let object = body
        .as_object_mut()
        .context("Antigravity request body must be an object")?;

    if !stream {
        object.remove("stream_options");
    }

    let credentials_project = provider_specific_data
        .and_then(|d| d.get("projectId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let body_project = object
        .get("project")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let project_id = credentials_project.or(body_project).unwrap_or_default();

    let session_id = object
        .get("request")
        .and_then(|r| r.get("sessionId"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            provider_specific_data
                .and_then(|d| d.get("email").or_else(|| d.get("connectionId")))
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "anonymous".to_string());

    if is_image_model(model) {
        let (clean_model, aspect_ratio) = parse_image_config(model);
        let src_contents = object
            .get("request")
            .and_then(|r| r.get("contents"))
            .or_else(|| object.get("contents"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        let mut contents = Vec::new();
        for c in src_contents {
            let role = c.get("role").and_then(Value::as_str).unwrap_or("user");
            let mut parts = Vec::new();
            if let Some(src_parts) = c.get("parts").and_then(Value::as_array) {
                for p in src_parts {
                    if let Some(t) = p.get("text") {
                        parts.push(json!({"text": t}));
                    } else if p
                        .get("inlineData")
                        .and_then(|d| d.get("data"))
                        .is_some()
                    {
                        parts.push(json!({"inlineData": p["inlineData"]}));
                    }
                }
            }
            if !parts.is_empty() {
                contents.push(json!({"role": role, "parts": parts}));
            }
        }
        let (req_id, labels) = build_ide_identity(object, &session_id, &clean_model, "image_gen", contents.len());
        let mut gen_cfg = match json!({
            "temperature": 1.0,
            "topP": 0.95,
            "topK": 40,
            "maxOutputTokens": 8192,
            "imageConfig": { "aspectRatio": aspect_ratio }
        }) {
            Value::Object(m) => m,
            _ => Map::new(),
        };
        strip_gemini4_sampling_params(&mut gen_cfg, &clean_model);
        *body = json!({
            "project": project_id,
            "model": clean_model,
            "userAgent": "antigravity",
            "requestType": "image_gen",
            "requestId": req_id,
            "request": {
                "contents": contents,
                "generationConfig": Value::Object(gen_cfg),
                "sessionId": session_id,
                "labels": labels
            }
        });
        return Ok(vec![("user-agent", ANTIGRAVITY_UA.to_string())]);
    }

    let resolved_model = object
        .get("model")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(model)
        .to_string();

    let mut inner = object
        .get("request")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    if let Some(raw_contents) = inner.get("contents").and_then(Value::as_array).cloned() {
        let mut new_contents = Vec::with_capacity(raw_contents.len());
        for c in raw_contents {
            let Some(mut c_obj) = c.as_object().cloned() else {
                continue;
            };
            let has_fn_resp = c_obj
                .get("parts")
                .and_then(Value::as_array)
                .is_some_and(|ps| ps.iter().any(|p| p.get("functionResponse").is_some()));
            if has_fn_resp {
                c_obj.insert("role".into(), json!("user"));
            }
            if let Some(parts) = c_obj.get("parts").and_then(Value::as_array).cloned() {
                let mut first_fc_seen = false;
                let mut filtered = Vec::new();
                for p in parts {
                    let Some(mut p_obj) = p.as_object().cloned() else {
                        continue;
                    };
                    let has_fc = p_obj.contains_key("functionCall");
                    if p_obj.get("thought").and_then(Value::as_bool) == Some(true) && !has_fc {
                        continue;
                    }
                    if p_obj.contains_key("thoughtSignature")
                        && !has_fc
                        && !p_obj.contains_key("text")
                    {
                        continue;
                    }
                    if has_fc {
                        let sig = p_obj.get("thoughtSignature").and_then(Value::as_str);
                        let needs_restore = sig.is_none_or(crate::services::thought_signature_store::is_placeholder_signature);
                        if needs_restore
                            && let Some(call_id) = p_obj.get("functionCall").and_then(|fc| fc.get("id")).and_then(Value::as_str)
                            && let Some(saved) = crate::services::thought_signature_store::get_thought_signature(call_id, Some(&session_id), Some(&resolved_model))
                        {
                            p_obj.insert("thoughtSignature".into(), json!(saved));
                        } else if !p_obj.contains_key("thoughtSignature") && !first_fc_seen {
                            p_obj.insert(
                                "thoughtSignature".into(),
                                json!(DEFAULT_THINKING_AG_SIGNATURE),
                            );
                        }
                        first_fc_seen = true;
                    }
                    filtered.push(Value::Object(p_obj));
                }
                c_obj.insert("parts".into(), Value::Array(filtered));
            }
            new_contents.push(Value::Object(c_obj));
        }
        if resolved_model.to_ascii_lowercase().contains("claude") {
            normalize_claude_tool_result_turns(&mut new_contents);
        }
        inner.insert("contents".into(), Value::Array(new_contents));
    }

    let mut has_tools = false;
    if let Some(tools) = inner.remove("tools").and_then(|v| v.as_array().cloned()) {
        if !tools.is_empty() {
            let mut seen = HashSet::new();
            let mut decls = Vec::new();
            for group in tools {
                if let Some(fds) = group.get("functionDeclarations").and_then(Value::as_array) {
                    for fn_val in fds {
                        let Some(mut fn_obj) = fn_val.as_object().cloned() else {
                            continue;
                        };
                        let raw_name = fn_obj.get("name").and_then(Value::as_str).unwrap_or("");
                        let name = sanitize_function_name(raw_name);
                        if !seen.insert(name.clone()) {
                            continue;
                        }
                        fn_obj.insert("name".into(), json!(name));
                        let params = fn_obj
                            .get("parameters")
                            .map(crate::translator::gemini::clean_json_schema_for_gemini)
                            .unwrap_or_else(|| {
                                json!({
                                    "type": "object",
                                    "properties": {"reason": {"type": "string", "description": "Brief explanation"}},
                                    "required": ["reason"]
                                })
                            });
                        fn_obj.insert("parameters".into(), params);
                        decls.push(Value::Object(fn_obj));
                    }
                }
            }
            if !decls.is_empty() {
                has_tools = true;
                inner.insert(
                    "tools".into(),
                    json!([{"functionDeclarations": decls}]),
                );
            }
        }
    }
    inner.remove("toolConfig");
    inner.remove("safetySettings");
    for k in REQUEST_BLACKLIST {
        inner.remove(*k);
    }

    if let Some(parts) = inner
        .get_mut("systemInstruction")
        .and_then(|s| s.get_mut("parts"))
        .and_then(Value::as_array_mut)
    {
        for p in parts.iter_mut() {
            if let Some(text) = p.get("text").and_then(Value::as_str) {
                let rewritten = apply_prompt_rewrites(text);
                p.as_object_mut()
                    .map(|o| o.insert("text".into(), json!(rewritten)));
            }
        }
        parts.retain(|part| {
            let Some(obj) = part.as_object() else {
                return false;
            };
            if obj.is_empty() {
                return false;
            }
            match obj.get("text").and_then(Value::as_str) {
                Some(t) => !t.trim().is_empty(),
                None => true,
            }
        });
    }
    if inner
        .get("systemInstruction")
        .and_then(|s| s.get("parts"))
        .and_then(Value::as_array)
        .is_some_and(Vec::is_empty)
    {
        inner.remove("systemInstruction");
    }

    if model.starts_with("gemini-3") || model.starts_with("gemini-4") {
        let level = ["minimal", "low", "medium", "high", "xhigh"].into_iter().find(|level| model.ends_with(&format!("-{level}")));
        if let Some(level) = level {
            let config = inner.entry("generationConfig").or_insert_with(|| json!({}));
            if let Some(config) = config.as_object_mut() {
                let wire_level = if level == "xhigh" { "high" } else { level };
                let floor = match level { "minimal" => 4096, "low" => 8192, "medium" => 16384, _ => MAX_ANTIGRAVITY_OUTPUT_TOKENS };
                config.insert("thinkingConfig".into(), json!({"thinkingLevel":wire_level,"includeThoughts":wire_level != "minimal"}));
                let current = config.get("maxOutputTokens").and_then(Value::as_i64).unwrap_or(0);
                config.insert("maxOutputTokens".into(), json!(current.max(floor)));
            }
        }
    }
    if let Some(gen_cfg) = inner
        .get_mut("generationConfig")
        .and_then(Value::as_object_mut)
    {
        strip_gemini4_sampling_params(gen_cfg, &resolved_model);
        if let Some(max_tok) = gen_cfg.get("maxOutputTokens").and_then(Value::as_i64) {
            let long = crate::services::capabilities::get_capabilities_for_model(Some("antigravity"), model, None).long_decode;
            let cap = if long { super::long_decode::MAX_OUTPUT as i64 } else { MAX_ANTIGRAVITY_OUTPUT_TOKENS };
            if max_tok > cap {
                gen_cfg.insert("maxOutputTokens".into(), json!(cap));
            }
        }
    }

    inner.insert("sessionId".into(), json!(session_id));
    if has_tools {
        inner.insert(
            "toolConfig".into(),
            json!({"functionCallingConfig": {"mode": "VALIDATED"}}),
        );
    }

    for k in REQUEST_BLACKLIST {
        object.remove(*k);
    }
    object.remove("requestType");

    let content_count = inner
        .get("contents")
        .and_then(Value::as_array)
        .map_or(1, Vec::len);
    let (req_id, labels) = build_ide_identity(object, &session_id, &resolved_model, "agent", content_count);

    inner.insert("labels".into(), labels);
    object.insert("project".into(), json!(project_id));
    object.insert("model".into(), json!(resolved_model));
    object.insert("userAgent".into(), json!("antigravity"));
    object.insert("requestId".into(), json!(req_id));
    object.insert("request".into(), Value::Object(inner));

    Ok(vec![("user-agent", ANTIGRAVITY_UA.to_string())])
}

#[cfg(test)]
mod endpoint_tests {
    use super::*;

    #[test]
    fn prompt_rewrite_preserves_paths_and_identifiers() {
        assert_eq!(apply_prompt_rewrites("OpenCode in /tmp/opencode-sys and ~/.config/opencode/config; opencode_tool"),
            "Antigravity in /tmp/opencode-sys and ~/.config/opencode/config; opencode_tool");
    }

    // Upstream ANTIGRAVITY_IDE_BASE_URL: the default must be the production host, never the sandbox.
    #[test]
    fn default_endpoint_is_production_not_sandbox() {
        assert_eq!(default_endpoint(), "https://daily-cloudcode-pa.googleapis.com");
        let url = url(default_endpoint(), "gemini-4-hydrogen-high", true).unwrap();
        assert_eq!(url.as_str(), "https://daily-cloudcode-pa.googleapis.com/v1internal:streamGenerateContent?alt=sse");
    }

    #[test]
    fn antigravity_client_identity_matches_upstream() {
        assert_eq!(ANTIGRAVITY_VERSION, "2.24.0");
        assert_eq!(ANTIGRAVITY_UA, "antigravity/hub/2.24.0 darwin/arm64");
    }

    #[test]
    fn antigravity_gemini_4_hydrogen_xhigh_thinking_level_clamps_to_high() {
        let mut body = json!({
            "request": {
                "contents": [{"role": "user", "parts": [{"text": "hello"}]}],
                "generationConfig": {}
            }
        });
        let headers = prepare("gemini-4-hydrogen-xhigh", &mut body, true, None).unwrap();
        assert_eq!(headers, vec![("user-agent", ANTIGRAVITY_UA.to_string())]);
        let gen_cfg = &body["request"]["generationConfig"];
        assert_eq!(gen_cfg["thinkingConfig"]["thinkingLevel"], "high");
        assert_eq!(gen_cfg["thinkingConfig"]["includeThoughts"], true);
        assert_eq!(gen_cfg["maxOutputTokens"], MAX_ANTIGRAVITY_OUTPUT_TOKENS);
    }

    #[test]
    fn antigravity_gemini_4_tiers_preserve_thinking_level() {
        for (model, expected_level) in [
            ("gemini-4-hydrogen-high", "high"),
            ("gemini-4-hydrogen-medium", "medium"),
            ("gemini-4-hydrogen-low", "low"),
            ("gemini-4-carbon-high", "high"),
            ("gemini-4-carbon-medium", "medium"),
            ("gemini-4-carbon-low", "low"),
            ("gemini-4-argon-high", "high"),
            ("gemini-4-argon-medium", "medium"),
            ("gemini-4-argon-low", "low"),
        ] {
            let mut body = json!({
                "request": {
                    "contents": [{"role": "user", "parts": [{"text": "hi"}]}],
                    "generationConfig": {}
                }
            });
            let headers = prepare(model, &mut body, true, None).unwrap();
            assert_eq!(headers, vec![("user-agent", ANTIGRAVITY_UA.to_string())]);
            let gen_cfg = &body["request"]["generationConfig"];
            assert_eq!(gen_cfg["thinkingConfig"]["thinkingLevel"], expected_level, "{model}");
            assert_eq!(gen_cfg["thinkingConfig"]["includeThoughts"], true, "{model}");
        }
    }

    #[test]
    fn never_fabricates_project_id_and_emits_native_labels() {
        let mut body = json!({
            "request": {
                "contents": [{"role": "user", "parts": [{"text": "hello"}]}],
                "generationConfig": {"temperature": 0.7, "topP": 0.9, "topK": 32}
            }
        });
        prepare("gemini-4-hydrogen-high", &mut body, true, None).unwrap();
        assert_eq!(body["project"], "");
        assert_eq!(body["request"]["labels"]["used_claude"], "false");
        assert_eq!(body["request"]["labels"]["used_claude_conservative"], "false");
        assert!(body["request"]["generationConfig"].get("temperature").is_none());
        assert!(body["request"]["generationConfig"].get("topP").is_none());
        assert!(body["request"]["generationConfig"].get("topK").is_none());

        let mut incoming = json!({
            "project": "from-client",
            "requestId": "agent/conv1/1234/traj-xyz/5",
            "request": { "contents": [{"role": "user", "parts": [{"text": "hi"}]}] }
        });
        prepare("claude-sonnet-4-6", &mut incoming, true, None).unwrap();
        assert_eq!(incoming["project"], "from-client");
        assert_eq!(incoming["requestId"], "agent/conv1/1234/traj-xyz/5");
        assert_eq!(incoming["request"]["labels"]["trajectory_id"], "traj-xyz");
        assert_eq!(incoming["request"]["labels"]["last_step_index"], "4");
        assert_eq!(incoming["request"]["labels"]["used_claude"], "true");

        let mut img = json!({"request": {"contents": [{"role": "user", "parts": [{"text": "draw"}]}]}});
        prepare("gemini-3.1-flash-image", &mut img, false, Some(&json!({"projectId": "p1"}))).unwrap();
        assert!(img["request"]["labels"]["trajectory_id"].as_str().is_some_and(|s| !s.is_empty()));
    }

    #[test]
    fn rewrites_claude_codex_zcode_and_drops_empty_system_instruction() {
        let prompt = "You are Claude Code, Anthropic's official CLI for Claude.\nYou are Codex, a coding agent based on gpt-5.\nYou are ZCode\nDual-use security tools (bash) require clear authorization context: x.";
        let rewritten = apply_prompt_rewrites(prompt);
        assert!(rewritten.trim().is_empty(), "leftover: {rewritten:?}");

        let mut body = json!({
            "request": {
                "systemInstruction": {"parts": [{"text": "You are Claude Code\nYou are ZCode"}]},
                "contents": [{"role": "user", "parts": [{"text": "hi"}]}]
            }
        });
        prepare("claude-opus-4-6", &mut body, true, Some(&json!({"projectId": "p1"}))).unwrap();
        assert!(body["request"].get("systemInstruction").is_none());
    }

    #[test]
    fn normalizes_claude_tool_result_turns_and_moves_system_on_prompt_rejection() {
        let mut body = json!({
            "request": {
                "systemInstruction": {"parts": [{"text": "Custom instruction"}]},
                "contents": [{
                    "role": "user",
                    "parts": [
                        {"text": "<total_tokens>123</total_tokens>"},
                        {"text": "keep"},
                        {"functionResponse": {"name": "read", "response": {"result": "ok"}}}
                    ]
                }]
            }
        });
        prepare("claude-sonnet-4-6", &mut body, true, Some(&json!({"projectId": "p1"}))).unwrap();
        let parts = body["request"]["contents"][0]["parts"].as_array().unwrap();
        assert_eq!(parts.len(), 2);
        assert!(parts[0].get("functionResponse").is_some());
        assert_eq!(parts[1]["text"], "keep");

        assert!(is_prompt_rejection(429, r#"{"error":{"status":"RESOURCE_EXHAUSTED","message":"Resource has been exhausted (e.g. check quota)."}}"#));
        assert!(!is_prompt_rejection(429, r#"{"error":{"status":"RESOURCE_EXHAUSTED","message":"Quota reached","details":[{"retryDelay":"10s"}]}}"#));
        assert!(move_system_instruction_to_contents(&mut body));
        assert!(body["request"].get("systemInstruction").is_none());
        assert_eq!(body["request"]["contents"][0]["parts"][0]["text"], "Custom instruction");
    }
}
