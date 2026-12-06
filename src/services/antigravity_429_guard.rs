use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

pub const ANTIGRAVITY_429_ATTEMPTS_DEFAULT: usize = 2;
const ANTIGRAVITY_429_ATTEMPTS_MAX: usize = 12;
pub const REFUSAL_BLOCK_BASE_MS: i64 = 2 * 60 * 1000;
pub const REFUSAL_BLOCK_MAX_MS: i64 = 30 * 60 * 1000;
const REFUSAL_STRIKE_WINDOW_MS: i64 = 60 * 60 * 1000;
const REFUSAL_MEMORY_MAX_ENTRIES: usize = 500;
pub const ANTIGRAVITY_REFUSAL_REPLAY_MARKER: &str = "9router is not resending it to Antigravity";

#[derive(Clone, Debug)]
struct RefusalEntry {
    blocked_until: i64,
    strikes: u32,
    seq: u64,
}

#[derive(Default)]
struct RefusalState {
    entries: HashMap<String, RefusalEntry>,
    next_seq: u64,
}

static REFUSALS: LazyLock<Mutex<RefusalState>> = LazyLock::new(|| Mutex::new(RefusalState::default()));

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn attempt_budget_from_str(raw: Option<&str>) -> usize {
    let Some(s) = raw else {
        return ANTIGRAVITY_429_ATTEMPTS_DEFAULT;
    };
    match s.trim().parse::<usize>() {
        Ok(n) if n >= 1 => n.min(ANTIGRAVITY_429_ATTEMPTS_MAX),
        _ => ANTIGRAVITY_429_ATTEMPTS_DEFAULT,
    }
}

/// `ANTIGRAVITY_MAX_429_ATTEMPTS`: upstream 429s tolerated per request (`1..=12`, default `2`).
pub fn get_antigravity_429_attempt_budget() -> usize {
    let raw = std::env::var("ANTIGRAVITY_MAX_429_ATTEMPTS").ok();
    attempt_budget_from_str(raw.as_deref())
}

/// Stable SHA-256 fingerprint for "the same request to the same account":
/// `accountId` + target `model` + request body fields. Per-call ids (`requestId`, `sessionId`,
/// `project`) are excluded so client retries of the same prompt map to the same key.
pub fn fingerprint_antigravity_request(account_id: Option<&str>, envelope: &Value) -> Option<String> {
    if !envelope.is_object() {
        return None;
    }
    let req = envelope.get("request").filter(|v| v.is_object());
    let get_req = |field: &str| req.and_then(|r| r.get(field)).cloned().unwrap_or(Value::Null);
    let material = serde_json::to_string(&json!([
        account_id.filter(|s| !s.is_empty()),
        envelope.get("model").cloned().unwrap_or(Value::Null),
        get_req("systemInstruction"),
        get_req("contents"),
        get_req("tools"),
        get_req("toolConfig"),
        get_req("generationConfig"),
    ]))
    .ok()?;
    let digest = ring::digest::digest(&ring::digest::SHA256, material.as_bytes());
    let mut hex = String::with_capacity(digest.as_ref().len() * 2);
    for byte in digest.as_ref() {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    Some(hex)
}

fn prune_refusals(state: &mut RefusalState, now: i64) {
    state
        .entries
        .retain(|_, entry| entry.blocked_until + REFUSAL_STRIKE_WINDOW_MS >= now);
    while state.entries.len() > REFUSAL_MEMORY_MAX_ENTRIES {
        let Some(oldest_key) = state
            .entries
            .iter()
            .min_by_key(|(_, e)| e.seq)
            .map(|(k, _)| k.clone())
        else {
            break;
        };
        state.entries.remove(&oldest_key);
    }
}

pub fn remember_refusal_at(key: &str, upstream_hint_ms: Option<i64>, now: i64) -> Option<(i64, u32)> {
    if key.is_empty() {
        return None;
    }
    let mut state = REFUSALS.lock().ok()?;
    let strikes = match state.entries.get(key) {
        Some(prev) if prev.blocked_until + REFUSAL_STRIKE_WINDOW_MS >= now => prev.strikes.saturating_add(1),
        _ => 1,
    };
    let block_ms = match upstream_hint_ms {
        Some(ms) if ms > 0 => ms.min(REFUSAL_BLOCK_MAX_MS),
        _ => {
            let shift = (strikes.saturating_sub(1)).min(10);
            REFUSAL_BLOCK_BASE_MS
                .saturating_mul(1_i64 << shift)
                .min(REFUSAL_BLOCK_MAX_MS)
        }
    };
    state.next_seq = state.next_seq.wrapping_add(1);
    let seq = state.next_seq;
    state.entries.insert(
        key.to_owned(),
        RefusalEntry {
            blocked_until: now.saturating_add(block_ms),
            strikes,
            seq,
        },
    );
    prune_refusals(&mut state, now);
    Some((block_ms, strikes))
}

pub fn remember_refusal(key: &str, upstream_hint_ms: Option<i64>) -> Option<(i64, u32)> {
    remember_refusal_at(key, upstream_hint_ms, now_ms())
}

pub fn get_active_refusal_at(key: &str, now: i64) -> Option<(i64, u32)> {
    if key.is_empty() {
        return None;
    }
    let state = REFUSALS.lock().ok()?;
    let entry = state.entries.get(key)?;
    if entry.blocked_until <= now {
        return None;
    }
    Some((entry.blocked_until - now, entry.strikes))
}

pub fn get_active_refusal(key: &str) -> Option<(i64, u32)> {
    get_active_refusal_at(key, now_ms())
}

pub fn build_refusal_replay_body(remaining_ms: i64, strikes: u32) -> (u16, u64, Value) {
    let seconds = ((remaining_ms.max(0) + 999) / 1000).max(1) as u64;
    let message = format!(
        "Antigravity refused this exact request with 429 RESOURCE_EXHAUSTED and {ANTIGRAVITY_REFUSAL_REPLAY_MARKER} \
         for another {seconds}s (repeat {strikes}), to avoid hammering the upstream. If the account still has quota, \
         the upstream is refusing the request content itself (for example a third-party agent identity in the system prompt); \
         change the request or use another provider."
    );
    (
        429,
        seconds,
        json!({
            "error": {
                "code": 429,
                "message": message,
                "status": "RESOURCE_EXHAUSTED"
            }
        }),
    )
}

pub fn is_refusal_replay(status: u16, msg: &str) -> bool {
    status == 429 && msg.contains(ANTIGRAVITY_REFUSAL_REPLAY_MARKER)
}

pub fn is_request_scoped_refusal(status: u16, msg: &str) -> bool {
    is_refusal_replay(status, msg)
        || (status == 400 && msg.contains("Antigravity rejected this request (upstream 429 RESOURCE_EXHAUSTED"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_clamps_to_supported_range() {
        assert_eq!(attempt_budget_from_str(None), 2);
        assert_eq!(attempt_budget_from_str(Some("0")), 2);
        assert_eq!(attempt_budget_from_str(Some("abc")), 2);
        assert_eq!(attempt_budget_from_str(Some("5")), 5);
        assert_eq!(attempt_budget_from_str(Some("99")), 12);
    }

    #[test]
    fn fingerprint_ignores_per_call_ids() {
        let a = json!({
            "project": "p1",
            "requestId": "agent/a/1/b/1",
            "model": "claude-opus-4-6-thinking",
            "request": {
                "sessionId": "s1",
                "contents": [{"role": "user", "parts": [{"text": "hi"}]}]
            }
        });
        let b = json!({
            "project": "p2",
            "requestId": "agent/x/9/y/3",
            "model": "claude-opus-4-6-thinking",
            "request": {
                "sessionId": "s2",
                "contents": [{"role": "user", "parts": [{"text": "hi"}]}]
            }
        });
        assert_eq!(
            fingerprint_antigravity_request(Some("conn-1"), &a),
            fingerprint_antigravity_request(Some("conn-1"), &b)
        );
        assert_ne!(
            fingerprint_antigravity_request(Some("conn-1"), &a),
            fingerprint_antigravity_request(Some("conn-2"), &a)
        );
    }

    #[test]
    fn refusal_backoff_and_replay_detection() {
        let key = "test-refusal-backoff-unique-key";
        let now = 1_700_000_000_000_i64;
        let (b1, s1) = remember_refusal_at(key, None, now).unwrap();
        assert_eq!((b1, s1), (REFUSAL_BLOCK_BASE_MS, 1));
        assert!(get_active_refusal_at(key, now + 1000).is_some());
        assert!(get_active_refusal_at(key, now + REFUSAL_BLOCK_BASE_MS).is_none());

        let (b2, s2) = remember_refusal_at(key, None, now + REFUSAL_BLOCK_BASE_MS + 1).unwrap();
        assert_eq!((b2, s2), (REFUSAL_BLOCK_BASE_MS * 2, 2));

        let (status, retry_after, body) = build_refusal_replay_body(61_200, s2);
        assert_eq!(status, 429);
        assert_eq!(retry_after, 62);
        let msg = body["error"]["message"].as_str().unwrap();
        assert!(is_refusal_replay(429, msg));
        assert!(!is_refusal_replay(500, msg));
    }
}
