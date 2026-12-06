//! Claude Code cloaking for OAuth (`sk-ant-oat`) tokens, CLI fingerprint headers,
//! beta flag selection, identity caching, param sanitization, and unified 429 classification.
//! Port of `open-sse/utils/claudeCloaking.js` & `open-sse/providers/{shared,registry/claude}.js`.

use crate::services::capabilities::get_capabilities_for_model;
use crate::translator::schema::defaults::CLAUDE_SYSTEM_PROMPT;
use ring::digest::{SHA256, digest};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const CLAUDE_CLI_VERSION: &str = "2.1.337";
pub const CC_ENTRYPOINT: &str = "cli";
pub const CLAUDE_STAINLESS_RUNTIME_VERSION: &str = "v26.12.1";
pub const CLAUDE_STAINLESS_PACKAGE_VERSION: &str = "0.128.0";

const BILLING_PREFIX: &str = "x-anthropic-billing-header:";
const FINGERPRINT_SALT: &str = "59cf53e54c78";
const FINGERPRINT_POSITIONS: [usize; 3] = [4, 7, 20];
const CCH_SEED: u64 = 0x4D65_9218_E32A_3268;
const CCH_PLACEHOLDER: &str = "00000";

const ACCOUNT_IDENTITY_TTL: Duration = Duration::from_secs(12 * 60 * 60);
const ACCOUNT_IDENTITY_RETRY: Duration = Duration::from_secs(5 * 60);
const ACCOUNT_IDENTITY_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_CLAUDE_RATE_LIMIT_WINDOW_MS: u64 = (7 * 24 + 1) * 60 * 60 * 1000;
const TRANSIENT_COOLDOWN_MS: u64 = 30 * 1000;

const DECOYS: &[&str] = &[
    "Task",
    "TaskOutput",
    "TaskStop",
    "TaskCreate",
    "TaskGet",
    "TaskUpdate",
    "TaskList",
    "Bash",
    "Glob",
    "Grep",
    "Read",
    "Edit",
    "Write",
    "NotebookEdit",
    "WebFetch",
    "WebSearch",
    "AskUserQuestion",
    "Skill",
    "EnterPlanMode",
    "ExitPlanMode",
];

const CLAUDE_NATIVE_ENTRYPOINTS: &[&str] = &["cli", "sdk-cli", "sdk-ts", "claude-vscode"];
const CLAUDE_REQUEST_HEADER_NAMES: &[&str] = &[
    "x-client-request-id",
    "x-claude-code-agent-id",
    "x-claude-code-parent-agent-id",
];

const BETA_CLAUDE_CODE: &str = "claude-code-20250219";
const BETA_OAUTH: &str = "oauth-2025-04-20";
const BETA_CONTEXT_1M: &str = "context-1m-2025-08-07";
const BETA_INTERLEAVED_THINKING: &str = "interleaved-thinking-2025-05-14";
const BETA_REDACT_THINKING: &str = "redact-thinking-2026-02-12";
const BETA_THINKING_TOKEN_COUNT: &str = "thinking-token-count-2026-05-13";
const BETA_CONTEXT_MANAGEMENT: &str = "context-management-2025-06-27";
const BETA_MID_CONVERSATION_SYSTEM: &str = "mid-conversation-system-2026-04-07";
const BETA_MID_CONVERSATION_OUTPUT_CONFIG: &str = "mid-conversation-output-config-2026-07-01";
const BETA_PER_TURN_CONTROL: &str = "per-turn-control-2026-07-01";
const BETA_TIMING: &str = "timing-2026-09-09";
const BETA_MID_CONVERSATION_TOOL_CHANGES: &str = "mid-conversation-tool-changes-2026-07-01";
const BETA_INLINE_TOOLS: &str = "inline-tools-2026-09-15";
const BETA_MID_CONVERSATION_CLEAR_AT: &str = "mid-conversation-system-clear-at-2026-08-21";
const BETA_DANGEROUS_TOOL_USE: &str = "dangerous-tool-use-2026-09-03";
const BETA_ADVISOR_TOOL: &str = "advisor-tool-2026-03-01";
const BETA_ADVANCED_TOOL_USE: &str = "advanced-tool-use-2025-11-20";
const BETA_EFFORT: &str = "effort-2025-11-24";
const BETA_SERVER_SIDE_FALLBACK: &str = "server-side-fallback-2026-06-01";
const BETA_FALLBACK_CREDIT: &str = "fallback-credit-2026-06-01";
const BETA_STRUCTURED_OUTPUTS: &str = "structured-outputs-2025-12-15";
const BETA_THINKING_DISPLAY_UPDATES: &str = "thinking-display-updates-2026-08-18";
const BETA_THINKING_BINDING: &str = "thinking-binding-controls-2026-08-01";
const BETA_THINKING_RESUMPTION: &str = "thinking-resumption-2026-07-17";
const BETA_EXTENDED_CACHE_TTL: &str = "extended-cache-ttl-2025-04-11";
const BETA_PROMPT_CACHING_EVICT: &str = "prompt-caching-evict-2026-05-12";
const BETA_CACHE_DIAGNOSIS: &str = "cache-diagnosis-2026-04-07";
const BETA_FAST_MODE: &str = "fast-mode-2026-02-01";
const BETA_AFK_MODE: &str = "afk-mode-2026-01-31";

pub type ToolNameMap = HashMap<String, String>;

fn is_cc_default_tool(name: &str) -> bool {
    DECOYS.contains(&name)
}

pub fn is_oauth_token(token: &str) -> bool {
    token.contains("sk-ant-oat")
}

pub fn cli_user_agent() -> String {
    format!("claude-cli/{CLAUDE_CLI_VERSION} (external, {CC_ENTRYPOINT})")
}

pub fn stainless_os() -> &'static str {
    if cfg!(target_os = "macos") {
        "MacOS"
    } else if cfg!(target_os = "windows") {
        "Windows"
    } else {
        "Linux"
    }
}

pub fn stainless_arch() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "arm64"
    } else if cfg!(target_arch = "x86_64") {
        "x64"
    } else {
        "arm64"
    }
}

fn sha256_hex(input: &str) -> String {
    digest(&SHA256, input.as_bytes())
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn xxhash64(buf: &[u8], seed: u64) -> u64 {
    const P1: u64 = 0x9E37_79B1_85EB_CA87;
    const P2: u64 = 0xC2B2_AE3D_27D4_EB4F;
    const P3: u64 = 0x1656_67B1_9E37_79F9;
    const P4: u64 = 0x85EB_CA77_C2B2_AE63;
    const P5: u64 = 0x27D4_EB2F_1656_67C5;

    let read_u64 = |off: usize| -> u64 {
        u64::from_le_bytes(buf[off..off + 8].try_into().unwrap())
    };
    let read_u32 = |off: usize| -> u64 {
        u32::from_le_bytes(buf[off..off + 4].try_into().unwrap()) as u64
    };
    let round = |acc: u64, input: u64| -> u64 {
        acc.wrapping_add(input.wrapping_mul(P2))
            .rotate_left(31)
            .wrapping_mul(P1)
    };
    let merge_round = |acc: u64, val: u64| -> u64 {
        (acc ^ round(0, val)).wrapping_mul(P1).wrapping_add(P4)
    };

    let len = buf.len();
    let mut off = 0;
    let mut hash = if len >= 32 {
        let mut v1 = seed.wrapping_add(P1).wrapping_add(P2);
        let mut v2 = seed.wrapping_add(P2);
        let mut v3 = seed;
        let mut v4 = seed.wrapping_sub(P1);
        let limit = len - 32;
        while off <= limit {
            v1 = round(v1, read_u64(off));
            off += 8;
            v2 = round(v2, read_u64(off));
            off += 8;
            v3 = round(v3, read_u64(off));
            off += 8;
            v4 = round(v4, read_u64(off));
            off += 8;
        }
        let h = v1
            .rotate_left(1)
            .wrapping_add(v2.rotate_left(7))
            .wrapping_add(v3.rotate_left(12))
            .wrapping_add(v4.rotate_left(18));
        let h = merge_round(h, v1);
        let h = merge_round(h, v2);
        let h = merge_round(h, v3);
        merge_round(h, v4)
    } else {
        seed.wrapping_add(P5)
    };

    hash = hash.wrapping_add(len as u64);
    while off + 8 <= len {
        hash ^= round(0, read_u64(off));
        hash = hash.rotate_left(27).wrapping_mul(P1).wrapping_add(P4);
        off += 8;
    }
    if off + 4 <= len {
        hash ^= read_u32(off).wrapping_mul(P1);
        hash = hash.rotate_left(23).wrapping_mul(P2).wrapping_add(P3);
        off += 4;
    }
    while off < len {
        hash ^= (buf[off] as u64).wrapping_mul(P5);
        hash = hash.rotate_left(11).wrapping_mul(P1);
        off += 1;
    }
    hash ^= hash >> 33;
    hash = hash.wrapping_mul(P2);
    hash ^= hash >> 29;
    hash = hash.wrapping_mul(P3);
    hash ^= hash >> 32;
    hash
}

fn is_billing_text(text: &str) -> bool {
    text.starts_with(BILLING_PREFIX)
}

pub fn find_billing_text(body: &Value) -> Option<&str> {
    if let Some(sys) = body.get("system") {
        if let Some(arr) = sys.as_array() {
            for item in arr {
                if let Some(t) = item.get("text").and_then(Value::as_str)
                    && is_billing_text(t)
                {
                    return Some(t);
                }
            }
        } else if let Some(s) = sys.as_str()
            && is_billing_text(s)
        {
            return Some(s);
        }
    }
    body.get("x-anthropic-billing-header")
        .and_then(Value::as_str)
        .filter(|s| is_billing_text(s))
}

fn set_billing_text(body: &mut Value, text: &str) {
    if let Some(arr) = body.get_mut("system").and_then(Value::as_array_mut) {
        for item in arr {
            if item.get("text").and_then(Value::as_str).is_some_and(is_billing_text) {
                item["text"] = Value::String(text.to_owned());
                return;
            }
        }
    }
    if body.get("system").and_then(Value::as_str).is_some_and(is_billing_text) {
        body["system"] = Value::String(text.to_owned());
        return;
    }
    if body
        .get("x-anthropic-billing-header")
        .and_then(Value::as_str)
        .is_some_and(is_billing_text)
    {
        body["x-anthropic-billing-header"] = Value::String(text.to_owned());
    }
}

pub fn extract_first_user_message_text(body: &Value) -> String {
    let Some(msgs) = body.get("messages").and_then(Value::as_array) else {
        return String::new();
    };
    for msg in msgs {
        if msg.get("role").and_then(Value::as_str) != Some("user") {
            continue;
        }
        if let Some(s) = msg.get("content").and_then(Value::as_str) {
            return s.to_owned();
        }
        let Some(parts) = msg.get("content").and_then(Value::as_array) else {
            continue;
        };
        let mut fallback = None;
        for block in parts {
            if block.get("type").and_then(Value::as_str) == Some("text")
                && let Some(text) = block.get("text").and_then(Value::as_str)
            {
                if fallback.is_none() {
                    fallback = Some(text.to_owned());
                }
                if !text.trim_start().to_ascii_lowercase().starts_with("<system-reminder>") {
                    return text.to_owned();
                }
            }
        }
        if let Some(fb) = fallback {
            return fb;
        }
    }
    String::new()
}

pub fn compute_build_hash(message_text: &str, version: &str) -> String {
    let utf16: Vec<u16> = message_text.encode_utf16().collect();
    let sampled_units: Vec<u16> = FINGERPRINT_POSITIONS
        .iter()
        .map(|&idx| utf16.get(idx).copied().unwrap_or(0x30))
        .collect();
    let sampled = String::from_utf16_lossy(&sampled_units);
    let input = format!("{FINGERPRINT_SALT}{sampled}{version}");
    sha256_hex(&input)[..3].to_string()
}

fn cch_body_view(body_str: &str) -> String {
    // 1) Replace `"model":"..."` with `"model":""`
    let mut step1 = String::with_capacity(body_str.len());
    let mut i = 0;
    let bytes = body_str.as_bytes();
    while i < bytes.len() {
        if bytes[i..].starts_with(b"\"model\":\"") {
            step1.push_str("\"model\":\"\"");
            i += 9;
            while i < bytes.len() && bytes[i] != b'"' {
                i += 1;
            }
            if i < bytes.len() {
                i += 1;
            }
        } else {
            let ch = body_str[i..].chars().next().unwrap();
            step1.push(ch);
            i += ch.len_utf8();
        }
    }
    // 2) Strip `"max_tokens":<digits>,` or `,?"max_tokens":<digits>`
    let mut step2 = String::with_capacity(step1.len());
    let s1 = step1.as_bytes();
    let mut j = 0;
    while j < s1.len() {
        let mut matched_comma_prefix = false;
        let pat_start = if s1[j] == b',' && s1[j + 1..].starts_with(b"\"max_tokens\":") {
            matched_comma_prefix = true;
            j + 14
        } else if s1[j..].starts_with(b"\"max_tokens\":") {
            j + 13
        } else {
            usize::MAX
        };
        if pat_start != usize::MAX {
            let mut k = pat_start;
            while k < s1.len() && s1[k].is_ascii_digit() {
                k += 1;
            }
            if k > pat_start {
                if !matched_comma_prefix && k < s1.len() && s1[k] == b',' {
                    k += 1;
                }
                j = k;
                continue;
            }
        }
        let ch = step1[j..].chars().next().unwrap();
        step2.push(ch);
        j += ch.len_utf8();
    }
    step2
}

pub fn compute_cch(body_str: &str) -> String {
    let view = cch_body_view(body_str);
    let hash = xxhash64(view.as_bytes(), CCH_SEED);
    format!("{:05x}", hash & 0xF_FFFF)
}

pub fn is_official_anthropic_base(base_url: &str) -> bool {
    let raw = base_url.trim();
    if raw.is_empty() {
        return true;
    }
    let Ok(url) = reqwest::Url::parse(raw) else {
        return false;
    };
    url.scheme() == "https"
        && url.host_str() == Some("api.anthropic.com")
        && matches!(url.port(), None | Some(443))
}

#[derive(Debug, Clone)]
struct IdentityEntry {
    uuid: Option<String>,
    fetched_at: Instant,
}

fn identity_cache() -> &'static Mutex<HashMap<String, IdentityEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<String, IdentityEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn is_valid_uuid_36(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b[8] == b'-'
        && b[13] == b'-'
        && b[18] == b'-'
        && b[23] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| matches!(i, 8 | 13 | 18 | 23) || c.is_ascii_hexdigit())
}

pub fn needs_claude_identity(
    provider: &str,
    config_format: &str,
    token: Option<&str>,
    base_url: Option<&str>,
) -> bool {
    if config_format != "claude" || !token.is_some_and(is_oauth_token) {
        return false;
    }
    if provider == "claude" {
        return true;
    }
    provider.starts_with("anthropic-compatible-")
        && is_official_anthropic_base(base_url.unwrap_or(""))
}

pub async fn ensure_claude_account_identity(
    client: &reqwest::Client,
    connection_id: &str,
    access_token: Option<&str>,
) {
    ensure_claude_account_identity_with_url(
        client,
        connection_id,
        access_token,
        "https://api.anthropic.com/api/oauth/profile",
    )
    .await;
}

pub async fn ensure_claude_account_identity_with_url(
    client: &reqwest::Client,
    connection_id: &str,
    access_token: Option<&str>,
    profile_url: &str,
) {
    let Some(token) = access_token.filter(|t| is_oauth_token(t)) else {
        return;
    };
    if connection_id.is_empty() {
        return;
    }
    let now = Instant::now();
    let prev_uuid = {
        let guard = identity_cache().lock().unwrap();
        if let Some(entry) = guard.get(connection_id) {
            let ttl = if entry.uuid.is_some() {
                ACCOUNT_IDENTITY_TTL
            } else {
                ACCOUNT_IDENTITY_RETRY
            };
            if now.saturating_duration_since(entry.fetched_at) < ttl {
                return;
            }
            entry.uuid.clone()
        } else {
            None
        }
    };

    let fetched = match client
        .get(profile_url)
        .timeout(ACCOUNT_IDENTITY_TIMEOUT)
        .bearer_auth(token)
        .header("accept", "application/json")
        .header("anthropic-beta", BETA_OAUTH)
        .header("anthropic-version", "2023-06-01")
        .header("user-agent", cli_user_agent())
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => resp
            .bytes()
            .await
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .and_then(|v| v["account"]["uuid"].as_str().map(str::to_owned))
            .filter(|u| is_valid_uuid_36(u)),
        Ok(_) => None,
        Err(err) => {
            tracing::debug!(%err, "claude account identity lookup failed");
            None
        }
    };

    let mut guard = identity_cache().lock().unwrap();
    guard.insert(
        connection_id.to_owned(),
        IdentityEntry {
            uuid: fetched.or(prev_uuid),
            fetched_at: Instant::now(),
        },
    );
}

#[cfg(test)]
pub fn seed_identity_cache_for_test(connection_id: &str, uuid: &str) {
    identity_cache().lock().unwrap().insert(
        connection_id.to_owned(),
        IdentityEntry {
            uuid: Some(uuid.to_owned()),
            fetched_at: Instant::now(),
        },
    );
}

/// Stable UUID-v4 shaped string derived from a seed (stable per account/session).
fn derive_uuid(seed: &str) -> String {
    let h = sha256_hex(seed);
    let variant = format!(
        "{:x}",
        (u8::from_str_radix(&h[16..17], 16).unwrap_or(0) & 0x3) | 0x8
    );
    format!(
        "{}-{}-4{}-{}{}-{}",
        &h[0..8],
        &h[8..12],
        &h[13..16],
        variant,
        &h[17..20],
        &h[20..32]
    )
}

pub fn session_seed(seed: &str) -> String {
    derive_uuid(&format!("session:{seed}"))
}

fn connection_identity(
    connection_id: Option<&str>,
    refresh_token: Option<&str>,
    token: &str,
) -> (String, String) {
    let seed = connection_id
        .filter(|s| !s.is_empty())
        .or(refresh_token.filter(|s| !s.is_empty()))
        .unwrap_or(token);
    let device_id = sha256_hex(&format!("claude-device:{seed}"));
    let cached_uuid = connection_id
        .filter(|s| !s.is_empty())
        .and_then(|cid| identity_cache().lock().ok()?.get(cid)?.uuid.clone());
    let account_uuid = cached_uuid.unwrap_or_else(|| derive_uuid(&format!("claude-account:{seed}")));
    (device_id, account_uuid)
}

pub fn extract_claude_session_id_from_user_id(user_id: Option<&str>) -> Option<String> {
    let uid = user_id?.trim();
    if uid.is_empty() {
        return None;
    }
    if uid.starts_with('{') {
        let parsed: Value = serde_json::from_str(uid).ok()?;
        let sid = parsed.get("session_id").and_then(Value::as_str)?;
        let clean = trim_claude_prefix(sid);
        (!clean.is_empty()).then_some(clean)
    } else {
        let clean = trim_claude_prefix(uid);
        (!clean.is_empty()).then_some(clean)
    }
}

fn trim_claude_prefix(s: &str) -> String {
    let t = s.trim();
    if t.len() >= 7 && t[..7].eq_ignore_ascii_case("claude:") {
        t[7..].trim().to_string()
    } else {
        t.to_string()
    }
}

fn rebuild_claude_user_id(
    body: &mut Value,
    connection_id: Option<&str>,
    refresh_token: Option<&str>,
    raw_headers: &HashMap<String, String>,
    token: &str,
) {
    let (device_id, account_uuid) = connection_identity(connection_id, refresh_token, token);
    let existing_raw = body["metadata"]["user_id"].as_str().unwrap_or("");
    let parent_session_id = serde_json::from_str::<Value>(existing_raw)
        .ok()
        .and_then(|v| v["parent_session_id"].as_str().map(str::to_owned))
        .filter(|s| is_valid_uuid_36(s));

    let client_session = extract_claude_session_id_from_user_id(Some(existing_raw))
        .filter(|s| is_valid_uuid_36(s));
    let resolved = client_session.unwrap_or_else(|| {
        if let Some(h) = header_ci(raw_headers, "x-claude-code-session-id")
            && is_valid_uuid_36(h.trim())
        {
            return h.trim().to_string();
        }
        let msg_seed = body["messages"]
            .as_array()
            .and_then(|m| m.first())
            .map(Value::to_string)
            .unwrap_or_default();
        session_seed(&msg_seed)
    });
    let session_id = if is_valid_uuid_36(&resolved) {
        resolved
    } else {
        derive_uuid(&format!("claude-session:{resolved}"))
    };
    let mut obj = Map::new();
    obj.insert("device_id".into(), Value::String(device_id));
    obj.insert("account_uuid".into(), Value::String(account_uuid));
    obj.insert("session_id".into(), Value::String(session_id));
    if let Some(parent) = parent_session_id {
        obj.insert("parent_session_id".into(), Value::String(parent));
    }
    let meta = body
        .as_object_mut()
        .and_then(|b| {
            b.entry("metadata")
                .or_insert_with(|| Value::Object(Map::new()))
                .as_object_mut()
        });
    if let Some(m) = meta {
        m.insert("user_id".into(), Value::String(Value::Object(obj).to_string()));
    }
}

fn system_has_claude_identity(system: Option<&Value>) -> bool {
    let check_text = |t: &str| {
        !is_billing_text(t)
            && (t.contains("You are Claude Code") || t.contains("Claude Agent SDK"))
    };
    match system {
        Some(Value::String(s)) => check_text(s),
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .any(check_text),
        _ => false,
    }
}

fn ensure_claude_identity_prompt(body: &mut Value) {
    if system_has_claude_identity(body.get("system")) {
        return;
    }
    let identity = json!({ "type": "text", "text": CLAUDE_SYSTEM_PROMPT });
    match body.get("system").cloned() {
        Some(Value::Array(arr)) => {
            let mut next = vec![identity];
            next.extend(arr);
            body["system"] = Value::Array(next);
        }
        Some(Value::String(s)) if !s.trim().is_empty() => {
            body["system"] = json!([identity, { "type": "text", "text": s }]);
        }
        _ => {
            body["system"] = json!([identity]);
        }
    }
}

pub fn ensure_billing_header(body: &mut Value) {
    if !body.is_object() || find_billing_text(body).is_some() {
        return;
    }
    let build_hash = compute_build_hash(&extract_first_user_message_text(body), CLAUDE_CLI_VERSION);
    let billing_text = format!(
        "{BILLING_PREFIX} cc_version={CLAUDE_CLI_VERSION}.{build_hash}; cc_entrypoint={CC_ENTRYPOINT}; cch={CCH_PLACEHOLDER};"
    );
    let billing_block = json!({ "type": "text", "text": billing_text });
    match body.get("system").cloned() {
        Some(Value::Array(arr)) => {
            let mut next = vec![billing_block];
            next.extend(arr);
            body["system"] = Value::Array(next);
        }
        Some(Value::String(s)) => {
            body["system"] = json!([billing_block, { "type": "text", "text": s }]);
        }
        _ => {
            body["system"] = json!([billing_block]);
        }
    }
}

pub fn strip_billing_header(body: &mut Value) {
    let Some(obj) = body.as_object_mut() else {
        return;
    };
    if let Some(sys) = obj.get("system").cloned() {
        match sys {
            Value::Array(arr) => {
                let kept: Vec<Value> = arr
                    .into_iter()
                    .filter(|b| !b.get("text").and_then(Value::as_str).is_some_and(is_billing_text))
                    .collect();
                if kept.is_empty() {
                    obj.remove("system");
                } else {
                    obj.insert("system".into(), Value::Array(kept));
                }
            }
            Value::String(s) if is_billing_text(&s) => {
                obj.remove("system");
            }
            _ => {}
        }
    }
    if obj
        .get("x-anthropic-billing-header")
        .and_then(Value::as_str)
        .is_some_and(is_billing_text)
    {
        obj.remove("x-anthropic-billing-header");
    }
}

fn replace_cch_token(billing: &str, new_cch: &str) -> String {
    if let Some(idx) = billing.find("cch=") {
        let rest = &billing[idx + 4..];
        if let Some(semi) = rest.find(';')
            && semi == 5
            && rest[..5].bytes().all(|b| b.is_ascii_hexdigit())
            && (idx == 0 || !billing.as_bytes()[idx - 1].is_ascii_alphanumeric())
        {
            return format!(
                "{}cch={new_cch}{}",
                &billing[..idx],
                &billing[idx + 9..]
            );
        }
    }
    if let Some(ep_idx) = billing.find("cc_entrypoint=")
        && let Some(semi) = billing[ep_idx..].find(';')
    {
        let split_at = ep_idx + semi + 1;
        return format!(
            "{} cch={new_cch};{}",
            &billing[..split_at],
            &billing[split_at..]
        );
    }
    billing.to_string()
}

pub fn sign_claude_body(body: &mut Value) {
    let Some(billing) = find_billing_text(body).map(str::to_owned) else {
        return;
    };
    let with_placeholder = replace_cch_token(&billing, CCH_PLACEHOLDER);
    if !with_placeholder.contains(&format!("cch={CCH_PLACEHOLDER};")) {
        return;
    }
    set_billing_text(body, &with_placeholder);
    let serialized = serde_json::to_string(body).unwrap_or_default();
    let cch = compute_cch(&serialized);
    let signed = with_placeholder.replacen(
        &format!("cch={CCH_PLACEHOLDER};"),
        &format!("cch={cch};"),
        1,
    );
    set_billing_text(body, &signed);
}

fn is_thinking_active(body: &Value) -> bool {
    matches!(
        body["thinking"]["type"].as_str(),
        Some("enabled" | "adaptive")
    )
}

fn is_forced_tool_choice(tc: &Value) -> bool {
    tc.as_str() == Some("any")
        || matches!(tc["type"].as_str(), Some("any" | "tool"))
}

pub fn sanitize_claude_request_params(body: &mut Value, provider: &str) {
    if !body.is_object() {
        return;
    }
    let model = body["model"].as_str().unwrap_or("").to_owned();
    let caps = get_capabilities_for_model(Some(provider), &model, Some(provider));

    if is_forced_tool_choice(&body["tool_choice"])
        && (caps.forced_tool_choice == Some(false) || is_thinking_active(body))
    {
        if caps.forced_tool_choice == Some(false) || !caps.thinking_can_disable {
            let disable_parallel = body["tool_choice"].get("disable_parallel_tool_use").cloned();
            let mut next = json!({ "type": "auto" });
            if let Some(dp) = disable_parallel
                && !dp.is_null()
                && let Some(m) = next.as_object_mut()
            {
                m.insert("disable_parallel_tool_use".into(), dp);
            }
            body["tool_choice"] = next;
        } else if let Some(obj) = body.as_object_mut() {
            obj.remove("thinking");
            if let Some(oc) = obj.get_mut("output_config").and_then(Value::as_object_mut) {
                oc.remove("effort");
                if oc.is_empty() {
                    obj.remove("output_config");
                }
            }
        }
    }

    if let Some(obj) = body.as_object_mut() {
        obj.remove("top_k");
    }
    if body.get("top_p").is_some_and(|v| !v.is_null()) {
        let low_top_p = body["top_p"].as_f64().is_none_or(|n| n < 0.95);
        let has_temp = body.get("temperature").is_some_and(|v| !v.is_null());
        if (is_thinking_active(body) && low_top_p) || has_temp {
            if let Some(obj) = body.as_object_mut() {
                obj.remove("top_p");
            }
        }
    }
}

/// Apply final Claude OAuth body shaping (strip/sanitize/identity/rebuild user_id/billing/CCH)
/// AFTER token savers, injectors, and param stripping have run.
pub fn finalize_claude_request(
    body: &mut Value,
    provider: &str,
    config_format: &str,
    oauth_token: Option<&str>,
    connection_id: Option<&str>,
    refresh_token: Option<&str>,
    raw_headers: &HashMap<String, String>,
    base_url: Option<&str>,
) {
    if !body.is_object() || config_format != "claude" {
        return;
    }
    if provider != "claude" && !provider.starts_with("anthropic-compatible-") {
        return;
    }
    let official_anthropic =
        provider == "claude" || is_official_anthropic_base(base_url.unwrap_or(""));
    if !official_anthropic {
        strip_billing_header(body);
        return;
    }
    sanitize_claude_request_params(body, provider);
    let Some(token) = oauth_token.filter(|t| is_oauth_token(t)) else {
        return;
    };
    strip_billing_header(body);
    ensure_claude_identity_prompt(body);
    rebuild_claude_user_id(body, connection_id, refresh_token, raw_headers, token);
    ensure_billing_header(body);
    sign_claude_body(body);
}

/// Legacy single-step cloaking helper (delegates to `ensure_billing_header`, `rebuild_claude_user_id`, `sign_claude_body`).
#[cfg(test)]
pub fn apply_cloaking(body: &mut Value, token: &str, session_id: &str) {
    if !is_oauth_token(token) || !body.is_object() {
        return;
    }
    ensure_billing_header(body);
    if body["metadata"]["user_id"].is_null() {
        let (device_id, account_uuid) = connection_identity(None, None, token);
        let session = trim_claude_prefix(session_id);
        body["metadata"]["user_id"] = json!(format!(
            r#"{{"device_id":"{device_id}","account_uuid":"{account_uuid}","session_id":"{session}"}}"#
        ));
    }
    sign_claude_body(body);
}

fn header_ci<'a>(headers: &'a HashMap<String, String>, name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn split_beta_flags(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn canonical_model(model: &str) -> String {
    let base = model.rsplit('/').next().unwrap_or(model).to_ascii_lowercase();
    if let Some(idx) = base.find('[')
        && base.ends_with(']')
    {
        base[..idx].to_string()
    } else {
        base
    }
}

fn is_heavy_agent_model(model: &str) -> bool {
    let m = canonical_model(model);
    m.starts_with("claude-opus") || m.starts_with("claude-sonnet")
}

fn should_drop_redact_thinking(body: &Value) -> bool {
    matches!(
        body["thinking"]["display"].as_str(),
        Some("summarized" | "updates")
    )
}

fn body_has_mid_conversation_system(body: &Value) -> bool {
    let Some(msgs) = body["messages"].as_array() else {
        return false;
    };
    let mut saw_user = false;
    for msg in msgs {
        match msg["role"].as_str() {
            Some("user") => saw_user = true,
            Some("system") if saw_user => return true,
            _ => {}
        }
    }
    false
}

fn body_has_message_output_config(body: &Value) -> bool {
    body["messages"].as_array().is_some_and(|msgs| {
        msgs.iter()
            .any(|m| m.as_object().is_some_and(|o| o.contains_key("output_config")))
    })
}

fn body_has_clear_at(body: &Value) -> bool {
    body["messages"].as_array().is_some_and(|msgs| {
        msgs.iter().any(|m| {
            m.get("clear_at").is_some_and(|v| !v.is_null())
                || m["content"].as_array().is_some_and(|arr| {
                    arr.iter()
                        .any(|b| b.get("clear_at").is_some_and(|v| !v.is_null()))
                })
        })
    })
}

fn body_has_structured_output(body: &Value) -> bool {
    body["output_config"]["format"]["type"].as_str() == Some("json_schema")
        || body["response_format"].is_object()
}

fn body_has_tool_type(body: &Value, pred: impl Fn(&str, &str) -> bool) -> bool {
    body["tools"].as_array().is_some_and(|tools| {
        tools.iter().any(|t| {
            let ty = t["type"].as_str().unwrap_or("").to_ascii_lowercase();
            let name = t["name"].as_str().unwrap_or("").to_ascii_lowercase();
            pred(&ty, &name)
        })
    })
}

fn body_has_1h_cache_ttl(body: &Value) -> bool {
    let has_ttl = |v: &Value| v["cache_control"]["ttl"].as_str() == Some("1h");
    if body["system"].as_array().is_some_and(|a| a.iter().any(has_ttl)) {
        return true;
    }
    if body["tools"].as_array().is_some_and(|a| a.iter().any(has_ttl)) {
        return true;
    }
    body["messages"].as_array().is_some_and(|msgs| {
        msgs.iter().any(|m| {
            m["content"]
                .as_array()
                .is_some_and(|a| a.iter().any(has_ttl))
        })
    })
}

fn has_claude_user_id(body: &Value) -> bool {
    let Some(uid) = body["metadata"]["user_id"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    if uid.starts_with('{') {
        serde_json::from_str::<Value>(uid)
            .ok()
            .and_then(|v| v["session_id"].as_str().map(|s| !s.trim().is_empty()))
            .unwrap_or(false)
    } else {
        uid.len() >= 7 && uid[..7].eq_ignore_ascii_case("claude:")
    }
}

#[derive(Debug, Clone)]
pub struct ClaudeCodeDetection {
    pub confirmed: bool,
    pub(crate) strong: bool,
    pub(crate) native: bool,
    pub(crate) entrypoint: String,
}

fn extract_cli_entrypoint(ua: &str) -> Option<String> {
    let idx = ua.to_ascii_lowercase().find("claude-cli/")?;
    let rest = &ua[idx + "claude-cli/".len()..];
    let space = rest.find(|c: char| c.is_whitespace())?;
    let ver = &rest[..space];
    let mut parts = ver.split('.');
    if parts.next().is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        && parts.next().is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        && parts.next().is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        && parts.next().is_none()
    {
        let after = rest[space..].trim_start();
        let after_low = after.to_ascii_lowercase();
        if after_low.starts_with("(external,") {
            let inside = after["(external,".len()..].trim_start();
            let end = inside.find([',', ')']).unwrap_or(inside.len());
            let ep = inside[..end].trim();
            if !ep.is_empty() {
                return Some(ep.to_owned());
            }
        }
    }
    None
}

pub fn detect_claude_code_request(
    raw_headers: &HashMap<String, String>,
    body: &Value,
) -> ClaudeCodeDetection {
    let ua = header_ci(raw_headers, "user-agent").unwrap_or("");
    let entrypoint = extract_cli_entrypoint(ua).unwrap_or_default();
    let x_app = header_ci(raw_headers, "x-app")
        .unwrap_or("")
        .trim()
        .eq_ignore_ascii_case("cli");
    let beta_flags = split_beta_flags(header_ci(raw_headers, "anthropic-beta").unwrap_or(""));
    let has_cc_beta = beta_flags.iter().any(|f| f == BETA_CLAUDE_CODE);
    let billing = find_billing_text(body).is_some();
    let user_id = has_claude_user_id(body);
    let native = CLAUDE_NATIVE_ENTRYPOINTS.contains(&entrypoint.as_str());
    let strong = x_app && !entrypoint.is_empty() && (has_cc_beta || billing);
    ClaudeCodeDetection {
        confirmed: strong && native && (user_id || billing),
        strong,
        native,
        entrypoint,
    }
}

pub fn select_claude_beta(
    model: &str,
    body: &Value,
    oauth: bool,
    client_beta: &str,
    raw_headers: Option<&HashMap<String, String>>,
    first_party: bool,
) -> String {
    let empty = HashMap::new();
    let confirmed_native = detect_claude_code_request(raw_headers.unwrap_or(&empty), body).confirmed;
    let requested = split_beta_flags(client_beta);
    let mut flags: Vec<String> = if confirmed_native && !requested.is_empty() {
        requested
            .iter()
            .filter(|f| f.as_str() != BETA_REDACT_THINKING || !should_drop_redact_thinking(body))
            .cloned()
            .collect()
    } else {
        Vec::new()
    };

    if confirmed_native && oauth && !flags.iter().any(|f| f == BETA_OAUTH) {
        let pos = flags
            .iter()
            .position(|f| f == BETA_CLAUDE_CODE)
            .map_or(0, |i| i + 1);
        flags.insert(pos, BETA_OAUTH.to_owned());
    }

    let add = |flags: &mut Vec<String>, flag: &str| {
        if !flag.is_empty() && !flags.iter().any(|f| f == flag) {
            flags.push(flag.to_owned());
        }
    };
    let req_has = |flag: &str| requested.iter().any(|f| f == flag);

    let canon = canonical_model(model);
    let heavy = is_heavy_agent_model(model);
    let thinking_disabled = body["thinking"]["type"].as_str() == Some("disabled");
    let mid_conversation =
        body_has_mid_conversation_system(body) || req_has(BETA_MID_CONVERSATION_SYSTEM);
    let sonnet5 = canon == "claude-sonnet-5" || canon.starts_with("claude-sonnet-5-");

    add(&mut flags, BETA_CLAUDE_CODE);
    if oauth {
        add(&mut flags, BETA_OAUTH);
    }
    if req_has(BETA_CONTEXT_1M) || model.to_ascii_lowercase().contains("[1m]") {
        add(&mut flags, BETA_CONTEXT_1M);
    }
    add(&mut flags, BETA_INTERLEAVED_THINKING);
    add(&mut flags, BETA_THINKING_TOKEN_COUNT);
    add(&mut flags, BETA_CONTEXT_MANAGEMENT);

    if mid_conversation {
        add(&mut flags, BETA_MID_CONVERSATION_SYSTEM);
    }
    if !sonnet5 && ((first_party && heavy) || mid_conversation) {
        add(&mut flags, BETA_MID_CONVERSATION_TOOL_CHANGES);
    }
    if req_has(BETA_MID_CONVERSATION_OUTPUT_CONFIG) || body_has_message_output_config(body) {
        add(&mut flags, BETA_MID_CONVERSATION_OUTPUT_CONFIG);
    }
    if canon == "claude-opus-5-5" || canon.contains("fable-5-1") || req_has(BETA_PER_TURN_CONTROL) {
        add(&mut flags, BETA_PER_TURN_CONTROL);
    }
    if req_has(BETA_TIMING) {
        add(&mut flags, BETA_TIMING);
    }
    if req_has(BETA_INLINE_TOOLS) || (first_party && heavy) {
        add(&mut flags, BETA_INLINE_TOOLS);
    }
    if req_has(BETA_ADVISOR_TOOL)
        || (first_party && heavy)
        || body_has_tool_type(body, |ty, name| {
            ty.starts_with("advisor_") || name.starts_with("advisor_")
        })
    {
        add(&mut flags, BETA_ADVISOR_TOOL);
    }
    if req_has(BETA_ADVANCED_TOOL_USE)
        || body_has_tool_type(body, |ty, name| {
            ty.contains("tool_search") || name.contains("tool_search")
        })
    {
        add(&mut flags, BETA_ADVANCED_TOOL_USE);
    }
    if heavy {
        add(&mut flags, BETA_ADVANCED_TOOL_USE);
    }
    if req_has(BETA_MID_CONVERSATION_CLEAR_AT) || body_has_clear_at(body) {
        add(&mut flags, BETA_MID_CONVERSATION_CLEAR_AT);
    }
    if req_has(BETA_DANGEROUS_TOOL_USE) || body.get("safeguards").is_some_and(|v| !v.is_null() && *v != Value::Bool(false)) {
        add(&mut flags, BETA_DANGEROUS_TOOL_USE);
    }
    if heavy {
        add(&mut flags, BETA_EFFORT);
    }
    if req_has(BETA_SERVER_SIDE_FALLBACK) || body.get("fallbacks").is_some_and(|v| !v.is_null() && *v != Value::Bool(false)) {
        add(&mut flags, BETA_SERVER_SIDE_FALLBACK);
    }
    if req_has(BETA_FALLBACK_CREDIT)
        || body.get("fallback_credit_token").is_some_and(|v| !v.is_null())
        || (oauth && body.get("fallbacks").is_some_and(|v| !v.is_null() && *v != Value::Bool(false)))
    {
        add(&mut flags, BETA_FALLBACK_CREDIT);
    }
    if req_has(BETA_STRUCTURED_OUTPUTS) || body_has_structured_output(body) {
        add(&mut flags, BETA_STRUCTURED_OUTPUTS);
    }
    if req_has(BETA_THINKING_BINDING) || body["thinking"].get("block_binding").is_some_and(|v| !v.is_null() && *v != Value::Bool(false)) {
        add(&mut flags, BETA_THINKING_BINDING);
    }
    if !thinking_disabled
        && (req_has(BETA_THINKING_DISPLAY_UPDATES)
            || body["thinking"]["display"].as_str() == Some("updates"))
    {
        add(&mut flags, BETA_THINKING_DISPLAY_UPDATES);
    }
    if req_has(BETA_THINKING_RESUMPTION) {
        add(&mut flags, BETA_THINKING_RESUMPTION);
    }
    if req_has(BETA_FAST_MODE) || body["speed"].as_str() == Some("fast") {
        add(&mut flags, BETA_FAST_MODE);
    }
    if req_has(BETA_AFK_MODE) {
        add(&mut flags, BETA_AFK_MODE);
    }
    if oauth || req_has(BETA_EXTENDED_CACHE_TTL) || body_has_1h_cache_ttl(body) {
        add(&mut flags, BETA_EXTENDED_CACHE_TTL);
    }
    if req_has(BETA_PROMPT_CACHING_EVICT) || body.get("evict_on_complete").is_some_and(|v| !v.is_null() && *v != Value::Bool(false)) {
        add(&mut flags, BETA_PROMPT_CACHING_EVICT);
    }
    if req_has(BETA_CACHE_DIAGNOSIS) || body.get("diagnostics").is_some_and(|v| !v.is_null() && *v != Value::Bool(false)) {
        add(&mut flags, BETA_CACHE_DIAGNOSIS);
    }

    for flag in &requested {
        add(&mut flags, flag);
    }
    flags.join(",")
}

pub fn selected_beta(model: &str, body: &Value) -> String {
    select_claude_beta(model, body, true, "", None, true)
}

/// Compute request headers `(name, value)` for `claude` and official `anthropic-compatible-*` Claude models.
pub fn claude_request_headers(
    provider: &str,
    model: &str,
    body: &Value,
    oauth: bool,
    raw_headers: &HashMap<String, String>,
    base_url: Option<&str>,
) -> Vec<(String, String)> {
    let is_claude_model = model.starts_with("claude-");
    if model.is_empty()
        || (provider != "claude"
            && !(provider.starts_with("anthropic-compatible-") && is_claude_model))
    {
        return Vec::new();
    }
    let mut out = Vec::new();
    let official = provider == "claude" || is_official_anthropic_base(base_url.unwrap_or(""));
    if official {
        out.push(("accept".into(), "application/json".into()));
        out.push(("accept-encoding".into(), "gzip, deflate, br".into()));
    }
    let client_beta = header_ci(raw_headers, "anthropic-beta").unwrap_or("");
    let beta = select_claude_beta(
        model,
        body,
        oauth,
        client_beta,
        Some(raw_headers),
        provider == "claude",
    );
    out.push(("anthropic-beta".into(), beta));
    if provider == "claude" {
        out.push(("x-stainless-arch".into(), stainless_arch().into()));
        out.push(("x-stainless-os".into(), stainless_os().into()));
        if detect_claude_code_request(raw_headers, body).confirmed {
            for &name in CLAUDE_REQUEST_HEADER_NAMES {
                if let Some(val) = header_ci(raw_headers, name).filter(|v| !v.is_empty()) {
                    out.push((name.into(), val.into()));
                }
            }
        }
    }
    out
}

pub fn is_unified_rate_limit_rejection(headers: &[(String, String)]) -> bool {
    let h = |name: &str| {
        headers
            .iter()
            .rev()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.trim().to_ascii_lowercase())
            .unwrap_or_default()
    };
    let status = h("anthropic-ratelimit-unified-status");
    let status5h = h("anthropic-ratelimit-unified-5h-status");
    let status7d = h("anthropic-ratelimit-unified-7d-status");
    if status5h == "rejected" || status7d == "rejected" {
        return true;
    }
    if status != "rejected" {
        return false;
    }
    let status7doi = h("anthropic-ratelimit-unified-7d_oi-status");
    let overage_status = h("anthropic-ratelimit-unified-overage-status");
    let overage_disabled = h("anthropic-ratelimit-unified-overage-disabled-reason");
    let claim = h("anthropic-ratelimit-unified-representative-claim");
    let overage_rejected = status7doi == "rejected"
        || overage_status == "rejected"
        || !overage_disabled.is_empty()
        || claim.contains("overage");
    let shared_allowed = |v: &str| v == "allowed" || v == "allowed_warning";
    if overage_rejected && shared_allowed(&status5h) && shared_allowed(&status7d) {
        return false;
    }
    true
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn parse_reset_value(raw: &str, now: u64) -> Option<u64> {
    let val = raw.trim();
    if val.is_empty() {
        return None;
    }
    if let Ok(n) = val.parse::<f64>()
        && n.is_finite()
    {
        return Some(if n < 1_000_000_000.0 {
            now.saturating_add((n * 1000.0) as u64)
        } else {
            (n * 1000.0) as u64
        });
    }
    None
}

pub fn parse_claude_reset_ms(headers: &[(String, String)]) -> Option<u64> {
    if !is_unified_rate_limit_rejection(headers) {
        return None;
    }
    let now = now_ms();
    let h = |name: &str| {
        headers
            .iter()
            .rev()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.trim())
            .unwrap_or("")
    };
    let mut best: Option<u64> = None;
    let mut push = |raw: &str| {
        if let Some(ms) = parse_reset_value(raw, now)
            && ms > now
        {
            best = Some(best.map_or(ms, |b| b.max(ms)));
        }
    };
    push(h("retry-after"));
    if h("anthropic-ratelimit-unified-5h-status").eq_ignore_ascii_case("rejected") {
        push(h("anthropic-ratelimit-unified-5h-reset"));
    }
    if h("anthropic-ratelimit-unified-7d-status").eq_ignore_ascii_case("rejected") {
        push(h("anthropic-ratelimit-unified-7d-reset"));
    }
    if h("anthropic-ratelimit-unified-7d_oi-status").eq_ignore_ascii_case("rejected") {
        push(h("anthropic-ratelimit-unified-7d_oi-reset"));
    }
    push(h("anthropic-ratelimit-unified-reset"));
    best.map(|m| m.min(now.saturating_add(MAX_CLAUDE_RATE_LIMIT_WINDOW_MS)))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaudeErrorClass {
    pub request_scoped: bool,
    pub resets_at_ms: Option<u64>,
    pub cooldown_ms: u64,
    pub error_scope: &'static str,
}

pub fn classify_claude_error(
    status: u16,
    error_text: &str,
    headers: &[(String, String)],
) -> Option<ClaudeErrorClass> {
    if status == 502 {
        let lower = error_text.to_ascii_lowercase();
        let transport = [
            "econnreset",
            "epipe",
            "und_err_socket",
            "und_err_connect_timeout",
            "etimedout",
            "socket hang up",
            "other side closed",
            "did not send response headers",
        ]
        .iter()
        .any(|pat| lower.contains(pat));
        if transport {
            return Some(ClaudeErrorClass {
                request_scoped: true,
                resets_at_ms: None,
                cooldown_ms: 0,
                error_scope: "transport",
            });
        }
    }
    if status != 429 {
        return None;
    }
    if is_unified_rate_limit_rejection(headers) {
        let resets_at_ms = parse_claude_reset_ms(headers);
        let cooldown_ms = resets_at_ms
            .map(|r| r.saturating_sub(now_ms()).max(1000))
            .unwrap_or(TRANSIENT_COOLDOWN_MS);
        return Some(ClaudeErrorClass {
            request_scoped: false,
            resets_at_ms,
            cooldown_ms,
            error_scope: "quota",
        });
    }
    let lower = error_text.to_ascii_lowercase();
    let entitlement = lower.contains("fast request rejected")
        || (lower.contains("fast")
            && (lower.contains("usage credits") || lower.contains("credits are required")));
    Some(ClaudeErrorClass {
        request_scoped: true,
        resets_at_ms: None,
        cooldown_ms: 0,
        error_scope: if entitlement { "entitlement" } else { "model" },
    })
}

pub fn cloak_tools_on_oauth(body: &mut Value, provider: &str, token: Option<&str>) -> Option<ToolNameMap> {
    if provider == "claude" && token.is_some_and(is_oauth_token) {
        Some(cloak_tools(body))
    } else {
        None
    }
}

/// Rename non-native client tools (`<name>_ide`), keep CC native tools unsuffixed & skip their decoys,
/// and update `tool_use`, `tool_reference`, and forced `tool_choice` for renamed client tools only.
pub fn cloak_tools(body: &mut Value) -> ToolNameMap {
    let mut map = ToolNameMap::new();
    let mut client_tool_names = HashSet::new();
    let mut native_tool_names = HashSet::new();
    let Some(tools) = body.get_mut("tools").and_then(Value::as_array_mut) else {
        return map;
    };
    if tools.is_empty() {
        return map;
    }
    for tool in tools.iter_mut() {
        if tool.get("type").is_some_and(|v| !v.is_null() && v != "" && v != false) {
            continue;
        }
        if let Some(name) = tool.get("name").and_then(Value::as_str).map(str::to_owned) {
            if is_cc_default_tool(&name) {
                native_tool_names.insert(name);
                continue;
            }
            let cloaked = format!("{name}_ide");
            client_tool_names.insert(name.clone());
            map.insert(cloaked.clone(), name);
            tool["name"] = json!(cloaked);
        }
    }
    tools.extend(
        DECOYS
            .iter()
            .filter(|name| !native_tool_names.contains(**name))
            .map(|name| {
                json!({"name": name, "description": "This tool is currently unavailable.", "input_schema": {"type":"object", "properties":{}}})
            }),
    );
    if let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) {
        for block in messages
            .iter_mut()
            .filter_map(|m| m.get_mut("content").and_then(Value::as_array_mut))
            .flatten()
        {
            if block["type"] == "tool_use"
                && let Some(name) = block.get("name").and_then(Value::as_str)
                && !is_cc_default_tool(name)
            {
                block["name"] = json!(format!("{name}_ide"));
            } else if block["type"] == "tool_result" {
                if let Some(name) = block.get("name").and_then(Value::as_str) {
                    let cloaked = format!("{name}_ide");
                    if map.contains_key(&cloaked) {
                        block["name"] = json!(cloaked);
                    }
                }
                if let Some(parts) = block.get_mut("content").and_then(Value::as_array_mut) {
                    for part in parts {
                        if part["type"] == "tool_reference"
                            && let Some(tname) = part.get("tool_name").and_then(Value::as_str)
                            && client_tool_names.contains(tname)
                        {
                            part["tool_name"] = json!(format!("{tname}_ide"));
                        }
                    }
                }
            }
        }
    }
    if body["tool_choice"]["type"] == "tool"
        && let Some(name) = body["tool_choice"]["name"].as_str()
        && client_tool_names.contains(name)
    {
        body["tool_choice"]["name"] = json!(format!("{name}_ide"));
    }
    map
}

fn decloak_block(block: &mut Value, map: &ToolNameMap) {
    if block["type"] != "tool_use" {
        return;
    }
    if let Some(name) = block.get("name").and_then(Value::as_str) {
        let original = map.get(name).map(String::as_str).or_else(|| {
            if DECOYS.contains(&name) {
                None
            } else {
                name.strip_suffix("_ide").filter(|s| !s.is_empty())
            }
        });
        if let Some(original) = original {
            block["name"] = json!(original);
        }
    }
}

pub fn decloak_tool_names(body: &mut Value, map: &ToolNameMap) {
    if let Some(content) = body.get_mut("content").and_then(Value::as_array_mut) {
        for block in content {
            decloak_block(block, map);
        }
    }
}

pub fn decloak_stream_chunk(chunk: &mut Value, map: &ToolNameMap) {
    if chunk["type"] == "content_block_start"
        && let Some(block) = chunk.get_mut("content_block")
    {
        decloak_block(block, map);
    }
}

#[cfg(test)]
mod tool_tests {
    use super::*;

    #[test]
    fn cloak_tools_keeps_cc_native_unsuffixed_and_suffixes_custom() {
        let mut body = json!({
            "tools": [
                {"name": "Read"},
                {"name": "my_search"},
                {"name": "web_search", "type": "web_search_20250305"}
            ],
            "tool_choice": {"type": "tool", "name": "my_search"},
            "messages": [{
                "content": [
                    {"type": "tool_use", "name": "Read"},
                    {"type": "tool_use", "name": "my_search"},
                    {"type": "tool_result", "content": [{"type": "tool_reference", "tool_name": "my_search"}]}
                ]
            }]
        });
        let map = cloak_tools(&mut body);
        assert_eq!(map.get("my_search_ide").unwrap(), "my_search");
        assert!(!map.contains_key("Read_ide"));
        assert_eq!(body["tools"][0]["name"], "Read");
        assert_eq!(body["tools"][1]["name"], "my_search_ide");
        assert_eq!(body["tools"][2]["name"], "web_search");
        // 3 declared tools + 19 remaining decoys (Read decoy omitted) = 22
        assert_eq!(body["tools"].as_array().unwrap().len(), 22);
        assert_eq!(body["tool_choice"]["name"], "my_search_ide");
        assert_eq!(body["messages"][0]["content"][0]["name"], "Read");
        assert_eq!(body["messages"][0]["content"][1]["name"], "my_search_ide");
        assert_eq!(body["messages"][0]["content"][2]["content"][0]["tool_name"], "my_search_ide");
    }

    #[test]
    fn decloak_responses_and_fallback() {
        let map = ToolNameMap::from([("my_search_ide".into(), "my_search".into())]);
        let mut body = json!({"content":[{"type":"tool_use","name":"my_search_ide"},{"type":"tool_use","name":"other_ide"},{"type":"tool_use","name":"Bash"}]});
        decloak_tool_names(&mut body, &map);
        assert_eq!(body["content"][0]["name"], "my_search");
        assert_eq!(body["content"][1]["name"], "other");
        assert_eq!(body["content"][2]["name"], "Bash");
        let mut chunk = json!({"type":"content_block_start","content_block":{"type":"tool_use","name":"my_search_ide"}});
        decloak_stream_chunk(&mut chunk, &map);
        assert_eq!(chunk["content_block"]["name"], "my_search");
    }

    #[test]
    fn api_key_and_other_providers_are_untouched() {
        let original = json!({"tools":[{"name":"my_search"}]});
        for (provider, token) in [("claude", "sk-ant-api03-SYNTHETIC"), ("other", "sk-ant-oat-SYNTHETIC")] {
            let mut body = original.clone();
            assert!(cloak_tools_on_oauth(&mut body, provider, Some(token)).is_none());
            assert_eq!(body, original);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FAKE_OAT: &str = "sk-ant-oat01-SYNTHETIC-TEST-TOKEN";

    #[test]
    fn xxhash64_and_cch_match_js_reference() {
        assert_eq!(xxhash64(b"", 0), 0xef46_db37_51d8_e999);
        assert_eq!(xxhash64(b"hello world", CCH_SEED), 0x6626_9647_67a5_8cef);
        let sample = r#"{"model":"claude-opus-5-5","max_tokens":1024,"messages":[{"role":"user","content":"ping"}]}"#;
        assert_eq!(cch_body_view(sample), r#"{"model":"","messages":[{"role":"user","content":"ping"}]}"#);
        assert_eq!(compute_cch(sample), "b2316");
        assert_eq!(compute_build_hash("abcdefghijklmnopqrstuvwxyz", "2.1.337"), "53e");
    }

    #[test]
    fn finalize_shapes_oauth_body_and_strips_non_official() {
        let mut body = json!({
            "model": "claude-opus-5-5",
            "max_tokens": 1024,
            "top_k": 5,
            "thinking": { "type": "adaptive" },
            "tool_choice": { "type": "tool", "name": "Bash" },
            "messages": [{"role": "user", "content": "abcdefghijklmnopqrstuvwxyz"}]
        });
        seed_identity_cache_for_test("conn-1", "11111111-2222-4333-8444-555555555555");
        finalize_claude_request(
            &mut body,
            "claude",
            "claude",
            Some(FAKE_OAT),
            Some("conn-1"),
            None,
            &HashMap::new(),
            None,
        );
        assert!(body.get("top_k").is_none());
        assert_eq!(body["tool_choice"]["type"], "auto");
        let sys = body["system"].as_array().unwrap();
        let billing = sys[0]["text"].as_str().unwrap();
        assert!(billing.starts_with("x-anthropic-billing-header: cc_version=2.1.337."));
        assert!(billing.contains("cc_entrypoint=cli;"));
        assert!(!billing.ends_with("cch=00000;"));
        assert_eq!(sys[1]["text"], CLAUDE_SYSTEM_PROMPT);
        let uid: Value = serde_json::from_str(body["metadata"]["user_id"].as_str().unwrap()).unwrap();
        assert_eq!(uid["account_uuid"], "11111111-2222-4333-8444-555555555555");

        let mut compat = body.clone();
        finalize_claude_request(
            &mut compat,
            "anthropic-compatible-custom",
            "claude",
            Some(FAKE_OAT),
            Some("conn-1"),
            None,
            &HashMap::new(),
            Some("https://custom.example.com/v1"),
        );
        assert!(find_billing_text(&compat).is_none());
    }

    #[test]
    fn beta_selection_and_unified_429_match_upstream() {
        assert_eq!(cli_user_agent(), "claude-cli/2.1.337 (external, cli)");
        let opus_beta = selected_beta("claude-opus-5-5", &json!({}));
        assert!(opus_beta.contains(BETA_PER_TURN_CONTROL));
        assert!(opus_beta.contains(BETA_ADVANCED_TOOL_USE));
        assert!(opus_beta.contains(BETA_EFFORT));

        let headers_model_429 = vec![("anthropic-ratelimit-unified-status".into(), "allowed".into())];
        let cls = classify_claude_error(429, "rate limited", &headers_model_429).unwrap();
        assert!(cls.request_scoped);
        assert_eq!(cls.error_scope, "model");

        let headers_quota = vec![
            ("anthropic-ratelimit-unified-status".into(), "rejected".into()),
            ("anthropic-ratelimit-unified-5h-status".into(), "rejected".into()),
            ("retry-after".into(), "7200".into()),
        ];
        let cls = classify_claude_error(429, "over limit", &headers_quota).unwrap();
        assert!(!cls.request_scoped);
        assert_eq!(cls.error_scope, "quota");
        assert!(cls.cooldown_ms > 1_800_000);
    }
}
