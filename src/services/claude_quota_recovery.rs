use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

use crate::services::codex_quota_recovery::clear_connection_model_locks;

pub const PROBE_TTL_MS: i64 = 300_000;

static PROBE_TIMES: LazyLock<Mutex<HashMap<String, i64>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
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

fn is_window_exhausted(win: &Value) -> Option<bool> {
    let obj = win.as_object()?;
    if let Some(used) = obj.get("used").and_then(Value::as_f64) {
        return Some(used >= 100.0);
    }
    if let Some(rem) = obj.get("remainingPercentage").and_then(Value::as_f64) {
        return Some(rem <= 0.0);
    }
    None
}

pub fn is_claude_usage_available(usage: &Value, model: Option<&str>) -> bool {
    if usage.get("plan").and_then(Value::as_str) != Some("Claude Code") {
        return false;
    }
    let Some(quotas) = usage.get("quotas").and_then(Value::as_object) else {
        return false;
    };
    let mut has_window = false;
    for win in quotas.values() {
        if is_window_exhausted(win).is_some() {
            has_window = true;
            break;
        }
    }
    if !has_window {
        return false;
    }
    if quotas
        .get("session (5h)")
        .and_then(is_window_exhausted)
        == Some(true)
    {
        return false;
    }
    if quotas
        .get("weekly (7d)")
        .and_then(is_window_exhausted)
        == Some(true)
    {
        return false;
    }
    let target_model = model.map(|m| m.to_ascii_lowercase());
    for (key, win) in quotas {
        if let Some(rest) = key.strip_prefix("weekly ")
            && let Some(family) = rest.strip_suffix(" (7d)")
        {
            let family_lc = family.trim().to_ascii_lowercase();
            let applies = match &target_model {
                None => true,
                Some(m) => m.contains(&family_lc),
            };
            if applies && is_window_exhausted(win) == Some(true) {
                return false;
            }
        }
    }
    true
}

fn is_claude_429_model_locked(data: &Value, model: &str) -> bool {
    if data.get("errorCode").and_then(Value::as_u64) != Some(429) {
        return false;
    }
    let keys = [format!("modelLock_{model}"), "modelLock___all".to_string()];
    keys.iter().any(|k| {
        data.get(k)
            .and_then(Value::as_str)
            .is_some_and(crate::db::is_future)
    })
}

async fn probe_connection(
    state: &crate::server::AppState,
    connection_id: &str,
    raw_data: &str,
    model: &str,
) -> bool {
    let Some(mut data) = crate::crypto::parse_data(raw_data) else {
        return false;
    };
    if data["refreshToken"].is_string()
        && (data["expiresAt"].is_string() || data["tokenExpiresAt"].is_string())
    {
        let conn = crate::oauth::Connection {
            id: connection_id.to_owned(),
            provider: "claude".to_owned(),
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
    let proxy_pool_id = data["providerSpecificData"]["proxyPoolId"]
        .as_str()
        .unwrap_or("");
    let pool_val = if !proxy_pool_id.is_empty() && proxy_pool_id != "__none__" {
        sqlx::query_as::<_, (String, i64)>("SELECT data, isActive FROM proxyPools WHERE id = $1")
            .bind(proxy_pool_id)
            .fetch_optional(&state.db)
            .await
            .map(|opt| {
                opt.map(|(raw, active)| {
                    let mut p: Value = serde_json::from_str(&raw).unwrap_or_else(|_| serde_json::json!({}));
                    p["isActive"] = serde_json::json!(active != 0);
                    p
                })
            })
            .map_err(|_| ())
    } else {
        Ok(None)
    };
    let proxy = crate::services::connection_proxy::resolve_connection_proxy_config(
        &data,
        pool_val.as_ref().map(|o| o.as_ref()).map_err(|_| ()),
    );
    let Ok(client) = crate::services::usage::client_for_proxy(&proxy) else {
        return false;
    };
    let usage = crate::services::usage::claude::get_usage(
        &client,
        "https://api.anthropic.com/api/oauth/usage",
        "https://api.anthropic.com/v1/settings",
        "https://api.anthropic.com/v1/organizations/{org_id}/usage",
        token,
        true,
    )
    .await;
    if !is_claude_usage_available(&usage, Some(model)) {
        return false;
    }
    match clear_connection_model_locks(&state.db, connection_id).await {
        Ok(true) => {
            tracing::info!(
                "claude | upstream usage reset detected, cleared locks for {}",
                &connection_id[..connection_id.len().min(8)]
            );
            true
        }
        _ => false,
    }
}

pub async fn recover_claude_rate_limit_locks(
    state: &crate::server::AppState,
    provider: &str,
    model: &str,
) -> bool {
    if provider != "claude" {
        return false;
    }
    let Ok(rows) = sqlx::query_as::<_, (String, String)>(
        "SELECT id, data FROM providerConnections WHERE provider = 'claude' AND isActive = 1 AND authType = 'oauth' ORDER BY priority ASC",
    )
    .fetch_all(&state.db)
    .await
    else {
        return false;
    };
    let locked: Vec<(String, String)> = rows
        .into_iter()
        .filter(|(_, raw)| {
            crate::crypto::parse_data(raw)
                .is_some_and(|d| is_claude_429_model_locked(&d, model))
        })
        .collect();
    if locked.is_empty() {
        return false;
    }
    let now = now_ms();
    let to_probe: Vec<(String, String)> = {
        let Ok(mut map) = PROBE_TIMES.lock() else {
            return false;
        };
        locked
            .into_iter()
            .filter(|(id, _)| claim_probe_slot(&mut map, id, now))
            .collect()
    };
    if to_probe.is_empty() {
        return false;
    }
    let mut unlocked = false;
    for (id, raw) in to_probe {
        if probe_connection(state, &id, &raw, model).await {
            unlocked = true;
        }
    }
    unlocked
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn claude_usage_availability_respects_5h_7d_and_model_scoped_windows() {
        let ok_usage = json!({
            "plan": "Claude Code",
            "quotas": {
                "session (5h)": { "used": 25, "remainingPercentage": 75 },
                "weekly (7d)": { "used": 40, "remainingPercentage": 60 },
                "weekly opus (7d)": { "used": 100, "remainingPercentage": 0 }
            }
        });
        assert!(is_claude_usage_available(&ok_usage, Some("claude-sonnet-5-5")));
        assert!(!is_claude_usage_available(&ok_usage, Some("claude-opus-5-5")));
        assert!(!is_claude_usage_available(&ok_usage, None));

        let exhausted_5h = json!({
            "plan": "Claude Code",
            "quotas": {
                "session (5h)": { "used": 100, "remainingPercentage": 0 },
                "weekly (7d)": { "used": 10, "remainingPercentage": 90 }
            }
        });
        assert!(!is_claude_usage_available(&exhausted_5h, Some("claude-sonnet-5-5")));

        let soft_err = json!({ "plan": "Claude Code", "message": "oops", "quotas": {} });
        assert!(!is_claude_usage_available(&soft_err, Some("claude-sonnet-5-5")));
    }

    #[test]
    fn probe_slot_throttles_within_ttl() {
        let mut map = HashMap::new();
        assert!(claim_probe_slot(&mut map, "c1", 1000));
        assert!(!claim_probe_slot(&mut map, "c1", 1000 + PROBE_TTL_MS - 1));
        assert!(claim_probe_slot(&mut map, "c1", 1000 + PROBE_TTL_MS));
    }
}
