use crate::dashboard;
use crate::server::AppState;
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::{
    Engine,
    engine::general_purpose::URL_SAFE_NO_PAD,
};
use ring::rand::SecureRandom;
use serde_json::{Map, Value, json};
use sqlx::{PgConnection, PgPool};
use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

const WEBHOOK_EVENT_TYPES: &[&str] = &["usage", "quota", "error"];
const MAX_PROMPT_CONFIG_BYTES: usize = 1024 * 1024;

fn validate_and_normalize_prompt_config(val: &Value) -> Result<Value, &'static str> {
    let Some(obj) = val.as_object() else {
        return Err("Invalid prompt presets");
    };
    let Some(presets) = obj.get("presets").and_then(Value::as_array) else {
        return Err("Invalid prompt presets");
    };
    let Some(active) = obj.get("active").and_then(Value::as_str) else {
        return Err("Invalid prompt presets");
    };
    if val.to_string().len() > MAX_PROMPT_CONFIG_BYTES {
        return Err("Prompt presets exceed 1 MB");
    }
    let mut names = std::collections::HashSet::new();
    let mut norm_presets = Vec::with_capacity(presets.len());
    for preset in presets {
        let Some(p) = preset.as_object() else {
            return Err("Invalid prompt preset");
        };
        let Some(name) = p.get("name").and_then(Value::as_str) else {
            return Err("Enter a preset name");
        };
        if name.trim().is_empty() || name != name.trim() {
            return Err("Enter a preset name");
        }
        if !names.insert(name.to_lowercase()) {
            return Err("Preset names must be unique");
        }
        let Some(system) = p.get("system").and_then(Value::as_str) else {
            return Err("Invalid prompt preset");
        };
        let Some(pairs) = p.get("pairs").and_then(Value::as_array) else {
            return Err("Invalid prompt preset");
        };
        let mut norm_pairs = Vec::with_capacity(pairs.len());
        for pair in pairs {
            let user = pair.get("user").and_then(Value::as_str).unwrap_or("");
            let assistant = pair.get("assistant").and_then(Value::as_str).unwrap_or("");
            if user.trim().is_empty() || assistant.trim().is_empty() {
                return Err("Complete both messages in each pair");
            }
            norm_pairs.push(json!({ "user": user, "assistant": assistant }));
        }
        norm_presets.push(json!({ "name": name, "system": system, "pairs": norm_pairs }));
    }
    if presets.is_empty() {
        if !active.is_empty() {
            return Err("Invalid active preset");
        }
    } else if !presets
        .iter()
        .any(|p| p.get("name").and_then(Value::as_str) == Some(active))
    {
        return Err("Invalid active preset");
    }
    Ok(json!({ "active": active, "presets": norm_presets }))
}

fn sync_custom_prompt_fields(map: &mut Map<String, Value>) {
    let has_presets = map
        .get("customPromptConfig")
        .and_then(|c| c.get("presets"))
        .and_then(Value::as_array)
        .is_some();
    if has_presets {
        let active = map
            .get("customPromptConfig")
            .and_then(|c| c.get("active"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let sys = map
            .get("customPromptConfig")
            .and_then(|c| c.get("presets"))
            .and_then(Value::as_array)
            .and_then(|arr| {
                arr.iter()
                    .find(|p| p.get("name").and_then(Value::as_str) == Some(active))
            })
            .and_then(|p| p.get("system"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        map.insert("customPrompt".into(), Value::String(sys));
    } else {
        let sys = map
            .get("customPrompt")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        map.insert(
            "customPromptConfig".into(),
            crate::db::legacy_prompt_config(&sys),
        );
        map.entry("customPrompt".to_string())
            .or_insert_with(|| Value::String(sys));
    }
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/settings", get(get_settings).patch(patch_settings))
        .route("/api/settings/require-login", get(require_login))
        .route(
            "/api/settings/backup",
            get(backup_status).post(backup_create),
        )
        .route(
            "/api/settings/backup/{id}",
            get(backup_download).post(backup_restore),
        )
        .route("/api/settings/database", get(db_export).post(db_import))
        .route(
            "/api/settings/encryption",
            get(encryption_status).post(encryption_migrate),
        )
        .route(
            "/api/settings/maintenance",
            get(maintenance_get).post(maintenance_run),
        )
        .route(
            "/api/settings/notifications",
            get(notifications_get).post(notifications_post),
        )
        .route("/api/settings/notifications/test", post(notifications_test))
        .route("/api/settings/proxy-test", post(proxy_test))
        .route(
            "/api/settings/webhook-events",
            get(webhook_events_get).post(webhook_events_post),
        )
}

fn err(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}

async fn safe_settings_map_conn(conn: &mut PgConnection) -> Value {
    let raw_settings: Option<String> =
        sqlx::query_scalar("SELECT data FROM settings WHERE id = 1")
            .fetch_optional(&mut *conn)
            .await
            .ok()
            .flatten();
    let mut map: Map<String, Value> = raw_settings
        .and_then(|s| serde_json::from_str::<Map<String, Value>>(&s).ok())
        .unwrap_or_default();
    let kv_pw: Option<String> = sqlx::query_scalar(
        "SELECT value FROM kv WHERE scope = 'settings' AND key = 'password'",
    )
    .fetch_optional(&mut *conn)
    .await
    .ok()
    .flatten();
    let has_pw = map
        .get("password")
        .and_then(Value::as_str)
        .is_some_and(|p| !p.is_empty())
        || kv_pw.is_some_and(|p| !p.is_empty());
    map.remove("password");
    map.entry("requireLogin".to_string())
        .or_insert(Value::Bool(true));
    map.insert("hasPassword".into(), Value::Bool(has_pw));
    sync_custom_prompt_fields(&mut map);
    Value::Object(map)
}

async fn safe_settings_map(db: &PgPool) -> Value {
    let Ok(mut conn) = db.acquire().await else {
        return json!({ "requireLogin": true, "hasPassword": false });
    };
    safe_settings_map_conn(&mut conn).await
}

async fn get_settings(State(s): State<AppState>) -> Response {
    Json(safe_settings_map(&s.db).await).into_response()
}

async fn patch_settings(State(s): State<AppState>, Json(body): Json<Value>) -> Response {
    let Some(patch) = body.as_object() else {
        return err(StatusCode::BAD_REQUEST, "Invalid settings object");
    };
    let normalized_prompt_config = match patch.get("customPromptConfig") {
        Some(cfg) => match validate_and_normalize_prompt_config(cfg) {
            Ok(v) => Some(v),
            Err(msg) => return err(StatusCode::BAD_REQUEST, msg),
        },
        None => None,
    };
    if patch
        .get("customPromptEnabled")
        .is_some_and(|v| !v.is_boolean())
        || patch.get("customPrompt").is_some_and(|v| !v.is_string())
    {
        return err(StatusCode::BAD_REQUEST, "Invalid custom prompt settings");
    }
    let mut map = crate::db::settings_get_raw(&s.db)
        .await
        .ok()
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    let has_new_pw = patch.contains_key("newPassword");
    for (k, v) in patch {
        if k == "newPassword" {
            let Some(pw) = v.as_str().filter(|p| !p.is_empty()) else {
                return err(StatusCode::BAD_REQUEST, "Password cannot be empty");
            };
            if let Some(cur) = patch.get("currentPassword").and_then(Value::as_str) {
                if !dashboard::verify_password(&s.db, cur).await {
                    return err(StatusCode::UNAUTHORIZED, "Current password is incorrect");
                }
            }
            let Ok(hash) = bcrypt::hash(pw, 10) else {
                return err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to hash password",
                );
            };
            let _ = crate::db::kv_set(&s.db, "settings", "password", &hash).await;
            map.insert("password".into(), Value::String(hash));
            continue;
        }
        if k == "currentPassword" || k == "hasPassword" || (k == "password" && has_new_pw) {
            continue;
        }
        if k == "password" {
            if v.is_null() {
                let _ = sqlx::query("DELETE FROM kv WHERE scope = 'settings' AND key = 'password'")
                    .execute(&s.db)
                    .await;
                map.remove("password");
            } else if let Some(pw) = v.as_str().filter(|p| !p.is_empty()) {
                let Ok(hash) = bcrypt::hash(pw, 10) else {
                    return err(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Failed to hash password",
                    );
                };
                let _ = crate::db::kv_set(&s.db, "settings", "password", &hash).await;
                map.insert("password".into(), Value::String(hash));
            }
            continue;
        }
        if k == "dbMaintenance" {
            let Some(update) = v.as_object() else {
                return err(StatusCode::BAD_REQUEST, "dbMaintenance must be an object");
            };
            if update.get("enabled").is_some_and(|v| !v.is_boolean())
                || update.get("retentionDays").is_some_and(|v| !v.as_i64().is_some_and(|n| (1..=36500).contains(&n)))
            {
                return err(StatusCode::BAD_REQUEST, "Invalid maintenance settings");
            }
            let mut config = map.get(k).and_then(Value::as_object).cloned().unwrap_or_default();
            config.extend(update.iter().filter(|(key, _)| matches!(key.as_str(), "enabled" | "retentionDays")).map(|(k, v)| (k.clone(), v.clone())));
            map.insert(k.clone(), Value::Object(config));
            continue;
        }
        if k == "customPromptConfig" {
            if let Some(cfg) = &normalized_prompt_config {
                map.insert(k.clone(), cfg.clone());
            }
            continue;
        }
        if k == "customPrompt" && !patch.contains_key("customPromptConfig") {
            if let Some(sys) = v.as_str() {
                let updated = if let Some(cfg) =
                    map.get_mut("customPromptConfig").and_then(Value::as_object_mut)
                {
                    let active = cfg
                        .get("active")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    if let Some(presets) = cfg.get_mut("presets").and_then(Value::as_array_mut)
                        && let Some(p) = presets.iter_mut().find(|p| {
                            p.get("name").and_then(Value::as_str) == Some(active.as_str())
                        })
                        && let Some(p_obj) = p.as_object_mut()
                    {
                        p_obj.insert("system".into(), Value::String(sys.to_owned()));
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
                if !updated {
                    map.insert(
                        "customPromptConfig".into(),
                        crate::db::legacy_prompt_config(sys),
                    );
                }
            }
            continue;
        }
        map.insert(k.clone(), v.clone());
    }
    if map.get("customPromptConfig").is_some_and(|v| !v.is_null()) {
        map.remove("customPrompt");
    }
    if crate::db::settings_put(&s.db, &Value::Object(map)).await.is_err() {
        return err(StatusCode::INTERNAL_SERVER_ERROR, "Failed to update settings");
    }
    Json(safe_settings_map(&s.db).await).into_response()
}

async fn require_login(State(s): State<AppState>) -> Response {
    let req = safe_settings_map(&s.db).await["requireLogin"]
        .as_bool()
        .unwrap_or(true);
    Json(json!({ "requireLogin": req })).into_response()
}

async fn export_db_payload(
    conn: &mut PgConnection,
    sections: Option<&[String]>,
    providers: Option<&[String]>,
) -> Value {
    let want = |name: &str| {
        sections
            .map(|s| s.iter().any(|x| x == name))
            .unwrap_or(true)
    };
    let mut out = Map::new();

    if want("providerConnections") {
        let mut arr = Vec::new();
        if let Ok(rows) = sqlx::query_as::<_, (String, String, Option<String>, String)>(
            "SELECT id, provider, name, data FROM providerConnections",
        )
        .fetch_all(&mut *conn)
        .await
        {
            for (id, provider, name, raw) in rows {
                if let Some(p_filter) = providers {
                    if !p_filter.iter().any(|p| p == &provider) {
                        continue;
                    }
                }
                let mut obj = serde_json::from_str::<Map<String, Value>>(&raw).unwrap_or_default();
                obj.entry("id".to_string()).or_insert(json!(id));
                obj.entry("provider".to_string()).or_insert(json!(provider));
                if let Some(n) = name {
                    obj.entry("name".to_string()).or_insert(json!(n));
                }
                arr.push(Value::Object(obj));
            }
        }
        out.insert("providerConnections".into(), Value::Array(arr));
    }

    if want("providerNodes") {
        let mut arr = Vec::new();
        if let Ok(rows) = sqlx::query_as::<_, (String, Option<String>, Option<String>, String)>(
            "SELECT id, type, name, data FROM providerNodes",
        )
        .fetch_all(&mut *conn)
        .await
        {
            for (id, typ, name, raw) in rows {
                let mut obj = serde_json::from_str::<Map<String, Value>>(&raw).unwrap_or_default();
                obj.entry("id".to_string()).or_insert(json!(id));
                if let Some(t) = typ {
                    obj.entry("type".to_string()).or_insert(json!(t));
                }
                if let Some(n) = name {
                    obj.entry("name".to_string()).or_insert(json!(n));
                }
                arr.push(Value::Object(obj));
            }
        }
        out.insert("providerNodes".into(), Value::Array(arr));
    }

    if want("combos") {
        let mut arr = Vec::new();
        if let Ok(rows) = sqlx::query_as::<_, (String, String, Option<String>, String)>(
            "SELECT id, name, kind, models FROM combos",
        )
        .fetch_all(&mut *conn)
        .await
        {
            for (id, name, kind, models_raw) in rows {
                let models = serde_json::from_str::<Value>(&models_raw).unwrap_or_else(|_| json!([]));
                arr.push(json!({
                    "id": id,
                    "name": name,
                    "kind": kind,
                    "models": models,
                }));
            }
        }
        out.insert("combos".into(), Value::Array(arr));
    }

    if want("apiKeys") {
        let mut arr = Vec::new();
        if let Ok(rows) = sqlx::query_as::<
            _,
            (
                String,
                String,
                Option<String>,
                Option<String>,
                Option<i64>,
                Option<String>,
                Option<String>,
                Option<i64>,
                Option<String>,
                Option<String>,
                Option<String>,
                Option<f64>,
                Option<String>,
            ),
        >(
            "SELECT id, key, name, machineId, isActive, createdAt, expiresAt, accessRestricted, accessAllow, note, limitType, limitValue, limitReset FROM apiKeys",
        )
        .fetch_all(&mut *conn)
        .await
        {
            for (id, key, name, machine_id, is_active, created_at, expires_at, access_restricted, access_allow, note, limit_type, limit_value, limit_reset) in rows {
                let limit = crate::services::key_limits::limit_from_columns(
                    limit_type,
                    limit_value,
                    limit_reset,
                );
                arr.push(json!({
                    "id": id,
                    "key": key,
                    "name": name,
                    "note": note,
                    "machineId": machine_id,
                    "isActive": is_active.unwrap_or(1) != 0,
                    "createdAt": created_at,
                    "expiresAt": expires_at,
                    "limit": limit,
                    "accessRestricted": access_restricted.unwrap_or(0) != 0,
                    "accessAllow": access_allow,
                }));
            }
        }
        out.insert("apiKeys".into(), Value::Array(arr));
    }

    if want("settings") {
        out.insert("settings".into(), safe_settings_map_conn(&mut *conn).await);
    }

    Value::Object(out)
}

fn summarize_backup(payload: &Value) -> Value {
    json!({
        "providerConnections": payload["providerConnections"].as_array().map(|a| a.len()).unwrap_or(0),
        "providerNodes": payload["providerNodes"].as_array().map(|a| a.len()).unwrap_or(0),
        "combos": payload["combos"].as_array().map(|a| a.len()).unwrap_or(0),
        "apiKeys": payload["apiKeys"].as_array().map(|a| a.len()).unwrap_or(0),
        "hasSettings": payload.get("settings").is_some_and(Value::is_object),
    })
}

async fn import_db_payload(
    db: &PgPool,
    payload: &Value,
    sections: Option<&[String]>,
) -> Result<(), String> {
    let want = |name: &str| {
        sections
            .map(|s| s.iter().any(|x| x == name))
            .unwrap_or(true)
    };
    let now = crate::db::now_iso();
    if want("providerConnections")
        && let Some(arr) = payload["providerConnections"].as_array()
    {
        for item in arr {
            let Some(id) = item["id"].as_str() else {
                continue;
            };
            let provider = item["provider"].as_str().unwrap_or("");
            let auth_type = item["authType"].as_str().unwrap_or("apikey");
            let name = item["name"].as_str();
            let _ = sqlx::query(
                "INSERT INTO providerConnections(id, provider, authType, name, data, createdAt, updatedAt)
                 VALUES($1, $2, $3, $4, $5, $6, $6)
                 ON CONFLICT(id) DO UPDATE SET provider = excluded.provider, name = excluded.name, data = excluded.data, updatedAt = excluded.updatedAt",
            )
            .bind(id)
            .bind(provider)
            .bind(auth_type)
            .bind(name)
            .bind(item.to_string())
            .bind(&now)
            .execute(db)
            .await;
        }
    }
    if want("providerNodes")
        && let Some(arr) = payload["providerNodes"].as_array()
    {
        for item in arr {
            let Some(id) = item["id"].as_str() else {
                continue;
            };
            let typ = item["type"].as_str().unwrap_or("");
            let name = item["name"].as_str();
            let _ = sqlx::query(
                "INSERT INTO providerNodes(id, type, name, data, createdAt, updatedAt)
                 VALUES($1, $2, $3, $4, $5, $5)
                 ON CONFLICT(id) DO UPDATE SET type = excluded.type, name = excluded.name, data = excluded.data, updatedAt = excluded.updatedAt",
            )
            .bind(id)
            .bind(typ)
            .bind(name)
            .bind(item.to_string())
            .bind(&now)
            .execute(db)
            .await;
        }
    }
    if want("combos")
        && let Some(arr) = payload["combos"].as_array()
    {
        for item in arr {
            let Some(id) = item["id"].as_str() else {
                continue;
            };
            let name = item["name"].as_str().unwrap_or("");
            let kind = item["kind"].as_str();
            let models = item.get("models").map(|m| m.to_string()).unwrap_or_else(|| "[]".into());
            let _ = sqlx::query(
                "INSERT INTO combos(id, name, kind, models, createdAt, updatedAt)
                 VALUES($1, $2, $3, $4, $5, $5)
                 ON CONFLICT(id) DO UPDATE SET name = excluded.name, kind = excluded.kind, models = excluded.models, updatedAt = excluded.updatedAt",
            )
            .bind(id)
            .bind(name)
            .bind(kind)
            .bind(models)
            .bind(&now)
            .execute(db)
            .await;
        }
    }
    if want("apiKeys")
        && let Some(arr) = payload["apiKeys"].as_array()
    {
        for item in arr {
            let (Some(id), Some(key)) = (item["id"].as_str(), item["key"].as_str()) else {
                continue;
            };
            let name = item["name"].as_str();
            let note = item["note"].as_str();
            let machine_id = item["machineId"].as_str();
            let active: i64 = if item["isActive"].as_bool().unwrap_or(true) { 1 } else { 0 };
            let expires_at = item["expiresAt"].as_str();
            let access_restricted: i64 = if item["accessRestricted"].as_bool().unwrap_or(false) { 1 } else { 0 };
            let access_allow = item["accessAllow"].as_str();
            let limit: Option<crate::services::key_limits::KeyLimit> =
                serde_json::from_value(item["limit"].clone()).ok();
            let limit_type = limit.as_ref().map(|l| l.kind.clone());
            let limit_value = limit.as_ref().map(|l| l.value);
            let limit_reset = limit.as_ref().map(|l| l.reset.clone());
            let _ = sqlx::query(
                "INSERT INTO apiKeys(id, key, name, note, machineId, isActive, createdAt, expiresAt, accessRestricted, accessAllow, limitType, limitValue, limitReset)
                 VALUES($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
                 ON CONFLICT(id) DO UPDATE SET key = excluded.key, name = excluded.name, note = excluded.note, isActive = excluded.isActive, expiresAt = excluded.expiresAt, accessRestricted = excluded.accessRestricted, accessAllow = excluded.accessAllow, limitType = excluded.limitType, limitValue = excluded.limitValue, limitReset = excluded.limitReset",
            )
            .bind(id)
            .bind(key)
            .bind(name)
            .bind(note)
            .bind(machine_id)
            .bind(active)
            .bind(&now)
            .bind(expires_at)
            .bind(access_restricted)
            .bind(access_allow)
            .bind(&limit_type)
            .bind(limit_value)
            .bind(&limit_reset)
            .execute(db)
            .await;
        }
    }
    if want("settings")
        && let Some(obj) = payload["settings"].as_object()
    {
        let mut cur = crate::db::kv_get(db, "settings", "data")
            .await
            .ok()
            .flatten()
            .and_then(|s| serde_json::from_str::<Map<String, Value>>(&s).ok())
            .unwrap_or_default();
        for (k, v) in obj {
            if k != "hasPassword" {
                cur.insert(k.clone(), v.clone());
            }
        }
        crate::db::kv_set(db, "settings", "data", &Value::Object(cur).to_string())
            .await
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

async fn check_db_password(db: &PgPool, password: Option<&str>) -> bool {
    match password {
        Some(pw) => dashboard::verify_password(db, pw).await,
        None => false,
    }
}

async fn db_export(
    State(s): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let pw = headers.get("x-9r-password").and_then(|v| v.to_str().ok());
    if !check_db_password(&s.db, pw).await {
        return err(StatusCode::UNAUTHORIZED, "Invalid password");
    }
    let sections: Option<Vec<String>> = q
        .get("sections")
        .map(|s| s.split(',').filter(|x| !x.is_empty()).map(str::to_string).collect())
        .filter(|v: &Vec<String>| !v.is_empty());
    let providers: Option<Vec<String>> = q
        .get("providers")
        .map(|s| s.split(',').filter(|x| !x.is_empty()).map(str::to_string).collect())
        .filter(|v: &Vec<String>| !v.is_empty());
    let Ok(mut conn) = s.db.acquire().await else {
        return err(StatusCode::INTERNAL_SERVER_ERROR, "DB connection failed");
    };
    let payload = export_db_payload(&mut conn, sections.as_deref(), providers.as_deref()).await;
    Json(payload).into_response()
}

async fn db_import(State(s): State<AppState>, Json(body): Json<Value>) -> Response {
    let pw = body["password"].as_str();
    if !check_db_password(&s.db, pw).await {
        return err(StatusCode::UNAUTHORIZED, "Invalid password");
    }
    if body["preview"] == true {
        return Json(json!({ "summary": summarize_backup(&body) })).into_response();
    }
    let sections: Option<Vec<String>> = body["applySections"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect());
    if let Err(e) = import_db_payload(&s.db, &body, sections.as_deref()).await {
        return err(StatusCode::INTERNAL_SERVER_ERROR, &e);
    }
    Json(json!({ "success": true })).into_response()
}

async fn backup_status(State(s): State<AppState>) -> Response {
    let Ok(mut conn) = s.db.acquire().await else {
        return err(StatusCode::INTERNAL_SERVER_ERROR, "DB connection failed");
    };
    let payload = export_db_payload(&mut conn, None, None).await;
    let settings = safe_settings_map_conn(&mut conn).await;
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    if let Some(arr) = payload["providerConnections"].as_array() {
        for c in arr {
            if let Some(p) = c["provider"].as_str() {
                *counts.entry(p.to_string()).or_insert(0) += 1;
            }
        }
    }
    let providers: Vec<Value> = counts
        .into_iter()
        .map(|(id, connections)| json!({ "id": id, "name": Value::Null, "connections": connections }))
        .collect();

    let mut snapshots = Vec::new();
    if let Ok(rows) = sqlx::query_as::<_, (String, String)>(
        "SELECT key, value FROM kv WHERE scope = 'backupSnapshots' ORDER BY key DESC",
    )
    .fetch_all(&mut *conn)
    .await
    {
        for (id, raw) in rows {
            let parsed: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
            snapshots.push(json!({
                "id": id,
                "createdAt": parsed["createdAt"],
                "reason": parsed["reason"].as_str().unwrap_or("manual"),
                "summary": summarize_backup(&parsed["payload"]),
            }));
        }
    }

    snapshots.sort_by(|a, b| b["createdAt"].as_str().cmp(&a["createdAt"].as_str()));
    Json(json!({
        "summary": summarize_backup(&payload),
        "providers": providers,
        "lastBackupAt": settings["lastBackupAt"],
        "autoBackupEnabled": settings["autoBackupEnabled"].as_bool().unwrap_or(true),
        "autoBackupKeep": settings["autoBackupKeep"].as_i64().unwrap_or(10),
        "snapshots": snapshots,
    }))
    .into_response()
}

async fn backup_create(State(s): State<AppState>) -> Response {
    match save_snapshot(&s.db, "manual").await {
        Ok(snapshot) => Json(json!({"success":true,"snapshot":snapshot})).into_response(),
        Err(error) => {
            tracing::warn!(%error, "backup snapshot failed");
            err(StatusCode::INTERNAL_SERVER_ERROR, "Failed to save snapshot")
        }
    }
}

async fn save_snapshot(db: &PgPool, reason: &str) -> anyhow::Result<Value> {
    let mut tx = db.begin().await?;
    let snapshot = write_snapshot(&mut tx, reason).await?;
    tx.commit().await?;
    Ok(snapshot)
}

async fn write_snapshot(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    reason: &str,
) -> anyhow::Result<Value> {
    let payload = export_db_payload(tx, None, None).await;
    let mut rnd = [0u8; 6];
    ring::rand::SystemRandom::new().fill(&mut rnd).map_err(|_| anyhow::anyhow!("snapshot ID generation failed"))?;
    let id = format!("snap-{}", URL_SAFE_NO_PAD.encode(rnd));
    let created_at = crate::db::now_iso();
    let summary = summarize_backup(&payload);
    let snap = json!({"id":id,"createdAt":created_at,"reason":reason,"payload":payload});
    crate::db::kv_set_tx(tx, "backupSnapshots", &id, &snap.to_string()).await?;
    let mut settings = crate::db::settings_get_raw_tx(tx).await?;
    settings["lastBackupAt"] = json!(created_at);
    crate::db::settings_put_tx(tx, &settings).await?;
    // ponytail: reuse Rust's restorable settings snapshots, not Pro's separate disaster-recovery files.
    // Keep manual snapshots outside automatic retention.
    if reason == "scheduled" {
        let keep = settings["autoBackupKeep"].as_i64().unwrap_or(7).clamp(1, 30) as usize;
        let rows: Vec<(String, String)> =
            sqlx::query_as("SELECT key, value FROM kv WHERE scope = 'backupSnapshots'")
                .fetch_all(&mut **tx)
                .await?;
        let mut scheduled: Vec<(String, String)> = rows
            .into_iter()
            .filter_map(|(k, v)| {
                let parsed: Value = serde_json::from_str(&v).ok()?;
                (parsed["reason"].as_str() == Some("scheduled")).then(|| {
                    (
                        parsed["createdAt"].as_str().unwrap_or("").to_string(),
                        k,
                    )
                })
            })
            .collect();
        scheduled.sort_by(|a, b| b.cmp(a));
        for (_, old_key) in scheduled.into_iter().skip(keep) {
            sqlx::query("DELETE FROM kv WHERE scope = 'backupSnapshots' AND key = $1")
                .bind(old_key)
                .execute(&mut **tx)
                .await?;
        }
    }
    Ok(json!({"id":id,"createdAt":created_at,"reason":reason,"summary":summary}))
}

async fn check_scheduled_backup(db: &PgPool) -> anyhow::Result<Option<Value>> {
    let mut tx = db.begin().await?;
    if crate::db::settings_get_tx(&mut tx).await?["autoBackupEnabled"] == false {
        return Ok(None);
    }
    let cutoff = crate::db::iso_offset_days(-1);
    let rows: Vec<(String,)> =
        sqlx::query_as("SELECT value FROM kv WHERE scope = 'backupSnapshots'")
            .fetch_all(&mut *tx)
            .await?;
    let recent = rows.into_iter().any(|(raw,)| {
        serde_json::from_str::<Value>(&raw).ok().is_some_and(|p| {
            p["createdAt"]
                .as_str()
                .is_some_and(|ts| crate::db::is_after(ts, &cutoff))
        })
    });
    if recent {
        return Ok(None);
    }
    let snapshot = write_snapshot(&mut tx, "scheduled").await?;
    tx.commit().await?;
    Ok(Some(snapshot))
}

pub(crate) fn start_auto_backup(db: PgPool) {
    if std::env::var("AUTO_BACKUP").is_ok_and(|v| v.eq_ignore_ascii_case("off")) { return; }
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(90)).await;
        loop {
            match check_scheduled_backup(&db).await {
                Ok(Some(snapshot)) => crate::services::notify::emit(db.clone(), "backup", json!({"title":"Scheduled backup completed","detail":snapshot["id"]})),
                Ok(None) => {},
                Err(error) => tracing::warn!(%error, "scheduled backup failed"),
            }
            tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
        }
    });
}

async fn backup_download(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let pw = headers.get("x-9r-password").and_then(|v| v.to_str().ok());
    if !check_db_password(&s.db, pw).await {
        return err(StatusCode::UNAUTHORIZED, "Invalid password");
    }
    let Some(raw) = crate::db::kv_get(&s.db, "backupSnapshots", &id)
        .await
        .ok()
        .flatten()
    else {
        return err(StatusCode::NOT_FOUND, "Snapshot not found");
    };
    let parsed: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
    Json(parsed["payload"].clone()).into_response()
}

async fn backup_restore(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    if !check_db_password(&s.db, body["password"].as_str()).await {
        return err(StatusCode::UNAUTHORIZED, "Invalid password");
    }
    let Some(raw) = crate::db::kv_get(&s.db, "backupSnapshots", &id)
        .await
        .ok()
        .flatten()
    else {
        return err(StatusCode::NOT_FOUND, "Snapshot not found");
    };
    let parsed: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
    let sections: Option<Vec<String>> = body["applySections"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect());
    if let Err(e) = import_db_payload(&s.db, &parsed["payload"], sections.as_deref()).await {
        return err(StatusCode::INTERNAL_SERVER_ERROR, &e);
    }
    Json(json!({ "success": true })).into_response()
}

fn count_row_encryption(data: &Value) -> (usize, usize) {
    let mut plain = 0;
    let mut enc = 0;
    let spec = &data["providerSpecificData"];
    for f in crate::crypto::SENSITIVE_FIELDS {
        for s in [&data[*f], &spec[*f]].into_iter().filter_map(Value::as_str).filter(|s| !s.is_empty()) {
            if crate::crypto::is_envelope(s) {
                enc += 1;
            } else {
                plain += 1;
            }
        }
    }
    (plain, enc)
}

async fn encryption_status(State(s): State<AppState>) -> Response {
    let mut connections = 0usize;
    let mut plaintext = 0usize;
    let mut encrypted = 0usize;
    let mut rows_with_plaintext = 0usize;
    if let Ok(rows) = sqlx::query_scalar::<_, String>("SELECT data FROM providerConnections")
        .fetch_all(&s.db)
        .await
    {
        for raw in rows {
            connections += 1;
            let v: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
            let (p, e) = count_row_encryption(&v);
            plaintext += p;
            encrypted += e;
            if p > 0 {
                rows_with_plaintext += 1;
            }
        }
    }
    Json(json!({
        "keyConfigured": crate::crypto::key().is_some(),
        "envVar": "PRO_CREDENTIAL_KEY",
        "connections": connections,
        "plaintextFields": plaintext,
        "encryptedFields": encrypted,
        "rowsWithPlaintext": rows_with_plaintext,
        "note": "Set PRO_CREDENTIAL_KEY (32 bytes, hex or base64) before migrating; keep a copy of the key — encrypted rows need it to decrypt.",
    }))
    .into_response()
}

async fn encryption_migrate(State(s): State<AppState>, Json(body): Json<Value>) -> Response {
    if !check_db_password(&s.db, body["password"].as_str()).await {
        return err(StatusCode::UNAUTHORIZED, "Dashboard password required");
    }
    let action = body["action"].as_str().unwrap_or("");
    if action != "dry-run" && action != "migrate" {
        return err(StatusCode::BAD_REQUEST, "Unknown action");
    }
    let dry_run = action == "dry-run";
    if !dry_run && crate::crypto::key().is_none() {
        return err(
            StatusCode::BAD_REQUEST,
            "PRO_CREDENTIAL_KEY is not set — refusing to migrate without a key",
        );
    }

    let mut migrated_rows = 0usize;
    let mut migrated_fields = 0usize;
    let rows_data: Vec<(String, String)> =
        sqlx::query_as("SELECT id, data FROM providerConnections")
            .fetch_all(&s.db)
            .await
            .unwrap_or_default();
    let now = crate::db::now_iso();
    for (id, raw) in rows_data {
        let mut data: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
        let (plain, _) = count_row_encryption(&data);
        if plain == 0 {
            continue;
        }
        migrated_rows += 1;
        migrated_fields += plain;
        if !dry_run && crate::crypto::encrypt_fields(&mut data) > 0 {
            let _ = sqlx::query(
                "UPDATE providerConnections SET data = $1, updatedAt = $2 WHERE id = $3",
            )
            .bind(data.to_string())
            .bind(&now)
            .bind(&id)
            .execute(&s.db)
            .await;
        }
    }
    Json(json!({
        "dryRun": dry_run,
        "migratedRows": migrated_rows,
        "migratedFields": migrated_fields,
    }))
    .into_response()
}

async fn maintenance_get(State(s): State<AppState>) -> Response {
    let settings = safe_settings_map(&s.db).await;
    (
        StatusCode::OK,
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(json!({ "config": settings.get("dbMaintenance").cloned().unwrap_or_else(|| json!({})) })),
    )
        .into_response()
}

async fn maintenance_run(State(s): State<AppState>, Query(query): Query<MaintenanceQuery>) -> Response {
    let res: anyhow::Result<Value> = if query.prune {
        run_retention(&s.db, false)
            .await
            .and_then(|o| o.ok_or_else(|| anyhow::anyhow!("maintenance skipped")))
    } else {
        let start = Instant::now();
        sqlx::query("VACUUM ANALYZE")
            .execute(&s.db)
            .await
            .map(|_| json!({"ok": true, "durationMs": start.elapsed().as_millis() as u64}))
            .map_err(Into::into)
    };
    match res {
        Ok(result) => Json(json!({"result":result})).into_response(),
        Err(error) => {
            tracing::warn!(%error, "database maintenance failed");
            err(StatusCode::INTERNAL_SERVER_ERROR, "Database maintenance failed")
        }
    }
}

#[derive(serde::Deserialize)]
struct MaintenanceQuery {
    #[serde(default)]
    prune: bool,
}

async fn run_retention(db: &PgPool, scheduled: bool) -> anyhow::Result<Option<Value>> {
    let start = Instant::now();
    let mut tx = db.begin().await?;
    let mut settings = crate::db::settings_get_raw_tx(&mut tx).await?;
    let mut config = settings["dbMaintenance"].as_object().cloned().unwrap_or_default();
    if scheduled {
        if config.get("enabled").and_then(Value::as_bool) == Some(false) {
            return Ok(None);
        }
        let cutoff_1d = crate::db::iso_offset_days(-1);
        let recent = config
            .get("lastRunAt")
            .and_then(Value::as_str)
            .is_some_and(|last| crate::db::is_after(last, &cutoff_1d));
        if recent {
            return Ok(None);
        }
    }
    let days = config.get("retentionDays").and_then(Value::as_i64).unwrap_or(90).max(1);
    let now = crate::db::now_iso();
    let cutoff = crate::db::iso_offset_days(-days);
    let usage = sqlx::query("DELETE FROM usageHistory WHERE timestamp < $1")
        .bind(&cutoff)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    let details = sqlx::query("DELETE FROM requestDetails WHERE timestamp < $1")
        .bind(&cutoff)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    let cache = sqlx::query("DELETE FROM responseCache WHERE expiresAt < $1")
        .bind(&now)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    // ponytail: no blocking VACUUM in periodic retention; use the existing manual compaction endpoint.
    let result = json!({"ok":true,"ranAt":now,"cutoff":cutoff,"prunedUsage":usage,
        "prunedDetails":details,"prunedCache":cache,"vacuum":"skipped",
        "durationMs":start.elapsed().as_millis() as u64});
    config.insert("lastRunAt".into(), json!(now));
    config.insert("lastResult".into(), result.clone());
    settings["dbMaintenance"] = Value::Object(config);
    crate::db::settings_put_tx(&mut tx, &settings).await?;
    tx.commit().await?;
    Ok(Some(result))
}

pub(crate) fn start_maintenance(db: PgPool) {
    if !std::env::var("DB_MAINTENANCE").is_ok_and(|v| v.eq_ignore_ascii_case("on")) { return; }
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(120)).await;
        loop {
            match run_retention(&db, true).await {
                Ok(_) => {},
                Err(error) => tracing::warn!(%error, "scheduled maintenance failed"),
            }
            tokio::time::sleep(Duration::from_secs(3600)).await;
        }
    });
}

async fn read_notify_config(db: &PgPool) -> Value {
    crate::services::notify::read_config(db).await
}

fn normalize_webhook_events(raw: &Value) -> Value {
    crate::services::notify::normalize_webhook_events(raw)
}

fn notify_status(cfg: &Value) -> Value {
    let tg = &cfg["telegram"];
    let wh = &cfg["webhook"];
    json!({
        "telegram": {
            "enabled": tg["enabled"].as_bool().unwrap_or(false),
            "chatId": tg["chatId"].as_str().unwrap_or(""),
            "hasBotToken": tg["botToken"].as_str().is_some_and(|s| !s.is_empty()),
        },
        "webhook": {
            "enabled": wh["enabled"].as_bool().unwrap_or(false),
            "url": wh["url"].as_str().unwrap_or(""),
            "hasSecret": wh["secret"].as_str().is_some_and(|s| !s.is_empty()),
        },
        "webhookEvents": normalize_webhook_events(&cfg["webhookEvents"]),
    })
}

async fn notifications_get(State(s): State<AppState>) -> Response {
    let cfg = read_notify_config(&s.db).await;
    (
        StatusCode::OK,
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(notify_status(&cfg)),
    )
        .into_response()
}

async fn notifications_post(State(s): State<AppState>, Json(raw): Json<Value>) -> Response {
    let existing = read_notify_config(&s.db).await;
    let tg_enabled = raw["telegram"]["enabled"].as_bool().unwrap_or(false);
    let mut tg_token = raw["telegram"]["botToken"]
        .as_str()
        .unwrap_or("")
        .trim()
        .to_string();
    if tg_token.is_empty() {
        tg_token = existing["telegram"]["botToken"]
            .as_str()
            .unwrap_or("")
            .to_string();
    }
    let tg_chat = raw["telegram"]["chatId"]
        .as_str()
        .unwrap_or("")
        .trim()
        .to_string();

    let wh_enabled = raw["webhook"]["enabled"].as_bool().unwrap_or(false);
    let wh_url = raw["webhook"]["url"]
        .as_str()
        .unwrap_or("")
        .trim()
        .to_string();
    let mut wh_secret = raw["webhook"]["secret"]
        .as_str()
        .unwrap_or("")
        .trim()
        .to_string();
    if wh_secret.is_empty() {
        wh_secret = existing["webhook"]["secret"]
            .as_str()
            .unwrap_or("")
            .to_string();
    }

    if tg_enabled && (tg_token.is_empty() || tg_chat.is_empty()) {
        return err(
            StatusCode::BAD_REQUEST,
            "Telegram needs a bot token and a chat id",
        );
    }
    if wh_enabled && !(wh_url.starts_with("http://") || wh_url.starts_with("https://")) {
        return err(
            StatusCode::BAD_REQUEST,
            "Webhook needs a valid http(s) URL",
        );
    }

    let events = if raw.get("webhookEvents").is_some() {
        normalize_webhook_events(&raw["webhookEvents"])
    } else {
        normalize_webhook_events(&existing["webhookEvents"])
    };

    let cfg = json!({
        "telegram": { "enabled": tg_enabled, "botToken": tg_token, "chatId": tg_chat },
        "webhook": { "enabled": wh_enabled, "url": wh_url, "secret": wh_secret },
        "webhookEvents": events,
    });
    if crate::db::kv_set(&s.db, "notify", "config", &cfg.to_string()).await.is_err() {
        return err(StatusCode::INTERNAL_SERVER_ERROR, "Failed to save config");
    }
    Json(notify_status(&cfg)).into_response()
}

async fn notifications_test(State(s): State<AppState>) -> Response {
    let cfg = read_notify_config(&s.db).await;
    let results = json!({
        "telegram": if cfg["telegram"]["enabled"] == true { "queued" } else { "skipped" },
        "webhook": if cfg["webhook"]["enabled"] == true { "queued" } else { "skipped" },
    });
    let client = s.executor.client.clone();
    tokio::spawn(async move {
        let _ = crate::services::notify::send_notification(&client, &cfg, "test", json!({"title":"Test notification from 9Router Pro"})).await;
    });
    Json(json!({ "results": results })).into_response()
}

async fn proxy_test(Json(body): Json<Value>) -> Response {
    let proxy_url = body["proxyUrl"].as_str().unwrap_or("").trim();
    let test_url = body["testUrl"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("https://httpbin.org/ip");
    let timeout_ms = body["timeoutMs"].as_u64().unwrap_or(8000).clamp(500, 30000);

    let mut builder = reqwest::Client::builder().timeout(Duration::from_millis(timeout_ms));
    if !proxy_url.is_empty() {
        let Ok(proxy) = reqwest::Proxy::all(proxy_url) else {
            return err(StatusCode::BAD_REQUEST, "Invalid proxy URL");
        };
        builder = builder.proxy(proxy);
    }
    let Ok(client) = builder.build() else {
        return err(StatusCode::INTERNAL_SERVER_ERROR, "Failed to build client");
    };
    let start = Instant::now();
    match client.get(test_url).send().await {
        Ok(resp) => Json(json!({
            "ok": resp.status().is_success(),
            "status": resp.status().as_u16(),
            "latencyMs": start.elapsed().as_millis() as u64,
            "proxyUrl": proxy_url,
            "testUrl": test_url,
        }))
        .into_response(),
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn webhook_events_get(State(s): State<AppState>) -> Response {
    let cfg = read_notify_config(&s.db).await;
    (
        StatusCode::OK,
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(json!({
            "webhookEnabled": cfg["webhook"]["enabled"] == true,
            "webhookConfigured": cfg["webhook"]["url"].as_str().is_some_and(|u| !u.is_empty()),
            "events": normalize_webhook_events(&cfg["webhookEvents"]),
        })),
    )
        .into_response()
}

async fn webhook_events_post(State(s): State<AppState>, Json(raw): Json<Value>) -> Response {
    let Some(events_obj) = raw.get("events").and_then(Value::as_object) else {
        return err(StatusCode::BAD_REQUEST, "events object required");
    };
    for k in events_obj.keys() {
        if !WEBHOOK_EVENT_TYPES.contains(&k.as_str()) && k != "maskCredentials" {
            return err(StatusCode::BAD_REQUEST, &format!("unknown event flag: {k}"));
        }
    }
    let mut cfg = read_notify_config(&s.db).await;
    let events = normalize_webhook_events(&Value::Object(events_obj.clone()));
    cfg["webhookEvents"] = events.clone();
    if crate::db::kv_set(&s.db, "notify", "config", &cfg.to_string()).await.is_err() {
        return err(StatusCode::INTERNAL_SERVER_ERROR, "Failed to save config");
    }
    Json(json!({
        "webhookEnabled": cfg["webhook"]["enabled"] == true,
        "webhookConfigured": cfg["webhook"]["url"].as_str().is_some_and(|u| !u.is_empty()),
        "events": events,
    }))
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::routes::test_support::call;
    use axum::body::Body;
    use axum::http::{Method, Request};
    use std::sync::Arc;

    async fn settings_app() -> (Router, PgPool) {
        let db = crate::db::test_pool().await;
        crate::db::kv_set(&db, "settings", "password", "pw").await.unwrap();
        let state = AppState::new(
            db.clone(),
            Arc::new(crate::api::executor::HttpExecutor::with_client(reqwest::Client::new())),
            None,
        );
        (routes().with_state(state), db)
    }

    #[tokio::test]
    async fn periodic_jobs_respect_retention_and_persist_state() {
        let (_, db) = settings_app().await;
        crate::db::settings_put(&db, &json!({"autoBackupEnabled":false,"dbMaintenance":{"enabled":false}})).await.unwrap();
        assert!(check_scheduled_backup(&db).await.unwrap().is_none());
        assert!(run_retention(&db, true).await.unwrap().is_none());
        crate::db::settings_put(&db, &json!({"autoBackupKeep":1,"dbMaintenance":{"retentionDays":30}})).await.unwrap();

        let manual = save_snapshot(&db, "manual").await.unwrap();
        assert!(check_scheduled_backup(&db).await.unwrap().is_none());
        sqlx::query("UPDATE kv SET value = jsonb_set(value::jsonb, '{createdAt}', '\"2000-01-01T00:00:00.000Z\"')::text WHERE scope = 'backupSnapshots'")
            .execute(&db)
            .await
            .unwrap();
        let first = check_scheduled_backup(&db).await.unwrap().unwrap();
        assert!(check_scheduled_backup(&db).await.unwrap().is_none());
        sqlx::query("UPDATE kv SET value = jsonb_set(value::jsonb, '{createdAt}', '\"2000-01-02T00:00:00.000Z\"')::text WHERE scope = 'backupSnapshots' AND key = $1")
            .bind(first["id"].as_str().unwrap())
            .execute(&db)
            .await
            .unwrap();
        assert!(check_scheduled_backup(&db).await.unwrap().is_some());
        assert!(crate::db::kv_get(&db, "backupSnapshots", first["id"].as_str().unwrap()).await.unwrap().is_none());
        assert!(crate::db::kv_get(&db, "backupSnapshots", manual["id"].as_str().unwrap()).await.unwrap().is_some());

        sqlx::query("INSERT INTO usageHistory(timestamp) VALUES('2000-01-01'),('2999-01-01')")
            .execute(&db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO requestDetails(id,timestamp,data) VALUES('old','2000-01-01','{}'),('new','2999-01-01','{}')")
            .execute(&db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO responseCache(key,response,createdAt,expiresAt) VALUES('old','{}','2000-01-01','2000-01-02'),('new','{}','2000-01-01','2999-01-01')")
            .execute(&db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO usageDaily(dateKey,data) VALUES('2000-01-01','{}')")
            .execute(&db)
            .await
            .unwrap();
        let result = run_retention(&db, true).await.unwrap().unwrap();
        for field in ["prunedUsage", "prunedDetails", "prunedCache"] {
            assert_eq!(result[field], 1);
        }
        for table in ["usageHistory", "requestDetails", "responseCache", "usageDaily"] {
            let count: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*)::bigint FROM {table}"))
                .fetch_one(&db)
                .await
                .unwrap();
            assert_eq!(count, 1);
        }
        assert_eq!(crate::db::settings_get(&db).await.unwrap()["dbMaintenance"]["lastResult"], result);
        assert!(run_retention(&db, true).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn settings_backup_db_encryption_maintenance_notify_and_webhooks() {
        let (app, _) = settings_app().await;

        let (st, enc) = call(
            app.clone(),
            Request::get("/api/settings/encryption")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(enc["envVar"], "PRO_CREDENTIAL_KEY");

        let (st, snap) = call(
            app.clone(),
            Request::builder()
                .method(Method::POST)
                .uri("/api/settings/backup")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let snap_id = snap["snapshot"]["id"].as_str().unwrap().to_string();

        let (st, dl) = call(
            app.clone(),
            Request::get(format!("/api/settings/backup/{snap_id}"))
                .header("x-9r-password", "pw")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert!(dl["settings"].is_object());

        let (st, exp) = call(
            app.clone(),
            Request::get("/api/settings/database")
                .header("x-9r-password", "pw")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert!(exp["apiKeys"].is_array());

        let (st, maint) = call(
            app.clone(),
            Request::builder()
                .method(Method::POST)
                .uri("/api/settings/maintenance")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(maint["result"]["ok"], true);

        let (st, notif) = call(
            app.clone(),
            Request::builder()
                .method(Method::POST)
                .uri("/api/settings/notifications")
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"webhook":{"enabled":true,"url":"https://example.com/hook","secret":"s"}}"#,
                ))
                .unwrap(),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(notif["webhook"]["hasSecret"], true);

        let (st, wh) = call(
            app,
            Request::builder()
                .method(Method::POST)
                .uri("/api/settings/webhook-events")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"events":{"usage":true,"error":true}}"#))
                .unwrap(),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(wh["events"]["usage"], true);
        assert_eq!(wh["events"]["error"], true);
    }

    #[tokio::test]
    async fn patch_settings_validates_and_syncs_custom_prompt_presets() {
        let (app, _) = settings_app().await;

        let (st, bad) = call(
            app.clone(),
            Request::builder()
                .method(Method::PATCH)
                .uri("/api/settings")
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"customPromptConfig":{"active":"Missing","presets":[{"name":"A","system":"s","pairs":[]}]}}"#,
                ))
                .unwrap(),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        assert_eq!(bad["error"], "Invalid active preset");

        let (st, bad_pair) = call(
            app.clone(),
            Request::builder()
                .method(Method::PATCH)
                .uri("/api/settings")
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"customPromptConfig":{"active":"A","presets":[{"name":"A","system":"s","pairs":[{"user":"q","assistant":" "}]}]}}"#,
                ))
                .unwrap(),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        assert_eq!(bad_pair["error"], "Complete both messages in each pair");

        let (st, ok) = call(
            app.clone(),
            Request::builder()
                .method(Method::PATCH)
                .uri("/api/settings")
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"customPromptEnabled":true,"customPromptConfig":{"active":"Work","presets":[{"name":"Work","system":"be sharp","pairs":[{"user":"u1","assistant":"a1"}]}]}}"#,
                ))
                .unwrap(),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(ok["customPrompt"], "be sharp");
        assert_eq!(ok["customPromptConfig"]["presets"][0]["pairs"][0]["user"], "u1");

        // Legacy customPrompt PATCH updates system text while preserving pairs
        let (st, legacy) = call(
            app,
            Request::builder()
                .method(Method::PATCH)
                .uri("/api/settings")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"customPrompt":"be brief"}"#))
                .unwrap(),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(legacy["customPrompt"], "be brief");
        assert_eq!(legacy["customPromptConfig"]["presets"][0]["pairs"][0]["user"], "u1");
    }
}
