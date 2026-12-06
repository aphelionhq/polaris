use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::Connection;
use serde_json::{Value, json};

pub const PROBE_TTL_MS: i64 = 60_000;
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
pub fn clear_connection_model_locks(db: &Connection, connection_id: &str) -> rusqlite::Result<bool> {
    let raw: String = match db.query_row(
        "SELECT data FROM providerConnections WHERE id=?1",
        [connection_id],
        |r| r.get(0),
    ) {
        Ok(r) => r,
        Err(rusqlite::Error::QueryReturnedNoRows) => return Ok(false),
        Err(e) => return Err(e),
    };
    let mut data: Value = serde_json::from_str(&raw).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
    })?;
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
    let updated = db.execute(
        "UPDATE providerConnections SET data=?1 WHERE id=?2 AND data=?3",
        rusqlite::params![stored.to_string(), connection_id, raw],
    )?;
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

fn is_codex_429_model_locked(db: &Connection, data: &Value, model: &str) -> bool {
    let is_429 = data.get("errorCode").and_then(Value::as_u64) == Some(429);
    if !is_429 {
        return false;
    }
    let keys = [format!("modelLock_{model}"), "modelLock___all".to_string()];
    keys.iter().any(|k| {
        data.get(k)
            .and_then(Value::as_str)
            .is_some_and(|expiry| {
                db.query_row("SELECT julianday(?1) > julianday('now')", [expiry], |r| {
                    r.get::<_, Option<bool>>(0)
                })
                .ok()
                .flatten()
                    == Some(true)
            })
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
        && let Ok(path) = crate::db::data_file()
    {
        let conn = crate::oauth::Connection {
            id: connection_id.to_owned(),
            provider: "codex".to_owned(),
            data: data.clone(),
            db_path: path,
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
    let Ok(db) = state.db.lock() else {
        return false;
    };
    match clear_connection_model_locks(&db, connection_id) {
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
    let locked: Vec<(String, String)> = {
        let Ok(db) = state.db.lock() else {
            return false;
        };
        let Ok(mut st) = db.prepare(
            "SELECT id, data FROM providerConnections WHERE provider='codex' AND isActive=1 ORDER BY priority ASC",
        ) else {
            return false;
        };
        let Ok(rows) = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))) else {
            return false;
        };
        rows.flatten()
            .filter(|(_, raw)| {
                crate::crypto::parse_data(raw)
                    .is_some_and(|d| is_codex_429_model_locked(&db, &d, model))
            })
            .collect()
    };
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clear_connection_model_locks_removes_all_locks_and_activates() {
        let db = Connection::open_in_memory().unwrap();
        crate::db::migrate(&db).unwrap();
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
        db.execute(
            "INSERT INTO providerConnections (id, provider, authType, name, isActive, createdAt, updatedAt, data, priority) VALUES (?1, 'codex', 'oauth', 'c1', 1, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', ?2, 1)",
            rusqlite::params!["conn-clear-1", raw],
        )
        .unwrap();

        assert!(clear_connection_model_locks(&db, "conn-clear-1").unwrap());
        let after: String = db
            .query_row("SELECT data FROM providerConnections WHERE id='conn-clear-1'", [], |r| r.get(0))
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
