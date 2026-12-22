use super::{mask_api_key, recent_requests};
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Value, json};
use sqlx::{PgPool, QueryBuilder};
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

type Bounds = (Option<String>, Option<String>);
type Cache = HashMap<(String, String, Bounds), (Instant, Value)>;
static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();

async fn names(db: &PgPool, sql: &str) -> HashMap<String, String> {
    sqlx::query_as::<_, (String, String)>(sql)
        .fetch_all(db)
        .await
        .map(|rows| rows.into_iter().collect())
        .unwrap_or_default()
}

#[path = "obs_usage_daily.rs"]
pub(super) mod daily;

#[cfg(test)]
pub(super) async fn cache_key_scope(db: &PgPool) -> String {
    sqlx::query_scalar("SELECT current_schema()")
        .fetch_one(db)
        .await
        .unwrap_or_default()
}

pub(super) async fn build_usage_stats(
    db: &PgPool,
    period: &str,
    start: Option<&str>,
    end: Option<&str>,
) -> Value {
    let conn_names = names(
        db,
        "SELECT id, COALESCE(NULLIF(name,''),NULLIF(email,''),id) FROM providerConnections",
    )
    .await;
    let bounds = (start.map(str::to_owned), end.map(str::to_owned));
    let scope: String = sqlx::query_scalar("SELECT current_schema()")
        .fetch_one(db)
        .await
        .unwrap_or_default();
    let key = (scope.clone(), period.to_owned(), bounds);
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let cached = cache.lock().ok().and_then(|c| {
        c.get(&key)
            .filter(|(t, _)| t.elapsed() < Duration::from_secs(3))
            .map(|(_, v)| v.clone())
    });
    let mut out = match cached {
        Some(v) => v,
        None => {
            let value = if matches!(period, "today" | "24h") {
                aggregate(db, start, end, &conn_names, None).await
            } else {
                daily::aggregate_daily(db, start, end, &conn_names).await
            };
            if let Ok(value) = &value
                && !scope.is_empty()
                && let Ok(mut c) = cache.lock()
            {
                c.retain(|_, (t, _)| t.elapsed() < Duration::from_secs(3));
                if c.len() >= 32 {
                    c.clear();
                }
                c.insert(key, (Instant::now(), value.clone()));
            }
            value.unwrap_or_else(|error| {
                tracing::warn!(%error, "usage stats aggregation failed");
                empty_stats()
            })
        }
    };
    let (active, pending, error) = crate::services::pending::snapshot(&conn_names);
    out["activeRequests"] = active;
    out["pending"] = pending;
    out["errorProvider"] = error;
    out["recentRequests"] = recent_requests(db).await;
    out["last10Minutes"] = last_ten_minutes(db, None, None).await;
    out
}

pub(super) async fn build_key_stats(
    db: &PgPool,
    start: Option<&str>,
    end: Option<&str>,
    id: &str,
    raw: &str,
) -> sqlx::Result<Value> {
    let conn_names = names(
        db,
        "SELECT id, COALESCE(NULLIF(name,''),NULLIF(email,''),id) FROM providerConnections",
    )
    .await;
    let mut out = aggregate(db, start, end, &conn_names, Some((id, raw))).await?;
    out["activeRequests"] = json!([]);
    out["pending"] = json!({"byAccount":{},"byModel":{}});
    out["errorProvider"] = json!("");
    out["recentRequests"] = super::recent_requests_for(db, Some(raw), Some(id)).await;
    out["last10Minutes"] = last_ten_minutes(db, Some(raw), Some(id)).await;
    Ok(out)
}

async fn last_ten_minutes(db: &PgPool, raw_key: Option<&str>, id: Option<&str>) -> Value {
    let mut buckets = vec![(0i64, 0i64, 0i64, 0.0f64); 10];
    let now_dt = Utc::now();
    let now_min = now_dt.timestamp().div_euclid(60);
    let start_secs = (now_min - 9) * 60;
    let start_iso = DateTime::<Utc>::from_timestamp(start_secs, 0)
        .unwrap_or(now_dt)
        .to_rfc3339_opts(SecondsFormat::Millis, true);
    let end_iso = crate::db::now_iso();
    match sqlx::query_as::<_, (String, Option<i64>, Option<i64>, Option<f64>)>(
        "SELECT timestamp, promptTokens, completionTokens, cost FROM usageHistory WHERE timestamp >= $1 AND timestamp <= $2 AND ($3::text IS NULL OR apiKey IN ($3, $4))",
    )
    .bind(&start_iso)
    .bind(&end_iso)
    .bind(raw_key)
    .bind(id)
    .fetch_all(db)
    .await
    {
        Ok(rows) => {
            for (ts, pt, ct, cost) in rows {
                let Some(dt) = crate::db::parse_timestamp(&ts) else {
                    continue;
                };
                let index = (dt.timestamp().div_euclid(60)) - now_min + 9;
                if let Ok(index) = usize::try_from(index)
                    && let Some(b) = buckets.get_mut(index)
                {
                    b.0 += 1;
                    b.1 += pt.unwrap_or(0);
                    b.2 += ct.unwrap_or(0);
                    b.3 += cost.unwrap_or(0.0);
                }
            }
        }
        Err(error) => tracing::warn!(%error, "live usage minute aggregation failed"),
    }
    json!(
        buckets
            .into_iter()
            .map(|(r, p, c, cost)| json!({"requests":r,"promptTokens":p,"completionTokens":c,"cost":cost}))
            .collect::<Vec<_>>()
    )
}

fn empty_stats() -> Value {
    json!({"totalRequests":0,"totalPromptTokens":0,"totalCompletionTokens":0,"totalCachedTokens":0,"totalCost":0.0,
        "byProvider":{},"byModel":{},"byAccount":{},"byApiKey":{},"byEndpoint":{}})
}

#[derive(Hash, PartialEq, Eq)]
struct Dimensions(
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);
struct Bucket {
    section: &'static str,
    key: String,
    value: Value,
    cost: f64,
    requests: i64,
    prompt_tokens: i64,
    completion_tokens: i64,
    cached_tokens: i64,
}

async fn aggregate(
    db: &PgPool,
    start: Option<&str>,
    end: Option<&str>,
    connections: &HashMap<String, String>,
    selected: Option<(&str, &str)>,
) -> sqlx::Result<Value> {
    let nodes = names(
        db,
        "SELECT id, name FROM providerNodes WHERE name IS NOT NULL",
    )
    .await;
    let keys = names(db, "SELECT key, name FROM apiKeys WHERE name IS NOT NULL").await;
    let mut qb: QueryBuilder<'_, sqlx::Postgres> = QueryBuilder::new(
        "SELECT timestamp, provider, model, connectionId, apiKey, endpoint, promptTokens, completionTokens, cost, tokens FROM usageHistory",
    );
    if let Some((id, raw)) = selected {
        qb.push(" WHERE apiKey IN (")
            .push_bind(id)
            .push(", ")
            .push_bind(raw)
            .push(")");
        if let Some(start) = start {
            qb.push(" AND timestamp >= ").push_bind(start);
        }
        if let Some(end) = end {
            qb.push(" AND timestamp <= ").push_bind(end);
        }
    } else {
        super::push_usage_key_filters(&mut qb, None, start, end);
    }
    let rows: Vec<(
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
    )> = qb.build_query_as().fetch_all(db).await?;

    let mut total_requests = 0i64;
    let mut total_prompt = 0i64;
    let mut total_completion = 0i64;
    let mut total_cached = 0i64;
    let mut total_cost = 0.0f64;
    let mut buckets: Vec<Bucket> = Vec::new();
    let mut bucket_ids: HashMap<(&'static str, String), usize> = HashMap::new();
    let mut groups: HashMap<Dimensions, Vec<usize>> = HashMap::new();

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

        let dims = Dimensions(prov_opt, model_opt, conn_id, api_key, endpoint_opt);
        let ids = groups.entry(dims).or_insert_with_key(|dims| {
            let provider = dims.0.as_deref().unwrap_or("unknown");
            let model = dims.1.as_deref().unwrap_or("unknown");
            let display = nodes.get(provider).map(String::as_str).unwrap_or(provider);
            let metadata =
                json!({"rawModel":model,"provider":display,"providerRaw":provider,"lastUsed":ts});
            let mut entries = vec![
                ("byProvider", provider.to_owned(), json!({})),
                ("byModel", format!("{model} ({provider})"), metadata.clone()),
            ];
            if let Some(cid) = &dims.2 {
                let name = connections
                    .get(cid)
                    .cloned()
                    .unwrap_or_else(|| format!("Account {cid}..."));
                let mut meta = metadata.clone();
                meta["connectionId"] = json!(cid);
                meta["accountName"] = json!(name);
                entries.push(("byAccount", format!("{model} ({provider} - {name})"), meta));
            }
            let mut meta = metadata.clone();
            let bucket = match dims.3.as_deref().map(str::trim).filter(|k| !k.is_empty()) {
                Some(k) => {
                    let k = selected.map_or(k, |(_, raw)| raw);
                    let masked = mask_api_key(k);
                    meta["apiKeyMasked"] = json!(masked);
                    meta["keyName"] = json!(keys.get(k).unwrap_or(&masked));
                    meta["apiKeyKey"] = json!(masked);
                    selected.map_or(masked, |(id, _)| id.to_owned())
                }
                None => {
                    meta["apiKeyMasked"] = Value::Null;
                    meta["keyName"] = json!("Local (No API Key)");
                    meta["apiKeyKey"] = json!("local-no-key");
                    "local-no-key".to_owned()
                }
            };
            entries.push(("byApiKey", format!("{bucket}|{model}|{provider}"), meta));
            let endpoint = dims.4.as_deref().unwrap_or("Unknown");
            let mut meta = metadata;
            meta["endpoint"] = json!(endpoint);
            entries.push(("byEndpoint", format!("{endpoint}|{model}|{provider}"), meta));
            entries
                .into_iter()
                .map(|(section, key, value)| {
                    *bucket_ids.entry((section, key.clone())).or_insert_with(|| {
                        let id = buckets.len();
                        buckets.push(Bucket {
                            section,
                            key,
                            value,
                            cost: 0.0,
                            requests: 0,
                            prompt_tokens: 0,
                            completion_tokens: 0,
                            cached_tokens: 0,
                        });
                        id
                    })
                })
                .collect()
        });
        for &id in ids.iter() {
            let b = &mut buckets[id];
            b.requests += 1;
            b.prompt_tokens += pt;
            b.completion_tokens += ct;
            b.cached_tokens += cached;
            b.cost += cost;
        }
    }

    let mut out = empty_stats();
    out["totalRequests"] = json!(total_requests);
    out["totalPromptTokens"] = json!(total_prompt);
    out["totalCompletionTokens"] = json!(total_completion);
    out["totalCachedTokens"] = json!(total_cached);
    out["totalCost"] = json!(total_cost);
    for mut bucket in buckets {
        bucket.value["requests"] = json!(bucket.requests);
        bucket.value["promptTokens"] = json!(bucket.prompt_tokens);
        bucket.value["completionTokens"] = json!(bucket.completion_tokens);
        bucket.value["cachedTokens"] = json!(bucket.cached_tokens);
        bucket.value["cost"] = json!(bucket.cost);
        out[bucket.section][bucket.key] = bucket.value;
    }
    Ok(out)
}

#[cfg(test)]
#[path = "obs_usage_stats_tests.rs"]
mod tests;
