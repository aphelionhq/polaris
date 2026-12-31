//! GET /v1/usage. Port of `usage/route.js`: scoped usage for the caller's own key.
//! Auth is handled by the v1 middleware; the key is re-read from headers to scope rows.
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
};
use chrono::{DateTime, SecondsFormat, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::server::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/usage", get(usage))
        .route("/v1/usage/accounts", get(accounts))
}

#[derive(Deserialize)]
struct Page {
    limit: Option<String>,
    offset: Option<String>,
    /// RFC 3339. Adds `hours`: usage per UTC hour and model from then on.
    since: Option<String>,
}

/// Mirrors the JS clamp: limit in 1..=200 (default 50), offset >= 0 (default 0).
fn clamp_page(p: &Page) -> (i64, i64) {
    let limit = p
        .limit
        .as_deref()
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .map(|v| v.floor())
        .filter(|v| *v >= 1.0)
        .map_or(50, |v| v.min(200.0) as i64);
    let offset = p
        .offset
        .as_deref()
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .map(|v| v.floor())
        .filter(|v| *v >= 0.0)
        .map_or(0, |v| v as i64);
    (limit, offset)
}

/// Same extraction order as JS `extractClientApiKey` (no query fallback: v1 auth already needs a header).
fn header_key(h: &HeaderMap) -> Option<String> {
    h.get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .or_else(|| h.get("x-api-key").and_then(|v| v.to_str().ok()))
        .or_else(|| h.get("x-goog-api-key").and_then(|v| v.to_str().ok()))
        .map(str::to_owned)
}

/// Rows hold `apiKeys.id`, and the raw key in rows from before ids were stored.
async fn scoped_usage(pool: &PgPool, key_id: &str, key: &str, limit: i64, offset: i64) -> sqlx::Result<Value> {
    let (count, prompt, completion, cost): (i64, i64, i64, f64) = sqlx::query_as(
        "SELECT COUNT(*)::bigint, COALESCE(SUM(COALESCE(promptTokens,0)),0)::bigint,
                COALESCE(SUM(COALESCE(completionTokens,0)),0)::bigint, COALESCE(SUM(COALESCE(cost,0)),0)::double precision
         FROM usageHistory WHERE apiKey IN ($1, $2)",
    )
    .bind(key_id)
    .bind(key)
    .fetch_one(pool)
    .await?;
    let raw_rows: Vec<(
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<i64>,
        Option<i64>,
        Option<f64>,
        Option<String>,
    )> = sqlx::query_as(
        "SELECT timestamp, provider, model, connectionId, endpoint,
                promptTokens, completionTokens, cost, status
         FROM usageHistory WHERE apiKey IN ($1, $2) ORDER BY id DESC LIMIT $3 OFFSET $4",
    )
    .bind(key_id)
    .bind(key)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await?;
    let rows: Vec<Value> = raw_rows
        .into_iter()
        .map(|r| {
            json!({
                "timestamp": r.0,
                "provider": r.1,
                "model": r.2,
                "connectionId": r.3,
                "endpoint": r.4,
                "promptTokens": r.5.unwrap_or(0),
                "completionTokens": r.6.unwrap_or(0),
                "cost": r.7.unwrap_or(0.0),
                "status": r.8,
            })
        })
        .collect();
    Ok(json!({
        "totals": {"count": count, "promptTokens": prompt, "completionTokens": completion, "cost": cost},
        "rows": rows,
        "limit": limit,
        "offset": offset,
    }))
}

async fn usage_by_hour(pool: &PgPool, key_id: &str, key: &str, since: DateTime<Utc>) -> sqlx::Result<Value> {
    let rows: Vec<(String, Option<String>, i64, i64, i64, f64)> = sqlx::query_as(
        "SELECT LEFT(timestamp, 13) || ':00:00Z', model, COUNT(*)::bigint, COALESCE(SUM(promptTokens),0)::bigint,
                COALESCE(SUM(completionTokens),0)::bigint, COALESCE(SUM(cost),0)::double precision
         FROM usageHistory WHERE apiKey IN ($1, $2) AND timestamp >= $3 GROUP BY 1, 2 ORDER BY 1, 2",
    )
    .bind(key_id)
    .bind(key)
    .bind(since.to_rfc3339_opts(SecondsFormat::Millis, true))
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(hour, model, count, prompt, completion, cost)| {
            json!({"hour": hour, "model": model, "count": count, "promptTokens": prompt, "completionTokens": completion, "cost": cost})
        })
        .collect())
}

/// Id and name of an active key.
async fn caller(pool: &PgPool, key: &str) -> Option<(String, String)> {
    sqlx::query_as(
        "SELECT id, COALESCE(name, id) FROM apiKeys WHERE key = $1 AND isActive = 1
         AND (expiresAt IS NULL OR expiresAt > $2)",
    )
    .bind(key)
    .bind(crate::db::now_iso())
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
}

/// Quota left on every active Codex account. It shows account emails, so only the keys named in
/// USAGE_ACCOUNT_KEYS (names, comma separated) may read it. Unset: nobody.
async fn accounts(State(s): State<AppState>, headers: HeaderMap) -> Response {
    let allowed = std::env::var("USAGE_ACCOUNT_KEYS").unwrap_or_default();
    accounts_for(s, header_key(&headers), &allowed).await
}

async fn accounts_for(s: AppState, key: Option<String>, allowed: &str) -> Response {
    let name = match key {
        Some(key) => caller(&s.db, &key).await.map(|(_, name)| name),
        None => None,
    };
    let Some(name) = name else {
        return (StatusCode::UNAUTHORIZED, Json(json!({"error":"Invalid or expired API key"}))).into_response();
    };
    if !allowed.split(',').any(|a| a.trim() == name) {
        return (StatusCode::FORBIDDEN, Json(json!({"error":"This key may not read account usage"}))).into_response();
    }
    let rows: Vec<(String, Option<String>, Option<String>)> = match sqlx::query_as(
        "SELECT id, name, email FROM providerConnections
         WHERE provider = 'codex' AND authType = 'oauth' AND COALESCE(isActive, 1) = 1 ORDER BY priority, id",
    )
    .fetch_all(&s.db)
    .await
    {
        Ok(rows) => rows,
        Err(_) => return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error":"Failed to fetch accounts"}))).into_response(),
    };
    // At once, as each account is a call to OpenAI. The order stays that of the list.
    let mut readers = tokio::task::JoinSet::new();
    let mut accounts = vec![Value::Null; rows.len()];
    for (i, (id, name, email)) in rows.into_iter().enumerate() {
        let state = s.clone();
        readers.spawn(async move {
            let response = super::obs_usage::usage_connection(State(state), Path(id.clone()), Query(Default::default())).await;
            let body = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap_or_default();
            let usage: Value = serde_json::from_slice(&body).unwrap_or_default();
            (i, json!({
                "id": id, "name": name, "email": email, "plan": usage["plan"], "quotas": usage["quotas"],
                "error": usage.get("error").or_else(|| usage.get("message")),
            }))
        });
    }
    while let Some(Ok((i, account))) = readers.join_next().await {
        accounts[i] = account;
    }
    Json(json!({"accounts": accounts})).into_response()
}

async fn usage(
    State(s): State<AppState>,
    headers: HeaderMap,
    Query(page): Query<Page>,
) -> Response {
    let Some(key) = header_key(&headers) else {
        return (StatusCode::UNAUTHORIZED, Json(json!({"error":"API key required"}))).into_response();
    };
    let since = match page.since.as_deref().map(DateTime::parse_from_rfc3339).transpose() {
        Ok(since) => since.map(|t| t.with_timezone(&Utc)),
        Err(_) => return (StatusCode::BAD_REQUEST, Json(json!({"error":"since must be an RFC 3339 time"}))).into_response(),
    };
    let (limit, offset) = clamp_page(&page);
    let Some((key_id, name)) = caller(&s.db, &key).await else {
        return (StatusCode::UNAUTHORIZED, Json(json!({"error":"Invalid or expired API key"}))).into_response();
    };
    let result = async {
        let mut page = scoped_usage(&s.db, &key_id, &key, limit, offset).await?;
        page["key"] = json!(name);
        if let Some(since) = since {
            page["hours"] = usage_by_hour(&s.db, &key_id, &key, since).await?;
        }
        Ok::<_, sqlx::Error>(page)
    };
    match result.await {
        Ok(page) => Json(page).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error":"Failed to fetch usage"}))).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::routes::test_support::{app, call};
    use axum::{body::Body, http::Request};

    #[test]
    fn clamps_page() {
        let p = |l: Option<&str>, o: Option<&str>| Page { limit: l.map(Into::into), offset: o.map(Into::into), since: None };
        assert_eq!(clamp_page(&p(None, None)), (50, 0));
        assert_eq!(clamp_page(&p(Some("0"), Some("-3"))), (50, 0));
        assert_eq!(clamp_page(&p(Some("999"), Some("7"))), (200, 7));
        assert_eq!(clamp_page(&p(Some("abc"), None)), (50, 0));
    }

    #[tokio::test]
    async fn accounts_need_a_listed_key_and_list_active_codex_accounts() {
        let (router, db) = app().await;
        let get = || Request::get("/v1/usage/accounts").header("authorization", "Bearer sk-test").body(Body::empty()).unwrap();
        assert_eq!(call(router, get()).await.0, StatusCode::FORBIDDEN, "closed unless configured");
        // No token: the reader answers without calling OpenAI.
        for (id, provider, active) in [("c1", "codex", 1), ("c2", "codex", 0), ("c3", "claude", 1)] {
            sqlx::query("INSERT INTO providerConnections(id,provider,authType,name,email,isActive,data,createdAt,updatedAt) VALUES($1,$2,'oauth','n','a@b.c',$3,'{}','x','x')")
                .bind(id)
                .bind(provider)
                .bind(active as i64)
                .execute(&db)
                .await
                .unwrap();
        }
        let name: String = sqlx::query_scalar("SELECT COALESCE(name, id) FROM apiKeys WHERE key = 'sk-test'").fetch_one(&db).await.unwrap();
        let ask = |key: Option<&str>, allowed: String| {
            let (state, key) = (crate::api::routes::test_support::state(db.clone()), key.map(str::to_owned));
            async move {
                let r = accounts_for(state, key, &allowed).await;
                let status = r.status();
                let body = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
                (status, serde_json::from_slice::<Value>(&body).unwrap())
            }
        };
        assert_eq!(ask(None, name.clone()).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(ask(Some("nope"), name.clone()).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(ask(Some("sk-test"), format!("{name}x")).await.0, StatusCode::FORBIDDEN);
        let (status, v) = ask(Some("sk-test"), format!("other, {name}")).await;
        assert_eq!(status, StatusCode::OK);
        let list = v["accounts"].as_array().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!((&list[0]["id"], &list[0]["email"]), (&json!("c1"), &json!("a@b.c")));
        assert!(list[0]["error"].is_string());
    }

    #[tokio::test]
    async fn scoped_rows_only_for_caller() {
        let (router, db) = app().await;
        sqlx::query("INSERT INTO usageHistory(timestamp,apiKey,promptTokens,completionTokens,cost,status,requestId) VALUES('2026-01-01T00:00:00.000Z','sk-test',3,4,0.5,'200','r1')")
            .execute(&db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO usageHistory(timestamp,apiKey,promptTokens,requestId) VALUES('2026-01-02T00:00:00.000Z','other',9,'r2')")
            .execute(&db)
            .await
            .unwrap();
        let (status, v) = call(
            router,
            Request::get("/v1/usage").header("authorization", "Bearer sk-test").body(Body::empty()).unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(v["key"], "Test key");
        assert_eq!(v["totals"]["count"], 1);
        assert_eq!(v["rows"].as_array().unwrap().len(), 1);
        assert_eq!(v["rows"][0]["promptTokens"], 3);
        assert!(!v.to_string().contains("sk-test"));
    }

    /// Usage rows store `apiKeys.id`. Only rows from before that hold the raw key.
    #[tokio::test]
    async fn counts_rows_stored_under_the_key_id() {
        let (router, db) = app().await;
        for (key, tokens, id) in [("k1", 5, "r1"), ("sk-test", 3, "r2"), ("other", 9, "r3")] {
            sqlx::query("INSERT INTO usageHistory(timestamp,apiKey,promptTokens,requestId) VALUES('2026-01-01T00:00:00.000Z',$1,$2,$3)")
                .bind(key)
                .bind(tokens)
                .bind(id)
                .execute(&db)
                .await
                .unwrap();
        }
        let (status, v) = call(
            router,
            Request::get("/v1/usage").header("authorization", "Bearer sk-test").body(Body::empty()).unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(v["totals"]["count"], 2);
        assert_eq!(v["totals"]["promptTokens"], 8);
        assert_eq!(v["rows"].as_array().unwrap().len(), 2);
        assert!(v.get("hours").is_none());
    }

    #[tokio::test]
    async fn since_adds_usage_per_hour_and_model() {
        let (router, db) = app().await;
        for (ts, key, model, tokens, id) in [
            ("2026-01-01T09:59:59.000Z", "k1", "a", 1, "r1"),
            ("2026-01-01T10:00:00.000Z", "k1", "a", 2, "r2"),
            ("2026-01-01T10:30:00.000Z", "sk-test", "a", 4, "r3"),
            ("2026-01-01T10:30:00.000Z", "k1", "b", 8, "r4"),
            ("2026-01-01T11:00:00.000Z", "k1", "a", 16, "r5"),
            ("2026-01-01T11:00:00.000Z", "other", "a", 32, "r6"),
        ] {
            sqlx::query("INSERT INTO usageHistory(timestamp,apiKey,model,promptTokens,completionTokens,cost,requestId) VALUES($1,$2,$3,$4,1,0.5,$5)")
                .bind(ts)
                .bind(key)
                .bind(model)
                .bind(tokens)
                .bind(id)
                .execute(&db)
                .await
                .unwrap();
        }
        let get = |since: &str| {
            Request::get(format!("/v1/usage?since={since}")).header("authorization", "Bearer sk-test").body(Body::empty()).unwrap()
        };
        let (status, v) = call(router.clone(), get("2026-01-01T17:00:00%2B07:00")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            v["hours"],
            json!([
                {"hour":"2026-01-01T10:00:00Z","model":"a","count":2,"promptTokens":6,"completionTokens":2,"cost":1.0},
                {"hour":"2026-01-01T10:00:00Z","model":"b","count":1,"promptTokens":8,"completionTokens":1,"cost":0.5},
                {"hour":"2026-01-01T11:00:00Z","model":"a","count":1,"promptTokens":16,"completionTokens":1,"cost":0.5},
            ])
        );
        let (status, _) = call(router, get("yesterday")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn rejects_unknown_key() {
        let (router, _) = app().await;
        let (status, _) = call(
            router,
            Request::get("/v1/usage").header("x-api-key", "nope").body(Body::empty()).unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
}
