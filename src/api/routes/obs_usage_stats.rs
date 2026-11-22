use super::{mask_api_key, recent_requests};
use rusqlite::{Connection, params_from_iter};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

type Bounds = (Option<String>, Option<String>);
type Cache = HashMap<(String, String, Bounds), (Instant, Value)>;
static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();

fn names(db: &Connection, sql: &str) -> HashMap<String, String> {
    let Ok(mut stmt) = db.prepare(sql) else {
        return HashMap::new();
    };
    let Ok(rows) = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))) else {
        return HashMap::new();
    };
    rows.flatten().collect()
}

#[path = "obs_usage_daily.rs"]
pub(super) mod daily;

pub(super) fn build_usage_stats(
    db: &Connection,
    period: &str,
    start: Option<&str>,
    end: Option<&str>,
) -> Value {
    let conn_names = names(
        db,
        "SELECT id, COALESCE(NULLIF(name,''),NULLIF(email,''),id) FROM providerConnections",
    );
    let bounds = (start.map(str::to_owned), end.map(str::to_owned));
    // File identity prevents leaking one database's usage into another. In-memory DBs bypass cache.
    let path = db.path().unwrap_or_default().to_owned();
    let key = (path.clone(), period.to_owned(), bounds);
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let cached = if path.is_empty() {
        None
    } else {
        cache.lock().ok().and_then(|c| {
            c.get(&key)
                .filter(|(t, _)| t.elapsed() < Duration::from_secs(3))
                .map(|(_, v)| v.clone())
        })
    };
    let mut out = cached.unwrap_or_else(|| {
        let value = if matches!(period, "today" | "24h") {
            aggregate(db, start, end, &conn_names)
        } else {
            daily::aggregate_daily(db, start, end, &conn_names)
        };
        if !path.is_empty()
            && let Ok(value) = &value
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
    });
    let (active, pending, error) = crate::services::pending::snapshot(&conn_names);
    out["activeRequests"] = active;
    out["pending"] = pending;
    out["errorProvider"] = error;
    out["recentRequests"] = recent_requests(db);
    out["last10Minutes"] = last_ten_minutes(db);
    out
}

fn last_ten_minutes(db: &Connection) -> Value {
    let mut buckets =
        vec![json!({"requests":0,"promptTokens":0,"completionTokens":0,"cost":0.0}); 10];
    let result = (|| -> rusqlite::Result<()> {
        let mut stmt = db.prepare("SELECT (unixepoch(timestamp)/60)-(unixepoch('now')/60)+9, COUNT(*), COALESCE(SUM(promptTokens),0), COALESCE(SUM(completionTokens),0), COALESCE(SUM(cost),0) FROM usageHistory WHERE timestamp >= strftime('%Y-%m-%dT%H:%M:%fZ',(unixepoch('now')/60-9)*60,'unixepoch') AND timestamp <= strftime('%Y-%m-%dT%H:%M:%fZ','now') GROUP BY 1")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let index: i64 = row.get(0)?;
            if let Ok(index) = usize::try_from(index)
                && let Some(bucket) = buckets.get_mut(index)
            {
                *bucket = json!({"requests":row.get::<_,i64>(1)?,"promptTokens":row.get::<_,i64>(2)?,"completionTokens":row.get::<_,i64>(3)?,"cost":row.get::<_,f64>(4)?});
            }
        }
        Ok(())
    })();
    if let Err(error) = result {
        tracing::warn!(%error, "live usage minute aggregation failed");
    }
    json!(buckets)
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
}

fn aggregate(
    db: &Connection,
    start: Option<&str>,
    end: Option<&str>,
    connections: &HashMap<String, String>,
) -> rusqlite::Result<Value> {
    let transaction = db.unchecked_transaction()?;
    let nodes = names(
        db,
        "SELECT id,name FROM providerNodes WHERE name IS NOT NULL",
    );
    let keys = names(db, "SELECT key,name FROM apiKeys WHERE name IS NOT NULL");
    let mut conditions = Vec::new();
    let mut params = Vec::new();
    if let Some(s) = start {
        conditions.push("timestamp >= ?");
        params.push(s);
    }
    if let Some(e) = end {
        conditions.push("timestamp <= ?");
        params.push(e);
    }
    let filter = if conditions.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", conditions.join(" AND "))
    };
    let mut out = empty_stats();
    let mut buckets: Vec<Bucket> = Vec::new();
    let mut bucket_ids = HashMap::new();
    let mut groups: HashMap<Dimensions, Vec<usize>> = HashMap::new();
    let mut total_cost = 0.0;
    // Stored costs are already priced. Keep their original scan/addition order: SQLite's
    // compensated SUM and regrouping f64 additions are not bit-for-bit equivalent.
    // This narrow pass also preserves legacy lastUsed (first seen, not necessarily latest).
    let mut stmt = db.prepare(&format!("SELECT timestamp,provider,model,connectionId,apiKey,endpoint,cost FROM usageHistory {filter}"))?;
    let mut rows = stmt.query(params_from_iter(params.iter()))?;
    while let Some(row) = rows.next()? {
        let ts: String = row.get(0)?;
        let dims = Dimensions(
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
            row.get(5)?,
        );
        let cost = row.get::<_, Option<f64>>(6)?.unwrap_or(0.0);
        total_cost += cost;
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
                    let masked = mask_api_key(k);
                    meta["apiKeyMasked"] = json!(masked);
                    meta["keyName"] = json!(keys.get(k).unwrap_or(&masked));
                    meta["apiKeyKey"] = json!(masked);
                    masked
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
                .map(|(section, key, mut value)| {
                    *bucket_ids.entry((section, key.clone())).or_insert_with(|| {
                        for field in [
                            "requests",
                            "promptTokens",
                            "completionTokens",
                            "cachedTokens",
                        ] {
                            value[field] = json!(0);
                        }
                        let id = buckets.len();
                        buckets.push(Bucket {
                            section,
                            key,
                            value,
                            cost: 0.0,
                        });
                        id
                    })
                })
                .collect()
        });
        for &id in ids.iter() {
            buckets[id].cost += cost;
        }
    }
    // JSON1 guards malformed documents and preserves serde_json's integer-only,
    // first-present-key semantics (including explicit null and non-integer values).
    let sql = format!(
        "WITH source AS (
        SELECT *, CASE WHEN json_valid(tokens) THEN tokens ELSE '{{}}' END AS tk
        FROM usageHistory {filter}
    ), parsed AS (
        SELECT *, CASE WHEN json_type(tk,'$.cached_tokens') IS NOT NULL THEN '$.cached_tokens'
            ELSE '$.cache_read_input_tokens' END AS cp FROM source
    ) SELECT provider,model,connectionId,apiKey,endpoint,COUNT(*),
        COALESCE(SUM(promptTokens),0),COALESCE(SUM(completionTokens),0),
        SUM(CASE WHEN json_type(tk,cp) = 'integer' AND typeof(json_extract(tk,cp)) = 'integer'
            THEN json_extract(tk,cp) ELSE 0 END),MAX(timestamp)
        FROM parsed GROUP BY provider,model,connectionId,apiKey,endpoint"
    );
    let mut stmt = db.prepare(&sql)?;
    let mut rows = stmt.query(params_from_iter(params.iter()))?;
    while let Some(row) = rows.next()? {
        let dims = Dimensions(
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
        );
        let counts = [row.get::<_, i64>(5)?, row.get(6)?, row.get(7)?, row.get(8)?];
        for (field, count) in [
            "totalRequests",
            "totalPromptTokens",
            "totalCompletionTokens",
            "totalCachedTokens",
        ]
        .into_iter()
        .zip(counts)
        {
            out[field] = json!(out[field].as_i64().unwrap() + count);
        }
        if let Some(ids) = groups.get(&dims) {
            for &id in ids {
                for (field, count) in [
                    "requests",
                    "promptTokens",
                    "completionTokens",
                    "cachedTokens",
                ]
                .into_iter()
                .zip(counts)
                {
                    let value = &mut buckets[id].value;
                    value[field] = json!(value[field].as_i64().unwrap() + count);
                }
            }
        }
    }
    out["totalCost"] = json!(total_cost);
    for mut bucket in buckets {
        bucket.value["cost"] = json!(bucket.cost);
        out[bucket.section][bucket.key] = bucket.value;
    }
    transaction.commit()?;
    Ok(out)
}

#[cfg(test)]
#[path = "obs_usage_stats_tests.rs"]
mod tests;
