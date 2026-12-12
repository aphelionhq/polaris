use crate::server::AppState;
use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::rand::SecureRandom;
use serde_json::{Map, Value, json};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};

const MAX_BULK_ITEMS: usize = 50;
const QUOTA_WINDOWS: &[i64] = &[24, 168, 720];

fn limits_usage(id: &str, tpm_used: i64) -> Value {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
    let usage = crate::services::key_rate_limiter::limiter().usage(id, now);
    json!({"rpmUsed":usage.rpm_used,"rphUsed":usage.rph_used,"rpdUsed":usage.rpd_used,"inFlight":usage.in_flight,"tpmUsed":tpm_used})
}

fn err(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/keys", get(list_keys).post(create_key).patch(bulk_keys))
        .route(
            "/api/keys/{id}",
            get(get_key).put(update_key).delete(delete_key),
        )
}

fn is_valid_prefix(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 20
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn validate_custom_key(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Custom key cannot be empty");
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err("Custom key cannot contain spaces");
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err("Custom key may only contain letters, digits, - and _");
    }
    if trimmed.len() < 12 {
        return Err("Custom key must be at least 12 characters");
    }
    if trimmed.len() > 128 {
        return Err("Custom key must be at most 128 characters");
    }
    Ok(trimmed.to_string())
}

fn normalize_allow_list(list: &[Value]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in list {
        if let Some(s) = item.as_str() {
            let entry = s.trim();
            if entry.is_empty() {
                continue;
            }
            let lower = entry.to_lowercase();
            if seen.insert(lower) {
                out.push(entry.to_string());
            }
        }
    }
    out
}

fn validate_key_access(input: &Value) -> Result<(bool, Vec<String>), &'static str> {
    let Some(obj) = input.as_object() else {
        return Err("access must be an object");
    };
    let Some(restricted) = obj.get("restricted").and_then(Value::as_bool) else {
        return Err("access.restricted must be a boolean");
    };
    if !restricted {
        return Ok((false, vec![]));
    }
    let allow = match obj.get("allow") {
        None | Some(Value::Null) => vec![],
        Some(Value::Array(arr)) => {
            if arr.len() > 500 {
                return Err("access.allow exceeds maximum of 500 entries");
            }
            for item in arr {
                let Some(s) = item.as_str() else {
                    return Err("access.allow entries must be strings");
                };
                if s.trim().len() > 256 {
                    return Err("access.allow entry exceeds 256 characters");
                }
            }
            normalize_allow_list(arr)
        }
        _ => return Err("access.allow must be an array"),
    };
    Ok((true, allow))
}

fn clean_quota(raw: &Value) -> Option<Value> {
    let obj = raw.as_object()?;
    let limit = obj
        .get("limit")
        .and_then(|v| v.as_f64().or_else(|| v.as_str()?.trim().parse().ok()))
        .map(|n| n.floor() as i64)?;
    if limit <= 0 {
        return None;
    }
    let wh = obj
        .get("windowHours")
        .and_then(|v| v.as_i64().or_else(|| v.as_str()?.trim().parse().ok()))
        .filter(|w| QUOTA_WINDOWS.contains(w))
        .unwrap_or(24);
    let enabled = obj.get("enabled").and_then(Value::as_bool).unwrap_or(true);
    let mut out = Map::new();
    out.insert("enabled".into(), json!(enabled));
    out.insert("limit".into(), json!(limit));
    out.insert("windowHours".into(), json!(wh));
    if let Some(cl) = obj
        .get("costLimit")
        .and_then(|v| v.as_f64().or_else(|| v.as_str()?.trim().parse().ok()))
        .filter(|n| n.is_finite() && *n > 0.0)
    {
        out.insert("costLimit".into(), json!(cl));
    }
    Some(Value::Object(out))
}

fn clean_limits(raw: &Value) -> Option<Value> {
    let obj = raw.as_object()?;
    let mut out = Map::new();
    for k in ["rpm", "rph", "rpd", "tpm", "maxConcurrent"] {
        if let Some(v) = obj.get(k) {
            if v.is_null() {
                continue;
            }
            if let Some(n) = v
                .as_f64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
                .filter(|n| n.is_finite() && *n > 0.0)
            {
                out.insert(k.into(), json!(n.floor() as i64));
            }
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(Value::Object(out))
    }
}

async fn load_kv_scope(db: &PgPool, scope: &str) -> HashMap<String, Value> {
    let mut map = HashMap::new();
    if let Ok(rows) =
        sqlx::query_as::<_, (String, String)>("SELECT key, value FROM kv WHERE scope = $1")
            .bind(scope)
            .fetch_all(db)
            .await
    {
        for (k, v) in rows {
            if let Ok(val) = serde_json::from_str::<Value>(&v) {
                map.insert(k, val);
            }
        }
    }
    map
}

async fn get_kv_json(db: &PgPool, scope: &str, key: &str) -> Option<Value> {
    crate::db::kv_get(db, scope, key)
        .await
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
}

async fn set_kv_json(
    db: &PgPool,
    scope: &str,
    key: &str,
    val: Option<&Value>,
) -> anyhow::Result<()> {
    match val {
        Some(v) => {
            let encoded = serde_json::to_string(v).unwrap_or_else(|_| "{}".into());
            crate::db::kv_set(db, scope, key, &encoded).await?;
        }
        None => {
            sqlx::query("DELETE FROM kv WHERE scope = $1 AND key = $2")
                .bind(scope)
                .bind(key)
                .execute(db)
                .await?;
        }
    }
    Ok(())
}

use crate::db::key_usage_in_window;

async fn read_key_rows(db: &PgPool, id: Option<&str>) -> sqlx::Result<Vec<Value>> {
    let rows = sqlx::query_as::<
        _,
        (
            String,
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<i64>,
            Option<String>,
            Option<String>,
            Option<i64>,
            Option<String>,
            Option<String>,
            Option<f64>,
            Option<String>,
        ),
    >(
        "SELECT id, key, name, note, machineId, isActive, createdAt, expiresAt, accessRestricted, accessAllow, limitType, limitValue, limitReset
         FROM apiKeys WHERE ($1::text IS NULL OR id = $1) ORDER BY createdAt",
    )
    .bind(id)
    .fetch_all(db)
    .await?;

    Ok(rows
        .into_iter()
        .map(
            |(
                id,
                key,
                name,
                note,
                machine_id,
                is_active,
                created_at,
                expires_at,
                access_restricted,
                raw_allow,
                limit_type,
                limit_value,
                limit_reset,
            )| {
                let restricted = access_restricted.unwrap_or(0) != 0;
                let allow = if restricted {
                    raw_allow
                        .and_then(|s| serde_json::from_str::<Vec<Value>>(&s).ok())
                        .map(|v| normalize_allow_list(&v))
                        .unwrap_or_default()
                } else {
                    vec![]
                };
                let limit = crate::services::key_limits::limit_from_columns(
                    limit_type,
                    limit_value,
                    limit_reset,
                );
                json!({
                    "id": id,
                    "key": key,
                    "name": name,
                    "note": note,
                    "machineId": machine_id,
                    "isActive": is_active.unwrap_or(0) != 0,
                    "createdAt": created_at,
                    "expiresAt": expires_at,
                    "limit": limit,
                    "access": { "restricted": restricted, "allow": allow }
                })
            },
        )
        .collect())
}

fn random_token(len: usize) -> Result<String, ()> {
    let mut bytes = vec![0u8; len];
    ring::rand::SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| ())?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn is_pos_num(v: &Value) -> bool {
    v.as_f64().is_some_and(|n| n.is_finite() && n > 0.0)
        || v.as_str()
            .and_then(|s| s.trim().parse::<f64>().ok())
            .is_some_and(|n| n.is_finite() && n > 0.0)
}

fn is_valid_iso_date(s: &str) -> bool {
    let s = s.trim();
    let date_part = s.split(['T', ' ']).next().unwrap_or("");
    let mut parts = date_part.split('-');
    let (Some(y), Some(m), Some(d), None) = (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    y.len() == 4
        && y.bytes().all(|b| b.is_ascii_digit())
        && m.parse::<u8>().is_ok_and(|v| (1..=12).contains(&v))
        && d.parse::<u8>().is_ok_and(|v| (1..=31).contains(&v))
}

async fn list_keys(State(s): State<AppState>) -> Response {
    let Ok(mut keys) = read_key_rows(&s.db, None).await else {
        return err(StatusCode::INTERNAL_SERVER_ERROR, "Failed to fetch keys");
    };
    let quotas = load_kv_scope(&s.db, "keyQuotas").await;
    let limits_map = load_kv_scope(&s.db, "keyLimits").await;
    for k in &mut keys {
        let id = k["id"].as_str().unwrap_or_default().to_string();
        let raw_key = k["key"].as_str().unwrap_or_default().to_string();
        let quota = quotas.get(&id).and_then(clean_quota);
        let quota_used = match quota.as_ref().and_then(|q| q["windowHours"].as_i64()) {
            Some(wh) => key_usage_in_window(&s.db, &raw_key, wh * 3600).await,
            None => 0,
        };
        let limits = limits_map.get(&id).and_then(clean_limits);
        let tpm_used = if limits.as_ref().and_then(|l| l["tpm"].as_i64()).is_some() {
            key_usage_in_window(&s.db, &raw_key, 60).await
        } else {
            0
        };
        let key_limit: Option<crate::services::key_limits::KeyLimit> =
            serde_json::from_value(k["limit"].clone()).ok();
        let period_usage = match key_limit.as_ref() {
            Some(lim) => Some(crate::db::api_key_period_usage(&s.db, &id, &raw_key, &lim.reset).await),
            None => None,
        };
        let limit_status = crate::services::key_limits::key_limit_status(
            key_limit.as_ref(),
            k["expiresAt"].as_str(),
            period_usage,
            chrono::Local::now(),
        );
        if let Some(obj) = k.as_object_mut() {
            obj.insert("quota".into(), quota.unwrap_or(Value::Null));
            obj.insert("quotaUsed".into(), json!(quota_used));
            obj.insert("limits".into(), limits.unwrap_or(Value::Null));
            obj.insert(
                "limitsUsage".into(),
                limits_usage(&id, tpm_used),
            );
            obj.insert("limitStatus".into(), limit_status);
        }
    }
    Json(json!({ "keys": keys })).into_response()
}

async fn create_key(State(s): State<AppState>, Json(body): Json<Value>) -> Response {
    let Some(name) = body["name"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return err(StatusCode::BAD_REQUEST, "Name is required");
    };
    if name.chars().count() > crate::services::key_limits::API_KEY_NAME_MAX_LENGTH {
        return err(StatusCode::BAD_REQUEST, "Name must be 100 characters or fewer");
    }
    let note: Option<String> = match body.get("note") {
        None | Some(Value::Null) => None,
        Some(Value::String(raw_note)) => {
            let trimmed = raw_note.trim();
            if trimmed.chars().count() > crate::services::key_limits::API_KEY_NOTE_MAX_LENGTH {
                return err(StatusCode::BAD_REQUEST, "Note must be 500 characters or fewer");
            }
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        }
        Some(_) => return err(StatusCode::BAD_REQUEST, "Note must be a string"),
    };
    let limit_patch = match crate::services::key_limits::validate_key_limit_input(&body) {
        Ok(p) => p,
        Err(msg) => return err(StatusCode::BAD_REQUEST, &msg),
    };

    let raw_custom = body["customKey"].as_str().map(str::trim).unwrap_or("");
    let custom_value = if !raw_custom.is_empty() {
        match validate_custom_key(raw_custom) {
            Ok(v) => Some(v),
            Err(msg) => return err(StatusCode::BAD_REQUEST, msg),
        }
    } else {
        None
    };

    let prefix = body["prefix"].as_str().map(str::trim).unwrap_or("");
    let key_prefix = if prefix.is_empty() { "sk" } else { prefix };
    if custom_value.is_none() && !is_valid_prefix(key_prefix) {
        return err(
            StatusCode::BAD_REQUEST,
            "Invalid prefix: only letters, digits, - and _ allowed, max 20 chars",
        );
    }

    if let Ok(existing) = read_key_rows(&s.db, None).await {
        if existing.iter().any(|k| {
            k["name"]
                .as_str()
                .is_some_and(|n| n.trim().eq_ignore_ascii_case(name))
        }) {
            return err(StatusCode::BAD_REQUEST, "Key name already exists");
        }
    }
    if let Some(ref cv) = custom_value {
        let dup: Option<(String,)> = sqlx::query_as("SELECT id FROM apiKeys WHERE key = $1")
            .bind(cv)
            .fetch_optional(&s.db)
            .await
            .ok()
            .flatten();
        if dup.is_some() {
            return err(StatusCode::BAD_REQUEST, "Key already exists");
        }
    }

    let Ok(id) = random_token(16) else {
        return err(StatusCode::INTERNAL_SERVER_ERROR, "Failed to generate ID");
    };
    let key = match custom_value {
        Some(v) => v,
        None => match random_token(32) {
            Ok(tok) => format!("{key_prefix}-{tok}"),
            Err(_) => return err(StatusCode::INTERNAL_SERVER_ERROR, "Failed to generate key"),
        },
    };
    let machine_id: Option<String> = crate::db::kv_get(&s.db, "app", "machineId")
        .await
        .ok()
        .flatten();
    let now = crate::db::now_iso();

    let limit_type = limit_patch.limit.as_ref().map(|l| l.kind.clone());
    let limit_value = limit_patch.limit.as_ref().map(|l| l.value);
    let limit_reset = limit_patch.limit.as_ref().map(|l| l.reset.clone());
    let expires_at = limit_patch.expires_at;

    let res = sqlx::query(
        "INSERT INTO apiKeys(id, key, name, note, machineId, isActive, createdAt, accessRestricted, accessAllow, limitType, limitValue, limitReset, expiresAt)
         VALUES($1, $2, $3, $4, $5, 1, $6, 0, '[]', $7, $8, $9, $10)",
    )
    .bind(&id)
    .bind(&key)
    .bind(name)
    .bind(&note)
    .bind(&machine_id)
    .bind(&now)
    .bind(&limit_type)
    .bind(limit_value)
    .bind(&limit_reset)
    .bind(&expires_at)
    .execute(&s.db)
    .await;
    if res.is_err() {
        return err(StatusCode::BAD_REQUEST, "Key name or value already exists");
    }
    (
        StatusCode::CREATED,
        Json(json!({
            "key": key,
            "name": name,
            "note": note,
            "id": id,
            "machineId": machine_id,
            "limit": limit_patch.limit,
            "expiresAt": expires_at,
        })),
    )
        .into_response()
}

async fn bulk_keys(State(s): State<AppState>, Json(body): Json<Value>) -> Response {
    let ids: Vec<String> = body["ids"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let updates_obj = if let Some(u) = body.get("updates").and_then(Value::as_object) {
        u.clone()
    } else if let Some(active) = body.get("isActive").and_then(Value::as_bool) {
        let mut m = Map::new();
        m.insert("isActive".into(), json!(active));
        m
    } else {
        return err(StatusCode::BAD_REQUEST, "ids[] and updates are required");
    };

    if ids.is_empty() {
        return err(StatusCode::BAD_REQUEST, "ids[] and updates are required");
    }
    if ids.len() > MAX_BULK_ITEMS {
        return err(
            StatusCode::BAD_REQUEST,
            &format!("Bulk edit is limited to {MAX_BULK_ITEMS} keys per request"),
        );
    }
    if let Some(exp) = updates_obj.get("expiresAt") {
        if !exp.is_null() && exp.as_str().is_none_or(|s| !is_valid_iso_date(s)) {
            return err(StatusCode::BAD_REQUEST, "expiresAt must be an ISO date or null");
        }
    }
    if let Some(q) = updates_obj.get("quota") {
        if !q.is_null() {
            let Some(q_obj) = q.as_object() else {
                return err(StatusCode::BAD_REQUEST, "Bulk quota must be an object");
            };
            if let Some(l) = q_obj.get("limit").filter(|v| !v.is_null()) {
                if !is_pos_num(l) {
                    return err(
                        StatusCode::BAD_REQUEST,
                        "Bulk quota limit must be a positive number",
                    );
                }
            }
            if let Some(cl) = q_obj.get("costLimit").filter(|v| !v.is_null()) {
                if !is_pos_num(cl) {
                    return err(
                        StatusCode::BAD_REQUEST,
                        "Bulk quota Max spend must be a positive number",
                    );
                }
            }
        }
    }
    if let Some(l) = updates_obj.get("limits") {
        if !l.is_null() {
            let Some(l_obj) = l.as_object() else {
                return err(StatusCode::BAD_REQUEST, "Bulk limits must be an object");
            };
            for (f, v) in l_obj {
                if !v.is_null() && !is_pos_num(v) {
                    return err(
                        StatusCode::BAD_REQUEST,
                        &format!("Bulk limit {f} must be a positive number"),
                    );
                }
            }
        }
    }

    let mut updated = Vec::new();
    let mut failed = Vec::new();

    for id in ids {
        let Ok(mut rows) = read_key_rows(&s.db, Some(&id)).await else {
            failed.push(json!({ "id": id, "error": "Database error" }));
            continue;
        };
        let Some(existing) = rows.pop() else {
            failed.push(json!({ "id": id, "error": "Key not found" }));
            continue;
        };

        let mut active = existing["isActive"].as_bool().unwrap_or(true);
        if let Some(v) = updates_obj.get("isActive").and_then(Value::as_bool) {
            active = v;
        }
        let mut expires_at = existing["expiresAt"].as_str().map(str::to_string);
        if let Some(v) = updates_obj.get("expiresAt") {
            expires_at = v.as_str().map(str::to_string);
        }
        let mut restricted = existing["access"]["restricted"].as_bool().unwrap_or(false);
        let mut allow_json = serde_json::to_string(&existing["access"]["allow"]).unwrap_or_else(|_| "[]".into());
        if let Some(acc) = updates_obj.get("access") {
            match validate_key_access(acc) {
                Ok((r, a)) => {
                    restricted = r;
                    allow_json = serde_json::to_string(&a).unwrap_or_else(|_| "[]".into());
                }
                Err(msg) => {
                    failed.push(json!({ "id": id, "error": msg }));
                    continue;
                }
            }
        }

        if sqlx::query(
            "UPDATE apiKeys SET isActive = $1, expiresAt = $2, accessRestricted = $3, accessAllow = $4 WHERE id = $5",
        )
        .bind(if active { 1i64 } else { 0i64 })
        .bind(&expires_at)
        .bind(if restricted { 1i64 } else { 0i64 })
        .bind(&allow_json)
        .bind(&id)
        .execute(&s.db)
        .await
        .is_err()
        {
            failed.push(json!({ "id": id, "error": "Failed to update key" }));
            continue;
        }

        if let Some(q) = updates_obj.get("quota") {
            if q.is_null() {
                let _ = set_kv_json(&s.db, "keyQuotas", &id, None).await;
            } else if let Some(q_obj) = q.as_object() {
                let mut merged = get_kv_json(&s.db, "keyQuotas", &id)
                    .await
                    .and_then(|v| v.as_object().cloned())
                    .unwrap_or_default();
                for (k, v) in q_obj {
                    merged.insert(k.clone(), v.clone());
                }
                let cleaned = clean_quota(&Value::Object(merged));
                let _ = set_kv_json(&s.db, "keyQuotas", &id, cleaned.as_ref()).await;
            }
        }
        if let Some(l) = updates_obj.get("limits") {
            if l.is_null() {
                let _ = set_kv_json(&s.db, "keyLimits", &id, None).await;
            } else if let Some(l_obj) = l.as_object() {
                let mut merged = get_kv_json(&s.db, "keyLimits", &id)
                    .await
                    .and_then(|v| v.as_object().cloned())
                    .unwrap_or_default();
                for (k, v) in l_obj {
                    merged.insert(k.clone(), v.clone());
                }
                let cleaned = clean_limits(&Value::Object(merged));
                let _ = set_kv_json(&s.db, "keyLimits", &id, cleaned.as_ref()).await;
            }
        }

        updated.push(id);
    }

    Json(json!({ "updated": updated, "failed": failed })).into_response()
}

async fn get_key(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    let Some(mut key) = read_key_rows(&s.db, Some(&id)).await.ok().and_then(|mut v| v.pop()) else {
        return err(StatusCode::NOT_FOUND, "Key not found");
    };
    let raw_key = key["key"].as_str().unwrap_or_default().to_string();
    let limits = get_kv_json(&s.db, "keyLimits", &id)
        .await
        .and_then(|v| clean_limits(&v));
    let tpm_used = if limits.as_ref().and_then(|l| l["tpm"].as_i64()).is_some() {
        key_usage_in_window(&s.db, &raw_key, 60).await
    } else {
        0
    };
    let key_limit: Option<crate::services::key_limits::KeyLimit> =
        serde_json::from_value(key["limit"].clone()).ok();
    let period_usage = match key_limit.as_ref() {
        Some(lim) => Some(crate::db::api_key_period_usage(&s.db, &id, &raw_key, &lim.reset).await),
        None => None,
    };
    let limit_status = crate::services::key_limits::key_limit_status(
        key_limit.as_ref(),
        key["expiresAt"].as_str(),
        period_usage,
        chrono::Local::now(),
    );
    if let Some(obj) = key.as_object_mut() {
        obj.insert(
            "limitsUsage".into(),
            limits_usage(&id, tpm_used),
        );
        obj.insert("limitStatus".into(), limit_status);
    }
    Json(json!({ "key": key })).into_response()
}

async fn update_key(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let Some(existing) = read_key_rows(&s.db, Some(&id)).await.ok().and_then(|mut v| v.pop()) else {
        return err(StatusCode::NOT_FOUND, "Key not found");
    };

    let mut name = existing["name"].as_str().map(str::to_string);
    if let Some(n) = body.get("name") {
        let Some(trimmed) = n.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return err(StatusCode::BAD_REQUEST, "Key name cannot be empty");
        };
        if trimmed.chars().count() > crate::services::key_limits::API_KEY_NAME_MAX_LENGTH {
            return err(StatusCode::BAD_REQUEST, "Name must be 100 characters or fewer");
        }
        if let Ok(others) = read_key_rows(&s.db, None).await {
            if others.iter().any(|k| {
                k["id"].as_str() != Some(&id)
                    && k["name"]
                        .as_str()
                        .is_some_and(|kn| kn.trim().eq_ignore_ascii_case(trimmed))
            }) {
                return err(StatusCode::BAD_REQUEST, "Key name already exists");
            }
        }
        name = Some(trimmed.to_string());
    }
    let mut note = existing["note"].as_str().map(str::to_string);
    if let Some(n) = body.get("note") {
        if n.is_null() {
            note = None;
        } else if let Some(s) = n.as_str() {
            let trimmed = s.trim();
            if trimmed.chars().count() > crate::services::key_limits::API_KEY_NOTE_MAX_LENGTH {
                return err(StatusCode::BAD_REQUEST, "Note must be 500 characters or fewer");
            }
            note = if trimmed.is_empty() { None } else { Some(trimmed.to_string()) };
        } else {
            return err(StatusCode::BAD_REQUEST, "Note must be a string");
        }
    }

    let regenerate = body.get("regenerate").and_then(Value::as_bool) == Some(true);
    let raw_custom = body
        .get("customKey")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if regenerate && !raw_custom.is_empty() {
        return err(
            StatusCode::BAD_REQUEST,
            "Choose one: regenerate or custom key",
        );
    }
    let mut key_val = existing["key"].as_str().unwrap_or_default().to_string();
    if regenerate {
        let Ok(tok) = random_token(32) else {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to regenerate key",
            );
        };
        key_val = format!("sk-{tok}");
    } else if !raw_custom.is_empty() {
        let checked = match validate_custom_key(raw_custom) {
            Ok(v) => v,
            Err(msg) => return err(StatusCode::BAD_REQUEST, msg),
        };
        let clash: Option<(String,)> = sqlx::query_as("SELECT id FROM apiKeys WHERE key = $1")
            .bind(&checked)
            .fetch_optional(&s.db)
            .await
            .ok()
            .flatten();
        if clash.is_some_and(|(cid,)| cid != id) {
            return err(StatusCode::BAD_REQUEST, "Key already exists");
        }
        key_val = checked;
    }

    let mut is_active = existing["isActive"].as_bool().unwrap_or(true);
    if let Some(a) = body.get("isActive") {
        let Some(b) = a.as_bool() else {
            return err(StatusCode::BAD_REQUEST, "isActive must be a boolean");
        };
        is_active = b;
    }

    let limit_patch = match crate::services::key_limits::validate_key_limit_input(&body) {
        Ok(p) => p,
        Err(msg) => return err(StatusCode::BAD_REQUEST, &msg),
    };
    let expires_at = if limit_patch.has_expires_at {
        limit_patch.expires_at
    } else {
        existing["expiresAt"].as_str().map(str::to_string)
    };
    let existing_limit: Option<crate::services::key_limits::KeyLimit> =
        serde_json::from_value(existing["limit"].clone()).ok();
    let final_limit = if limit_patch.has_limit {
        limit_patch.limit
    } else {
        existing_limit
    };
    let limit_type = final_limit.as_ref().map(|l| l.kind.clone());
    let limit_value = final_limit.as_ref().map(|l| l.value);
    let limit_reset = final_limit.as_ref().map(|l| l.reset.clone());

    let mut restricted = existing["access"]["restricted"].as_bool().unwrap_or(false);
    let mut allow_json =
        serde_json::to_string(&existing["access"]["allow"]).unwrap_or_else(|_| "[]".into());
    if let Some(acc) = body.get("access") {
        match validate_key_access(acc) {
            Ok((r, a)) => {
                restricted = r;
                allow_json = serde_json::to_string(&a).unwrap_or_else(|_| "[]".into());
            }
            Err(msg) => return err(StatusCode::BAD_REQUEST, msg),
        }
    }

    if sqlx::query(
        "UPDATE apiKeys SET name = $1, key = $2, isActive = $3, expiresAt = $4, accessRestricted = $5, accessAllow = $6, note = $7, limitType = $8, limitValue = $9, limitReset = $10 WHERE id = $11",
    )
    .bind(&name)
    .bind(&key_val)
    .bind(if is_active { 1i64 } else { 0i64 })
    .bind(&expires_at)
    .bind(if restricted { 1i64 } else { 0i64 })
    .bind(&allow_json)
    .bind(&note)
    .bind(&limit_type)
    .bind(limit_value)
    .bind(&limit_reset)
    .bind(&id)
    .execute(&s.db)
    .await
    .is_err()
    {
        return err(StatusCode::BAD_REQUEST, "Key name or value already exists");
    }

    let mut saved_quota = get_kv_json(&s.db, "keyQuotas", &id)
        .await
        .and_then(|v| clean_quota(&v));
    if let Some(q) = body.get("quota") {
        if q.is_null() {
            let _ = set_kv_json(&s.db, "keyQuotas", &id, None).await;
            saved_quota = None;
        } else if let Some(q_obj) = q.as_object() {
            let mut merged = saved_quota
                .as_ref()
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();
            for (k, v) in q_obj {
                merged.insert(k.clone(), v.clone());
            }
            saved_quota = clean_quota(&Value::Object(merged));
            let _ = set_kv_json(&s.db, "keyQuotas", &id, saved_quota.as_ref()).await;
        }
    }

    let mut saved_limits = get_kv_json(&s.db, "keyLimits", &id)
        .await
        .and_then(|v| clean_limits(&v));
    if let Some(l) = body.get("limits") {
        if l.is_null() {
            let _ = set_kv_json(&s.db, "keyLimits", &id, None).await;
            saved_limits = None;
        } else if let Some(l_obj) = l.as_object() {
            let mut merged = saved_limits
                .as_ref()
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();
            for (k, v) in l_obj {
                merged.insert(k.clone(), v.clone());
            }
            saved_limits = clean_limits(&Value::Object(merged));
            let _ = set_kv_json(&s.db, "keyLimits", &id, saved_limits.as_ref()).await;
        }
    }

    let mut updated = read_key_rows(&s.db, Some(&id))
        .await
        .ok()
        .and_then(|mut v| v.pop())
        .unwrap_or(existing);
    let quota_used = match saved_quota.as_ref().and_then(|q| q["windowHours"].as_i64()) {
        Some(wh) => key_usage_in_window(&s.db, &key_val, wh * 3600).await,
        None => 0,
    };
    let tpm_used = if saved_limits.as_ref().and_then(|l| l["tpm"].as_i64()).is_some() {
        key_usage_in_window(&s.db, &key_val, 60).await
    } else {
        0
    };
    let key_limit: Option<crate::services::key_limits::KeyLimit> =
        serde_json::from_value(updated["limit"].clone()).ok();
    let period_usage = match key_limit.as_ref() {
        Some(lim) => Some(crate::db::api_key_period_usage(&s.db, &id, &key_val, &lim.reset).await),
        None => None,
    };
    let limit_status = crate::services::key_limits::key_limit_status(
        key_limit.as_ref(),
        updated["expiresAt"].as_str(),
        period_usage,
        chrono::Local::now(),
    );
    if let Some(obj) = updated.as_object_mut() {
        obj.insert("quota".into(), saved_quota.unwrap_or(Value::Null));
        obj.insert("quotaUsed".into(), json!(quota_used));
        obj.insert("limits".into(), saved_limits.unwrap_or(Value::Null));
        obj.insert(
            "limitsUsage".into(),
            limits_usage(&id, tpm_used),
        );
        obj.insert("limitStatus".into(), limit_status);
    }

    Json(json!({ "key": updated })).into_response()
}

async fn delete_key(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    match sqlx::query("DELETE FROM apiKeys WHERE id = $1")
        .bind(&id)
        .execute(&s.db)
        .await
    {
        Ok(res) if res.rows_affected() == 0 => err(StatusCode::NOT_FOUND, "Key not found"),
        Ok(_) => {
            let _ = set_kv_json(&s.db, "keyQuotas", &id, None).await;
            let _ = set_kv_json(&s.db, "keyLimits", &id, None).await;
            Json(json!({ "message": "Key deleted successfully" })).into_response()
        }
        Err(_) => err(StatusCode::INTERNAL_SERVER_ERROR, "Failed to delete key"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::routes::test_support::call;
    use axum::body::Body;
    use axum::http::{Method, Request};
    use std::sync::Arc;

    #[test]
    fn reports_live_limit_usage() {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
        let slot = crate::services::key_rate_limiter::limiter().try_admit("limits-usage-test", Default::default(), now).unwrap();
        let usage = limits_usage("limits-usage-test", 17);
        assert_eq!(usage["rpmUsed"], 1);
        assert_eq!(usage["inFlight"], 1);
        assert_eq!(usage["tpmUsed"], 17);
        drop(slot);
        assert_eq!(limits_usage("limits-usage-test", 0)["inFlight"], 0);
    }

    async fn keys_app() -> (Router, PgPool) {
        let db = crate::db::test_pool().await;
        let state = AppState::new(
            db.clone(),
            Arc::new(crate::api::executor::HttpExecutor::with_client(reqwest::Client::new())),
            None,
        );
        (routes().with_state(state), db)
    }

    #[tokio::test]
    async fn keys_crud_quota_limits_and_bulk_patch() {
        let (app, _) = keys_app().await;
        let (st, created) = call(
            app.clone(),
            Request::builder()
                .method(Method::POST)
                .uri("/api/keys")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"name":"Primary","prefix":"nr"}"#))
                .unwrap(),
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
        let id = created["id"].as_str().unwrap().to_string();
        assert!(created["key"].as_str().unwrap().starts_with("nr-"));

        let (st, put_res) = call(
            app.clone(),
            Request::builder()
                .method(Method::PUT)
                .uri(format!("/api/keys/{id}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"quota":{"limit":10000,"windowHours":168},"limits":{"rpm":60,"tpm":5000}}"#,
                ))
                .unwrap(),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(put_res["key"]["quota"]["limit"], 10000);
        assert_eq!(put_res["key"]["limits"]["rpm"], 60);

        let (st, list_res) = call(app.clone(), Request::get("/api/keys").body(Body::empty()).unwrap()).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(list_res["keys"][0]["quota"]["windowHours"], 168);

        let (st, bulk_res) = call(
            app.clone(),
            Request::builder()
                .method(Method::PATCH)
                .uri("/api/keys")
                .header("content-type", "application/json")
                .body(Body::from(format!(
                    r#"{{"ids":["{id}","missing"],"updates":{{"isActive":false,"quota":{{"costLimit":5.5}}}}}}"#
                )))
                .unwrap(),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(bulk_res["updated"][0], id);
        assert_eq!(bulk_res["failed"][0]["id"], "missing");

        let (st, get_res) = call(
            app.clone(),
            Request::get(format!("/api/keys/{id}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(get_res["key"]["isActive"], false);

        let (st, _) = call(
            app,
            Request::builder()
                .method(Method::DELETE)
                .uri(format!("/api/keys/{id}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }
}
