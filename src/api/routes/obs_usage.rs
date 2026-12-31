use crate::server::AppState;
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{
        IntoResponse, Response,
        sse::{Event, KeepAlive, Sse},
    },
    routing::{get, post},
};
use chrono::{DateTime, SecondsFormat, Timelike, Utc};
use futures_core::Stream;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{PgPool, QueryBuilder};
use std::{
    collections::HashMap,
    convert::Infallible,
    pin::Pin,
    task::{Context, Poll},
    time::Duration,
};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/usage/stats", get(usage_stats))
        .route("/api/usage/keys", get(usage_keys))
        .route("/api/usage/chart", get(usage_chart))
        .route("/api/usage/providers", get(usage_providers))
        .route("/api/usage/by-key", get(usage_by_key))
        .route("/api/usage/latency", get(usage_latency))
        .route("/api/usage/logs", get(usage_logs))
        .route("/api/usage/request-details", get(usage_request_details))
        .route("/api/usage/stream", get(usage_stream))
        .route("/api/usage/{connectionId}", get(usage_connection))
        .route("/api/usage/{connectionId}/claude-reset", post(claude_reset))
        .route(
            "/api/usage/{connectionId}/codex-reset-credits",
            get(codex_reset_credits_get).post(codex_reset_credits_post),
        )
}

fn no_store_json(status: StatusCode, body: Value) -> impl IntoResponse {
    let mut headers = HeaderMap::new();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    (status, headers, Json(body))
}

fn is_valid_date_key(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
}

fn mask_api_key(raw: &str) -> String {
    if raw.len() <= 12 {
        return "****".to_string();
    }
    format!("{}***{}", &raw[..8], &raw[raw.len() - 4..])
}

async fn is_observability_enabled(db: &PgPool) -> bool {
    let raw: Option<String> = sqlx::query_scalar("SELECT data FROM settings WHERE id = 1")
        .fetch_optional(db)
        .await
        .ok()
        .flatten();
    if let Some(s) = raw
        && let Ok(v) = serde_json::from_str::<Value>(&s)
    {
        if let Some(b) = v.get("observabilityEnabled").and_then(Value::as_bool) {
            return b;
        }
        if let Some(b) = v.get("enableRequestDetails").and_then(Value::as_bool) {
            return b;
        }
    }
    true
}

fn period_bounds(
    period: &str,
    start: Option<&str>,
    end: Option<&str>,
) -> Option<(Option<String>, Option<String>)> {
    match period {
        "all" => Some((None, None)),
        "today" => Some((
            Some(format!(
                "{}T00:00:00.000Z",
                crate::db::local_date_offset_days(0)
            )),
            None,
        )),
        "24h" => Some((Some(crate::db::iso_offset_days(-1)), None)),
        "7d" => Some((Some(crate::db::iso_offset_days(-7)), None)),
        "30d" => Some((Some(crate::db::iso_offset_days(-30)), None)),
        "60d" => Some((Some(crate::db::iso_offset_days(-60)), None)),
        "custom" => {
            let st = start?;
            let en = end?;
            Some((
                Some(format!("{st}T00:00:00.000Z")),
                Some(format!("{en}T23:59:59.999Z")),
            ))
        }
        _ => None,
    }
}

fn stats_bounds(
    period: &str,
    start: Option<&str>,
    end: Option<&str>,
) -> Option<(Option<String>, Option<String>)> {
    match period {
        "7d" | "30d" | "60d" => {
            let days = match period {
                "7d" => 7,
                "30d" => 30,
                _ => 60,
            };
            let cutoff = crate::db::local_date_offset_days(-(days - 1));
            Some((Some(cutoff), None))
        }
        "custom" => Some((Some(start?.to_owned()), Some(end?.to_owned()))),
        "today" => Some((Some(crate::db::local_day_start_utc_iso()), None)),
        _ => period_bounds(period, start, end),
    }
}

#[cfg(test)]
async fn build_usage_stats_old(db: &PgPool, start: Option<&str>, end: Option<&str>) -> Value {
    let mut qb: QueryBuilder<'_, sqlx::Postgres> = QueryBuilder::new(
        "SELECT timestamp, provider, model, connectionId, apiKey, endpoint, promptTokens, completionTokens, cost, tokens FROM usageHistory",
    );
    let mut sep = " WHERE ";
    if let Some(s) = start {
        qb.push(sep).push("timestamp >= ").push_bind(s);
        sep = " AND ";
    }
    if let Some(e) = end {
        qb.push(sep).push("timestamp <= ").push_bind(e);
    }

    let mut conn_map: HashMap<String, String> = HashMap::new();
    if let Ok(rows) = sqlx::query_as::<_, (String, Option<String>, Option<String>)>(
        "SELECT id, name, email FROM providerConnections",
    )
    .fetch_all(db)
    .await
    {
        for (id, name, email) in rows {
            if let Some(n) = name.or(email) {
                conn_map.insert(id, n);
            }
        }
    }

    let mut node_map: HashMap<String, String> = HashMap::new();
    if let Ok(rows) = sqlx::query_as::<_, (String, String)>(
        "SELECT id, name FROM providerNodes WHERE name IS NOT NULL",
    )
    .fetch_all(db)
    .await
    {
        node_map.extend(rows);
    }

    let mut key_map: HashMap<String, String> = HashMap::new();
    if let Ok(rows) = sqlx::query_as::<_, (String, String)>(
        "SELECT key, name FROM apiKeys WHERE name IS NOT NULL",
    )
    .fetch_all(db)
    .await
    {
        key_map.extend(rows);
    }

    let mut total_requests: i64 = 0;
    let mut total_prompt: i64 = 0;
    let mut total_completion: i64 = 0;
    let mut total_cached: i64 = 0;
    let mut total_cost: f64 = 0.0;
    let mut by_provider: serde_json::Map<String, Value> = serde_json::Map::new();
    let mut by_model: serde_json::Map<String, Value> = serde_json::Map::new();
    let mut by_account: serde_json::Map<String, Value> = serde_json::Map::new();
    let mut by_api_key: serde_json::Map<String, Value> = serde_json::Map::new();
    let mut by_endpoint: serde_json::Map<String, Value> = serde_json::Map::new();

    if let Ok(rows) = qb
        .build_query_as::<(
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<i64>,
            Option<i64>,
            Option<f64>,
            Option<String>,
        )>()
        .fetch_all(db)
        .await
    {
        for (
            ts,
            prov_opt,
            model_opt,
            conn_id,
            api_key,
            endpoint_opt,
            pt_opt,
            ct_opt,
            cost_opt,
            tk_str,
        ) in rows
        {
            let pt = pt_opt.unwrap_or(0);
            let ct = ct_opt.unwrap_or(0);
            let cost = cost_opt.unwrap_or(0.0);
            let tk: Value = tk_str
                .as_deref()
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or(Value::Null);
            let cached = tk
                .get("cached_tokens")
                .or_else(|| tk.get("cache_read_input_tokens"))
                .and_then(Value::as_i64)
                .unwrap_or(0);

            total_requests += 1;
            total_prompt += pt;
            total_completion += ct;
            total_cached += cached;
            total_cost += cost;

            let prov = prov_opt.unwrap_or_else(|| "unknown".to_string());
            let prov_disp = node_map.get(&prov).cloned().unwrap_or_else(|| prov.clone());
            let model = model_opt.unwrap_or_else(|| "unknown".to_string());

            let p_entry = by_provider.entry(prov.clone()).or_insert_with(|| {
                json!({"requests":0,"promptTokens":0,"completionTokens":0,"cachedTokens":0,"cost":0.0})
            });
            p_entry["requests"] = json!(p_entry["requests"].as_i64().unwrap_or(0) + 1);
            p_entry["promptTokens"] = json!(p_entry["promptTokens"].as_i64().unwrap_or(0) + pt);
            p_entry["completionTokens"] =
                json!(p_entry["completionTokens"].as_i64().unwrap_or(0) + ct);
            p_entry["cachedTokens"] = json!(p_entry["cachedTokens"].as_i64().unwrap_or(0) + cached);
            p_entry["cost"] = json!(p_entry["cost"].as_f64().unwrap_or(0.0) + cost);

            let m_key = format!("{model} ({prov})");
            let m_entry = by_model.entry(m_key).or_insert_with(|| {
                json!({"requests":0,"promptTokens":0,"completionTokens":0,"cachedTokens":0,"cost":0.0,"rawModel":model,"provider":prov_disp,"providerRaw":prov,"lastUsed":ts})
            });
            m_entry["requests"] = json!(m_entry["requests"].as_i64().unwrap_or(0) + 1);
            m_entry["promptTokens"] = json!(m_entry["promptTokens"].as_i64().unwrap_or(0) + pt);
            m_entry["completionTokens"] =
                json!(m_entry["completionTokens"].as_i64().unwrap_or(0) + ct);
            m_entry["cachedTokens"] = json!(m_entry["cachedTokens"].as_i64().unwrap_or(0) + cached);
            m_entry["cost"] = json!(m_entry["cost"].as_f64().unwrap_or(0.0) + cost);

            if let Some(cid) = conn_id {
                let acc_name = conn_map
                    .get(&cid)
                    .cloned()
                    .unwrap_or_else(|| format!("Account {cid}..."));
                let a_key = format!("{model} ({prov} - {acc_name})");
                let a_entry = by_account.entry(a_key).or_insert_with(|| {
                    json!({"requests":0,"promptTokens":0,"completionTokens":0,"cachedTokens":0,"cost":0.0,"rawModel":model,"provider":prov_disp,"providerRaw":prov,"connectionId":cid,"accountName":acc_name,"lastUsed":ts})
                });
                a_entry["requests"] = json!(a_entry["requests"].as_i64().unwrap_or(0) + 1);
                a_entry["promptTokens"] = json!(a_entry["promptTokens"].as_i64().unwrap_or(0) + pt);
                a_entry["completionTokens"] =
                    json!(a_entry["completionTokens"].as_i64().unwrap_or(0) + ct);
                a_entry["cachedTokens"] =
                    json!(a_entry["cachedTokens"].as_i64().unwrap_or(0) + cached);
                a_entry["cost"] = json!(a_entry["cost"].as_f64().unwrap_or(0.0) + cost);
            }

            let (ak_bucket, ak_masked, key_name, ak_key_id) = match api_key.as_deref() {
                Some(k) if !k.trim().is_empty() => {
                    let k = k.trim();
                    let masked = mask_api_key(k);
                    let name = key_map.get(k).cloned().unwrap_or_else(|| masked.clone());
                    (
                        format!("{masked}|{model}|{prov}"),
                        Value::String(masked.clone()),
                        name,
                        masked,
                    )
                }
                _ => (
                    format!("local-no-key|{model}|{prov}"),
                    Value::Null,
                    "Local (No API Key)".to_string(),
                    "local-no-key".to_string(),
                ),
            };
            let ak_entry = by_api_key.entry(ak_bucket).or_insert_with(|| {
                json!({"requests":0,"promptTokens":0,"completionTokens":0,"cachedTokens":0,"cost":0.0,"rawModel":model,"provider":prov_disp,"providerRaw":prov,"apiKeyMasked":ak_masked,"keyName":key_name,"apiKeyKey":ak_key_id,"lastUsed":ts})
            });
            ak_entry["requests"] = json!(ak_entry["requests"].as_i64().unwrap_or(0) + 1);
            ak_entry["promptTokens"] = json!(ak_entry["promptTokens"].as_i64().unwrap_or(0) + pt);
            ak_entry["completionTokens"] =
                json!(ak_entry["completionTokens"].as_i64().unwrap_or(0) + ct);
            ak_entry["cachedTokens"] =
                json!(ak_entry["cachedTokens"].as_i64().unwrap_or(0) + cached);
            ak_entry["cost"] = json!(ak_entry["cost"].as_f64().unwrap_or(0.0) + cost);

            let ep = endpoint_opt.unwrap_or_else(|| "Unknown".to_string());
            let ep_key = format!("{ep}|{model}|{prov}");
            let ep_entry = by_endpoint.entry(ep_key).or_insert_with(|| {
                json!({"requests":0,"promptTokens":0,"completionTokens":0,"cachedTokens":0,"cost":0.0,"endpoint":ep,"rawModel":model,"provider":prov_disp,"providerRaw":prov,"lastUsed":ts})
            });
            ep_entry["requests"] = json!(ep_entry["requests"].as_i64().unwrap_or(0) + 1);
            ep_entry["promptTokens"] = json!(ep_entry["promptTokens"].as_i64().unwrap_or(0) + pt);
            ep_entry["completionTokens"] =
                json!(ep_entry["completionTokens"].as_i64().unwrap_or(0) + ct);
            ep_entry["cachedTokens"] =
                json!(ep_entry["cachedTokens"].as_i64().unwrap_or(0) + cached);
            ep_entry["cost"] = json!(ep_entry["cost"].as_f64().unwrap_or(0.0) + cost);
        }
    }

    let (active, pending, error_provider) = crate::services::pending::snapshot(&conn_map);
    json!({
        "totalRequests": total_requests,
        "totalPromptTokens": total_prompt,
        "totalCompletionTokens": total_completion,
        "totalCachedTokens": total_cached,
        "totalCost": total_cost,
        "byProvider": by_provider,
        "byModel": by_model,
        "byAccount": by_account,
        "byApiKey": by_api_key,
        "byEndpoint": by_endpoint,
        "activeRequests": active,
        "recentRequests": recent_requests(db).await,
        "errorProvider": error_provider,
        "pending": pending
    })
}

#[path = "obs_usage_stats.rs"]
mod stats;
use stats::build_usage_stats;

// ---- /api/usage/stats ----

#[derive(Deserialize)]
struct PeriodQuery {
    period: Option<String>,
    start: Option<String>,
    end: Option<String>,
    #[serde(rename = "keyId")]
    key_id: Option<String>,
}

fn key_id(value: Option<&str>) -> Result<Option<&str>, (StatusCode, Json<Value>)> {
    match value.map(str::trim) {
        Some("") => Err((
            StatusCode::BAD_REQUEST,
            Json(json!({"error":"Invalid keyId"})),
        )),
        id => Ok(id),
    }
}

fn history_start(period: &str) -> Option<String> {
    use chrono::{Days, Local, TimeZone};
    let days = match period {
        "7d" => 6,
        "30d" => 29,
        "60d" => 59,
        "today" => return Some(crate::db::local_day_start_utc_iso()),
        "24h" => return Some(crate::db::iso_offset_days(-1)),
        _ => return None,
    };
    let midnight = Local::now()
        .date_naive()
        .checked_sub_days(Days::new(days))?
        .and_hms_opt(0, 0, 0)?;
    Some(
        Local
            .from_local_datetime(&midnight)
            .earliest()
            .unwrap_or_else(|| midnight.and_utc().with_timezone(&Local))
            .with_timezone(&Utc)
            .to_rfc3339_opts(SecondsFormat::Millis, true),
    )
}

async fn usage_keys(State(state): State<AppState>, Query(q): Query<PeriodQuery>) -> Response {
    let period = q.period.as_deref().unwrap_or("7d");
    if !matches!(period, "today" | "24h" | "7d" | "30d" | "60d" | "all") {
        return no_store_json(StatusCode::BAD_REQUEST, json!({"error":"Invalid period"}))
            .into_response();
    }
    let id = match key_id(q.key_id.as_deref()) {
        Ok(id) => id,
        Err((status, Json(body))) => return no_store_json(status, body).into_response(),
    };
    let (status, body) = match key_report(&state.db, period, id).await {
        Ok(keys) if id.is_some() && keys.is_empty() => {
            (StatusCode::NOT_FOUND, json!({"error":"Unknown keyId"}))
        }
        Ok(keys) => (StatusCode::OK, json!({"period":period,"keys":keys})),
        Err(error) => {
            tracing::warn!(%error, "usage key report failed");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Usage report unavailable"}),
            )
        }
    };
    no_store_json(status, body).into_response()
}

async fn key_report(db: &PgPool, period: &str, id: Option<&str>) -> sqlx::Result<Vec<Value>> {
    let mut qb = QueryBuilder::new(
        "SELECT k.id, k.name, COUNT(h.id), COALESCE(SUM(h.promptTokens),0)::bigint, COALESCE(SUM(h.completionTokens),0)::bigint, COALESCE(SUM(h.cost),0)::double precision, MAX(h.timestamp) FROM apiKeys k LEFT JOIN usageHistory h ON h.apiKey IN (k.key, k.id)",
    );
    if let Some(start) = history_start(period) {
        qb.push(" AND h.timestamp >= ").push_bind(start);
    }
    if let Some(id) = id {
        qb.push(" WHERE k.id = ").push_bind(id);
    }
    qb.push(" GROUP BY k.id, k.name, k.createdAt ORDER BY k.createdAt, k.id");
    Ok(qb.build_query_as::<(String, Option<String>, i64, i64, i64, f64, Option<String>)>().fetch_all(db).await?.into_iter().map(|(id,name,r,p,c,cost,last)| json!({"keyId":id,"keyName":name,"requests":r,"promptTokens":p,"completionTokens":c,"cost":cost,"lastUsed":last})).collect())
}

async fn usage_stats(
    State(state): State<AppState>,
    Query(q): Query<PeriodQuery>,
) -> impl IntoResponse {
    let period = q.period.as_deref().unwrap_or("7d");
    if !matches!(
        period,
        "today" | "24h" | "7d" | "30d" | "60d" | "all" | "custom"
    ) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Invalid period" })),
        );
    }
    if period == "custom" {
        let start = q.start.as_deref().unwrap_or("");
        let end = q.end.as_deref().unwrap_or("");
        if !is_valid_date_key(start) || !is_valid_date_key(end) || start > end {
            return (
                StatusCode::BAD_REQUEST,
                Json(
                    json!({ "error": "Custom period needs start and end dates (YYYY-MM-DD, start <= end)" }),
                ),
            );
        }
    }
    let Some((start, end)) = stats_bounds(period, q.start.as_deref(), q.end.as_deref()) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Invalid period" })),
        );
    };
    // Rolling windows share a three-second boundary, matching the aggregate cache TTL.
    let start = if period == "24h" {
        let now_s = Utc::now().timestamp();
        let snapped = (now_s / 3) * 3 - 86_400;
        DateTime::<Utc>::from_timestamp(snapped, 0)
            .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true))
            .or(start)
    } else {
        start
    };
    match key_id(q.key_id.as_deref()) {
        Err(err) => return err,
        Ok(Some(id)) => {
            let raw = match sqlx::query_scalar::<_, String>("SELECT key FROM apiKeys WHERE id = $1")
                .bind(id)
                .fetch_optional(&state.db)
                .await
            {
                Ok(Some(raw)) => raw,
                Ok(None) => {
                    return (
                        StatusCode::NOT_FOUND,
                        Json(json!({"error":"Unknown keyId"})),
                    );
                }
                Err(error) => {
                    tracing::warn!(%error, "usage key lookup failed");
                    return (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(json!({"error":"Usage stats unavailable"})),
                    );
                }
            };
            let (start, end) = if period == "custom" {
                period_bounds(period, q.start.as_deref(), q.end.as_deref()).unwrap_or_default()
            } else {
                (history_start(period), None)
            };
            return match stats::build_key_stats(
                &state.db,
                start.as_deref(),
                end.as_deref(),
                id,
                &raw,
            )
            .await
            {
                Ok(stats) => (StatusCode::OK, Json(stats)),
                Err(error) => {
                    tracing::warn!(%error, "scoped usage stats failed");
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(json!({"error":"Usage stats unavailable"})),
                    )
                }
            };
        }
        Ok(None) => {}
    }
    let stats = build_usage_stats(&state.db, period, start.as_deref(), end.as_deref()).await;
    (StatusCode::OK, Json(stats))
}

// ---- /api/usage/chart ----

async fn usage_chart(
    State(state): State<AppState>,
    Query(q): Query<PeriodQuery>,
) -> impl IntoResponse {
    let period = q.period.as_deref().unwrap_or("7d");
    if !matches!(period, "today" | "24h" | "7d" | "30d" | "60d" | "all") {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Invalid period" })),
        );
    }
    if matches!(period, "today" | "24h") {
        let mut buckets: Vec<Value> = (0..24)
            .map(|h| {
                json!({
                    "label": format!("{h:02}:00"),
                    "tokens": 0,
                    "cost": 0.0,
                    "requests": 0,
                    "cached": 0,
                    "completion": 0
                })
            })
            .collect();
        let cutoff = if period == "today" {
            Utc::now().format("%Y-%m-%dT00:00:00.000Z").to_string()
        } else {
            crate::db::iso_offset_days(-1)
        };
        if let Ok(rows) = sqlx::query_as::<_, (String, Option<i64>, Option<i64>, Option<f64>, Option<String>)>(
            "SELECT timestamp, promptTokens, completionTokens, cost, tokens FROM usageHistory WHERE timestamp >= $1",
        )
        .bind(&cutoff)
        .fetch_all(&state.db)
        .await
        {
            for (ts, pt_opt, ct_opt, cost_opt, tk_str) in rows {
                let Some(hr) = crate::db::parse_timestamp(&ts).map(|dt| dt.hour() as usize) else {
                    continue;
                };
                if hr < 24 {
                    let pt = pt_opt.unwrap_or(0);
                    let ct = ct_opt.unwrap_or(0);
                    let cost = cost_opt.unwrap_or(0.0);
                    let cached = tk_str
                        .as_deref()
                        .and_then(|s| serde_json::from_str::<Value>(s).ok())
                        .and_then(|v| {
                            v.get("cached_tokens")
                                .or_else(|| v.get("cache_read_input_tokens"))
                                .and_then(Value::as_i64)
                        })
                        .unwrap_or(0);
                    let b = &mut buckets[hr];
                    b["tokens"] = json!(b["tokens"].as_i64().unwrap_or(0) + pt + ct);
                    b["cost"] = json!(b["cost"].as_f64().unwrap_or(0.0) + cost);
                    b["requests"] = json!(b["requests"].as_i64().unwrap_or(0) + 1);
                    b["cached"] = json!(b["cached"].as_i64().unwrap_or(0) + cached);
                    b["completion"] = json!(b["completion"].as_i64().unwrap_or(0) + ct);
                }
            }
        }
        return (StatusCode::OK, Json(Value::Array(buckets)));
    }

    let days: i64 = match period {
        "7d" => 7,
        "30d" => 30,
        "60d" => 60,
        _ => 30,
    };
    let mut day_map: HashMap<String, Value> = HashMap::new();
    if let Ok(rows) = sqlx::query_as::<_, (String, String)>(
        "SELECT dateKey, data FROM usageDaily ORDER BY dateKey ASC",
    )
    .fetch_all(&state.db)
    .await
    {
        for (dk, ds) in rows {
            if let Ok(v) = serde_json::from_str::<Value>(&ds) {
                day_map.insert(dk, v);
            }
        }
    }
    let mut out = Vec::new();
    for offset in (0..days).rev() {
        let dk = crate::db::local_date_offset_days(-offset);
        let d = day_map.get(&dk).unwrap_or(&Value::Null);
        let pt = stats::daily::count(&d["promptTokens"]);
        let ct = stats::daily::count(&d["completionTokens"]);
        let cost = d["cost"].as_f64().unwrap_or(0.0);
        let reqs = stats::daily::count(&d["requests"]);
        let cached = stats::daily::count(&d["cachedTokens"]);
        out.push(json!({
            "label": dk,
            "tokens": pt + ct,
            "cost": cost,
            "requests": reqs,
            "cached": cached,
            "completion": ct,
        }));
    }
    (StatusCode::OK, Json(Value::Array(out)))
}

// ---- /api/usage/providers ----

async fn usage_providers(State(state): State<AppState>) -> impl IntoResponse {
    let mut node_map: HashMap<String, String> = HashMap::new();
    if let Ok(rows) = sqlx::query_as::<_, (String, String)>(
        "SELECT id, name FROM providerNodes WHERE name IS NOT NULL",
    )
    .fetch_all(&state.db)
    .await
    {
        node_map.extend(rows);
    }
    let mut providers = Vec::new();
    if let Ok(rows) = sqlx::query_scalar::<_, String>(
        "SELECT DISTINCT provider FROM requestDetails WHERE provider IS NOT NULL ORDER BY provider ASC",
    )
    .fetch_all(&state.db)
    .await
    {
        for id in rows {
            let name = node_map.get(&id).cloned().unwrap_or_else(|| id.clone());
            providers.push(json!({ "id": id, "name": name }));
        }
    }
    Json(json!({ "providers": providers }))
}

// ---- /api/usage/by-key ----

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ByKeyQuery {
    key_id: Option<String>,
    period: Option<String>,
    start: Option<String>,
    end: Option<String>,
}

fn push_usage_key_filters<'a>(
    qb: &mut QueryBuilder<'a, sqlx::Postgres>,
    raw_key: Option<&'a str>,
    start: Option<&'a str>,
    end: Option<&'a str>,
) {
    let mut sep = " WHERE ";
    if let Some(rk) = raw_key {
        qb.push(sep).push("apiKey = ").push_bind(rk);
        sep = " AND ";
    }
    if let Some(s) = start {
        qb.push(sep).push("timestamp >= ").push_bind(s);
        sep = " AND ";
    }
    if let Some(e) = end {
        qb.push(sep).push("timestamp <= ").push_bind(e);
    }
}

async fn usage_by_key(
    State(state): State<AppState>,
    Query(q): Query<ByKeyQuery>,
) -> impl IntoResponse {
    let period = q.period.as_deref().unwrap_or("7d");
    if !matches!(
        period,
        "today" | "24h" | "7d" | "30d" | "60d" | "all" | "custom"
    ) {
        return no_store_json(
            StatusCode::BAD_REQUEST,
            json!({ "error": "Invalid period" }),
        );
    }
    if period == "custom" {
        let start = q.start.as_deref().unwrap_or("");
        let end = q.end.as_deref().unwrap_or("");
        if !is_valid_date_key(start) || !is_valid_date_key(end) || start > end {
            return no_store_json(
                StatusCode::BAD_REQUEST,
                json!({ "error": "Custom period needs start and end dates (YYYY-MM-DD, start <= end)" }),
            );
        }
    }
    let mut key_obj = Value::Null;
    let mut raw_key: Option<String> = None;
    if let Some(kid) = q.key_id.as_deref() {
        let row: Option<(String, Option<String>, String)> =
            sqlx::query_as("SELECT id, name, key FROM apiKeys WHERE id = $1")
                .bind(kid)
                .fetch_optional(&state.db)
                .await
                .ok()
                .flatten();
        let Some((id, name, raw)) = row else {
            return no_store_json(StatusCode::NOT_FOUND, json!({ "error": "Unknown keyId" }));
        };
        key_obj = json!({
            "id": id,
            "name": name,
            "apiKeyMasked": mask_api_key(&raw),
        });
        raw_key = Some(raw);
    }

    let (start, end) =
        period_bounds(period, q.start.as_deref(), q.end.as_deref()).unwrap_or((None, None));
    let rk = raw_key.as_deref();
    let s_ref = start.as_deref();
    let e_ref = end.as_deref();

    let mut qb_tot = QueryBuilder::new(
        "SELECT COUNT(*)::bigint, COALESCE(SUM(COALESCE(promptTokens,0)),0)::bigint, COALESCE(SUM(COALESCE(completionTokens,0)),0)::bigint, COALESCE(SUM(COALESCE(cost,0)),0)::double precision FROM usageHistory",
    );
    push_usage_key_filters(&mut qb_tot, rk, s_ref, e_ref);
    let totals = qb_tot
        .build_query_as::<(i64, i64, i64, f64)>()
        .fetch_one(&state.db)
        .await
        .map(|(r, p, c, cost)| json!({"requests": r, "promptTokens": p, "completionTokens": c, "cost": cost}))
        .unwrap_or_else(|_| json!({"requests":0,"promptTokens":0,"completionTokens":0,"cost":0.0}));

    let mut qb_model = QueryBuilder::new(
        "SELECT provider, model, COUNT(*)::bigint AS requests, COALESCE(SUM(COALESCE(promptTokens,0)),0)::bigint, COALESCE(SUM(COALESCE(completionTokens,0)),0)::bigint, COALESCE(SUM(COALESCE(cost,0)),0)::double precision FROM usageHistory",
    );
    push_usage_key_filters(&mut qb_model, rk, s_ref, e_ref);
    qb_model.push(" GROUP BY provider, model ORDER BY requests DESC");
    let by_model: Vec<Value> = qb_model
        .build_query_as::<(Option<String>, Option<String>, i64, i64, i64, f64)>()
        .fetch_all(&state.db)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|(p, m, r, pt, ct, cost)| json!({"provider":p,"model":m,"requests":r,"promptTokens":pt,"completionTokens":ct,"cost":cost}))
        .collect();

    let mut qb_prov = QueryBuilder::new(
        "SELECT provider, COUNT(*)::bigint AS requests, COALESCE(SUM(COALESCE(promptTokens,0)),0)::bigint, COALESCE(SUM(COALESCE(completionTokens,0)),0)::bigint, COALESCE(SUM(COALESCE(cost,0)),0)::double precision FROM usageHistory",
    );
    push_usage_key_filters(&mut qb_prov, rk, s_ref, e_ref);
    qb_prov.push(" GROUP BY provider ORDER BY requests DESC");
    let by_provider: Vec<Value> = qb_prov
        .build_query_as::<(Option<String>, i64, i64, i64, f64)>()
        .fetch_all(&state.db)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|(p, r, pt, ct, cost)| json!({"provider":p,"requests":r,"promptTokens":pt,"completionTokens":ct,"cost":cost}))
        .collect();

    let mut qb_ep = QueryBuilder::new(
        "SELECT endpoint, COUNT(*)::bigint AS requests, COALESCE(SUM(COALESCE(promptTokens,0)),0)::bigint, COALESCE(SUM(COALESCE(completionTokens,0)),0)::bigint, COALESCE(SUM(COALESCE(cost,0)),0)::double precision FROM usageHistory",
    );
    push_usage_key_filters(&mut qb_ep, rk, s_ref, e_ref);
    qb_ep.push(" GROUP BY endpoint ORDER BY requests DESC");
    let by_endpoint: Vec<Value> = qb_ep
        .build_query_as::<(Option<String>, i64, i64, i64, f64)>()
        .fetch_all(&state.db)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|(ep, r, pt, ct, cost)| json!({"endpoint":ep,"requests":r,"promptTokens":pt,"completionTokens":ct,"cost":cost}))
        .collect();

    let mut out = json!({
        "period": period,
        "key": key_obj,
        "totals": totals,
        "byModel": by_model,
        "byProvider": by_provider,
        "byEndpoint": by_endpoint,
    });
    if let Some(s) = start {
        out["start"] = json!(s);
    }
    if let Some(e) = end {
        out["end"] = json!(e);
    }
    no_store_json(StatusCode::OK, out)
}

// ---- /api/usage/latency ----

async fn usage_latency(
    State(state): State<AppState>,
    Query(q): Query<PeriodQuery>,
) -> impl IntoResponse {
    let period = q.period.as_deref().unwrap_or("7d");
    let since: Option<String> = match period {
        "24h" => Some(crate::db::iso_offset_days(-1)),
        "7d" => Some(crate::db::iso_offset_days(-7)),
        "30d" => Some(crate::db::iso_offset_days(-30)),
        _ => None,
    };
    let stats =
        crate::services::latency_stats::get_latency_stats(&state.db, since.as_deref(), 5000)
            .await
            .unwrap_or_else(|_| crate::services::latency_stats::compute_latency_stats(&[]));
    let obs = is_observability_enabled(&state.db).await;
    no_store_json(
        StatusCode::OK,
        json!({
            "period": period,
            "samples": stats.samples,
            "ttft": stats.ttft,
            "total": stats.total,
            "byProvider": stats.by_provider,
            "observabilityEnabled": obs,
        }),
    )
}

// ---- /api/usage/logs ----

async fn usage_logs(State(state): State<AppState>) -> impl IntoResponse {
    let mut conn_map: HashMap<String, String> = HashMap::new();
    if let Ok(rows) = sqlx::query_as::<_, (String, Option<String>, Option<String>)>(
        "SELECT id, name, email FROM providerConnections",
    )
    .fetch_all(&state.db)
    .await
    {
        for (id, name, email) in rows {
            if let Some(n) = name.or(email) {
                conn_map.insert(id, n);
            }
        }
    }
    let mut logs = Vec::new();
    if let Ok(rows) = sqlx::query_as::<_, (String, Option<String>, Option<String>, Option<String>, Option<i64>, Option<i64>, Option<String>)>(
        "SELECT timestamp, provider, model, connectionId, promptTokens, completionTokens, status FROM usageHistory ORDER BY id DESC LIMIT 200",
    )
    .fetch_all(&state.db)
    .await
    {
        for (ts, p, m, cid, pt, ct, status) in rows {
            let p_s = p.as_deref().unwrap_or("-");
            let m_s = m.as_deref().unwrap_or("-");
            let acc = cid
                .as_deref()
                .map(|c| conn_map.get(c).map(String::as_str).unwrap_or(c))
                .unwrap_or("-");
            let sent = pt.map(|n| n.to_string()).unwrap_or_else(|| "-".to_string());
            let recv = ct.map(|n| n.to_string()).unwrap_or_else(|| "-".to_string());
            let st = status.as_deref().unwrap_or("-");
            logs.push(format!("{ts} | {m_s} | {p_s} | {acc} | {sent} | {recv} | {st}"));
        }
    }
    Json(Value::Array(logs.into_iter().map(Value::String).collect()))
}

// ---- /api/usage/request-details ----

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RequestDetailsQuery {
    page: Option<i64>,
    page_size: Option<i64>,
    provider: Option<String>,
    model: Option<String>,
    request_id: Option<String>,
    connection_id: Option<String>,
    status: Option<String>,
    start_date: Option<String>,
    end_date: Option<String>,
}

fn push_details_filters<'a>(
    qb: &mut QueryBuilder<'a, sqlx::Postgres>,
    provider: Option<&'a str>,
    model_pat: Option<&'a str>,
    request_id: Option<&'a str>,
    connection_id: Option<&'a str>,
    status: Option<&'a str>,
    start_date: Option<&'a str>,
    end_date: Option<&'a str>,
) {
    let mut sep = " WHERE ";
    if let Some(v) = provider {
        qb.push(sep).push("provider = ").push_bind(v);
        sep = " AND ";
    }
    if let Some(pat) = model_pat {
        qb.push(sep)
            .push("model LIKE ")
            .push_bind(pat)
            .push(" ESCAPE '\\'");
        sep = " AND ";
    }
    if let Some(v) = request_id {
        qb.push(sep).push("id = ").push_bind(v);
        sep = " AND ";
    }
    if let Some(v) = connection_id {
        qb.push(sep).push("connectionId = ").push_bind(v);
        sep = " AND ";
    }
    if let Some(v) = status {
        qb.push(sep).push("status = ").push_bind(v);
        sep = " AND ";
    }
    if let Some(v) = start_date {
        qb.push(sep).push("timestamp >= ").push_bind(v);
        sep = " AND ";
    }
    if let Some(v) = end_date {
        qb.push(sep).push("timestamp <= ").push_bind(v);
    }
}

async fn usage_request_details(
    State(state): State<AppState>,
    Query(q): Query<RequestDetailsQuery>,
) -> impl IntoResponse {
    let page = q.page.unwrap_or(1);
    let page_size = q.page_size.unwrap_or(20);
    if page < 1 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Page must be >= 1" })),
        );
    }
    if !(1..=100).contains(&page_size) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "PageSize must be between 1 and 100" })),
        );
    }
    if let (Some(s), Some(e)) = (&q.start_date, &q.end_date)
        && s > e
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Start date must be before end date." })),
        );
    }

    let prov = q.provider.filter(|s| !s.is_empty());
    let model_pat = q.model.filter(|s| !s.is_empty()).map(|v| {
        let escaped = v
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        format!("%{escaped}%")
    });
    let req_id = q.request_id.filter(|s| !s.is_empty());
    let conn_id = q.connection_id.filter(|s| !s.is_empty());
    let st = q.status.filter(|s| !s.is_empty());
    let sd = q.start_date.filter(|s| !s.is_empty());
    let ed = q.end_date.filter(|s| !s.is_empty());

    let mut qb_cnt = QueryBuilder::new("SELECT COUNT(*)::bigint FROM requestDetails");
    push_details_filters(
        &mut qb_cnt,
        prov.as_deref(),
        model_pat.as_deref(),
        req_id.as_deref(),
        conn_id.as_deref(),
        st.as_deref(),
        sd.as_deref(),
        ed.as_deref(),
    );
    let total_items: i64 = qb_cnt
        .build_query_scalar()
        .fetch_one(&state.db)
        .await
        .unwrap_or(0);

    let total_pages = if total_items == 0 {
        0
    } else {
        (total_items + page_size - 1) / page_size
    };
    let offset = (page - 1) * page_size;

    let mut qb_rows = QueryBuilder::new("SELECT data, timestamp, status FROM requestDetails");
    push_details_filters(
        &mut qb_rows,
        prov.as_deref(),
        model_pat.as_deref(),
        req_id.as_deref(),
        conn_id.as_deref(),
        st.as_deref(),
        sd.as_deref(),
        ed.as_deref(),
    );
    qb_rows
        .push(" ORDER BY timestamp DESC LIMIT ")
        .push_bind(page_size)
        .push(" OFFSET ")
        .push_bind(offset);

    let mut details = Vec::new();
    if let Ok(rows) = qb_rows
        .build_query_as::<(String, String, Option<String>)>()
        .fetch_all(&state.db)
        .await
    {
        for (ds, timestamp, status) in rows {
            if let Ok(mut obj) = serde_json::from_str::<Value>(&ds) {
                if let Some(map) = obj.as_object_mut() {
                    map.entry("timestamp").or_insert_with(|| json!(timestamp));
                    map.entry("status").or_insert_with(|| json!(status));
                    for key in ["request", "providerRequest", "providerResponse", "response"] {
                        if map.contains_key(key) {
                            map.insert(key.to_string(), json!({ "redacted": true }));
                        }
                    }
                }
                details.push(obj);
            }
        }
    }
    let obs = is_observability_enabled(&state.db).await;
    (
        StatusCode::OK,
        Json(json!({
            "details": details,
            "pagination": {
                "page": page,
                "pageSize": page_size,
                "totalItems": total_items,
                "totalPages": total_pages,
                "hasNext": page < total_pages,
                "hasPrev": page > 1,
            },
            "observabilityEnabled": obs,
        })),
    )
}

// ---- /api/usage/stream ----

/// Upstream getActiveRequests recentRequests: newest 20 completed requests, deduped per minute
/// on (model, provider, prompt, completion). Status "200" maps to "ok" like the ring writes it.
async fn recent_requests(db: &PgPool) -> Value {
    recent_requests_for(db, None, None).await
}

async fn recent_requests_for(db: &PgPool, raw_key: Option<&str>, id: Option<&str>) -> Value {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let Ok(rows) = sqlx::query_as::<_, (String, String, String, i64, i64, String, Option<String>)>(
        "SELECT timestamp, COALESCE(model,''), COALESCE(provider,''), COALESCE(promptTokens,0)::bigint, COALESCE(completionTokens,0)::bigint, COALESCE(status,''), meta FROM usageHistory WHERE ($1::text IS NULL OR apiKey IN ($1, $2)) ORDER BY timestamp DESC LIMIT 200",
    )
    .bind(raw_key)
    .bind(id)
    .fetch_all(db)
    .await
    else {
        return json!([]);
    };
    for (ts, model, provider, pt, ct, status, meta) in rows {
        let minute: String = ts.chars().take(16).collect();
        if !seen.insert(format!("{model}|{provider}|{pt}|{ct}|{minute}")) {
            continue;
        }
        let latency = meta
            .and_then(|m| serde_json::from_str::<Value>(&m).ok())
            .and_then(|m| m["latencyMs"].as_f64())
            .map(|v| json!(v))
            .unwrap_or(Value::Null);
        let status = if status == "200" || status.is_empty() {
            "ok".to_string()
        } else {
            status
        };
        out.push(json!({"timestamp": ts, "model": model, "provider": provider, "promptTokens": pt, "completionTokens": ct, "status": status, "latencyMs": latency}));
        if out.len() == 20 {
            break;
        }
    }
    json!(out)
}

async fn usage_stream(State(state): State<AppState>) -> impl IntoResponse {
    struct ReceiverStream(tokio::sync::mpsc::Receiver<Result<Event, Infallible>>);
    impl Stream for ReceiverStream {
        type Item = Result<Event, Infallible>;
        fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            self.0.poll_recv(cx)
        }
    }
    let mut activity_rx = crate::services::pending::subscribe_activity();
    let (tx, rx) = tokio::sync::mpsc::channel(8);
    tokio::spawn(async move {
        let initial_activity = json!(crate::services::pending::active_providers()).to_string();
        if tx
            .send(Ok(Event::default()
                .event("activity")
                .data(initial_activity)))
            .await
            .is_err()
        {
            return;
        }
        let mut interval = tokio::time::interval(Duration::from_secs(1));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut first = true;
        loop {
            tokio::select! {
                biased;
                _ = tx.closed() => break,
                _ = interval.tick() => {
                    let data = if first {
                        first = false;
                        build_usage_stats(&state.db, "all", None, None).await
                    } else {
                        let names: HashMap<String, String> = sqlx::query_as::<_, (String, String)>(
                            "SELECT id, COALESCE(NULLIF(email,''), name, id) FROM providerConnections",
                        )
                        .fetch_all(&state.db)
                        .await
                        .unwrap_or_default()
                        .into_iter()
                        .collect();
                        let (active, pending, err) = crate::services::pending::snapshot(&names);
                        json!({"activeRequests": active, "recentRequests": recent_requests(&state.db).await, "errorProvider": err, "pending": pending})
                    };
                    if tx.send(Ok(Event::default().data(data.to_string()))).await.is_err() {
                        break;
                    }
                }
                res = activity_rx.recv() => {
                    match res {
                        Ok(()) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            let providers = json!(crate::services::pending::active_providers()).to_string();
                            if tx.send(Ok(Event::default().event("activity").data(providers))).await.is_err() {
                                break;
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            }
        }
    });
    Sse::new(ReceiverStream(rx)).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(25))
            .text("ping"),
    )
}

// ---- /api/usage/{connectionId} ----

async fn load_conn(db: &PgPool, id: &str) -> Option<(String, String, i64, Value)> {
    sqlx::query_as::<_, (String, String, i64, String)>(
        "SELECT provider, authType, COALESCE(isActive, 1)::bigint, data FROM providerConnections WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(db)
    .await
    .ok()
    .flatten()
    .map(|(p, at, active, ds)| {
        let data: Value = crate::crypto::parse_data(&ds).unwrap_or(json!({}));
        (p, at, active, data)
    })
}

fn reset_client(data: &Value) -> Result<reqwest::Client, String> {
    let psd = &data["providerSpecificData"];
    if psd["proxyPoolId"]
        .as_str()
        .is_some_and(|s| !s.is_empty() && s != "__none__")
    {
        return Err("Reset actions do not support proxy pools".into());
    }
    crate::services::usage::client_for_proxy(psd)
}

fn is_usage_apikey_provider(p: &str) -> bool {
    matches!(
        p,
        "glm"
            | "glm-cn"
            | "glmt"
            | "minimax"
            | "minimax-cn"
            | "kimi"
            | "deepseek"
            | "kiro"
            | "synthetic"
            | "opencode-go"
            | "opencode-zen"
            | "groq"
            | "vercel-ai-gateway"
            | "commandcode"
            | "orcarouter"
            | "openrouter"
            | "ollama"
            | "codebuddy-cn"
            | "codebuddy-intl"
    )
}

pub(super) async fn usage_connection(
    State(state): State<AppState>,
    Path(connection_id): Path<String>,
    Query(params): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let conn = load_conn(&state.db, &connection_id).await;
    let psd = conn
        .as_ref()
        .map(|c| &c.3["providerSpecificData"])
        .unwrap_or(&Value::Null);
    let pool_id = psd["proxyPoolId"].as_str().unwrap_or("");
    let pool = if pool_id.is_empty() || pool_id == "__none__" {
        Ok(None)
    } else {
        sqlx::query_as::<_, (String, i64)>("SELECT data, isActive FROM proxyPools WHERE id = $1")
            .bind(pool_id)
            .fetch_optional(&state.db)
            .await
            .map(|opt| {
                opt.map(|(raw, active)| {
                    let mut value: Value = serde_json::from_str(&raw).unwrap_or(json!({}));
                    value["isActive"] = json!(active != 0);
                    value
                })
            })
            .map_err(|_| ())
    };
    let proxy = crate::services::connection_proxy::resolve_connection_proxy_config(
        psd,
        pool.as_ref().map(|p| p.as_ref()).map_err(|_| ()),
    );
    let Some((provider, auth_type, is_active, data)) = conn else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "Connection not found" })),
        )
            .into_response();
    };
    if is_active == 0 {
        return Json(json!({ "message": "Usage not available for this connection" }))
            .into_response();
    }
    let is_oauth = auth_type == "oauth";
    let is_apikey_eligible =
        matches!(auth_type.as_str(), "apikey" | "api_key") && is_usage_apikey_provider(&provider);
    let is_lease = auth_type == "mcode-lease"
        && matches!(provider.as_str(), "minimax-code" | "minimax-code-global");
    if !is_oauth && !is_apikey_eligible && !is_lease {
        return Json(json!({ "message": "Usage not available for this connection" }))
            .into_response();
    }

    let access_token = data
        .get("accessToken")
        .or_else(|| data.get("apiKey"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if access_token.is_empty() && !is_lease {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "Credential refresh failed: access token missing" })),
        )
            .into_response();
    }
    let mut data = data;
    data["provider"] = json!(provider);
    data["authType"] = json!(auth_type);
    let is_rate_limited = data.get("errorCode").and_then(Value::as_u64) == Some(429);
    let force = params.get("force").is_some_and(|s| s == "1") || is_rate_limited;
    let read_started_ms = chrono::Utc::now().timestamp_millis();
    let usage = crate::services::usage::get_usage_for_provider(&data, &proxy, force).await;
    if is_rate_limited {
        let _ = crate::services::codex_quota_recovery::release_rate_limit_from_usage(
            &state.db,
            &connection_id,
            &usage,
            read_started_ms,
        )
        .await;
    }
    Json(usage).into_response()
}

async fn claude_reset(
    State(state): State<AppState>,
    Path(connection_id): Path<String>,
    body: axum::body::Bytes,
) -> Response {
    let body: Value = serde_json::from_slice(&body).unwrap_or(json!({}));
    let conn = load_conn(&state.db, &connection_id).await;
    let Some((provider, auth_type, is_active, data)) = conn else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "Connection not found" })),
        )
            .into_response();
    };
    if is_active == 0 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Connection is turned off." })),
        )
            .into_response();
    }
    if provider != "claude" || auth_type != "oauth" {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Limit reset is only available for Claude OAuth connections." })),
        )
            .into_response();
    }
    let client = match reset_client(&data) {
        Ok(c) => c,
        Err(e) => return (StatusCode::BAD_GATEWAY, Json(json!({"error":e}))).into_response(),
    };
    let mut data = data;
    if data["refreshToken"].is_string()
        && (data["expiresAt"].is_string() || data["tokenExpiresAt"].is_string())
    {
        let conn = crate::oauth::Connection {
            id: connection_id.clone(),
            provider: provider.clone(),
            data: data.clone(),
            db: state.db.clone(),
        };
        if let Ok(refreshed) = crate::oauth::refresh_if_needed(conn).await {
            data = refreshed.data;
        }
    }
    let token = data["accessToken"].as_str().unwrap_or("");
    let grant = body["grantId"].as_str().unwrap_or("");
    match crate::services::usage::claude::consume_reset_grant(
        &client,
        "https://api.anthropic.com/api/oauth/profile",
        "https://api.anthropic.com/api/organizations/{org_id}/reset_rate_limits",
        token,
        grant,
    )
    .await
    {
        Ok(mut result) => {
            let status = if result["ok"] == true {
                if let Err(e) = crate::services::codex_quota_recovery::clear_connection_model_locks(
                    &state.db,
                    &connection_id,
                )
                .await
                {
                    tracing::warn!("claude-reset failed to clear local model locks: {e}");
                }
                StatusCode::OK
            } else {
                let code = result["status"].as_u64().unwrap_or(409);
                StatusCode::from_u16(if (400..500).contains(&code) {
                    code as u16
                } else {
                    409
                })
                .unwrap_or(StatusCode::CONFLICT)
            };
            if result["ok"] != true && result["message"].is_null() {
                result["message"] = json!(format!(
                    "Reset not applied: {}",
                    result["reason"]
                        .as_str()
                        .or_else(|| result["result"].as_str())
                        .unwrap_or("unknown")
                ));
            }
            (status, Json(result)).into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, Json(json!({"error":e}))).into_response(),
    }
}

async fn validate_codex_conn(db: &PgPool, connection_id: &str) -> Result<Value, Response> {
    let Some((provider, auth_type, is_active, data)) = load_conn(db, connection_id).await else {
        return Err((
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "Connection not found" })),
        )
            .into_response());
    };
    if is_active == 0 {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Connection is turned off." })),
        )
            .into_response());
    }
    if provider != "codex" {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(
                json!({ "error": "Codex reset credits are only available for Codex connections." }),
            ),
        )
            .into_response());
    }
    if auth_type != "oauth" && auth_type != "access_token" {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Codex reset credits require an OAuth or access-token connection." })),
        )
            .into_response());
    }
    Ok(data)
}

async fn codex_reset_credits_get(
    State(state): State<AppState>,
    Path(connection_id): Path<String>,
) -> Response {
    let data = match validate_codex_conn(&state.db, &connection_id).await {
        Ok(d) => d,
        Err(r) => return r,
    };
    let token = data
        .get("accessToken")
        .and_then(Value::as_str)
        .unwrap_or("");
    if token.is_empty() {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "Credential refresh failed: access token missing" })),
        )
            .into_response();
    }
    let client = match reset_client(&data) {
        Ok(c) => c,
        Err(e) => return (StatusCode::BAD_GATEWAY, Json(json!({"error":e}))).into_response(),
    };
    match crate::services::usage::codex::get_reset_credits(
        &client,
        "https://chatgpt.com/backend-api/wham/rate-limit-reset-credits",
        token,
        &data["providerSpecificData"],
    )
    .await
    {
        Ok(v) => Json(v).into_response(),
        Err(e) => (StatusCode::BAD_GATEWAY, Json(json!({"error":e}))).into_response(),
    }
}

async fn codex_reset_credits_post(
    State(state): State<AppState>,
    Path(connection_id): Path<String>,
) -> Response {
    let data = match validate_codex_conn(&state.db, &connection_id).await {
        Ok(d) => d,
        Err(r) => return r,
    };
    let token = data
        .get("accessToken")
        .and_then(Value::as_str)
        .unwrap_or("");
    if token.is_empty() {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "Credential refresh failed: access token missing" })),
        )
            .into_response();
    }
    let client = match reset_client(&data) {
        Ok(c) => c,
        Err(e) => return (StatusCode::BAD_GATEWAY, Json(json!({"error":e}))).into_response(),
    };
    let id = match crate::services::usage::request_id() {
        Ok(id) => id,
        Err(e) => {
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error":e}))).into_response();
        }
    };
    match crate::services::usage::codex::consume_reset_credit(&client,"https://chatgpt.com/backend-api/wham/rate-limit-reset-credits/consume",token,&id).await {
        Ok(result) if result["ok"] == true => {
            if let Err(e) = crate::services::codex_quota_recovery::clear_connection_model_locks(&state.db, &connection_id).await {
                tracing::warn!("Codex reset credits: failed to clear local locks: {e}");
            }
            Json(json!({"code":result["code"],"reset":true,"windows_reset":result["windowsReset"],"redeemRequestId":id,"credit":result["raw"]["credit"]})).into_response()
        }
        Ok(result) if result["noCredit"] == true => (StatusCode::CONFLICT,Json(json!({"code":"no_credit","reset":false,"windows_reset":result["windowsReset"],"message":"No Codex reset credits available."}))).into_response(),
        Ok(result) => { let code=result["status"].as_u64().unwrap_or(502); let status=StatusCode::from_u16(if (400..500).contains(&code) {code as u16} else {502}).unwrap_or(StatusCode::BAD_GATEWAY); (status,Json(json!({"code":result["code"].as_str().unwrap_or("unknown_response"),"reset":false,"windows_reset":result["windowsReset"],"message":result["message"].as_str().unwrap_or("Codex reset credit consume returned an unexpected response.")}))).into_response() },
        Err(e) => (StatusCode::BAD_GATEWAY,Json(json!({"error":e}))).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::executor::HttpExecutor;
    use axum::{
        body::{Body, to_bytes},
        http::Request,
    };
    use std::sync::Arc;
    use tower::ServiceExt;

    async fn test_app() -> (Router, PgPool) {
        let pool = crate::db::test_pool().await;
        let state = AppState::new(
            pool.clone(),
            Arc::new(HttpExecutor::with_client(reqwest::Client::new())),
            None,
        );
        (router().with_state(state), pool)
    }

    #[tokio::test]
    async fn usage_stats_and_chart_validate_period() {
        let (app, db) = test_app().await;
        crate::db::usage_record(
            &db,
            &crate::db::UsageRow {
                provider: "openai".into(),
                model: "gpt-4o".into(),
                prompt_tokens: 10,
                completion_tokens: 5,
                status: 200,
                request_id: "r1".into(),
                ..Default::default()
            },
            &crate::services::pricing::TokenCounts {
                prompt_tokens: 10,
                completion_tokens: 5,
                ..Default::default()
            },
            None,
        )
        .await
        .unwrap();
        let res = app
            .clone()
            .oneshot(
                Request::get("/api/usage/stats?period=bad")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);

        let res = app
            .clone()
            .oneshot(
                Request::get("/api/usage/stats?period=7d")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let v: Value =
            serde_json::from_slice(&to_bytes(res.into_body(), 65536).await.unwrap()).unwrap();
        assert_eq!(v["totalRequests"], 1);
        let model = &v["byModel"]["gpt-4o (openai)"];
        assert_eq!(model["rawModel"], "gpt-4o");
        assert_eq!(model["promptTokens"], 10);
        assert_eq!(model["completionTokens"], 5);
        assert_eq!(model["requests"], 1);

        let res = app
            .oneshot(
                Request::get("/api/usage/chart?period=7d")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let arr: Value =
            serde_json::from_slice(&to_bytes(res.into_body(), 65536).await.unwrap()).unwrap();
        assert_eq!(arr.as_array().unwrap().len(), 7);
        assert_eq!(arr[6]["requests"], 1);
        assert_eq!(arr[6]["tokens"], 15);
        assert_eq!(arr[6]["completion"], 5);
    }

    #[tokio::test]
    async fn usage_by_key_masks_secret_and_rejects_unknown_id() {
        let (app, db) = test_app().await;
        sqlx::query("INSERT INTO apiKeys(id,key,name,createdAt) VALUES('k1','sk-super-secret-value-1234','dev','now')")
            .execute(&db)
            .await
            .unwrap();
        let res = app
            .clone()
            .oneshot(
                Request::get("/api/usage/by-key?keyId=missing")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::NOT_FOUND);

        let res = app
            .oneshot(
                Request::get("/api/usage/by-key?keyId=k1&period=all")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body = to_bytes(res.into_body(), 65536).await.unwrap();
        let text = String::from_utf8_lossy(&body);
        assert!(!text.contains("sk-super-secret-value-1234"));
    }

    #[tokio::test]
    async fn usage_request_details_redacts_payloads() {
        let (app, db) = test_app().await;
        sqlx::query(
            "INSERT INTO requestDetails(id,timestamp,provider,model,status,data) VALUES('d1','2026-01-01T00:00:00Z','openai','gpt-4o','200',$1)",
        )
        .bind(r#"{"id":"d1","provider":"openai","latency":{"total":120,"ttft":40},"request":{"secret":"prompt"}}"#)
        .execute(&db)
        .await
        .unwrap();
        let res = app
            .clone()
            .oneshot(
                Request::get("/api/usage/request-details?page=1&pageSize=10")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let v: Value =
            serde_json::from_slice(&to_bytes(res.into_body(), 65536).await.unwrap()).unwrap();
        assert_eq!(v["details"][0]["request"]["redacted"], true);
        assert!(v["details"][0]["timestamp"].is_string());
        assert_eq!(v["details"][0]["status"], "200");

        let res = app
            .clone()
            .oneshot(
                Request::get("/api/usage/providers")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);

        let res = app
            .oneshot(
                Request::get("/api/usage/latency?period=all")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let lv: Value =
            serde_json::from_slice(&to_bytes(res.into_body(), 65536).await.unwrap()).unwrap();
        assert_eq!(lv["samples"], 1);
    }

    #[tokio::test]
    async fn usage_logs_stream_and_connection_guards() {
        let (app, db) = test_app().await;
        sqlx::query(
            "INSERT INTO providerConnections(id,provider,authType,isActive,data,createdAt,updatedAt) VALUES('c-off','codex','oauth',0,'{}','now','now')",
        )
        .execute(&db)
        .await
        .unwrap();
        let res = app
            .clone()
            .oneshot(Request::get("/api/usage/logs").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);

        let res = app
            .clone()
            .oneshot(
                Request::get("/api/usage/stream")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);

        let res = app
            .clone()
            .oneshot(
                Request::get("/api/usage/c-off")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let v: Value =
            serde_json::from_slice(&to_bytes(res.into_body(), 65536).await.unwrap()).unwrap();
        assert_eq!(v["message"], "Usage not available for this connection");

        let res = app
            .clone()
            .oneshot(
                Request::post("/api/usage/c-off/claude-reset")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);

        let res = app
            .oneshot(
                Request::get("/api/usage/c-off/codex-reset-credits")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn provider_usage_route_dispatches_real_handler() {
        let (app, db) = test_app().await;
        sqlx::query("INSERT INTO providerConnections(id,provider,authType,isActive,data,createdAt,updatedAt) VALUES('orca','orcarouter','apikey',1,$1,'now','now')")
            .bind(r#"{"apiKey":"example"}"#)
            .execute(&db)
            .await
            .unwrap();
        let response = app
            .oneshot(
                Request::get("/api/usage/orca?force=1")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap();
        assert_eq!(value["plan"], "OrcaRouter");
        assert!(
            value["message"]
                .as_str()
                .unwrap()
                .contains("does not expose")
        );
    }
}
