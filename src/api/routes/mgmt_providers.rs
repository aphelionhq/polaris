use crate::server::AppState;
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::{Map, Value, json};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

fn err(code: StatusCode, msg: &str) -> Response {
    (code, Json(json!({"error":msg}))).into_response()
}

async fn connection(db: &PgPool, id: &str) -> sqlx::Result<Option<Value>> {
    let row: Option<(
        String,
        String,
        String,
        Option<String>,
        Option<String>,
        Option<i64>,
        Option<i64>,
        String,
        String,
        String,
    )> = sqlx::query_as(
        "SELECT id, provider, authType, name, email, priority, isActive, data, createdAt, updatedAt FROM providerConnections WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(db)
    .await?;
    let Some((id, provider, auth_type, name, email, priority, is_active, raw, created_at, updated_at)) =
        row
    else {
        return Ok(None);
    };
    let mut v: Value = serde_json::from_str(&raw)
        .map_err(|e| sqlx::Error::Protocol(format!("invalid connection json: {e}")))?;
    let Some(o) = v.as_object_mut() else {
        return Err(sqlx::Error::Protocol("connection json is not an object".into()));
    };
    o.insert("id".into(), json!(id));
    o.insert("provider".into(), json!(provider));
    o.insert("authType".into(), json!(auth_type));
    o.insert("name".into(), json!(name));
    o.insert("email".into(), json!(email));
    o.insert("priority".into(), json!(priority));
    o.insert("isActive".into(), json!(is_active.unwrap_or(0) != 0));
    o.insert("createdAt".into(), json!(created_at));
    o.insert("updatedAt".into(), json!(updated_at));
    Ok(Some(v))
}
fn redact(mut v: Value) -> Value {
    if let Some(o) = v.as_object_mut() {
        for key in ["apiKey", "accessToken", "refreshToken", "idToken"] {
            o.remove(key);
        }
        if let Some(p) = o
            .get_mut("providerSpecificData")
            .and_then(Value::as_object_mut)
        {
            for key in ["sessionToken", "opendesignControlKey", "dpopJwk"] {
                p.remove(key);
            }
        }
    }
    v
}
async fn get_connection(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    match connection(&s.db, &id).await {
        Ok(Some(v)) => Json(json!({"connection":redact(v)})).into_response(),
        Ok(None) => err(StatusCode::NOT_FOUND, "Connection not found"),
        Err(_) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to fetch connection",
        ),
    }
}
fn lite_connection(c: &Value) -> Value {
    let psd = &c["providerSpecificData"];
    let mut trimmed_psd = Map::new();
    for k in [
        "nodeName",
        "prefix",
        "proxyPoolId",
        "enabledModels",
        "customModels",
        "defaultModel",
        "uid",
        "mimoUserId",
    ] {
        if let Some(v) = psd.get(k).filter(|v| !v.is_null()) {
            trimmed_psd.insert(k.into(), v.clone());
        }
    }
    let mut out = json!({
        "id": c["id"],
        "provider": c["provider"],
        "authType": c["authType"],
        "name": c["name"],
        "email": c["email"],
        "isActive": c["isActive"],
        "priority": c["priority"],
        "testStatus": c["testStatus"],
        "createdAt": c["createdAt"],
        "updatedAt": c["updatedAt"],
        "providerSpecificData": trimmed_psd,
    });
    if !c["defaultModel"].is_null() {
        out["defaultModel"] = c["defaultModel"].clone();
    }
    out
}

async fn list_connections(
    State(s): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if !q.contains_key("provider")
        && !q.contains_key("page")
        && q.get("lite").is_none_or(|v| v != "1")
        && q.get("summary").is_none_or(|v| v != "1")
    {
        return err(
            StatusCode::BAD_REQUEST,
            "Use ?summary=1, ?lite=1, or ?provider=<id>&page=<n> to list connections.",
        );
    }
    if q.get("summary").is_some_and(|v| v == "1") {
        // Upstream getProviderConnectionStats: keyed "provider|authType", counts from data.testStatus.
        let now = crate::db::now_iso();
        let result: sqlx::Result<Map<String, Value>> = async {
            let rows: Vec<(String, String, Option<i64>, Option<String>)> = sqlx::query_as(
                "SELECT provider, authType, isActive, data FROM providerConnections",
            )
            .fetch_all(&s.db)
            .await?;
            let mut stats = Map::new();
            for (provider, auth_type, is_active, data) in rows {
                let active = is_active.unwrap_or(0) == 1;
                let extra: Map<String, Value> =
                    data.and_then(|d| serde_json::from_str(&d).ok()).unwrap_or_default();
                let s = stats.entry(format!("{provider}|{auth_type}")).or_insert_with(|| json!({
                    "provider": provider, "authType": auth_type, "total": 0, "connected": 0, "error": 0,
                    "allDisabled": true, "latestError": null, "lastTested": null,
                }));
                s["total"] = json!(s["total"].as_i64().unwrap_or(0) + 1);
                if !active { continue; }
                s["allDisabled"] = json!(false);
                // ISO-8601 UTC strings order lexicographically, matching Node's Date compares.
                let cooling = extra.iter().any(|(k, v)| k.starts_with("modelLock_") && v.as_str().is_some_and(|t| t > now.as_str()));
                let ts = extra.get("testStatus").and_then(Value::as_str).unwrap_or("");
                let status = if ts == "unavailable" && !cooling { "active" } else { ts };
                let str_of = |k: &str| extra.get(k).filter(|v| !v.is_null()).cloned().unwrap_or(Value::Null);
                if status == "active" || status == "success" {
                    s["connected"] = json!(s["connected"].as_i64().unwrap_or(0) + 1);
                } else if matches!(status, "error" | "expired" | "unavailable") {
                    s["error"] = json!(s["error"].as_i64().unwrap_or(0) + 1);
                    let at = extra.get("lastErrorAt").and_then(Value::as_str).unwrap_or("");
                    if s["latestError"].is_null() || at > s["latestError"]["lastErrorAt"].as_str().unwrap_or("") {
                        s["latestError"] = json!({"lastErrorType": str_of("lastErrorType"), "errorCode": str_of("errorCode"), "lastError": str_of("lastError"), "lastErrorAt": str_of("lastErrorAt")});
                    }
                }
                if let Some(t) = extra.get("lastTested").and_then(Value::as_str) {
                    if s["lastTested"].as_str().is_none_or(|cur| t > cur) { s["lastTested"] = json!(t); }
                }
            }
            Ok(stats)
        }
        .await;
        return match result {
            Ok(stats) => {
                let mut breakers = crate::services::provider_breaker::global().lock().map(|mut b| b.snapshot(crate::routing::classify::now_ms())).unwrap_or_default();
                if let Some(map) = breakers.as_object_mut() { for b in map.values_mut() { b["preTrip"] = json!(b["state"] == "closed" && b["failuresInWindow"].as_u64().unwrap_or(0) > 0); } }
                Json(json!({ "stats": stats, "breakers": breakers })).into_response()
            },
            Err(_) => err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to fetch provider summary",
            ),
        };
    }

    let lite = q.get("lite").is_some_and(|v| v == "1");
    let provider_filter = q.get("provider").filter(|s| !s.is_empty());

    if q.contains_key("page") {
        let page = q
            .get("page")
            .and_then(|v| v.parse::<i64>().ok())
            .filter(|&p| p > 0)
            .unwrap_or(1);
        let page_size = q
            .get("pageSize")
            .and_then(|v| v.parse::<i64>().ok())
            .filter(|&p| p > 0)
            .unwrap_or(100)
            .min(500);
        let search = q.get("search").map(String::as_str).unwrap_or("").trim();
        let search_like = (!search.is_empty()).then(|| format!("%{search}%"));
        let offset = (page - 1) * page_size;
        let result: sqlx::Result<(Vec<Value>, i64)> = async {
            let total: i64 = sqlx::query_scalar(
                "SELECT COUNT(*)::bigint FROM providerConnections WHERE ($1::text IS NULL OR provider = $1) AND ($2::text IS NULL OR name LIKE $2 OR email LIKE $2 OR provider LIKE $2)",
            )
            .bind(provider_filter)
            .bind(&search_like)
            .fetch_one(&s.db)
            .await?;
            let ids: Vec<String> = sqlx::query_scalar(
                "SELECT id FROM providerConnections WHERE ($1::text IS NULL OR provider = $1) AND ($2::text IS NULL OR name LIKE $2 OR email LIKE $2 OR provider LIKE $2) ORDER BY priority, createdAt LIMIT $3 OFFSET $4",
            )
            .bind(provider_filter)
            .bind(&search_like)
            .bind(page_size)
            .bind(offset)
            .fetch_all(&s.db)
            .await?;
            let mut conns = Vec::with_capacity(ids.len());
            for id in ids {
                let v = connection(&s.db, &id)
                    .await?
                    .ok_or(sqlx::Error::RowNotFound)?;
                let v = redact(v);
                conns.push(if lite { lite_connection(&v) } else { v });
            }
            Ok((conns, total))
        }
        .await;
        return match result {
            Ok((connections, total)) => Json(json!({
                "connections": connections,
                "total": total,
                "page": page,
                "pageSize": page_size,
            }))
            .into_response(),
            Err(_) => err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to fetch providers",
            ),
        };
    }

    let result: sqlx::Result<Vec<Value>> = async {
        let ids: Vec<String> = sqlx::query_scalar(
            "SELECT id FROM providerConnections WHERE ($1::text IS NULL OR provider = $1) ORDER BY priority, createdAt",
        )
        .bind(provider_filter)
        .fetch_all(&s.db)
        .await?;
        let mut conns = Vec::with_capacity(ids.len());
        for id in ids {
            let v = connection(&s.db, &id)
                .await?
                .ok_or(sqlx::Error::RowNotFound)?;
            let v = redact(v);
            conns.push(if lite { lite_connection(&v) } else { v });
        }
        Ok(conns)
    }
    .await;
    match result {
        Ok(v) if q.get("include").is_some_and(|i| i == "models") => {
            Json(json!({"connections":v,"liveModels":crate::services::model_sync::live_models_by_provider(&s.db).await})).into_response()
        }
        Ok(v) => Json(json!({"connections":v})).into_response(),
        Err(_) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to fetch providers",
        ),
    }
}

async fn bulk_toggle_connections(State(s): State<AppState>, Json(body): Json<Value>) -> Response {
    let Some(provider) = body["provider"].as_str().filter(|s| !s.is_empty()) else {
        return err(
            StatusCode::BAD_REQUEST,
            "provider and authTypes are required",
        );
    };
    let Some(auth_types) = body["authTypes"].as_array().filter(|a| !a.is_empty()) else {
        return err(
            StatusCode::BAD_REQUEST,
            "provider and authTypes are required",
        );
    };
    let is_active: i64 = if body["isActive"].as_bool().unwrap_or(false) {
        1
    } else {
        0
    };
    let types: Vec<&str> = auth_types.iter().filter_map(Value::as_str).collect();
    if types.is_empty() {
        return err(
            StatusCode::BAD_REQUEST,
            "provider and authTypes are required",
        );
    }
    let now = crate::db::now_iso();
    let mut updated = 0usize;
    for at in types {
        match sqlx::query(
            "UPDATE providerConnections SET isActive = $1, updatedAt = $2 WHERE provider = $3 AND authType = $4",
        )
        .bind(is_active)
        .bind(&now)
        .bind(provider)
        .bind(at)
        .execute(&s.db)
        .await
        {
            Ok(res) => updated += res.rows_affected() as usize,
            Err(_) => {
                return err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to update connections",
                );
            }
        }
    }
    Json(json!({ "updated": updated })).into_response()
}
async fn create_connection(State(s): State<AppState>, Json(body): Json<Value>) -> Response {
    let Some(provider) = body["provider"].as_str().filter(|v| !v.is_empty()) else {
        return err(StatusCode::BAD_REQUEST, "Invalid provider");
    };
    let existing_node = match node(&s.db, provider).await {
        Ok(v) => v,
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to create connection",
            );
        }
    };
    if existing_node.is_none() && !crate::providers::all().iter().any(|p| p.id == provider) {
        return err(StatusCode::BAD_REQUEST, "Invalid provider");
    }
    let key = body["apiKey"].as_str().unwrap_or("");
    if key.is_empty() && provider != "ollama-local" {
        return err(StatusCode::BAD_REQUEST, "API Key is required");
    }
    let name = if let Some(n) = body["name"]
        .as_str()
        .or_else(|| body["displayName"].as_str())
        .filter(|s| !s.trim().is_empty())
    {
        n.to_owned()
    } else if body["autoAllocateName"] == true {
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*)::bigint FROM providerConnections WHERE provider = $1",
        )
        .bind(provider)
        .fetch_one(&s.db)
        .await
        .unwrap_or(0);
        format!("Account {}", count + 1)
    } else {
        return err(StatusCode::BAD_REQUEST, "Name is required");
    };
    let dup: Option<i32> = sqlx::query_scalar(
        "SELECT 1 FROM providerConnections WHERE provider = $1 AND lower(name) = lower($2)",
    )
    .bind(provider)
    .bind(&name)
    .fetch_optional(&s.db)
    .await
    .ok()
    .flatten();
    if dup.is_some() {
        return err(StatusCode::CONFLICT, "Connection name already exists");
    }
    if body["connectionProxyEnabled"] == true
        && body["connectionProxyUrl"]
            .as_str()
            .is_none_or(|s| s.trim().is_empty())
    {
        return err(
            StatusCode::BAD_REQUEST,
            "Connection proxy URL is required when connection proxy is enabled",
        );
    }
    let mut specific = body["providerSpecificData"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    if let Some(pid) = body["proxyPoolId"]
        .as_str()
        .map(str::trim)
        .filter(|v| !v.is_empty() && *v != "__none__")
    {
        let exists = sqlx::query_scalar::<_, i32>("SELECT 1 FROM proxyPools WHERE id = $1")
            .bind(pid)
            .fetch_optional(&s.db)
            .await
            .ok()
            .flatten()
            .is_some();
        if !exists {
            return err(StatusCode::BAD_REQUEST, "Proxy pool not found");
        }
        specific.insert("proxyPoolId".into(), json!(pid));
    }
    if let Some(n) = existing_node {
        for k in ["prefix", "apiType", "baseUrl"] {
            if let Some(v) = n.get(k) {
                specific.insert(k.into(), v.clone());
            }
        }
        specific.insert("nodeName".into(), n["name"].clone());
    }
    specific.insert(
        "connectionProxyEnabled".into(),
        json!(body["connectionProxyEnabled"] == true),
    );
    specific.insert(
        "connectionProxyUrl".into(),
        json!(body["connectionProxyUrl"].as_str().unwrap_or("").trim()),
    );
    specific.insert(
        "connectionNoProxy".into(),
        json!(body["connectionNoProxy"].as_str().unwrap_or("").trim()),
    );
    let mut data = json!({"apiKey":key,"defaultModel":body["defaultModel"],"globalPriority":body["globalPriority"],"testStatus":body["testStatus"].as_str().unwrap_or("unknown"),"providerSpecificData":specific});
    crate::crypto::encrypt_fields(&mut data);
    let id = crate::server::uuid_like();
    let now = crate::db::now_iso();
    if sqlx::query(
        "INSERT INTO providerConnections(id, provider, authType, name, priority, isActive, data, createdAt, updatedAt) VALUES($1, $2, 'apikey', $3, $4, 1, $5, $6, $6)",
    )
    .bind(&id)
    .bind(provider)
    .bind(&name)
    .bind(body["priority"].as_i64().unwrap_or(1))
    .bind(data.to_string())
    .bind(&now)
    .execute(&s.db)
    .await
    .is_err()
    {
        return err(StatusCode::INTERNAL_SERVER_ERROR, "Failed to create connection");
    }
    match connection(&s.db, &id).await {
        Ok(Some(v)) => (StatusCode::CREATED, Json(json!({"connection":redact(v)}))).into_response(),
        _ => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to create connection",
        ),
    }
}
async fn update_connection(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let mut v = match connection(&s.db, &id).await {
        Ok(Some(v)) => v,
        Ok(None) => return err(StatusCode::NOT_FOUND, "Connection not found"),
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to update connection",
            );
        }
    };
    if body["connectionProxyEnabled"] == true
        && body["connectionProxyUrl"]
            .as_str()
            .is_none_or(|s| s.trim().is_empty())
    {
        return err(
            StatusCode::BAD_REQUEST,
            "Connection proxy URL is required when connection proxy is enabled",
        );
    }
    let mut spec_updates = serde_json::Map::new();
    if let Some(pid_val) = body.get("proxyPoolId") {
        let pid = pid_val.as_str().map(str::trim).unwrap_or("");
        if pid.is_empty() || pid == "__none__" {
            spec_updates.insert("proxyPoolId".into(), Value::Null);
        } else {
            let exists = sqlx::query_scalar::<_, i32>("SELECT 1 FROM proxyPools WHERE id = $1")
                .bind(pid)
                .fetch_optional(&s.db)
                .await
                .ok()
                .flatten()
                .is_some();
            if !exists {
                return err(StatusCode::BAD_REQUEST, "Proxy pool not found");
            }
            spec_updates.insert("proxyPoolId".into(), json!(pid));
        }
    }
    if let Some(en) = body.get("connectionProxyEnabled") {
        spec_updates.insert("connectionProxyEnabled".into(), json!(en == &json!(true)));
    }
    if let Some(u) = body.get("connectionProxyUrl") {
        spec_updates.insert(
            "connectionProxyUrl".into(),
            json!(u.as_str().unwrap_or("").trim()),
        );
    }
    if let Some(np) = body.get("connectionNoProxy") {
        spec_updates.insert(
            "connectionNoProxy".into(),
            json!(np.as_str().unwrap_or("").trim()),
        );
    }
    for key in [
        "name",
        "priority",
        "isActive",
        "globalPriority",
        "defaultModel",
        "apiKey",
        "testStatus",
        "lastError",
        "lastErrorAt",
    ] {
        if let Some(x) = body.get(key) {
            v[key] = x.clone()
        }
    }
    if let Some(spec) = body.get("providerSpecificData").and_then(Value::as_object) {
        if !v["providerSpecificData"].is_object() {
            v["providerSpecificData"] = json!({})
        }
        v["providerSpecificData"]
            .as_object_mut()
            .unwrap()
            .extend(spec.clone());
    }
    if !spec_updates.is_empty() {
        if !v["providerSpecificData"].is_object() {
            v["providerSpecificData"] = json!({})
        }
        if let Some(obj) = v["providerSpecificData"].as_object_mut() {
            for (k, val) in spec_updates {
                if val.is_null() {
                    obj.remove(&k);
                } else {
                    obj.insert(k, val);
                }
            }
        }
    }
    let mut data = v.clone();
    if let Some(o) = data.as_object_mut() {
        for k in [
            "id",
            "provider",
            "authType",
            "name",
            "email",
            "priority",
            "isActive",
            "createdAt",
            "updatedAt",
        ] {
            o.remove(k);
        }
    }
    let now = crate::db::now_iso();
    let is_active: i64 = if v["isActive"].as_bool().unwrap_or(true) { 1 } else { 0 };
    if sqlx::query(
        "UPDATE providerConnections SET name = $1, priority = $2, isActive = $3, data = $4, updatedAt = $5 WHERE id = $6",
    )
    .bind(v["name"].as_str())
    .bind(v["priority"].as_i64())
    .bind(is_active)
    .bind(data.to_string())
    .bind(&now)
    .bind(&id)
    .execute(&s.db)
    .await
    .is_err()
    {
        return err(StatusCode::INTERNAL_SERVER_ERROR, "Failed to update connection");
    }
    match connection(&s.db, &id).await {
        Ok(Some(v)) => Json(json!({"connection":redact(v)})).into_response(),
        _ => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to update connection",
        ),
    }
}
async fn delete_connection(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    match sqlx::query("DELETE FROM providerConnections WHERE id = $1")
        .bind(&id)
        .execute(&s.db)
        .await
    {
        Ok(res) if res.rows_affected() == 0 => err(StatusCode::NOT_FOUND, "Connection not found"),
        Ok(_) => Json(json!({"success":true})).into_response(),
        Err(_) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to delete connection",
        ),
    }
}
pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/providers",
            get(list_connections)
                .post(create_connection)
                .patch(bulk_toggle_connections),
        )
        .route(
            "/api/providers/{id}",
            get(get_connection)
                .put(update_connection)
                .delete(delete_connection),
        )
        .route("/api/providers/{id}/models", get(provider_models).post(refresh_provider_models))
        .route(
            "/api/providers/{id}/overrides",
            get(get_overrides).put(put_overrides),
        )
        .route("/api/providers/{id}/test", post(test_connection))
        .route("/api/providers/{id}/test-models", post(test_provider_models))
        .route("/api/providers/bulk-proxy", post(bulk_proxy))
        .route("/api/providers/client", get(client_connections))
        .route("/api/providers/kilo/free-models", get(kilo_free_models))
        .route("/api/providers/suggested-models", get(suggested_models))
        .route("/api/providers/test-batch", post(test_batch))
        .route("/api/providers/test-batch/stop", post(test_batch_stop))
        .route("/api/providers/validate", post(validate_provider))
        .route(
            "/api/providers/web-login",
            get(web_login_get)
                .post(web_login_post)
                .delete(web_login_delete),
        )
        .route("/api/provider-nodes", get(list_nodes).post(create_node))
        .route(
            "/api/provider-nodes/{id}",
            axum::routing::put(update_node).delete(delete_node),
        )
        .route("/api/provider-nodes/validate", post(validate_node))
}

async fn validate_node(Json(body): Json<Value>) -> Response {
    let (Some(base), Some(key)) = (
        body["baseUrl"].as_str().filter(|s| !s.is_empty()),
        body["apiKey"].as_str().filter(|s| !s.is_empty()),
    ) else {
        return err(StatusCode::BAD_REQUEST, "Base URL and API key required");
    };
    let Ok(url) = reqwest::Url::parse(base) else {
        return err(StatusCode::BAD_REQUEST, "Invalid URL format");
    };
    let Some(host) = url.host_str() else {
        return err(StatusCode::BAD_REQUEST, "Invalid URL format");
    };
    if !["http", "https"].contains(&url.scheme())
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return err(StatusCode::BAD_REQUEST, "URL not allowed");
    }
    let port = url.port_or_known_default().unwrap_or(443);
    let Ok(addrs) = tokio::net::lookup_host((host, port)).await else {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"valid":false,"error":"DNS lookup failed - invalid domain or network issue"}))).into_response();
    };
    let addrs: Vec<_> = addrs.collect();
    if addrs.is_empty() || addrs.iter().any(|a| !crate::ssrf::public_address(a.ip())) {
        return err(StatusCode::BAD_REQUEST, "URL not allowed");
    }
    let Ok(client) = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .resolve_to_addrs(host, &addrs)
        .build()
    else {
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Network connection failed - check URL and network connectivity",
        );
    };
    let kind = body["type"].as_str().unwrap_or("");
    let model = body["modelId"].as_str().unwrap_or("");
    let mut base = base.trim().trim_end_matches('/').to_string();
    if kind == "anthropic-compatible" {
        base = base.strip_suffix("/messages").unwrap_or(&base).to_string();
    }
    if kind == "custom-embedding" && model.trim().is_empty() {
        return Json(json!({"valid":false,"error":"Model ID required for embedding validation"}))
            .into_response();
    }
    let endpoint = if kind == "custom-embedding" {
        "embeddings"
    } else {
        "models"
    };
    let mut request = if endpoint == "models" {
        client.get(format!("{base}/{endpoint}"))
    } else {
        client
            .post(format!("{base}/{endpoint}"))
            .header("content-type", "application/json")
            .body(json!({"model":model.trim(),"input":"ping"}).to_string())
    };
    request = request.bearer_auth(key);
    if kind == "anthropic-compatible" {
        request = request
            .header("x-api-key", key)
            .header("anthropic-version", "2023-06-01");
    }
    let Ok(res) = request.send().await else {
        return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"valid":false,"error":"Network connection failed - check URL and network connectivity"}))).into_response();
    };
    let status = res.status().as_u16();
    if res.status().is_success() {
        if endpoint == "embeddings" {
            let data: Value = res
                .text()
                .await
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or(Value::Null);
            return Json(json!({"valid":true,"method":"embeddings","dimensions":data["data"][0]["embedding"].as_array().map(Vec::len)})).into_response();
        }
        return Json(json!({"valid":true})).into_response();
    }
    if status == 401 || status == 403 {
        return Json(json!({"valid":false,"error":"API key unauthorized"})).into_response();
    }
    if endpoint == "embeddings" {
        let text = res.text().await.unwrap_or_default();
        let suffix: String = text.chars().take(200).collect();
        return Json(json!({"valid":false,"method":"embeddings","error":format!("Embeddings request failed ({status}){}", if suffix.is_empty() { String::new() } else { format!(": {suffix}") })})).into_response();
    }
    if !model.is_empty() {
        let mut request = client
            .post(format!("{base}/chat/completions"))
            .bearer_auth(key)
            .header("content-type", "application/json")
            .body(
                json!({"model":model,"messages":[{"role":"user","content":"ping"}],"max_tokens":1})
                    .to_string(),
            );
        if kind == "anthropic-compatible" {
            request = request
                .header("x-api-key", key)
                .header("anthropic-version", "2023-06-01");
        }
        let Ok(res) = request.send().await else {
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"valid":false,"error":"Network connection failed - check URL and network connectivity"}))).into_response();
        };
        let status = res.status().as_u16();
        if res.status().is_success() {
            return Json(json!({"valid":true,"method":"chat"})).into_response();
        }
        let message = match status {
            401 | 403 => "API key unauthorized".to_string(),
            400 => "Invalid model or bad request".to_string(),
            404 => "Chat endpoint not found".to_string(),
            500..=599 => "Server error - try again later".to_string(),
            _ => format!("Chat request failed ({status})"),
        };
        return Json(json!({"valid":false,"error":message,"method":"chat"})).into_response();
    }
    let message = match status {
        404 => "/models endpoint not found - try chat validation with model ID".to_string(),
        500..=599 => "Server error - try again later".to_string(),
        _ => format!("Unexpected response ({status})"),
    };
    Json(json!({"valid":false,"error":message})).into_response()
}

fn canonical_provider_id(id: &str) -> String {
    crate::providers::lookup(id)
        .map(|p| p.id.clone())
        .unwrap_or_else(|| id.to_string())
}

async fn provider_models(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    list_provider_models(s, id, false).await
}

async fn refresh_provider_models(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    list_provider_models(s, id, true).await
}

async fn list_provider_models(s: AppState, id: String, force: bool) -> Response {
    let conn = match connection(&s.db, &id).await {
        Ok(Some(c)) => c,
        Ok(None) => return err(StatusCode::NOT_FOUND, "Connection not found"),
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to fetch connection",
            );
        }
    };
    let provider = conn["provider"].as_str().unwrap_or("");
    let live_catalog = crate::services::model_sync::supports_live_catalog(provider);
    if conn["isActive"] == false || (force && !live_catalog) {
        return err(StatusCode::BAD_REQUEST, "No active catalog for this account");
    }
    let psd = &conn["providerSpecificData"];
    if provider.starts_with("openai-compatible-") || provider.starts_with("anthropic-compatible-")
    {
        if let Some(base) = psd["baseUrl"].as_str().filter(|s| !s.is_empty()) {
            let url = format!("{}/models", base.trim_end_matches('/'));
            let client = reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(10))
                .build()
                .unwrap_or_default();
            let mut req = client.get(&url);
            if let Some(key) = conn["apiKey"].as_str().filter(|s| !s.is_empty()) {
                req = if provider.starts_with("anthropic-compatible-") {
                    req.header("x-api-key", key)
                        .header("anthropic-version", "2023-06-01")
                } else {
                    req.bearer_auth(key)
                };
            }
            if let Ok(resp) = req.send().await
                && resp.status().is_success()
                && let Ok(text) = resp.text().await
                && let Ok(parsed) = serde_json::from_str::<Value>(&text)
            {
                let list = parsed["data"]
                    .as_array()
                    .or_else(|| parsed["models"].as_array())
                    .or_else(|| parsed.as_array())
                    .cloned()
                    .unwrap_or_default();
                return Json(json!({ "provider": provider, "models": list })).into_response();
            }
        }
        return Json(json!({ "provider": provider, "models": [] })).into_response();
    }

    let mut warning = None;
    if live_catalog {
        let mut entry = crate::services::model_sync::provider_catalog(&s.db, provider, force).await;
        if entry["models"].as_array().is_some_and(|m| !m.is_empty()) {
            if crate::services::model_sync::prefixes_ids(provider) {
                for m in entry["models"].as_array_mut().into_iter().flatten() {
                    m["id"] = json!(format!("{provider}/{}", m["id"].as_str().unwrap_or("")));
                }
            }
            return Json(json!({
                "provider": provider,
                "connectionId": id,
                "models": entry["models"],
                "syncedAt": entry["syncedAt"],
                "unsaved": entry["unsaved"],
                "warning": entry["warning"],
            }))
            .into_response();
        }
        warning = entry["warning"].as_str().map(str::to_owned);
    }
    let models: Vec<Value> = crate::providers::lookup(provider)
        .map(|p| {
            p.models
                .iter()
                .map(|m| {
                    let mut v = json!({
                        "id": m.id,
                        "name": m.name.as_deref().unwrap_or(&m.id),
                    });
                    if provider == "minimax" {
                        let caps = crate::services::capabilities::get_capabilities_for_model(
                            Some("minimax"),
                            &m.id,
                            Some("minimax"),
                        );
                        if caps.max_output > 0 {
                            v["maxOutputTokens"] = json!(caps.max_output);
                        }
                    }
                    v
                })
                .collect()
        })
        .unwrap_or_default();
    let mut out = json!({ "provider": provider, "models": models });
    if let Some(warning) = warning {
        out["warning"] = json!(format!("{warning} Showing the built-in list."));
    }
    Json(out).into_response()
}

pub(crate) async fn live_models(provider: &str, conn: &Value, force: bool) -> Option<Vec<Value>> {
    use crate::services::{clinepass_models, copilot_models, cursor_models, grok_cli_models, kimchi_models, kiro_models, minimax_models, qoder_models};
    let client = reqwest::Client::builder().timeout(std::time::Duration::from_secs(5)).build().ok()?;
    let psd = &conn["providerSpecificData"];
    let access = conn["accessToken"].as_str().filter(|s| !s.is_empty()).unwrap_or("");
    let api_key = conn["apiKey"].as_str().filter(|s| !s.is_empty()).unwrap_or("");
    let token = if access.is_empty() { api_key } else { access };
    match provider {
        "zed" => {
            let user = psd["userId"].as_str().or_else(|| conn["userId"].as_str())?;
            if access.is_empty() { return None; }
            let auth = format!("{user} {access}");
            let system = psd["systemId"].as_str().unwrap_or("");
            let mut org = psd["organizationId"].as_str().or_else(|| psd["defaultOrganizationId"].as_str()).unwrap_or("").to_owned();
            if org.is_empty() {
                let user: Value = serde_json::from_str(&client.get("https://cloud.zed.dev/client/users/me").header("Authorization", &auth).header("x-zed-system-id", system).send().await.ok()?.error_for_status().ok()?.text().await.ok()?).ok()?;
                org = user["default_organization_id"].as_str().or_else(|| user["defaultOrganizationId"].as_str()).or_else(|| user["organizations"][0]["id"].as_str()).unwrap_or("").to_owned();
            }
            if org.is_empty() { return None; }
            let response: Value = serde_json::from_str(&client.post("https://cloud.zed.dev/client/llm_tokens").header("Authorization", auth).header("x-zed-system-id", system).header("content-type", "application/json").body(json!({"organization_id":org}).to_string()).send().await.ok()?.error_for_status().ok()?.text().await.ok()?).ok()?;
            let token = response["token"].as_str().or_else(|| response["token"][0].as_str()).or_else(|| response["token"]["value"].as_str())?;
            let payload: Value = serde_json::from_str(&client.get("https://cloud.zed.dev/models").bearer_auth(token).header("x-zed-client-supports-x-ai", "true").send().await.ok()?.error_for_status().ok()?.text().await.ok()?).ok()?;
            Some(payload["models"].as_array()?.iter().filter(|m| m["is_disabled"] != true).filter_map(|m| {
                let id = m["id"].as_str().or_else(|| m["id"][0].as_str()).or_else(|| m["id"]["id"].as_str())?;
                Some(json!({"id":id}))
            }).collect())
        }
        "nous" => {
            let response = client.get(crate::services::nous::NOUS_MODELS_URL).send().await.ok()?;
            if !response.status().is_success() { return None; }
            let payload = serde_json::from_str::<Value>(&response.text().await.ok()?).ok()?;
            Some(crate::services::nous::normalize_nous_models(&payload))
        }
        "qoder" | "qoder-cn" => {
            let catalog = qoder_models::resolve_qoder_models(conn, force, Some(qoder_models::qoder_region_of(Some(provider)))).await?;
            Some(if force { catalog.models } else { qoder_models::routable_qoder_models_from_catalog(&catalog) })
        }
        "cursor" => cursor_models::resolve_cursor_models(&client, conn, force).await?["models"].as_array().cloned(),
        "cline" | "clinepass" => clinepass_models::resolve_cline_models(&client, token, access.is_empty(), provider == "clinepass").await,
        "kiro" => kiro_models::resolve_kiro_models_with_auth(
            &client,
            psd["profileArn"].as_str().unwrap_or(""),
            token,
            conn["id"].as_str().unwrap_or(token),
            None,
            psd["authMethod"].as_str(),
        )
        .await,
        "minimax" => minimax_models::resolve_minimax_models(&client, api_key).await,
        "grok-cli" => grok_cli_models::resolve_grok_cli_models(&client, access, None, conn["email"].as_str(), psd["userId"].as_str()).await,
        "github" => copilot_models::resolve_copilot_models(&client, psd["copilotToken"].as_str().unwrap_or(token), None).await,
        "kimchi" => kimchi_models::resolve_kimchi_models(&client, psd["endpoint"].as_str(), token).await,
        _ => None,
    }
}

#[cfg(test)]
mod live_catalog_tests {
    use super::*;

    #[tokio::test]
    async fn missing_credentials_fall_back_for_each_catalog() {
        for provider in ["qoder", "qoder-cn", "cursor", "cline", "clinepass", "kiro", "grok-cli", "github", "kimchi"] {
            let conn = json!({"provider": provider});
            assert!(live_models(provider, &conn, false).await.is_none(), "{provider}");
            assert!(live_models(provider, &conn, true).await.is_none(), "{provider}");
        }
    }
}

async fn read_provider_overrides(db: &PgPool) -> Map<String, Value> {
    crate::db::kv_get(db, "settings", "providerOverrides")
        .await
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str::<Map<String, Value>>(&raw).ok())
        .unwrap_or_default()
}

fn normalize_override(body: &Value) -> Result<Option<Value>, &'static str> {
    let Some(raw_headers) = body.get("headers") else {
        return Ok(None);
    };
    if raw_headers.is_null() {
        return Ok(None);
    }
    let Some(obj) = raw_headers.as_object() else {
        return Err("headers must be an object");
    };
    let blocked = [
        "host",
        "content-length",
        "content-type",
        "connection",
        "transfer-encoding",
        "authorization",
        "cookie",
    ];
    let mut clean = Map::new();
    for (name, val) in obj {
        let Some(s) = val.as_str() else {
            if val.is_null() {
                continue;
            }
            return Err("Invalid header value");
        };
        if s.is_empty() {
            continue;
        }
        if !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || name.is_empty()
        {
            return Err("Invalid header name");
        }
        if s.contains('\r') || s.contains('\n') || s.len() > 8192 {
            return Err("Invalid header value");
        }
        if blocked.contains(&name.to_ascii_lowercase().as_str()) {
            return Err("Header cannot be overridden");
        }
        clean.insert(name.clone(), json!(s));
    }
    if clean.len() > 20 {
        return Err("Too many headers (max 20)");
    }
    Ok((!clean.is_empty()).then(|| json!({ "headers": clean })))
}

async fn get_overrides(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    let canonical = canonical_provider_id(&id);
    let all = read_provider_overrides(&s.db).await;
    let headers = all
        .get(&canonical)
        .and_then(|v| v.get("headers"))
        .cloned()
        .unwrap_or_else(|| json!({}));
    Json(json!({ "headers": headers, "builtinHeaders": {} })).into_response()
}

async fn put_overrides(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let canonical = canonical_provider_id(&id);
    let normalized = match normalize_override(&body) {
        Ok(v) => v,
        Err(msg) => return err(StatusCode::BAD_REQUEST, msg),
    };
    let mut all = read_provider_overrides(&s.db).await;
    if let Some(ref ov) = normalized {
        all.insert(canonical.clone(), ov.clone());
    } else {
        all.remove(&canonical);
    }
    match crate::db::kv_set(
        &s.db,
        "settings",
        "providerOverrides",
        &Value::Object(all).to_string(),
    )
    .await
    {
        Ok(()) => Json(json!({
            "headers": normalized.and_then(|v| v.get("headers").cloned()).unwrap_or_else(|| json!({})),
            "builtinHeaders": {}
        }))
        .into_response(),
        Err(_) => err(StatusCode::INTERNAL_SERVER_ERROR, "Failed to save overrides"),
    }
}

async fn run_connection_test(conn: &Value, model_override: Option<&str>) -> (bool, Option<String>, &'static str) {
    let provider = conn["provider"].as_str().unwrap_or("");
    let model = model_override
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| conn["defaultModel"].as_str().filter(|s| !s.is_empty()).map(str::to_string))
        .or_else(|| {
            crate::providers::lookup(provider)
                .and_then(|p| p.models.first().map(|m| m.id.clone()))
        })
        .unwrap_or_else(|| "gpt-4o-mini".to_string());
    let api_key = conn["apiKey"].as_str().map(str::to_owned);
    let access_token = conn["accessToken"].as_str().map(str::to_owned);
    let psd = conn["providerSpecificData"].clone();
    let base_url = psd["baseUrl"].as_str().map(str::to_owned);
    if api_key.as_deref().unwrap_or("").is_empty()
        && access_token.as_deref().unwrap_or("").is_empty()
        && provider != "ollama-local"
    {
        return (false, Some("Missing credentials".to_string()), "auth");
    }
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .unwrap_or_default();
    if provider == "google-ai-plan" && conn["authType"].as_str() == Some("oauth") {
        let tok = access_token.as_deref().unwrap_or("");
        return match client
            .get("https://generativelanguage.googleapis.com/v1alpha/models/gemini-4-hydrogen:getUsagePerUserQuota")
            .bearer_auth(tok)
            .header("Accept", "application/json")
            .header("User-Agent", crate::oauth::google_ai_plan::GOOGLE_AI_PLAN_USER_AGENT)
            .send()
            .await
        {
            Ok(r) if r.status().is_success() => (true, None, "ok"),
            Ok(r) if r.status().as_u16() == 400 => {
                let body = r
                    .bytes()
                    .await
                    .ok()
                    .map(|b| String::from_utf8_lossy(&b).to_ascii_lowercase())
                    .unwrap_or_default();
                if body.contains("not supported for per-user quota")
                    || body.contains("aren't supported for this request")
                    || body.contains("isn't supported for this request")
                {
                    (true, None, "ok")
                } else {
                    (false, Some("HTTP 400".to_string()), "upstream")
                }
            }
            Ok(r) if matches!(r.status().as_u16(), 401 | 403) => (false, Some("Authentication failed".to_string()), "auth"),
            Ok(r) => (false, Some(format!("HTTP {}", r.status().as_u16())), "upstream"),
            Err(e) => (false, Some(e.to_string()), "network"),
        };
    }
    if matches!(provider, "opencode-go" | "opencode-zen") && conn["authType"].as_str() == Some("oauth") {
        let tok = access_token.as_deref().unwrap_or("");
        return match client
            .get("https://opencode.ai/console/api/user")
            .bearer_auth(tok)
            .header("Accept", "application/json")
            .header("User-Agent", "opencode/1.18.31")
            .send()
            .await
        {
            Ok(r) if r.status().is_success() => (true, None, "ok"),
            Ok(r) if r.status().as_u16() == 400 => {
                let body = r
                    .bytes()
                    .await
                    .ok()
                    .map(|b| String::from_utf8_lossy(&b).to_ascii_lowercase())
                    .unwrap_or_default();
                if body.contains("not supported for per-user quota")
                    || body.contains("aren't supported for this request")
                    || body.contains("isn't supported for this request")
                {
                    (true, None, "ok")
                } else {
                    (false, Some("HTTP 400".to_string()), "upstream")
                }
            }
            Ok(r) if matches!(r.status().as_u16(), 401 | 403) => (false, Some("Authentication failed".to_string()), "auth"),
            Ok(r) => (false, Some(format!("HTTP {}", r.status().as_u16())), "upstream"),
            Err(e) => (false, Some(e.to_string()), "network"),
        };
    }
    if provider == "desearch" {
        let key = api_key
            .as_deref()
            .filter(|s| !s.is_empty())
            .or(access_token.as_deref())
            .unwrap_or("");
        let no_redirect = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(8))
            .build()
            .unwrap_or_else(|_| client.clone());
        return match no_redirect
            .get("https://api.desearch.ai/desearch/balance")
            .header("Authorization", key)
            .send()
            .await
        {
            Ok(r) if r.status().is_success() => (true, None, "ok"),
            Ok(r) if matches!(r.status().as_u16(), 401 | 403) => {
                (false, Some("Invalid API key".to_string()), "auth")
            }
            Ok(r) => (
                false,
                Some(format!("Unable to verify API key (Desearch returned {})", r.status().as_u16())),
                "upstream",
            ),
            Err(_) => (
                false,
                Some("Unable to reach Desearch to verify API key".to_string()),
                "network",
            ),
        };
    }
    if provider == "nous" && model_override.is_none() {
        let key = api_key.as_deref().filter(|s| !s.is_empty()).or(access_token.as_deref()).unwrap_or("");
        let (url, probe) = crate::services::nous::nous_api_key_probe(key);
        return match client.post(url).bearer_auth(key).header("Content-Type", "application/json").body(probe["body"].to_string()).send().await {
            Ok(response) if crate::services::nous::is_nous_api_key_accepted(response.status().as_u16()) => (true, None, "ok"),
            Ok(response) => (false, Some(crate::services::nous::nous_api_key_validation_error(response.status().as_u16())), "auth"),
            Err(e) => (false, Some(e.to_string()), "network"),
        };
    }
    if provider == "kimi" && conn["authType"].as_str() != Some("oauth") {
        let key = api_key.as_deref().filter(|s| !s.is_empty()).or(access_token.as_deref()).unwrap_or("");
        let req = if crate::services::kimi::is_kimi_platform_api_key(key) {
            client
                .get(crate::services::kimi::KIMI_PLATFORM_MODELS_URL)
                .bearer_auth(key)
        } else {
            client
                .post("https://api.kimi.com/coding/v1/messages")
                .header("x-api-key", key)
                .header("anthropic-version", "2023-06-01")
                .header("content-type", "application/json")
                .body(json!({
                    "model": crate::services::kimi::KIMI_VALIDATION_MODEL,
                    "max_tokens": 1,
                    "messages": [{"role": "user", "content": "test"}]
                }).to_string())
        };
        return match req.send().await {
            Ok(r) if crate::services::kimi::is_kimi_api_key_accepted(r.status().as_u16()) => (true, None, "ok"),
            Ok(_) => (false, Some("Invalid API key".to_string()), "auth"),
            Err(e) => (false, Some(e.to_string()), "network"),
        };
    }
    if let Some(identity) = crate::services::web_identity::probe(
        &client, provider, api_key.as_deref().or(access_token.as_deref()).unwrap_or("")
    ).await {
        return (identity.ok, identity.error, match identity.status {
            "valid" => "ok", "invalid" => "auth", _ => "unknown",
        });
    }
    let req = crate::executors::ExecutorRequest {
        provider: provider.to_string(),
        model,
        body: json!({
            "messages": [{"role": "user", "content": "ping"}],
            "max_tokens": 1,
            "stream": false
        }),
        stream: false,
        api_key,
        access_token,
        base_url,
        provider_specific_data: Some(psd),
        ..Default::default()
    };
    match crate::executors::execute(&client, req).await {
        Ok(resp) if resp.status().is_success() => (true, None, "ok"),
        Ok(resp) => {
            let status = resp.status().as_u16();
            let stage = match status {
                401 | 403 => "auth",
                400 | 404 | 422 => "model",
                429 => "rate_limit",
                _ => "upstream",
            };
            let text = resp.text().await.unwrap_or_default();
            let msg: String = text.chars().take(200).collect();
            (false, Some(if msg.is_empty() { format!("HTTP {status}") } else { msg }), stage)
        }
        Err(e) => (false, Some(e.to_string()), "network"),
    }
}

async fn test_connection(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    let conn = match connection(&s.db, &id).await {
        Ok(Some(c)) => c,
        Ok(None) => return err(StatusCode::NOT_FOUND, "Connection not found"),
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to fetch connection",
            );
        }
    };
    let (valid, error_msg, stage) = run_connection_test(&conn, None).await;
    if stage != "unknown"
        && let Ok(Some(raw)) =
            sqlx::query_scalar::<_, String>("SELECT data FROM providerConnections WHERE id = $1")
                .bind(&id)
                .fetch_optional(&s.db)
                .await
        && let Ok(mut data) = serde_json::from_str::<Value>(&raw)
    {
        data["testStatus"] = json!(if valid { "active" } else { "error" });
        data["lastError"] = error_msg.as_ref().map(|e| json!(e)).unwrap_or(Value::Null);
        let now = crate::db::now_iso();
        let _ = sqlx::query(
            "UPDATE providerConnections SET data = $1, updatedAt = $2 WHERE id = $3",
        )
        .bind(data.to_string())
        .bind(&now)
        .bind(&id)
        .execute(&s.db)
        .await;
    }
    Json(json!({
        "valid": valid,
        "error": error_msg,
        "stage": stage,
        "refreshed": false,
    }))
    .into_response()
}

async fn test_provider_models(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    let conn = match connection(&s.db, &id).await {
        Ok(Some(c)) => c,
        Ok(None) => return err(StatusCode::NOT_FOUND, "Connection not found"),
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to fetch connection",
            );
        }
    };
    let provider = conn["provider"].as_str().unwrap_or("");
    let models: Vec<(String, String)> = crate::providers::lookup(provider)
        .map(|p| {
            p.models
                .iter()
                .map(|m| (m.id.clone(), m.name.clone().unwrap_or_else(|| m.id.clone())))
                .collect()
        })
        .unwrap_or_default();
    if models.is_empty() {
        return err(
            StatusCode::BAD_REQUEST,
            "No models configured for this provider",
        );
    }
    let mut results = Vec::new();
    for (model_id, model_name) in models.into_iter().take(10) {
        let (ok, error_msg, stage) = run_connection_test(&conn, Some(&model_id)).await;
        results.push(json!({
            "modelId": model_id,
            "name": model_name,
            "ok": ok,
            "stage": stage,
            "error": error_msg,
        }));
    }
    Json(json!({
        "provider": provider,
        "connectionId": id,
        "results": results,
    }))
    .into_response()
}

async fn bulk_proxy(State(s): State<AppState>, Json(body): Json<Value>) -> Response {
    let Some(provider) = body["provider"].as_str().map(str::trim).filter(|s| !s.is_empty())
    else {
        return err(StatusCode::BAD_REQUEST, "provider is required");
    };
    let mode = body["mode"].as_str().unwrap_or("");
    let pool_ids: Option<Vec<String>> = match mode {
        "none" => None,
        "single" => {
            let Some(pid) = body["proxyPoolId"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return err(StatusCode::BAD_REQUEST, "proxyPoolId is required");
            };
            let exists = sqlx::query_scalar::<_, i32>("SELECT 1 FROM proxyPools WHERE id = $1")
                .bind(pid)
                .fetch_optional(&s.db)
                .await
                .ok()
                .flatten()
                .is_some();
            if !exists {
                return err(StatusCode::NOT_FOUND, "Proxy pool not found");
            }
            Some(vec![pid.to_string()])
        }
        "rotate" => {
            let Ok(ids) =
                sqlx::query_scalar::<_, String>("SELECT id FROM proxyPools WHERE isActive = 1")
                    .fetch_all(&s.db)
                    .await
            else {
                return err(StatusCode::INTERNAL_SERVER_ERROR, "Database error");
            };
            if ids.is_empty() {
                return err(StatusCode::BAD_REQUEST, "No active proxy pools available");
            }
            Some(ids)
        }
        _ => return err(StatusCode::BAD_REQUEST, "mode must be single, rotate or none"),
    };

    let result: sqlx::Result<usize> = async {
        let rows: Vec<(String, String)> =
            sqlx::query_as("SELECT id, data FROM providerConnections WHERE provider = $1")
                .bind(provider)
                .fetch_all(&s.db)
                .await?;
        let now = crate::db::now_iso();
        let mut updated = 0usize;
        for (cid, raw) in rows {
            let mut data: Value = serde_json::from_str(&raw).unwrap_or(json!({}));
            if data.get("providerSpecificData").and_then(Value::as_object).is_none() {
                data["providerSpecificData"] = json!({});
            }
            if let Some(ref ids) = pool_ids {
                data["providerSpecificData"]["proxyPoolId"] = json!(ids);
            } else if let Some(obj) = data["providerSpecificData"].as_object_mut() {
                obj.remove("proxyPoolId");
            }
            let res = sqlx::query(
                "UPDATE providerConnections SET data = $1, updatedAt = $2 WHERE id = $3",
            )
            .bind(data.to_string())
            .bind(&now)
            .bind(&cid)
            .execute(&s.db)
            .await?;
            updated += res.rows_affected() as usize;
        }
        Ok(updated)
    }
    .await;
    match result {
        Ok(updated) => Json(json!({ "updated": updated })).into_response(),
        Err(_) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to bulk assign proxy pool",
        ),
    }
}

fn sanitize_client_connection(c: &Value) -> Value {
    let mut safe = Map::new();
    for f in [
        "id",
        "provider",
        "authType",
        "name",
        "email",
        "displayName",
        "priority",
        "globalPriority",
        "isActive",
        "defaultModel",
        "testStatus",
        "lastError",
        "lastErrorAt",
        "errorCode",
        "expiresAt",
        "lastUsedAt",
        "consecutiveUseCount",
        "createdAt",
        "updatedAt",
    ] {
        if let Some(v) = c.get(f) {
            safe.insert(f.into(), v.clone());
        }
    }
    if let Some(psd) = c.get("providerSpecificData").and_then(Value::as_object) {
        let mut safe_psd = Map::new();
        for f in [
            "baseUrl",
            "azureEndpoint",
            "deployment",
            "deploymentMode",
            "enabledModels",
            "apiVersion",
            "accountId",
            "region",
            "projectId",
            "resourceUrl",
            "proxyPoolId",
            "connectionProxyEnabled",
            "connectionProxyUrl",
            "connectionNoProxy",
            "githubLogin",
            "githubName",
            "githubEmail",
            "githubUserId",
            "username",
            "firstName",
            "lastName",
            "authMethod",
            "authKind",
            "profileArn",
        ] {
            if let Some(v) = psd.get(f) {
                safe_psd.insert(f.into(), v.clone());
            }
        }
        safe.insert("providerSpecificData".into(), Value::Object(safe_psd));
    }
    Value::Object(safe)
}

async fn client_connections(
    State(s): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let provider = q.get("provider").map(String::as_str).unwrap_or("all");
    let account_status = q.get("accountStatus").map(String::as_str).unwrap_or("all");
    let page = q
        .get("page")
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|&p| p > 0)
        .unwrap_or(1);
    let page_size = q
        .get("pageSize")
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|&p| p > 0)
        .unwrap_or(20)
        .min(500);
    let Ok(ids) =
        sqlx::query_scalar::<_, String>("SELECT id FROM providerConnections ORDER BY priority, provider")
            .fetch_all(&s.db)
            .await
    else {
        return err(StatusCode::INTERNAL_SERVER_ERROR, "Database error");
    };
    let mut all_conns = Vec::new();
    for id in &ids {
        if let Ok(Some(c)) = connection(&s.db, id).await {
            let p = c["provider"].as_str().unwrap_or("");
            if USAGE_PROVIDERS.contains(&p)
                && (c["authType"] == "oauth" || USAGE_APIKEY_PROVIDERS.contains(&p))
            {
                all_conns.push(c);
            }
        }
    }
    let eligible_total = all_conns.len();
    let provider_filtered_total = all_conns.iter().filter(|c| provider == "all" || c["provider"].as_str() == Some(provider)).count();
    let mut provider_options: Vec<String> = all_conns
        .iter()
        .filter_map(|c| c["provider"].as_str().map(str::to_string))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    provider_options.sort();
    let filtered: Vec<Value> = all_conns
        .into_iter()
        .filter(|c| provider == "all" || c["provider"].as_str() == Some(provider))
        .filter(|c| match account_status {
            "active" => c["isActive"].as_bool().unwrap_or(true),
            "inactive" => !c["isActive"].as_bool().unwrap_or(true),
            _ => true,
        })
        .map(|c| sanitize_client_connection(&c))
        .collect();
    let total = filtered.len();
    let total_pages = (total / page_size + usize::from(total % page_size != 0)).max(1);
    let current_page = page.min(total_pages);
    let offset = (current_page - 1) * page_size;
    let page_connections: Vec<Value> = filtered.into_iter().skip(offset).take(page_size).collect();
    Json(json!({
        "connections": page_connections,
        "providerOptions": provider_options,
        "pagination": {
            "page": current_page,
            "pageSize": page_size,
            "total": total,
            "totalPages": total_pages,
        },
        "totals": {
            "eligibleConnections": eligible_total,
            "providerFilteredConnections": provider_filtered_total,
        }
    }))
    .into_response()
}

/// Upstream registry `features.usage` / `features.usageApikey` provider ids.
const USAGE_PROVIDERS: &[&str] = &[
    "antigravity", "claude", "codebuddy-cn", "codebuddy-intl", "codex", "commandcode", "cursor", "deepseek",
    "gemini-cli", "github", "glm-cn", "glm", "grok-cli", "groq", "kimi", "kiro", "minimax-cn",
    "minimax-code-global", "minimax-code", "minimax", "ollama", "opencode-go", "opencode-zen", "orcarouter",
    "qoder-cn", "qoder", "totu-ai", "trae", "vercel-ai-gateway", "xiaomi-mimo", "zed",
];
const USAGE_APIKEY_PROVIDERS: &[&str] = &[
    "codebuddy-cn", "codebuddy-intl", "commandcode", "deepseek", "glm-cn", "glm", "groq", "kimi", "kiro",
    "minimax-cn", "minimax", "ollama", "opencode-go", "opencode-zen", "orcarouter", "qoder-cn", "qoder",
    "totu-ai", "vercel-ai-gateway", "xiaomi-mimo",
];

fn kilo_cache() -> &'static Mutex<(Option<Vec<Value>>, Option<std::time::Instant>)> {
    static CACHE: OnceLock<Mutex<(Option<Vec<Value>>, Option<std::time::Instant>)>> =
        OnceLock::new();
    CACHE.get_or_init(|| Mutex::new((None, None)))
}

async fn kilo_free_models() -> Response {
    {
        let guard = kilo_cache().lock().unwrap();
        if let (Some(models), Some(at)) = (&guard.0, guard.1)
            && at.elapsed() < std::time::Duration::from_secs(3600)
        {
            return Json(json!({ "models": models, "cached": true })).into_response();
        }
    }
    let url = std::env::var("KILO_MODELS_URL")
        .unwrap_or_else(|_| "https://api.kilo.ai/api/gateway/models".to_string());
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .unwrap_or_default();
    match client
        .get(&url)
        .header("Accept", "application/json")
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => {
            let text = resp.text().await.unwrap_or_default();
            if let Ok(parsed) = serde_json::from_str::<Value>(&text)
                && let Some(arr) = parsed["data"].as_array()
            {
                let free: Vec<Value> = arr
                    .iter()
                    .filter(|m| m["isFree"].as_bool() == Some(true))
                    .map(|m| {
                        json!({
                            "id": m["id"],
                            "name": m["name"],
                            "isFree": true,
                            "context_length": m["context_length"].as_u64().unwrap_or(0),
                        })
                    })
                    .collect();
                let mut guard = kilo_cache().lock().unwrap();
                *guard = (Some(free.clone()), Some(std::time::Instant::now()));
                return Json(json!({ "models": free, "cached": false })).into_response();
            }
            (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "models": [], "error": "Invalid Kilo API response" })),
            )
                .into_response()
        }
        Ok(resp) => {
            let msg = format!("Failed to fetch Kilo models: Kilo API returned {}", resp.status().as_u16());
            let guard = kilo_cache().lock().unwrap();
            if let Some(ref cached) = guard.0 {
                return Json(json!({ "models": cached, "cached": true, "warning": msg }))
                    .into_response();
            }
            (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "models": [], "error": msg })),
            )
                .into_response()
        }
        Err(e) => {
            let msg = format!("Failed to fetch Kilo models: {e}");
            let guard = kilo_cache().lock().unwrap();
            if let Some(ref cached) = guard.0 {
                return Json(json!({ "models": cached, "cached": true, "warning": msg }))
                    .into_response();
            }
            (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "models": [], "error": msg })),
            )
                .into_response()
        }
    }
}

async fn suggested_models(Query(q): Query<HashMap<String, String>>) -> Response {
    let (Some(url), Some(filter_type)) = (
        q.get("url").filter(|s| !s.is_empty()),
        q.get("type").filter(|s| !s.is_empty()),
    ) else {
        return err(StatusCode::BAD_REQUEST, "Missing url or type");
    };
    let supported = [
        "openrouter-free",
        "opencode-free",
        "opencode-go",
        "mimo-free",
        "minimax-code",
        "airforce-free",
        "nous-free",
        "pricing",
    ];
    if !supported.contains(&filter_type.as_str()) {
        return err(StatusCode::BAD_REQUEST, "Unknown filter type");
    }
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .unwrap_or_default();
    let Ok(resp) = client.get(url).send().await else {
        return Json(json!({ "data": [] })).into_response();
    };
    if !resp.status().is_success() {
        return Json(json!({ "data": [] })).into_response();
    }
    let Ok(text) = resp.text().await else {
        return Json(json!({ "data": [] })).into_response();
    };
    let Ok(parsed) = serde_json::from_str::<Value>(&text) else {
        return Json(json!({ "data": [] })).into_response();
    };
    let raw_arr: Vec<Value> = parsed
        .get("data")
        .or_else(|| parsed.get("models"))
        .and_then(Value::as_array)
        .cloned()
        .or_else(|| parsed.as_array().cloned())
        .unwrap_or_else(|| {
            if parsed.is_object() {
                vec![parsed.clone()]
            } else {
                Vec::new()
            }
        });
    let data: Vec<Value> = match filter_type.as_str() {
        "nous-free" => crate::services::nous::normalize_nous_free_models(&parsed),
        "openrouter-free" => raw_arr
            .into_iter()
            .filter(|m| {
                m["pricing"]["prompt"].as_str() == Some("0")
                    && m["pricing"]["completion"].as_str() == Some("0")
                    && m["context_length"].as_u64().unwrap_or(0) >= 200_000
            })
            .map(|m| json!({ "id": m["id"], "name": m["name"], "contextLength": m["context_length"] }))
            .collect(),
        "opencode-free" => raw_arr
            .into_iter()
            .filter(|m| {
                let id = m["id"].as_str().unwrap_or("");
                (id.ends_with("-free") || id == "big-pickle") && id != "deepseek-v4-flash-free"
            })
            .map(|m| json!({ "id": m["id"], "name": m["id"] }))
            .collect(),
        "opencode-go" => raw_arr
            .into_iter()
            .filter(|m| m["id"].is_string())
            .map(|m| json!({ "id": m["id"], "name": m["id"] }))
            .collect(),
        "mimo-free" => raw_arr
            .into_iter()
            .filter(|m| {
                let id = m["id"].as_str().unwrap_or("");
                let name = m["name"].as_str().unwrap_or("").to_ascii_lowercase();
                id.starts_with("mimo") || name.contains("mimo")
            })
            .map(|m| json!({ "id": m["id"], "name": m["name"].as_str().or(m["id"].as_str()).unwrap_or("") }))
            .collect(),
        "pricing" => raw_arr
            .into_iter()
            .filter(|m| m["model_ratio"].as_f64() == Some(0.0) || m["model_ratio"].as_i64() == Some(0))
            .filter_map(|m| {
                let id = m["model_name"].as_str().or_else(|| m["id"].as_str())?;
                Some(json!({ "id": id, "name": id }))
            })
            .collect(),
        _ => raw_arr
            .into_iter()
            .filter_map(|m| {
                let id = m["id"].as_str()?;
                Some(json!({ "id": id, "name": m["name"].as_str().unwrap_or(id) }))
            })
            .collect(),
    };
    Json(json!({ "data": data })).into_response()
}

fn batch_jobs() -> &'static Mutex<HashMap<String, bool>> {
    static JOBS: OnceLock<Mutex<HashMap<String, bool>>> = OnceLock::new();
    JOBS.get_or_init(|| Mutex::new(HashMap::new()))
}

async fn test_batch_stop(Json(body): Json<Value>) -> Response {
    let Some(job_id) = body["jobId"].as_str().filter(|s| !s.is_empty()) else {
        return err(StatusCode::BAD_REQUEST, "jobId is required");
    };
    let mut jobs = batch_jobs().lock().unwrap();
    let found = if let Some(stopped) = jobs.get_mut(job_id) {
        *stopped = true;
        true
    } else {
        false
    };
    Json(json!({ "ok": true, "found": found })).into_response()
}

async fn test_batch(State(s): State<AppState>, Json(body): Json<Value>) -> Response {
    let Some(mode) = body["mode"].as_str().filter(|s| !s.is_empty()) else {
        return err(StatusCode::BAD_REQUEST, "mode is required");
    };
    if !matches!(
        mode,
        "provider" | "oauth" | "free" | "apikey" | "compatible" | "all"
    ) {
        return err(
            StatusCode::BAD_REQUEST,
            "Invalid mode. Use: provider, oauth, free, apikey, compatible, all",
        );
    }
    let provider_id = body["providerId"].as_str();
    let job_id = body["jobId"].as_str().map(str::to_string);
    let connections = {
        let Ok(ids) = sqlx::query_scalar::<_, String>(
            "SELECT id FROM providerConnections WHERE isActive = 1 ORDER BY priority",
        )
        .fetch_all(&s.db)
        .await
        else {
            return err(StatusCode::INTERNAL_SERVER_ERROR, "Database error");
        };
        let mut out = Vec::new();
        for id in ids {
            if let Ok(Some(c)) = connection(&s.db, &id).await {
                let p = c["provider"].as_str().unwrap_or("");
                let auth = c["authType"].as_str().unwrap_or("apikey");
                let keep = match mode {
                    "provider" => provider_id.is_some_and(|pid| pid == p),
                    "oauth" => auth == "oauth",
                    "apikey" => auth == "apikey",
                    "compatible" => {
                        p.starts_with("openai-compatible-")
                            || p.starts_with("anthropic-compatible-")
                    }
                    "free" => matches!(p, "kilo" | "opencode" | "openrouter"),
                    "all" => true,
                    _ => false,
                };
                if keep {
                    out.push(c);
                }
            }
        }
        out
    };

    if let Some(ref jid) = job_id {
        batch_jobs().lock().unwrap().insert(jid.clone(), false);
    }
    let mut results = Vec::new();
    let mut passed = 0usize;
    let mut failed = 0usize;
    let mut stopped = false;
    for conn in &connections {
        if let Some(ref jid) = job_id
            && batch_jobs().lock().unwrap().get(jid).copied().unwrap_or(false)
        {
            stopped = true;
            break;
        }
        let (valid, error_msg, stage) = run_connection_test(conn, None).await;
        if valid {
            passed += 1;
        } else {
            failed += 1;
        }
        results.push(json!({
            "connectionId": conn["id"],
            "provider": conn["provider"],
            "valid": valid,
            "stage": stage,
            "error": error_msg,
        }));
    }
    if let Some(ref jid) = job_id {
        batch_jobs().lock().unwrap().remove(jid);
    }
    Json(json!({
        "mode": mode,
        "providerId": provider_id,
        "results": results,
        "summary": { "total": results.len(), "passed": passed, "failed": failed },
        "stopped": stopped,
    }))
    .into_response()
}

async fn validate_provider(State(s): State<AppState>, Json(body): Json<Value>) -> Response {
    let Some(provider_raw) = body["provider"].as_str().filter(|s| !s.is_empty()) else {
        return err(StatusCode::BAD_REQUEST, "Provider is required");
    };
    let provider = canonical_provider_id(provider_raw);
    let api_key = body["apiKey"].as_str().unwrap_or("");
    let psd = &body["providerSpecificData"];
    let is_compatible = provider.starts_with("openai-compatible-")
        || provider.starts_with("anthropic-compatible-");
    if !is_compatible && crate::providers::lookup(&provider).is_none() {
        return err(StatusCode::BAD_REQUEST, "Invalid provider");
    }
    if api_key.is_empty() && provider != "ollama-local" {
        return err(StatusCode::BAD_REQUEST, "API Key is required");
    }
    let base_url = if is_compatible {
        node(&s.db, &provider)
            .await
            .ok()
            .flatten()
            .and_then(|n| n["baseUrl"].as_str().map(str::to_owned))
    } else {
        psd["baseUrl"].as_str().map(str::to_owned)
    };
    let model = crate::providers::lookup(&provider)
        .and_then(|p| p.models.first().map(|m| m.id.clone()))
        .unwrap_or_else(|| "gpt-4o-mini".to_string());
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(8))
        .build()
        .unwrap_or_default();
    if provider == "desearch" {
        let no_redirect = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(8))
            .build()
            .unwrap_or_default();
        return match no_redirect
            .get("https://api.desearch.ai/desearch/balance")
            .header("Authorization", api_key)
            .send()
            .await
        {
            Ok(r) if r.status().is_success() => Json(json!({ "valid": true, "status": r.status().as_u16() })).into_response(),
            Ok(r) if matches!(r.status().as_u16(), 401 | 403) => Json(json!({ "valid": false, "status": r.status().as_u16(), "error": "Invalid API key" })).into_response(),
            Ok(r) => Json(json!({
                "valid": false,
                "status": r.status().as_u16(),
                "error": format!("Unable to verify API key (Desearch returned {})", r.status().as_u16())
            })).into_response(),
            Err(_) => Json(json!({ "valid": false, "error": "Unable to reach Desearch to verify API key" })).into_response(),
        };
    }
    if provider == "nous" {
        let (url, probe) = crate::services::nous::nous_api_key_probe(api_key);
        return match client.post(url).bearer_auth(api_key).header("Content-Type", "application/json").body(probe["body"].to_string()).send().await {
            Ok(response) => {
                let status = response.status().as_u16();
                let valid = crate::services::nous::is_nous_api_key_accepted(status);
                if valid { Json(json!({"valid": true, "status": status})).into_response() }
                else { Json(json!({"valid": false, "status": status, "error": crate::services::nous::nous_api_key_validation_error(status)})).into_response() }
            }
            Err(e) => Json(json!({"valid": false, "error": e.to_string()})).into_response(),
        };
    }
    if provider == "kimi" {
        let req = if crate::services::kimi::is_kimi_platform_api_key(api_key) {
            client
                .get(crate::services::kimi::KIMI_PLATFORM_MODELS_URL)
                .bearer_auth(api_key)
        } else {
            client
                .post("https://api.kimi.com/coding/v1/messages")
                .header("x-api-key", api_key)
                .header("anthropic-version", "2023-06-01")
                .header("content-type", "application/json")
                .body(json!({
                    "model": crate::services::kimi::KIMI_VALIDATION_MODEL,
                    "max_tokens": 1,
                    "messages": [{"role": "user", "content": "test"}]
                }).to_string())
        };
        return match req.send().await {
            Ok(r) => {
                let status = r.status().as_u16();
                let valid = crate::services::kimi::is_kimi_api_key_accepted(status);
                if valid { Json(json!({"valid": true, "status": status})).into_response() }
                else { Json(json!({"valid": false, "status": status, "error": "Invalid API key"})).into_response() }
            }
            Err(e) => Json(json!({"valid": false, "error": e.to_string()})).into_response(),
        };
    }
    let req = crate::executors::ExecutorRequest {
        provider,
        model,
        body: json!({
            "messages": [{"role": "user", "content": "ping"}],
            "max_tokens": 1,
            "stream": false
        }),
        stream: false,
        api_key: Some(api_key.to_string()),
        access_token: None,
        base_url,
        provider_specific_data: Some(psd.clone()),
        ..Default::default()
    };
    match crate::executors::execute(&client, req).await {
        Ok(resp) => {
            let status = resp.status().as_u16();
            let valid = status != 401 && status != 403;
            Json(json!({ "valid": valid, "status": status })).into_response()
        }
        Err(e) => Json(json!({ "valid": false, "error": e.to_string() })).into_response(),
    }
}

async fn web_login_get(Query(q): Query<HashMap<String, String>>) -> Response {
    let Some(_provider) = q.get("provider").filter(|s| !s.is_empty()) else {
        return Json(json!({ "providers": [], "profiles": [] })).into_response();
    };
    err(StatusCode::NOT_FOUND, "No login session for this provider")
}

async fn web_login_post() -> Response {
    err(
        StatusCode::NOT_IMPLEMENTED,
        "Interactive browser web-login is not supported in this runtime",
    )
}

async fn web_login_delete(Query(q): Query<HashMap<String, String>>) -> Response {
    if q.get("provider").is_none_or(String::is_empty) {
        return err(StatusCode::BAD_REQUEST, "Provider is required");
    }
    Json(json!({ "ok": true, "cancelled": false })).into_response()
}

#[cfg(test)]
mod node_validation_tests {
    use super::*;
    use axum::{body::Body, http::Request};
    use std::sync::Arc;
    use tower::ServiceExt;

    #[tokio::test]
    async fn rejects_missing_and_private_targets() {
        let db = crate::db::test_pool().await;
        let state = AppState::new(
            db,
            Arc::new(crate::api::executor::HttpExecutor::with_client(reqwest::Client::new())),
            None,
        );
        let app = routes().with_state(state);
        for body in [
            json!({}),
            json!({"baseUrl":"http://127.0.0.1:1234","apiKey":"test"}),
        ] {
            let request = Request::post("/api/provider-nodes/validate")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap();
            assert_eq!(
                app.clone().oneshot(request).await.unwrap().status(),
                StatusCode::BAD_REQUEST
            );
        }
    }

    #[tokio::test]
    async fn provider_nodes_crud_lifecycle() {
        let db = crate::db::test_pool().await;
        let state = AppState::new(
            db,
            Arc::new(crate::api::executor::HttpExecutor::with_client(reqwest::Client::new())),
            None,
        );
        let app = routes().with_state(state);

        let res = app
            .clone()
            .oneshot(
                Request::post("/api/provider-nodes")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"name":"My Node","prefix":"my","type":"openai-compatible","apiType":"chat","baseUrl":"https://api.example.com/v1"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::CREATED);
        let created: Value = serde_json::from_slice(
            &axum::body::to_bytes(res.into_body(), 10000).await.unwrap(),
        )
        .unwrap();
        let id = created["node"]["id"].as_str().unwrap().to_string();
        assert!(id.starts_with("openai-compatible-chat-"));

        let res = app
            .clone()
            .oneshot(Request::get("/api/provider-nodes").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let listed: Value = serde_json::from_slice(
            &axum::body::to_bytes(res.into_body(), 10000).await.unwrap(),
        )
        .unwrap();
        assert_eq!(listed["nodes"].as_array().unwrap().len(), 1);
        assert_eq!(listed["nodes"][0]["id"], id);

        let res = app
            .clone()
            .oneshot(
                Request::put(format!("/api/provider-nodes/{id}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"name":"My Node 2","prefix":"my2","apiType":"responses","baseUrl":"https://api2.example.com/v1"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let updated: Value = serde_json::from_slice(
            &axum::body::to_bytes(res.into_body(), 10000).await.unwrap(),
        )
        .unwrap();
        assert_eq!(updated["node"]["name"], "My Node 2");
        assert_eq!(updated["node"]["prefix"], "my2");

        let res = app
            .oneshot(
                Request::delete(format!("/api/provider-nodes/{id}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let deleted: Value = serde_json::from_slice(
            &axum::body::to_bytes(res.into_body(), 10000).await.unwrap(),
        )
        .unwrap();
        assert_eq!(deleted["success"], true);
    }
}

async fn node(db: &PgPool, id: &str) -> sqlx::Result<Option<Value>> {
    let row: Option<(String, String, String, String, String, String)> = sqlx::query_as(
        "SELECT id, type, name, data, createdAt, updatedAt FROM providerNodes WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(db)
    .await?;
    Ok(row.map(|(id, typ, name, raw, created_at, updated_at)| {
        let mut v: Value = serde_json::from_str(&raw).unwrap_or(json!({}));
        if let Some(o) = v.as_object_mut() {
            o.insert("id".into(), json!(id));
            o.insert("type".into(), json!(typ));
            o.insert("name".into(), json!(name));
            o.insert("createdAt".into(), json!(created_at));
            o.insert("updatedAt".into(), json!(updated_at));
        }
        v
    }))
}

fn node_fields(body: &Value, kind: &str, creating: bool) -> Result<Value, &'static str> {
    let name = body["name"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("Name is required")?;
    let prefix = body["prefix"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("Prefix is required")?;
    if ![
        "openai-compatible",
        "anthropic-compatible",
        "custom-embedding",
    ]
    .contains(&kind)
    {
        return Err("Invalid provider node type");
    }
    if kind == "openai-compatible"
        && !body["apiType"]
            .as_str()
            .is_some_and(|s| ["chat", "responses"].contains(&s))
    {
        return Err("Invalid OpenAI compatible API type");
    }
    let default = if kind == "anthropic-compatible" {
        "https://api.anthropic.com/v1"
    } else {
        "https://api.openai.com/v1"
    };
    let base = body["baseUrl"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if !creating && base.is_none() {
        return Err("Base URL is required");
    }
    let mut base = base.unwrap_or(default).to_string();
    if kind != "openai-compatible" {
        base = base.trim_end_matches('/').to_string();
        let suffix = if kind == "anthropic-compatible" {
            "/messages"
        } else {
            "/embeddings"
        };
        if let Some(v) = base.strip_suffix(suffix) {
            base = v.to_string()
        }
    }
    let mut data = json!({"name":name,"prefix":prefix,"baseUrl":base});
    if kind == "openai-compatible" {
        data["apiType"] = body["apiType"].clone();
    }
    Ok(data)
}

async fn create_node(State(s): State<AppState>, Json(body): Json<Value>) -> Response {
    let kind = body["type"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or("openai-compatible");
    let data = match node_fields(&body, kind, true) {
        Ok(v) => v,
        Err(e) => return err(StatusCode::BAD_REQUEST, e),
    };
    let name = data["name"].as_str().unwrap();
    match sqlx::query_scalar::<_, i32>(
        "SELECT 1 FROM providerNodes WHERE lower(trim(name)) = lower($1)",
    )
    .bind(name)
    .fetch_optional(&s.db)
    .await
    {
        Ok(Some(_)) => return err(StatusCode::BAD_REQUEST, "Provider name already exists"),
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to create provider node",
            );
        }
        Ok(None) => {}
    }
    let prefix = match kind {
        "openai-compatible" => format!("openai-compatible-{}-", data["apiType"].as_str().unwrap()),
        "anthropic-compatible" => "anthropic-compatible-".into(),
        _ => "custom-embedding-".into(),
    };
    let id = format!("{}{}", prefix, crate::server::uuid_like());
    let now = crate::db::now_iso();
    if sqlx::query(
        "INSERT INTO providerNodes(id, type, name, data, createdAt, updatedAt) VALUES($1, $2, $3, $4, $5, $5)",
    )
    .bind(&id)
    .bind(kind)
    .bind(name)
    .bind(data.to_string())
    .bind(&now)
    .execute(&s.db)
    .await
    .is_err()
    {
        return err(StatusCode::INTERNAL_SERVER_ERROR, "Failed to create provider node");
    }
    crate::services::custom_caps_override::reload_custom_caps(&s.db).await;
    match node(&s.db, &id).await {
        Ok(Some(v)) => (StatusCode::CREATED, Json(json!({"node":v}))).into_response(),
        _ => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to create provider node",
        ),
    }
}
async fn update_node(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let existing = match node(&s.db, &id).await {
        Ok(Some(v)) => v,
        Ok(None) => return err(StatusCode::NOT_FOUND, "Provider node not found"),
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to update provider node",
            );
        }
    };
    let kind = existing["type"].as_str().unwrap_or("");
    let data = match node_fields(&body, kind, false) {
        Ok(v) => v,
        Err(e) => return err(StatusCode::BAD_REQUEST, e),
    };
    let Ok(mut tx) = s.db.begin().await else {
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to update provider node",
        );
    };
    let now = crate::db::now_iso();
    let result: sqlx::Result<()> = async {
        sqlx::query("UPDATE providerNodes SET name = $1, data = $2, updatedAt = $3 WHERE id = $4")
            .bind(data["name"].as_str())
            .bind(data.to_string())
            .bind(&now)
            .bind(&id)
            .execute(&mut *tx)
            .await?;
        let rows: Vec<(String, String)> =
            sqlx::query_as("SELECT id, data FROM providerConnections WHERE provider = $1")
                .bind(&id)
                .fetch_all(&mut *tx)
                .await?;
        for (cid, raw) in rows {
            let mut v: Value = serde_json::from_str(&raw)
                .map_err(|e| sqlx::Error::Protocol(format!("invalid connection json: {e}")))?;
            if !v.is_object() {
                return Err(sqlx::Error::Protocol("connection json is not an object".into()));
            }
            if !v["providerSpecificData"].is_object() {
                v["providerSpecificData"] = json!({});
            }
            for key in ["prefix", "baseUrl", "apiType"] {
                if let Some(x) = data.get(key) {
                    v["providerSpecificData"][key] = x.clone();
                }
            }
            v["providerSpecificData"]["nodeName"] = data["name"].clone();
            sqlx::query("UPDATE providerConnections SET data = $1, updatedAt = $2 WHERE id = $3")
                .bind(v.to_string())
                .bind(&now)
                .bind(&cid)
                .execute(&mut *tx)
                .await?;
        }
        Ok(())
    }
    .await;
    if result.is_err() || tx.commit().await.is_err() {
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to update provider node",
        );
    }
    crate::services::custom_caps_override::reload_custom_caps(&s.db).await;
    match node(&s.db, &id).await {
        Ok(Some(v)) => Json(json!({"node":v})).into_response(),
        _ => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to update provider node",
        ),
    }
}
async fn delete_node(State(s): State<AppState>, Path(id): Path<String>) -> Response {
    let Ok(mut tx) = s.db.begin().await else {
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to delete provider node",
        );
    };
    let result: sqlx::Result<u64> = async {
        let res = sqlx::query("DELETE FROM providerNodes WHERE id = $1")
            .bind(&id)
            .execute(&mut *tx)
            .await?;
        let n = res.rows_affected();
        if n > 0 {
            sqlx::query("DELETE FROM providerConnections WHERE provider = $1")
                .bind(&id)
                .execute(&mut *tx)
                .await?;
            sqlx::query(
                "DELETE FROM kv WHERE scope = 'customModels' AND substr(key, 1, length($1) + 1) = ($1 || '|')",
            )
            .bind(&id)
            .execute(&mut *tx)
            .await?;
        }
        Ok(n)
    }
    .await;
    match result {
        Ok(0) => err(StatusCode::NOT_FOUND, "Provider node not found"),
        Ok(_) => {
            if tx.commit().await.is_ok() {
                crate::services::custom_caps_override::reload_custom_caps(&s.db).await;
                Json(json!({"success":true})).into_response()
            } else {
                err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to delete provider node",
                )
            }
        }
        Err(_) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to delete provider node",
        ),
    }
}
async fn list_nodes(State(s): State<AppState>) -> Response {
    let rows: sqlx::Result<Vec<(String, Option<String>, Option<String>, String, String, String)>> =
        sqlx::query_as(
            "SELECT id, type, name, data, createdAt, updatedAt FROM providerNodes ORDER BY createdAt",
        )
        .fetch_all(&s.db)
        .await;
    match rows {
        Ok(rows) => {
            let nodes: Vec<Value> = rows
                .into_iter()
                .map(|(id, typ, name, raw, created_at, updated_at)| {
                    let mut v: Value = serde_json::from_str(&raw).unwrap_or(json!({}));
                    if let Some(o) = v.as_object_mut() {
                        o.insert("id".into(), json!(id));
                        o.insert("type".into(), json!(typ));
                        o.insert("name".into(), json!(name));
                        o.insert("createdAt".into(), json!(created_at));
                        o.insert("updatedAt".into(), json!(updated_at));
                    }
                    v
                })
                .collect();
            Json(json!({"nodes":nodes})).into_response()
        }
        Err(_) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to fetch provider nodes",
        ),
    }
}

#[cfg(test)]
mod providers_parity_tests {
    use super::*;
    use axum::{body::Body, http::Request};
    use std::sync::Arc;
    use tower::ServiceExt;

    async fn test_app() -> (axum::Router, AppState) {
        let db = crate::db::test_pool().await;
        let state = AppState::new(
            db,
            Arc::new(crate::api::executor::HttpExecutor::with_client(reqwest::Client::new())),
            None,
        );
        (routes().with_state(state.clone()), state)
    }

    async fn json_body(res: axum::response::Response) -> Value {
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn client_connections_usage_eligible_and_redacted() {
        let (app, _) = test_app().await;
        for body in [
            r#"{"provider":"groq","apiKey":"gsk-secret","name":"g"}"#,
            r#"{"provider":"openai","apiKey":"sk-secret","name":"o"}"#,
        ] {
            let res = app.clone().oneshot(Request::builder().method("POST").uri("/api/providers").header("content-type", "application/json").body(Body::from(body)).unwrap()).await.unwrap();
            assert_eq!(res.status(), StatusCode::CREATED);
        }
        let res = app.oneshot(Request::builder().uri("/api/providers/client?page=1&pageSize=50").body(Body::empty()).unwrap()).await.unwrap();
        let v = json_body(res).await;
        assert_eq!(v["totals"]["eligibleConnections"], 1);
        assert_eq!(v["connections"][0]["provider"], "groq");
        assert!(v["connections"][0].get("apiKey").is_none());
        assert_eq!(v["providerOptions"], json!(["groq"]));
    }

    #[tokio::test]
    async fn providers_listing_bulk_toggle_client_and_proxy() {
        let (app, state) = test_app().await;

        // Create two connections
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/providers")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"provider":"openai","apiKey":"sk-secret-1","name":"Primary OpenAI","email":"a@example.com"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::CREATED);
        let c1 = json_body(res).await;
        let id1 = c1["connection"]["id"].as_str().unwrap().to_string();

        // summary=1
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/providers?summary=1")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let sum = json_body(res).await;
        assert_eq!(sum["stats"]["openai|apikey"]["total"], 1);
        assert_eq!(sum["stats"]["openai|apikey"]["allDisabled"], false);

        // page=1&lite=1
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/providers?page=1&pageSize=10&lite=1&search=Primary")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let paged = json_body(res).await;
        assert_eq!(paged["total"], 1);
        assert_eq!(paged["connections"][0]["id"], id1);

        // PATCH /api/providers bulk toggle
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PATCH")
                    .uri("/api/providers")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"provider":"openai","authTypes":["apikey"],"isActive":false}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(json_body(res).await["updated"], 1);

        // GET /api/providers/client (redacted, paginated)
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/providers/client?provider=openai&accountStatus=inactive&page=1&pageSize=5")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let client_res = json_body(res).await;
        // Upstream: openai has no usage API, so it is not usage-eligible.
        assert_eq!(client_res["pagination"]["total"], 0);
        assert_eq!(client_res["totals"]["eligibleConnections"], 0);

        // bulk-proxy: create proxyPool then assign single & none
        sqlx::query(
            "INSERT INTO proxyPools (id,isActive,testStatus,data,createdAt,updatedAt) VALUES ('pool-1',1,NULL,'{\"name\":\"Test Pool\"}','2026-01-01T00:00:00Z','2026-01-01T00:00:00Z')",
        )
        .execute(&state.db)
        .await
        .unwrap();
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/providers/bulk-proxy")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"provider":"openai","mode":"single","proxyPoolId":"pool-1"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(json_body(res).await["updated"], 1);

        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/providers/bulk-proxy")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"provider":"openai","mode":"none"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(json_body(res).await["updated"], 1);
    }

    #[tokio::test]
    async fn providers_models_overrides_validation_and_web_login() {
        let (app, _state) = test_app().await;

        // Create connection
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/providers")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"provider":"openai","apiKey":"sk-test","name":"Test OpenAI"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::CREATED);
        let id = json_body(res).await["connection"]["id"]
            .as_str()
            .unwrap()
            .to_string();

        // GET /api/providers/{id}/models
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(&format!("/api/providers/{id}/models"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let models_res = json_body(res).await;
        assert_eq!(models_res["provider"], "openai");
        assert!(!models_res["models"].as_array().unwrap().is_empty());

        // PUT & GET /api/providers/{id}/overrides
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/api/providers/openai/overrides")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"headers":{"X-Custom":"val"}}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(json_body(res).await["headers"]["X-Custom"], "val");

        // Blocked header rejected
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/api/providers/openai/overrides")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"headers":{"Authorization":"Bearer x"}}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);

        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/providers/openai/overrides")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(json_body(res).await["headers"]["X-Custom"], "val");

        // suggested-models validation
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/providers/suggested-models?url=https://example.com&type=unknown")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);

        // validate endpoint validation
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/providers/validate")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"provider":"openai","apiKey":""}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);

        // test-batch & test-batch/stop
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/providers/test-batch/stop")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"jobId":"job-1"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(json_body(res).await["ok"], true);

        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/providers/test-batch")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"mode":"oauth"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(json_body(res).await["summary"]["total"], 0);

        // web-login
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/providers/web-login")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);

        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/providers/web-login")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"provider":"claude"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::NOT_IMPLEMENTED);

        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri("/api/providers/web-login?provider=claude")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);

        // 404 on missing connection test
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/providers/nonexistent/test")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::NOT_FOUND);

        let res = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/providers/nonexistent/test-models")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
    }
}
