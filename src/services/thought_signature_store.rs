use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgPool;

use crate::translator::schema::defaults;

const SCOPE: &str = "thoughtSignatures";
const MAX_SIGNATURES: usize = 2000;
const MAX_PERSISTED_SIGNATURES: usize = 10_000;
const MEMORY_TTL_MS: i64 = 60 * 60 * 1000;
const PERSISTED_TTL_MS: i64 = 7 * 24 * 60 * 60 * 1000;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SigEntry {
    signature: String,
    #[serde(default)]
    family: Option<String>,
    #[serde(default)]
    created_at: i64,
    #[serde(default)]
    expires_at: i64,
}

#[derive(Clone, Debug)]
struct MemEntry {
    signature: String,
    family: Option<String>,
    expires_at: i64,
    seq: u64,
}

#[derive(Default)]
struct CacheState {
    entries: HashMap<String, MemEntry>,
    next_seq: u64,
    prune_counter: u64,
}

static CACHE: LazyLock<Mutex<CacheState>> = LazyLock::new(|| Mutex::new(CacheState::default()));
static POOL: OnceLock<PgPool> = OnceLock::new();

pub async fn init(pool: PgPool) {
    let _ = POOL.set(pool.clone());
    let now = now_ms();
    let Ok(rows) = sqlx::query_as::<_, (String, String)>(
        "SELECT key, value FROM kv WHERE scope = $1",
    )
    .bind(SCOPE)
    .fetch_all(&pool)
    .await
    else {
        return;
    };
    let Ok(mut state) = CACHE.lock() else {
        return;
    };
    for (key, raw) in rows {
        let Ok(entry) = serde_json::from_str::<SigEntry>(&raw) else {
            continue;
        };
        if entry.signature.is_empty() || (entry.expires_at > 0 && entry.expires_at <= now) {
            continue;
        }
        insert_memory(&mut state, key, entry.signature, entry.family, now);
    }
    prune_memory(&mut state, now);
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Model family that produced / consumes a thought signature. Antigravity serves Gemini and
/// Claude behind one endpoint; replaying a Claude signature on Gemini fails with 400.
pub fn model_family(model: &str) -> Option<String> {
    let m = model.trim().to_ascii_lowercase();
    if m.is_empty() {
        return None;
    }
    if m.contains("claude") {
        Some("claude".to_owned())
    } else if m.contains("gemini") {
        Some("gemini".to_owned())
    } else {
        Some(m)
    }
}

pub fn is_placeholder_signature(sig: &str) -> bool {
    let trimmed = sig.trim();
    trimmed.is_empty()
        || trimmed == defaults::DEFAULT_THINKING_AG_SIGNATURE
        || trimmed == defaults::DEFAULT_THINKING_GEMINI_CLI_SIGNATURE
        || trimmed == defaults::DEFAULT_THINKING_VERTEX_SIGNATURE
}

fn is_compatible(entry_family: Option<&str>, target_family: Option<&str>) -> bool {
    entry_family.is_none_or(|ef| target_family.is_none_or(|tf| ef == tf))
}

fn prune_memory(state: &mut CacheState, now: i64) {
    state.entries.retain(|_, v| v.expires_at > now);
    while state.entries.len() > MAX_SIGNATURES {
        let Some(oldest) = state
            .entries
            .iter()
            .min_by_key(|(_, e)| e.seq)
            .map(|(k, _)| k.clone())
        else {
            break;
        };
        state.entries.remove(&oldest);
    }
}

fn insert_memory(state: &mut CacheState, key: String, signature: String, family: Option<String>, now: i64) {
    state.next_seq = state.next_seq.wrapping_add(1);
    let seq = state.next_seq;
    state.entries.insert(
        key,
        MemEntry {
            signature,
            family,
            expires_at: now.saturating_add(MEMORY_TTL_MS),
            seq,
        },
    );
}

fn lookup_keys(call_id: &str, session_id: Option<&str>) -> Vec<String> {
    let mut keys = Vec::with_capacity(2);
    if let Some(sid) = session_id.filter(|s| !s.is_empty()) {
        keys.push(format!("{sid}:{call_id}"));
    }
    keys.push(call_id.to_owned());
    keys
}

pub fn save_thought_signature(call_id: &str, session_id: Option<&str>, model: Option<&str>, sig: Option<&str>) {
    let Some(sig) = sig.filter(|s| !is_placeholder_signature(s)) else {
        return;
    };
    if call_id.is_empty() {
        return;
    }
    let (now, family, keys, should_prune_db) = record_memory(call_id, session_id, model, sig);
    let pool = POOL.get().cloned();
    if let Some(pool) = pool
        && let Ok(handle) = tokio::runtime::Handle::try_current()
    {
        let entry = SigEntry {
            signature: sig.to_owned(),
            family,
            created_at: now,
            expires_at: now.saturating_add(PERSISTED_TTL_MS),
        };
        handle.spawn(async move {
            if let Ok(encoded) = serde_json::to_string(&entry) {
                for key in &keys {
                    let _ = crate::db::kv_set(&pool, SCOPE, key, &encoded).await;
                }
            }
            if should_prune_db {
                prune_persisted(&pool, now).await;
            }
        });
    }
}

fn record_memory(call_id: &str, session_id: Option<&str>, model: Option<&str>, sig: &str) -> (i64, Option<String>, Vec<String>, bool) {
    let now = now_ms();
    let family = model.and_then(model_family);
    let keys = lookup_keys(call_id, session_id);
    let should_prune_db = if let Ok(mut state) = CACHE.lock() {
        prune_memory(&mut state, now);
        for key in &keys {
            insert_memory(&mut state, key.clone(), sig.to_owned(), family.clone(), now);
        }
        state.prune_counter = state.prune_counter.wrapping_add(1);
        state.prune_counter.is_multiple_of(100)
    } else {
        false
    };
    (now, family, keys, should_prune_db)
}

pub(crate) async fn save_thought_signature_to_pool(
    call_id: &str,
    session_id: Option<&str>,
    model: Option<&str>,
    sig: &str,
    pool: Option<&PgPool>,
) {
    if call_id.is_empty() || is_placeholder_signature(sig) {
        return;
    }
    let (now, family, keys, should_prune_db) = record_memory(call_id, session_id, model, sig);
    let Some(pool) = pool else {
        return;
    };
    let entry = SigEntry {
        signature: sig.to_owned(),
        family,
        created_at: now,
        expires_at: now.saturating_add(PERSISTED_TTL_MS),
    };
    if let Ok(encoded) = serde_json::to_string(&entry) {
        for key in &keys {
            let _ = crate::db::kv_set(pool, SCOPE, key, &encoded).await;
        }
    }
    if should_prune_db {
        prune_persisted(pool, now).await;
    }
}

async fn prune_persisted(pool: &PgPool, now: i64) {
    let Ok(rows) = sqlx::query_as::<_, (String, String)>(
        "SELECT key, value FROM kv WHERE scope = $1",
    )
    .bind(SCOPE)
    .fetch_all(pool)
    .await
    else {
        return;
    };
    let mut expired = Vec::new();
    let mut valid = Vec::new();
    for row in rows {
        let Ok(entry) = serde_json::from_str::<SigEntry>(&row.1) else {
            expired.push(row.0);
            continue;
        };
        if entry.signature.is_empty() || (entry.expires_at > 0 && entry.expires_at <= now) {
            expired.push(row.0);
        } else {
            valid.push((row.0, entry.created_at));
        }
    }
    for key in expired {
        let _ = sqlx::query("DELETE FROM kv WHERE scope = $1 AND key = $2")
            .bind(SCOPE)
            .bind(key)
            .execute(pool)
            .await;
    }
    if valid.len() > MAX_PERSISTED_SIGNATURES {
        valid.sort_by(|a, b| b.1.cmp(&a.1));
        for (key, _) in valid.into_iter().skip(MAX_PERSISTED_SIGNATURES) {
            let _ = sqlx::query("DELETE FROM kv WHERE scope = $1 AND key = $2")
                .bind(SCOPE)
                .bind(key)
                .execute(pool)
                .await;
        }
    }
}

pub fn get_thought_signature(call_id: &str, session_id: Option<&str>, model: Option<&str>) -> Option<String> {
    if call_id.is_empty() {
        return None;
    }
    let now = now_ms();
    let target_family = model.and_then(model_family);
    let keys = lookup_keys(call_id, session_id);
    if let Ok(mut state) = CACHE.lock() {
        prune_memory(&mut state, now);
        for key in &keys {
            if let Some(entry) = state.entries.get(key)
                && entry.expires_at > now
                && is_compatible(entry.family.as_deref(), target_family.as_deref())
            {
                return Some(entry.signature.clone());
            }
        }
    }
    None
}

pub(crate) async fn get_thought_signature_from_pool(
    call_id: &str,
    session_id: Option<&str>,
    model: Option<&str>,
    pool: Option<&PgPool>,
) -> Option<String> {
    if let Some(hit) = get_thought_signature(call_id, session_id, model) {
        return Some(hit);
    }
    let pool = pool?;
    let now = now_ms();
    let target_family = model.and_then(model_family);
    let keys = lookup_keys(call_id, session_id);
    for key in &keys {
        let Some(raw) = crate::db::kv_get(pool, SCOPE, key).await.ok().flatten() else {
            continue;
        };
        let Ok(entry) = serde_json::from_str::<SigEntry>(&raw) else {
            continue;
        };
        if entry.signature.is_empty() || (entry.expires_at > 0 && entry.expires_at <= now) {
            let _ = sqlx::query("DELETE FROM kv WHERE scope = $1 AND key = $2")
                .bind(SCOPE)
                .bind(key)
                .execute(pool)
                .await;
            continue;
        }
        if !is_compatible(entry.family.as_deref(), target_family.as_deref()) {
            continue;
        }
        if let Ok(mut state) = CACHE.lock() {
            insert_memory(&mut state, key.clone(), entry.signature.clone(), entry.family, now);
        }
        return Some(entry.signature);
    }
    None
}

/// Extract persisted `thoughtSignature` entries from a non-streaming or SSE response payload
/// containing Antigravity / Gemini `candidates[].content.parts[]`.
pub fn record_signatures_from_response_json(payload: &Value, session_id: Option<&str>, model: Option<&str>) {
    let root = payload.get("response").unwrap_or(payload);
    let Some(candidates) = root.get("candidates").and_then(Value::as_array) else {
        return;
    };
    for candidate in candidates {
        let Some(parts) = candidate
            .get("content")
            .and_then(|c| c.get("parts"))
            .and_then(Value::as_array)
        else {
            continue;
        };
        for part in parts {
            let Some(sig) = part.get("thoughtSignature").and_then(Value::as_str) else {
                continue;
            };
            let Some(call_id) = part
                .get("functionCall")
                .and_then(|fc| fc.get("id"))
                .and_then(Value::as_str)
            else {
                continue;
            };
            save_thought_signature(call_id, session_id, model, Some(sig));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn family_check_and_pg_cold_restore() {
        let pool = crate::db::test_pool().await;
        let call_id = "cold-restore-call-1";
        let sig = "real-encrypted-signature-payload-abc123";

        save_thought_signature_to_pool(
            call_id,
            Some("sess-a"),
            Some("claude-opus-4-6-thinking"),
            sig,
            Some(&pool),
        )
        .await;
        // Clear RAM to simulate process restart / cold lookup.
        if let Ok(mut state) = CACHE.lock() {
            state.entries.retain(|k, _| !k.contains(call_id));
        }

        // Cross-family lookup must return None to avoid Gemini "Corrupted thought signature".
        assert_eq!(
            get_thought_signature_from_pool(
                call_id,
                Some("sess-a"),
                Some("gemini-3.1-pro"),
                Some(&pool)
            )
            .await,
            None
        );
        // Same family restores from PostgreSQL.
        assert_eq!(
            get_thought_signature_from_pool(
                call_id,
                Some("sess-a"),
                Some("claude-sonnet-4-6"),
                Some(&pool)
            )
            .await,
            Some(sig.to_owned())
        );
    }

    #[test]
    fn ignores_default_placeholders() {
        assert!(is_placeholder_signature(""));
        assert!(is_placeholder_signature(defaults::DEFAULT_THINKING_AG_SIGNATURE));
        assert!(is_placeholder_signature(defaults::DEFAULT_THINKING_GEMINI_CLI_SIGNATURE));
        assert!(!is_placeholder_signature("actual-sig-value"));
    }
}
