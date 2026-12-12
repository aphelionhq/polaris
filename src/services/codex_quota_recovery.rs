use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use sqlx::PgPool;

pub const PROBE_TTL_MS: i64 = 180_000;
const CODEX_USAGE_URL: &str = "https://chatgpt.com/backend-api/wham/usage";

static PROBE_TIMES: LazyLock<Mutex<HashMap<String, i64>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Remove all stored `modelLock_*` deadlines and restore `testStatus = "active"` on a connection.
pub async fn clear_connection_model_locks(pool: &PgPool, connection_id: &str) -> sqlx::Result<bool> {
    let Some(raw) = sqlx::query_scalar::<_, String>(
        "SELECT data FROM providerConnections WHERE id = $1",
    )
    .bind(connection_id)
    .fetch_optional(pool)
    .await?
    else {
        return Ok(false);
    };
    let mut data: Value = serde_json::from_str(&raw).map_err(|e| sqlx::Error::Decode(Box::new(e)))?;
    if let Some(obj) = data.as_object_mut() {
        obj.retain(|k, _| !k.starts_with("modelLock_"));
        obj.insert("testStatus".into(), json!("active"));
        for k in ["lastError", "errorCode", "lastErrorAt", "rateLimitedUntil"] {
            obj.insert(k.into(), Value::Null);
        }
        obj.insert("backoffLevel".into(), json!(0));
    }
    let mut stored = data;
    crate::crypto::encrypt_fields(&mut stored);
    let updated = sqlx::query("UPDATE providerConnections SET data = $1 WHERE id = $2 AND data = $3")
        .bind(stored.to_string())
        .bind(connection_id)
        .bind(raw)
        .execute(pool)
        .await?
        .rows_affected();
    Ok(updated == 1)
}

fn claim_probe_slot(map: &mut HashMap<String, i64>, id: &str, now: i64) -> bool {
    map.retain(|_, probed_at| now - *probed_at < PROBE_TTL_MS);
    if let Some(&probed_at) = map.get(id)
        && now - probed_at < PROBE_TTL_MS
    {
        return false;
    }
    map.insert(id.to_owned(), now);
    true
}

fn is_codex_429_model_locked(data: &Value, model: &str) -> bool {
    let is_429 = data.get("errorCode").and_then(Value::as_u64) == Some(429);
    if !is_429 {
        return false;
    }
    let keys = [format!("modelLock_{model}"), "modelLock___all".to_string()];
    keys.iter().any(|k| {
        data.get(k)
            .and_then(Value::as_str)
            .is_some_and(crate::db::is_future)
    })
}

async fn probe_connection_url(
    state: &crate::server::AppState,
    client: &reqwest::Client,
    usage_url: &str,
    connection_id: &str,
    raw_data: &str,
) -> bool {
    let Some(mut data) = crate::crypto::parse_data(raw_data) else {
        return false;
    };
    if data["refreshToken"].is_string()
        && (data["expiresAt"].is_string() || data["tokenExpiresAt"].is_string())
    {
        let conn = crate::oauth::Connection {
            id: connection_id.to_owned(),
            provider: "codex".to_owned(),
            data: data.clone(),
            db: state.db.clone(),
        };
        if let Ok(refreshed) = crate::oauth::refresh_if_needed(conn).await {
            data = refreshed.data;
        }
    }
    let Some(token) = data["accessToken"].as_str().filter(|s| !s.is_empty()) else {
        return false;
    };
    let Ok(usage) = crate::services::usage::codex::get_usage(client, usage_url, token).await else {
        return false;
    };
    if usage.get("limitReached") != Some(&Value::Bool(false)) {
        return false;
    }
    match clear_connection_model_locks(&state.db, connection_id).await {
        Ok(true) => {
            tracing::info!(
                "codex | upstream usage reset detected, cleared locks for {}",
                &connection_id[..connection_id.len().min(8)]
            );
            true
        }
        _ => false,
    }
}

/// Probe active 429-locked Codex connections (at most once per `PROBE_TTL_MS` per connection)
/// and clear local locks when upstream reports `limitReached == false`.
pub async fn recover_codex_rate_limit_locks(
    state: &crate::server::AppState,
    provider: &str,
    model: &str,
) -> bool {
    if provider != "codex" {
        return false;
    }
    let Ok(rows) = sqlx::query_as::<_, (String, String)>(
        "SELECT id, data FROM providerConnections WHERE provider = 'codex' AND isActive = 1 ORDER BY priority ASC",
    )
    .fetch_all(&state.db)
    .await
    else {
        return false;
    };
    let locked: Vec<(String, String)> = rows
        .into_iter()
        .filter(|(_, raw)| {
            crate::crypto::parse_data(raw).is_some_and(|d| is_codex_429_model_locked(&d, model))
        })
        .collect();
    if locked.is_empty() {
        return false;
    }
    let now = now_ms();
    let mut recovered = false;
    let client = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_millis(10_000))
        .timeout(std::time::Duration::from_millis(15_000))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    for (id, raw) in locked {
        let due = PROBE_TIMES
            .lock()
            .ok()
            .is_some_and(|mut map| claim_probe_slot(&mut map, &id, now));
        if !due {
            continue;
        }
        if probe_connection_url(state, &client, CODEX_USAGE_URL, &id, &raw).await {
            recovered = true;
        }
    }
    recovered
}

fn window_remaining_percent(w: &Value) -> Option<f64> {
    let obj = w.as_object()?;
    if obj.get("unlimited").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    if let Some(rem) = obj.get("remainingPercentage").and_then(Value::as_f64)
        && rem.is_finite()
    {
        return Some(rem);
    }
    let total = obj.get("total").and_then(Value::as_f64)?;
    let used = obj.get("used").and_then(Value::as_f64)?;
    if total > 0.0 && used.is_finite() {
        Some(((total - used) / total) * 100.0)
    } else {
        None
    }
}

fn has_quota_capacity(quotas: &Value) -> bool {
    let Some(obj) = quotas.as_object() else {
        return false;
    };
    let mut measured = false;
    for win in obj.values() {
        if let Some(rem) = window_remaining_percent(win) {
            measured = true;
            if rem <= 0.0 {
                return false;
            }
        }
    }
    measured
}

fn is_lock_released_by_usage(provider: &str, usage: &Value, lock_key: &str) -> bool {
    match provider {
        "codex" => usage.get("limitReached") == Some(&Value::Bool(false)),
        "claude" => {
            let model = lock_key
                .strip_prefix("modelLock_")
                .filter(|&m| m != "__all");
            crate::services::claude_quota_recovery::is_claude_usage_available(usage, model)
        }
        _ => has_quota_capacity(&usage["quotas"]),
    }
}

/// Release stored HTTP 429 locks on a connection when a fresh usage response shows quota is back.
pub async fn release_rate_limit_from_usage(
    pool: &PgPool,
    connection_id: &str,
    usage: &Value,
    read_started_ms: i64,
) -> bool {
    if !usage["quotas"].is_object() || !usage["message"].is_null() {
        return false;
    }
    let Ok(Some((provider, raw))) = sqlx::query_as::<_, (String, String)>(
        "SELECT provider, data FROM providerConnections WHERE id = $1",
    )
    .bind(connection_id)
    .fetch_optional(pool)
    .await
    else {
        return false;
    };
    let Ok(mut data) = serde_json::from_str::<Value>(&raw) else {
        return false;
    };
    if data.get("errorCode").and_then(Value::as_u64) != Some(429) {
        return false;
    }
    if let Some(err_at_ms) = data
        .get("lastErrorAt")
        .and_then(Value::as_str)
        .and_then(crate::db::parse_timestamp)
        .map(|dt| dt.timestamp_millis())
        && err_at_ms > read_started_ms
    {
        return false;
    }

    let lock_keys: Vec<String> = data
        .as_object()
        .map(|o| {
            o.keys()
                .filter(|k| k.starts_with("modelLock_"))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let mut active = Vec::new();
    let mut expired = Vec::new();
    for k in lock_keys {
        if data
            .get(&k)
            .and_then(Value::as_str)
            .is_some_and(crate::db::is_future)
        {
            active.push(k);
        } else {
            expired.push(k);
        }
    }

    let released: Vec<String> = if !active.is_empty() {
        active
            .iter()
            .filter(|k| is_lock_released_by_usage(&provider, usage, k))
            .cloned()
            .collect()
    } else if is_lock_released_by_usage(&provider, usage, "modelLock___all") {
        Vec::new()
    } else {
        return false;
    };

    if !active.is_empty() && released.is_empty() {
        return false;
    }
    let all_cleared = released.len() == active.len();
    if let Some(obj) = data.as_object_mut() {
        for k in &released {
            obj.remove(k);
        }
        for k in &expired {
            obj.remove(k);
        }
        if all_cleared {
            obj.insert("testStatus".into(), json!("active"));
            for k in ["lastError", "errorCode", "lastErrorAt", "rateLimitedUntil"] {
                obj.insert(k.into(), Value::Null);
            }
            obj.insert("backoffLevel".into(), json!(0));
        }
    }
    let ok = sqlx::query("UPDATE providerConnections SET data = $1 WHERE id = $2 AND data = $3")
        .bind(data.to_string())
        .bind(connection_id)
        .bind(raw)
        .execute(pool)
        .await
        .is_ok_and(|r| r.rows_affected() == 1);
    if ok && all_cleared {
        crate::routing::cooldown::global().clear(connection_id);
    }
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn clear_connection_model_locks_removes_all_locks_and_activates() {
        let pool = crate::db::test_pool().await;
        let raw = json!({
            "accessToken": "tok-keep",
            "testStatus": "unavailable",
            "errorCode": 429,
            "lastError": "usage_limit_reached",
            "backoffLevel": 3,
            "modelLock_gpt-5.3-codex": "2099-01-01T00:00:00Z",
            "modelLock___all": "2099-01-01T00:00:00Z"
        })
        .to_string();
        sqlx::query(
            "INSERT INTO providerConnections (id, provider, authType, name, isActive, createdAt, updatedAt, data, priority) VALUES ($1, 'codex', 'oauth', 'c1', 1, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', $2, 1)",
        )
        .bind("conn-clear-1")
        .bind(&raw)
        .execute(&pool)
        .await
        .unwrap();

        assert!(clear_connection_model_locks(&pool, "conn-clear-1").await.unwrap());
        let after: String = sqlx::query_scalar(
            "SELECT data FROM providerConnections WHERE id = 'conn-clear-1'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        let parsed: Value = serde_json::from_str(&after).unwrap();
        assert_eq!(parsed["testStatus"], "active");
        assert_eq!(parsed["accessToken"], "tok-keep");
        assert!(parsed.get("modelLock_gpt-5.3-codex").is_none());
        assert!(parsed.get("modelLock___all").is_none());
        assert_eq!(parsed["errorCode"], Value::Null);
    }

    #[test]
    fn probe_throttle_respects_ttl() {
        let mut map = HashMap::new();
        assert!(claim_probe_slot(&mut map, "conn-1", 100_000));
        assert!(!claim_probe_slot(&mut map, "conn-1", 100_000 + PROBE_TTL_MS - 1));
        assert!(claim_probe_slot(&mut map, "conn-1", 100_000 + PROBE_TTL_MS));
    }
}
