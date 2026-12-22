use anyhow::{Context, Result, bail};
use chrono::{DateTime, Duration as ChronoDuration, Local, NaiveDate, NaiveDateTime, TimeZone, Utc};
use serde_json::Value;
use sqlx::{
    PgPool, Postgres, Row, Transaction,
    postgres::{PgConnectOptions, PgPoolOptions},
};
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Upstream `schema.js` SCHEMA_VERSION, stored as `_meta.backupSchemaVersion`.
pub const SCHEMA_VERSION: i64 = 6;
/// Upstream `migrations/index.js` latestVersion(), stored as `_meta.schemaVersion`.
pub const MIGRATION_VERSION: i64 = 1;

pub fn database_url() -> Result<String> {
    for key in ["POLARIS_DATABASE_URL", "DATABASE_URL"] {
        if let Ok(val) = std::env::var(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Ok(trimmed.to_owned());
            }
        }
    }
    bail!("DATABASE_URL (or POLARIS_DATABASE_URL) must be set for PostgreSQL storage");
}

fn db_pool_size() -> u32 {
    std::env::var("POLARIS_DB_POOL")
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .map(|n| n.clamp(2, 50))
        .unwrap_or(10)
}

/// Open PostgreSQL connection pool and run schema migrations.
pub async fn open(url: &str) -> Result<PgPool> {
    let opts = PgConnectOptions::from_str(url).context("invalid PostgreSQL DATABASE_URL")?;
    let pool = PgPoolOptions::new()
        .max_connections(db_pool_size())
        .acquire_timeout(Duration::from_secs(10))
        .idle_timeout(Duration::from_secs(300))
        .connect_with(opts)
        .await
        .context("connect postgres")?;
    guard_schema(&pool).await?;
    migrate(&pool).await?;
    Ok(pool)
}

/// Refuse to migrate an existing PostgreSQL database whose schema version is unknown or unsupported.
pub async fn guard_schema(pool: &PgPool) -> Result<()> {
    let existing_tables: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM information_schema.tables
         WHERE table_schema = current_schema() AND table_type = 'BASE TABLE'",
    )
    .fetch_one(pool)
    .await?;

    if existing_tables > 0 {
        let has_meta: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM information_schema.tables
                WHERE table_schema = current_schema() AND table_name = '_meta'
            )",
        )
        .fetch_one(pool)
        .await?;
        let meta = async |k: &str| -> Result<i64> {
            let v: Option<String> = sqlx::query_scalar("SELECT value FROM _meta WHERE key = $1")
                .bind(k)
                .fetch_optional(pool)
                .await?;
            Ok(v.and_then(|s| s.parse().ok()).unwrap_or(0))
        };
        let (mig, back) = if has_meta {
            (meta("schemaVersion").await?, meta("backupSchemaVersion").await?)
        } else {
            (0, 0)
        };
        let supported = (1..=MIGRATION_VERSION).contains(&mig) && back <= SCHEMA_VERSION
            || (mig == SCHEMA_VERSION && back == 0);
        if !supported {
            bail!(
                "refusing to migrate PostgreSQL database: schemaVersion {mig} / backupSchemaVersion {back} is not supported (expected <= {MIGRATION_VERSION} / {SCHEMA_VERSION})"
            );
        }
    }
    Ok(())
}

pub fn is_unique_violation(err: &sqlx::Error) -> bool {
    matches!(err, sqlx::Error::Database(db) if db.code().as_deref() == Some("23505"))
}

// ---- Timestamp & Calendar Helpers (replacing SQLite strftime/julianday) ----

pub fn now_iso() -> String {
    Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

pub fn iso_offset_secs(delta_secs: i64) -> String {
    (Utc::now() + ChronoDuration::seconds(delta_secs))
        .format("%Y-%m-%dT%H:%M:%S%.3fZ")
        .to_string()
}

pub fn iso_offset_days(delta_days: i64) -> String {
    iso_offset_secs(delta_days.saturating_mul(86_400))
}

pub fn local_date_offset_days(delta_days: i64) -> String {
    (Local::now().date_naive() + ChronoDuration::days(delta_days))
        .format("%Y-%m-%d")
        .to_string()
}

pub fn local_day_start_utc_iso() -> String {
    let today = Local::now().date_naive();
    let naive = today.and_hms_opt(0, 0, 0).expect("valid midnight");
    let local_dt = Local
        .from_local_datetime(&naive)
        .earliest()
        .or_else(|| Local.from_local_datetime(&naive).latest())
        .unwrap_or_else(Local::now);
    local_dt
        .with_timezone(&Utc)
        .format("%Y-%m-%dT%H:%M:%S%.3fZ")
        .to_string()
}

pub fn parse_timestamp(s: &str) -> Option<DateTime<Utc>> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }
    if let Ok(ndt) = NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M:%S%.f") {
        return Some(ndt.and_utc());
    }
    if let Ok(ndt) = NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M:%S") {
        return Some(ndt.and_utc());
    }
    if let Ok(ndt) = NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%dT%H:%M:%S%.f") {
        return Some(ndt.and_utc());
    }
    if let Ok(ndt) = NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%dT%H:%M:%S") {
        return Some(ndt.and_utc());
    }
    if let Ok(d) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d") {
        return d.and_hms_opt(0, 0, 0).map(|ndt| ndt.and_utc());
    }
    None
}

pub fn local_date_of(ts: Option<&str>) -> String {
    match ts.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => {
            if let Some(dt) = parse_timestamp(raw) {
                dt.with_timezone(&Local).format("%Y-%m-%d").to_string()
            } else if raw.len() >= 10 && raw.as_bytes()[4] == b'-' && raw.as_bytes()[7] == b'-' {
                raw[..10].to_string()
            } else {
                local_date_offset_days(0)
            }
        }
        None => local_date_offset_days(0),
    }
}

pub fn seconds_until(ts: &str) -> Option<f64> {
    parse_timestamp(ts).map(|dt| (dt - Utc::now()).num_milliseconds() as f64 / 1000.0)
}

pub fn is_future(ts: &str) -> bool {
    seconds_until(ts).is_some_and(|s| s > 0.0)
}

pub fn is_after(a: &str, b: &str) -> bool {
    match (parse_timestamp(a), parse_timestamp(b)) {
        (Some(ta), Some(tb)) => ta > tb,
        _ => false,
    }
}

pub fn unix_millis_of(ts: &str) -> Option<f64> {
    parse_timestamp(ts).map(|dt| dt.timestamp_millis() as f64)
}

// ---- Schema & Migration ----

fn map_column_type(raw: &str) -> String {
    let upper = raw.trim();
    if upper.contains("INTEGER PRIMARY KEY AUTOINCREMENT") {
        return "BIGSERIAL PRIMARY KEY".to_string();
    }
    let mut out = upper.to_string();
    if out.starts_with("INTEGER") {
        out = format!("BIGINT{}", &out["INTEGER".len()..]);
    } else if out.starts_with("REAL") {
        out = format!("DOUBLE PRECISION{}", &out["REAL".len()..]);
    }
    out
}

pub async fn migrate(pool: &PgPool) -> Result<()> {
    let schema: Value = serde_json::from_str(include_str!("providers/schema.json"))?;
    let tables = schema.as_object().context("invalid schema snapshot")?;
    let mut tx = pool.begin().await?;

    for (name, def) in tables {
        let table_lower = name.to_ascii_lowercase();
        let columns = def["columns"]
            .as_object()
            .context("invalid schema columns")?;
        let mut definitions: Vec<String> = columns
            .iter()
            .map(|(col, value)| {
                let col_lower = col.to_ascii_lowercase();
                let mapped = map_column_type(value.as_str().unwrap_or("TEXT"));
                format!("{col_lower} {mapped}")
            })
            .collect();
        if let Some(pk) = def["primaryKey"].as_str() {
            definitions.push(pk.to_ascii_lowercase());
        }
        let ddl = format!(
            "CREATE TABLE IF NOT EXISTS {table_lower} ({})",
            definitions.join(", ")
        );
        sqlx::query(&ddl).execute(&mut *tx).await?;

        let existing_cols: Vec<String> = sqlx::query_scalar(
            "SELECT column_name::text FROM information_schema.columns
             WHERE table_schema = current_schema() AND table_name = $1",
        )
        .bind(&table_lower)
        .fetch_all(&mut *tx)
        .await?;

        for (col, value) in columns {
            let col_lower = col.to_ascii_lowercase();
            if !existing_cols.iter().any(|c| c == &col_lower) {
                let raw_def = value.as_str().context("invalid column definition")?;
                let alter_def = map_column_type(raw_def)
                    .replace("PRIMARY KEY", "")
                    .replace("UNIQUE", "")
                    .trim()
                    .to_string();
                let alter = format!(
                    "ALTER TABLE {table_lower} ADD COLUMN IF NOT EXISTS {col_lower} {alter_def}"
                );
                sqlx::query(&alter).execute(&mut *tx).await?;
            }
        }

        if let Some(indexes) = def["indexes"].as_array() {
            for index in indexes {
                let idx_sql = index.as_str().context("invalid index")?;
                sqlx::query(idx_sql).execute(&mut *tx).await?;
            }
        }
    }

    sqlx::query("CREATE UNIQUE INDEX IF NOT EXISTS idx_settings_id ON settings(id)")
        .execute(&mut *tx)
        .await?;

    for (key, value) in [
        ("schemaVersion", MIGRATION_VERSION.to_string()),
        ("backupSchemaVersion", SCHEMA_VERSION.to_string()),
        ("engine", "postgresql".to_string()),
    ] {
        sqlx::query(
            "INSERT INTO _meta(key, value) VALUES($1, $2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        )
        .bind(key)
        .bind(value)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(())
}

pub async fn schema_version(pool: &PgPool) -> Result<i64> {
    let v: Option<String> = sqlx::query_scalar("SELECT value FROM _meta WHERE key = 'schemaVersion'")
        .fetch_optional(pool)
        .await?;
    Ok(v.and_then(|s| s.parse().ok()).unwrap_or(0))
}

// ---- reasoning replay ----
// Entries are disposable: a wrong key, tampered row or expired entry is a cache miss.

const REPLAY_TTL_SECS: i64 = 7 * 24 * 60 * 60;
const REPLAY_MAX_BYTES: usize = 3 * 1024 * 1024;
const REPLAY_MAX_ROWS: i64 = 30_000;
const REPLAY_MAX_TOTAL: i64 = 128 * 1024 * 1024;

pub async fn read_replay(pool: &PgPool, secret: &[u8; 32], keys: &[String]) -> Result<std::collections::HashMap<String, Value>> {
    let rows: Vec<(String, i64, String)> = sqlx::query_as(
        "SELECT key, expiresat, payload FROM thinkingcache WHERE key = ANY($1) AND expiresat > $2",
    )
    .bind(keys)
    .bind(Utc::now().timestamp())
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(key, expires, payload)| {
            // The key and expiry are sealed with the value, so a row cannot be moved to another scope.
            let plain = crate::crypto::decrypt_with(secret, &payload)?;
            let (bound_key, bound_expiry, value): (String, i64, Value) = serde_json::from_str(&plain).ok()?;
            (bound_key == key && bound_expiry == expires).then_some((key, value))
        })
        .collect())
}

/// Save one completed turn atomically. `None` deletes an entry.
pub async fn write_replay(pool: &PgPool, secret: &[u8; 32], changes: &[(String, Option<Value>)]) -> Result<()> {
    let expires = Utc::now().timestamp() + REPLAY_TTL_SECS;
    let mut sealed = Vec::with_capacity(changes.len());
    for (key, value) in changes {
        let payload = match value {
            None => None,
            Some(value) => {
                let plain = serde_json::to_string(&(key, expires, value))?;
                let payload = crate::crypto::encrypt_with(secret, &plain).ok_or_else(|| anyhow::anyhow!("encryption failed"))?;
                anyhow::ensure!(payload.len() <= REPLAY_MAX_BYTES, "oversized entry");
                Some(payload)
            }
        };
        sealed.push((key, payload));
    }
    // One lock order for every writer, so two turns with the same signatures cannot deadlock.
    sealed.sort_by_key(|(key, _)| *key);
    let mut tx = pool.begin().await?;
    for (key, payload) in sealed {
        match payload {
            None => sqlx::query("DELETE FROM thinkingcache WHERE key = $1").bind(key).execute(&mut *tx).await?,
            Some(payload) => sqlx::query(
                "INSERT INTO thinkingcache (key, expiresat, payload) VALUES ($1, $2, $3)
                 ON CONFLICT (key) DO UPDATE SET expiresat = excluded.expiresat, payload = excluded.payload",
            )
            .bind(key).bind(expires).bind(payload).execute(&mut *tx).await?,
        };
    }
    tx.commit().await?;
    // ponytail: prune every 64 writes, so the table can pass its limit by at most 64 turns.
    static WRITES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
    if WRITES.fetch_add(1, std::sync::atomic::Ordering::Relaxed).is_multiple_of(64) {
        prune_replay(pool).await?;
    }
    Ok(())
}

/// Remove expired entries, then the oldest ones above the row and size limits.
pub async fn prune_replay(pool: &PgPool) -> Result<()> {
    sqlx::query("DELETE FROM thinkingcache WHERE expiresat <= $1").bind(Utc::now().timestamp()).execute(pool).await?;
    sqlx::query(
        "DELETE FROM thinkingcache WHERE key IN (
            SELECT key FROM (SELECT key, row_number() OVER recent AS position,
                sum(octet_length(payload)) OVER recent AS bytes FROM thinkingcache
                WINDOW recent AS (ORDER BY expiresat DESC, key)) ranked
            WHERE position > $1 OR bytes > $2)",
    )
    .bind(REPLAY_MAX_ROWS).bind(REPLAY_MAX_TOTAL).execute(pool).await?;
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn replay_rows_are_encrypted_key_bound_and_expire() {
    let pool = test_pool().await;
    let secret = [61; 32];
    let value = serde_json::json!({"signature":"secret-provider-signed-turn"});
    let keys = ["a".to_string(), "b".to_string()];
    write_replay(&pool, &secret, &[(keys[0].clone(), Some(value.clone()))]).await.unwrap();
    assert_eq!(read_replay(&pool, &secret, &keys).await.unwrap(), std::collections::HashMap::from([(keys[0].clone(), value)]));
    assert!(read_replay(&pool, &[62; 32], &keys).await.unwrap().is_empty());
    let payload: String = sqlx::query_scalar("SELECT payload FROM thinkingcache").fetch_one(&pool).await.unwrap();
    assert!(crate::crypto::is_envelope(&payload) && !payload.contains("secret-provider-signed-turn"));
    // A row copied onto another key must not decrypt into that scope.
    sqlx::query("INSERT INTO thinkingcache (key, expiresat, payload) SELECT 'b', expiresat, payload FROM thinkingcache").execute(&pool).await.unwrap();
    assert!(!read_replay(&pool, &secret, &keys).await.unwrap().contains_key("b"));
    sqlx::query("UPDATE thinkingcache SET expiresat = 1 WHERE key = 'a'").execute(&pool).await.unwrap();
    assert!(!read_replay(&pool, &secret, &keys).await.unwrap().contains_key("a"));
    prune_replay(&pool).await.unwrap();
    let left: Vec<String> = sqlx::query_scalar("SELECT key FROM thinkingcache").fetch_all(&pool).await.unwrap();
    assert_eq!(left, ["b"]);
}

// ---- kv repo ----

pub async fn kv_set(pool: &PgPool, scope: &str, key: &str, value: &str) -> Result<()> {
    sqlx::query(
        "INSERT INTO kv(scope, key, value) VALUES($1, $2, $3)
         ON CONFLICT(scope, key) DO UPDATE SET value = excluded.value",
    )
    .bind(scope)
    .bind(key)
    .bind(value)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn kv_set_tx(
    tx: &mut Transaction<'_, Postgres>,
    scope: &str,
    key: &str,
    value: &str,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO kv(scope, key, value) VALUES($1, $2, $3)
         ON CONFLICT(scope, key) DO UPDATE SET value = excluded.value",
    )
    .bind(scope)
    .bind(key)
    .bind(value)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn kv_get(pool: &PgPool, scope: &str, key: &str) -> Result<Option<String>> {
    Ok(
        sqlx::query_scalar("SELECT value FROM kv WHERE scope = $1 AND key = $2")
            .bind(scope)
            .bind(key)
            .fetch_optional(pool)
            .await?,
    )
}

// ---- usage repo ----

#[derive(Debug, Clone, Default)]
pub struct UsageRow {
    pub timestamp: String,
    pub provider: String,
    pub model: String,
    pub connection_id: Option<String>,
    pub api_key: Option<String>,
    pub endpoint: Option<String>,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub status: i64,
    pub latency_ms: i64,
    pub request_id: String,
    /// Extra metadata merged into `meta` (accrual basis, search reason). Null means none.
    pub meta: serde_json::Value,
}

/// Port of upstream `saveRequestUsage`: price the row, insert it, fold it into the
/// `usageDaily` rollup for its local date and bump `totalRequestsLifetime`, all in
/// one transaction. Returns `false` when a row with the same `requestId` already exists.
pub async fn usage_record(
    pool: &PgPool,
    r: &UsageRow,
    tokens: &crate::services::pricing::TokenCounts,
    cost_override: Option<f64>,
) -> Result<bool> {
    let cost = match cost_override {
        Some(c) => c,
        None => crate::services::pricing::cost_for(pool, &r.provider, &r.model, tokens).await,
    };
    let mut tx = pool.begin().await?;
    if !r.request_id.is_empty() {
        let dup: Option<i64> = sqlx::query_scalar(
            "SELECT id FROM usageHistory WHERE requestId = $1 ORDER BY id DESC LIMIT 1",
        )
        .bind(&r.request_id)
        .fetch_optional(&mut *tx)
        .await?;
        if dup.is_some() {
            return Ok(false);
        }
    }
    let ts = if r.timestamp.is_empty() {
        now_iso()
    } else {
        r.timestamp.clone()
    };
    let mut meta_obj = if r.meta.is_object() {
        r.meta.clone()
    } else {
        serde_json::json!({})
    };
    meta_obj["latencyMs"] = serde_json::json!(r.latency_ms);
    let meta = meta_obj.to_string();
    let tokens_json = serde_json::json!({
        "prompt_tokens": tokens.prompt_tokens,
        "completion_tokens": tokens.completion_tokens,
        "cached_tokens": tokens.cached_tokens,
        "cache_creation_input_tokens": tokens.cache_creation_tokens,
        "cache_creation_1h_input_tokens": tokens.cache_creation_1h_tokens,
        "reasoning_tokens": tokens.reasoning_tokens,
        "reasoning_included_in_output": tokens.reasoning_included_in_output
    })
    .to_string();

    sqlx::query(
        "INSERT INTO usageHistory(timestamp, provider, model, connectionId, apiKey, endpoint, promptTokens, completionTokens, cost, status, tokens, meta, requestId)
         VALUES($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)",
    )
    .bind(&ts)
    .bind(&r.provider)
    .bind(&r.model)
    .bind(&r.connection_id)
    .bind(&r.api_key)
    .bind(&r.endpoint)
    .bind(tokens.prompt_tokens)
    .bind(tokens.completion_tokens)
    .bind(cost)
    .bind(r.status.to_string())
    .bind(tokens_json)
    .bind(meta)
    .bind(&r.request_id)
    .execute(&mut *tx)
    .await?;

    let date_key = local_date_of(if r.timestamp.is_empty() {
        None
    } else {
        Some(r.timestamp.as_str())
    });
    let existing: Option<String> =
        sqlx::query_scalar("SELECT data FROM usageDaily WHERE dateKey = $1 FOR UPDATE")
            .bind(&date_key)
            .fetch_optional(&mut *tx)
            .await?;
    let mut day: serde_json::Value = existing
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| {
            serde_json::json!({
                "requests": 0, "promptTokens": 0, "completionTokens": 0, "cost": 0,
                "byProvider": {}, "byModel": {}, "byAccount": {}, "byApiKey": {}, "byEndpoint": {}
            })
        });
    fold_into_day(&mut day, r, tokens, cost);
    sqlx::query(
        "INSERT INTO usageDaily(dateKey, data) VALUES($1, $2)
         ON CONFLICT(dateKey) DO UPDATE SET data = excluded.data",
    )
    .bind(&date_key)
    .bind(day.to_string())
    .execute(&mut *tx)
    .await?;

    let lifetime: i64 = sqlx::query_scalar::<_, String>(
        "SELECT value FROM _meta WHERE key = 'totalRequestsLifetime' FOR UPDATE",
    )
    .fetch_optional(&mut *tx)
    .await?
    .and_then(|v| v.parse().ok())
    .unwrap_or(0);
    sqlx::query(
        "INSERT INTO _meta(key, value) VALUES('totalRequestsLifetime', $1)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )
    .bind((lifetime + 1).to_string())
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(true)
}

/// Upstream `aggregateEntryToDay` + `addToCounter`: totals plus per-provider, model,
/// account, api-key and endpoint buckets. Keys match upstream composite forms.
fn fold_into_day(
    day: &mut serde_json::Value,
    r: &UsageRow,
    t: &crate::services::pricing::TokenCounts,
    cost: f64,
) {
    use serde_json::{Map, Value, json};
    fn bump(
        bucket: &mut Map<String, Value>,
        key: &str,
        t: &crate::services::pricing::TokenCounts,
        cost: f64,
        meta: Option<Map<String, Value>>,
    ) {
        let e = bucket.entry(key.to_string()).or_insert_with(|| {
            json!({"requests":0,"promptTokens":0,"completionTokens":0,"cachedTokens":0,"cost":0.0})
        });
        let obj = e.as_object_mut().expect("bucket is an object");
        let f = |o: &Map<String, Value>, k: &str| o.get(k).and_then(Value::as_f64).unwrap_or(0.0);
        let req = f(obj, "requests") + 1.0;
        let pt = f(obj, "promptTokens") + t.prompt_tokens as f64;
        let ct = f(obj, "completionTokens") + t.completion_tokens as f64;
        let cached = f(obj, "cachedTokens") + t.cached_tokens as f64;
        let c = f(obj, "cost") + cost;
        obj.insert("requests".into(), json!(req));
        obj.insert("promptTokens".into(), json!(pt));
        obj.insert("completionTokens".into(), json!(ct));
        obj.insert("cachedTokens".into(), json!(cached));
        obj.insert("cost".into(), json!(c));
        if let Some(m) = meta {
            for (k, v) in m {
                obj.insert(k, v);
            }
        }
    }
    let g = |o: &Value, k: &str| o[k].as_f64().unwrap_or(0.0);
    let (req, pt, ct, cached, total_cost) = (
        g(day, "requests") + 1.0,
        g(day, "promptTokens") + t.prompt_tokens as f64,
        g(day, "completionTokens") + t.completion_tokens as f64,
        g(day, "cachedTokens") + t.cached_tokens as f64,
        g(day, "cost") + cost,
    );
    day["requests"] = json!(req);
    day["promptTokens"] = json!(pt);
    day["completionTokens"] = json!(ct);
    day["cachedTokens"] = json!(cached);
    day["cost"] = json!(total_cost);
    let provider = if r.provider.is_empty() {
        None
    } else {
        Some(r.provider.clone())
    };
    let prov_str = provider.clone().unwrap_or_else(|| "unknown".into());
    let raw_meta = |extra: Map<String, Value>| {
        let mut m = Map::new();
        m.insert("rawModel".into(), json!(r.model));
        m.insert("provider".into(), json!(provider));
        m.extend(extra);
        m
    };
    if let Some(p) = &provider
        && let Some(b) = day["byProvider"].as_object_mut()
    {
        bump(b, p, t, cost, None);
    }
    let model_key = match &provider {
        Some(p) => format!("{}|{}", r.model, p),
        None => r.model.clone(),
    };
    if let Some(b) = day["byModel"].as_object_mut() {
        bump(b, &model_key, t, cost, Some(raw_meta(Map::new())));
    }
    if let Some(c) = &r.connection_id
        && let Some(b) = day["byAccount"].as_object_mut()
    {
        bump(b, c, t, cost, Some(raw_meta(Map::new())));
    }
    let key_raw = r.api_key.as_deref().filter(|k| !k.is_empty());
    let ak_key = match key_raw {
        Some(k) => api_key_bucket(k, &r.model, &prov_str),
        None => format!("local-no-key|{}|{}", r.model, prov_str),
    };
    let mut ak_extra = Map::new();
    ak_extra.insert("apiKeyMasked".into(), json!(key_raw.map(mask_key)));
    if let Some(b) = day["byApiKey"].as_object_mut() {
        bump(b, &ak_key, t, cost, Some(raw_meta(ak_extra)));
    }
    let endpoint = r
        .endpoint
        .clone()
        .filter(|e| !e.is_empty())
        .unwrap_or_else(|| "Unknown".into());
    let ep_key = format!("{}|{}|{}", endpoint, r.model, prov_str);
    let mut ep_extra = Map::new();
    ep_extra.insert("endpoint".into(), json!(endpoint));
    if let Some(b) = day["byEndpoint"].as_object_mut() {
        bump(b, &ep_key, t, cost, Some(raw_meta(ep_extra)));
    }
}

/// Upstream `maskApiKey`: first 8 + `***` + last 4, short keys keep one char.
pub fn mask_key(key: &str) -> String {
    let t = key.trim();
    let c: Vec<char> = t.chars().collect();
    if c.len() <= 12 {
        return format!("{}***", c.first().map(|x| x.to_string()).unwrap_or_default());
    }
    format!(
        "{}***{}",
        c[..8].iter().collect::<String>(),
        c[c.len() - 4..].iter().collect::<String>()
    )
}

/// Upstream `apiKeyBucketKey`: `mask#sha256[..10]|model|provider`. The raw key never lands in the rollup.
pub fn api_key_bucket(key: &str, model: &str, provider: &str) -> String {
    use ring::digest::{SHA256, digest};
    let hex: String = digest(&SHA256, key.trim().as_bytes())
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("{}#{}|{}|{}", mask_key(key), &hex[..10], model, provider)
}

/// Totals per provider and model for the last `since` (ISO-8601 lower bound), plus grand totals.
pub async fn usage_summary(pool: &PgPool, since: &str) -> Result<serde_json::Value> {
    let rows = sqlx::query(
        "SELECT provider, model, COUNT(*)::bigint,
                COALESCE(SUM(promptTokens), 0)::bigint,
                COALESCE(SUM(completionTokens), 0)::bigint,
                COALESCE(SUM(CASE WHEN status NOT LIKE '2%' THEN 1 ELSE 0 END), 0)::bigint
         FROM usageHistory
         WHERE timestamp >= $1
         GROUP BY provider, model
         ORDER BY COUNT(*) DESC",
    )
    .bind(since)
    .fetch_all(pool)
    .await?;

    let rows_json: Vec<serde_json::Value> = rows
        .into_iter()
        .map(|r| {
            serde_json::json!({
                "provider": r.get::<Option<String>, _>(0),
                "model": r.get::<Option<String>, _>(1),
                "requests": r.get::<i64, _>(2),
                "promptTokens": r.get::<i64, _>(3),
                "completionTokens": r.get::<i64, _>(4),
                "errors": r.get::<i64, _>(5),
            })
        })
        .collect();

    let total = |k: &str| rows_json.iter().filter_map(|r| r[k].as_i64()).sum::<i64>();
    Ok(serde_json::json!({
        "since": since,
        "totalRequests": total("requests"),
        "totalPromptTokens": total("promptTokens"),
        "totalCompletionTokens": total("completionTokens"),
        "totalErrors": total("errors"),
        "byModel": rows_json,
    }))
}

// ---- settings repo ----

/// Upstream settingsRepo.js DEFAULT_SETTINGS. Merged under stored settings on every read, so a key
/// the user never saved (e.g. `rtkEnabled`, default on) behaves exactly like upstream.
fn default_settings() -> serde_json::Value {
    let headroom = std::env::var("HEADROOM_URL").unwrap_or_else(|_| "http://localhost:8787".into());
    serde_json::json!({
        "cloudEnabled": false, "tunnelEnabled": false, "tunnelUrl": "", "tunnelProvider": "cloudflare",
        "tailscaleEnabled": false, "tailscaleUrl": "", "stickyRoundRobinLimit": 3,
        "fallbackStrategy": "balanced", "providerStrategies": {}, "quotaVisibility": {},
        "comboStrategy": "auto", "comboStickyRoundRobinLimit": 1, "comboStrategies": {},
        "comboMemberPins": {}, "comboMemberAttemptCapOverrides": {},
        "capacityAdapter": {
            "vision": {"enabled": true, "roundRobin": false, "models": []},
            "pdf": {"enabled": false, "roundRobin": false, "models": []},
            "audioInput": {"enabled": true, "roundRobin": false, "models": []},
            "videoInput": {"enabled": false, "roundRobin": false, "models": []}
        },
        "requireLogin": true, "requireApiKey": true, "tunnelDashboardAccess": true,
        "authMode": "password", "ssoType": "oidc", "oidcIssuerUrl": "", "oidcClientId": "",
        "oidcClientSecret": "", "oidcScopes": "openid profile email", "oidcLoginLabel": "Sign in with OIDC",
        "samlEntryPoint": "", "samlIssuer": "urn:9router:sp", "samlCert": "",
        "samlLoginLabel": "Sign in with SAML SSO", "samlAttributeEmail": "email", "samlAttributeName": "name",
        "autoBackupEnabled": true, "autoBackupKeep": 7, "lastBackupAt": null,
        "enableObservability": true, "observabilityMaxRecords": 5000, "observabilityBatchSize": 20,
        "observabilityFlushIntervalMs": 5000, "observabilityMaxJsonSize": 5,
        "outboundProxyEnabled": false, "outboundProxyUrl": "", "outboundNoProxy": "",
        "mitmRouterBaseUrl": "http://localhost:20127", "dnsToolEnabled": {},
        "rtkEnabled": true, "headroomEnabled": false, "headroomUrl": headroom,
        "headroomCompressUserMessages": false, "headroomTimeoutMs": 3000,
        "cavemanEnabled": false, "cavemanLevel": "full", "ponytailEnabled": false, "ponytailLevel": "full",
        "customPromptEnabled": false, "customPrompt": "", "customPromptConfig": {"active": "", "presets": []},
        "pxpipeEnabled": false, "pxpipeAutoInstall": true, "pxpipeMinChars": 25000, "pxpipeTimeoutMs": 15000,
        "providerOverrides": {},
        "responseCache": {"enabled": false, "ttlSeconds": 3600, "maxEntries": 1000,
            "semantic": {"enabled": false, "threshold": 0.8, "ttlSeconds": 3600}},
        "dbMaintenance": {"enabled": true, "retentionDays": 90, "lastRunAt": null, "lastResult": null}
    })
}

pub(crate) fn legacy_prompt_config(system: &str) -> serde_json::Value {
    if system.is_empty() {
        serde_json::json!({ "active": "", "presets": [] })
    } else {
        serde_json::json!({
            "active": "Default",
            "presets": [{ "name": "Default", "system": system, "pairs": [] }]
        })
    }
}

/// Upstream mergeWithDefaults: stored keys win; missing keys take the default
/// (`outboundProxyEnabled` turns on when a proxy URL is already stored).
fn merge_with_defaults(stored: serde_json::Value) -> serde_json::Value {
    let mut merged = default_settings();
    let (Some(m), Some(raw)) = (merged.as_object_mut(), stored.as_object()) else {
        return stored;
    };
    if !raw.contains_key("outboundProxyEnabled")
        && raw
            .get("outboundProxyUrl")
            .and_then(|v| v.as_str())
            .is_some_and(|u| !u.trim().is_empty())
    {
        m.insert("outboundProxyEnabled".into(), serde_json::json!(true));
    }
    for (k, v) in raw {
        m.insert(k.clone(), v.clone());
    }
    let raw_has_presets = raw
        .get("customPromptConfig")
        .and_then(|c| c.get("presets"))
        .and_then(|p| p.as_array())
        .is_some();
    if raw_has_presets {
        let active = m
            .get("customPromptConfig")
            .and_then(|c| c.get("active"))
            .and_then(|a| a.as_str())
            .unwrap_or("");
        let sys = m
            .get("customPromptConfig")
            .and_then(|c| c.get("presets"))
            .and_then(|p| p.as_array())
            .and_then(|arr| {
                arr.iter()
                    .find(|p| p.get("name").and_then(|n| n.as_str()) == Some(active))
            })
            .and_then(|p| p.get("system"))
            .and_then(|s| s.as_str())
            .unwrap_or("")
            .to_owned();
        m.insert("customPrompt".into(), serde_json::json!(sys));
    } else {
        let sys = m
            .get("customPrompt")
            .and_then(|s| s.as_str())
            .unwrap_or("")
            .to_owned();
        m.insert("customPromptConfig".into(), legacy_prompt_config(&sys));
    }
    merged
}

pub async fn key_usage_in_window(pool: &PgPool, raw_key: &str, window_secs: i64) -> i64 {
    let cutoff = iso_offset_secs(-window_secs);
    sqlx::query_scalar::<_, i64>(
        "SELECT COALESCE(SUM(COALESCE(promptTokens, 0) + COALESCE(completionTokens, 0)), 0)::bigint
         FROM usageHistory
         WHERE apiKey IN ($1, (SELECT id FROM apiKeys WHERE key = $1 LIMIT 1))
           AND timestamp >= $2",
    )
    .bind(raw_key)
    .bind(&cutoff)
    .fetch_one(pool)
    .await
    .unwrap_or(0)
}

pub async fn api_key_period_usage(
    pool: &PgPool,
    key_id: &str,
    raw_key: &str,
    reset: &str,
) -> (f64, i64) {
    let (start, _) = crate::services::key_limits::limit_period_bounds(reset, chrono::Local::now());
    let start_str = start.map(crate::services::key_limits::format_utc_millis);
    sqlx::query_as::<_, (f64, i64)>(
        "SELECT COALESCE(SUM(cost), 0)::double precision,
                COALESCE(SUM(COALESCE(promptTokens, 0) + COALESCE(completionTokens, 0)), 0)::bigint
         FROM usageHistory
         WHERE apiKey IN ($1, $2) AND ($3::text IS NULL OR timestamp >= $3)",
    )
    .bind(raw_key)
    .bind(key_id)
    .bind(start_str)
    .fetch_one(pool)
    .await
    .unwrap_or((0.0, 0))
}

/// Settings row `id = 1`, merged over the upstream defaults. Missing row reads as the defaults.
pub async fn settings_get(pool: &PgPool) -> Result<serde_json::Value> {
    Ok(merge_with_defaults(settings_get_raw(pool).await?))
}

pub async fn settings_get_tx(tx: &mut Transaction<'_, Postgres>) -> Result<serde_json::Value> {
    Ok(merge_with_defaults(settings_get_raw_tx(tx).await?))
}

/// Stored settings only (no defaults). Upstream updateSettings writes `{...current, ...updates}`,
/// so write paths must start from this, never from the merged view.
pub async fn settings_get_raw(pool: &PgPool) -> Result<serde_json::Value> {
    let data: Option<String> = sqlx::query_scalar("SELECT data FROM settings WHERE id = 1")
        .fetch_optional(pool)
        .await?;
    Ok(match data {
        Some(d) => serde_json::from_str(&d).unwrap_or_else(|_| serde_json::json!({})),
        None => serde_json::json!({}),
    })
}

pub async fn settings_get_raw_tx(tx: &mut Transaction<'_, Postgres>) -> Result<serde_json::Value> {
    let data: Option<String> = sqlx::query_scalar("SELECT data FROM settings WHERE id = 1")
        .fetch_optional(&mut **tx)
        .await?;
    Ok(match data {
        Some(d) => serde_json::from_str(&d).unwrap_or_else(|_| serde_json::json!({})),
        None => serde_json::json!({}),
    })
}

pub async fn settings_put(pool: &PgPool, value: &serde_json::Value) -> Result<()> {
    sqlx::query(
        "INSERT INTO settings(id, data) VALUES(1, $1)
         ON CONFLICT(id) DO UPDATE SET data = excluded.data",
    )
    .bind(value.to_string())
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn settings_put_tx(
    tx: &mut Transaction<'_, Postgres>,
    value: &serde_json::Value,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO settings(id, data) VALUES(1, $1)
         ON CONFLICT(id) DO UPDATE SET data = excluded.data",
    )
    .bind(value.to_string())
    .execute(&mut **tx)
    .await?;
    Ok(())
}

// ---- Test Helper ----

#[cfg(test)]
static TEST_SCHEMA_SEQ: AtomicU64 = AtomicU64::new(0);

#[cfg(test)]
pub fn test_database_url() -> String {
    std::env::var("TEST_DATABASE_URL")
        .ok()
        .or_else(|| std::env::var("DATABASE_URL").ok())
        .or_else(|| std::env::var("POLARIS_DATABASE_URL").ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "postgres://localhost/polaris_test".to_string())
}

/// Allocates an isolated PostgreSQL schema per test and returns a migrated `PgPool`.
#[cfg(test)]
pub async fn test_pool() -> PgPool {
    let raw = test_pool_unmigrated().await;
    migrate(&raw).await.expect("migrate test schema");
    raw
}

/// Allocates an isolated empty PostgreSQL schema (no tables yet) for migration tests.
#[cfg(test)]
pub async fn test_pool_unmigrated() -> PgPool {
    static DB_INIT: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();
    let base_url = test_database_url();

    DB_INIT
        .get_or_init(|| async {
            let Ok(opts) = PgConnectOptions::from_str(&base_url) else {
                return;
            };
            let db_name = opts.get_database().unwrap_or("polaris_test").to_string();
            let maint = opts.clone().database("postgres");
            if let Ok(mp) = PgPoolOptions::new().max_connections(1).connect_with(maint).await {
                let exists: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM pg_database WHERE datname = $1)",
                )
                .bind(&db_name)
                .fetch_one(&mp)
                .await
                .unwrap_or(false);
                if !exists {
                    let _ = sqlx::query(&format!("CREATE DATABASE \"{db_name}\""))
                        .execute(&mp)
                        .await;
                }
                mp.close().await;
            }
        })
        .await;

    let seq = TEST_SCHEMA_SEQ.fetch_add(1, Ordering::Relaxed);
    let schema = format!("t_{}_{}", std::process::id(), seq);

    let opts = PgConnectOptions::from_str(&base_url).expect("valid test postgres URL");
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(opts.clone())
        .await
        .expect("connect test postgres");
    sqlx::query(&format!("CREATE SCHEMA IF NOT EXISTS \"{schema}\""))
        .execute(&admin)
        .await
        .expect("create test schema");
    admin.close().await;

    let schema_for_conn = schema.clone();
    PgPoolOptions::new()
        .max_connections(3)
        .acquire_timeout(Duration::from_secs(10))
        .after_connect(move |conn, _meta| {
            let s = schema_for_conn.clone();
            Box::pin(async move {
                sqlx::query(&format!("SET search_path TO \"{s}\""))
                    .execute(conn)
                    .await?;
                Ok(())
            })
        })
        .connect_with(opts)
        .await
        .expect("connect isolated test pool")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_defaults_fill_missing_keys_only() {
        let m = merge_with_defaults(serde_json::json!({
            "cavemanEnabled": true, "lastBackupAt": null, "outboundProxyUrl": "http://p:1"
        }));
        assert_eq!(m["rtkEnabled"], true);
        assert_eq!(m["cavemanEnabled"], true);
        assert_eq!(m["cavemanLevel"], "full");
        assert!(m["lastBackupAt"].is_null());
        assert_eq!(m["outboundProxyEnabled"], true);
        assert_eq!(
            merge_with_defaults(serde_json::json!({"rtkEnabled": false}))["rtkEnabled"],
            false
        );
    }

    #[tokio::test]
    async fn migrations_idempotent_and_versioned() {
        let pool = test_pool().await;
        assert_eq!(schema_version(&pool).await.unwrap(), MIGRATION_VERSION);
        migrate(&pool).await.unwrap();
        assert_eq!(schema_version(&pool).await.unwrap(), MIGRATION_VERSION);
    }

    #[tokio::test]
    async fn schema_covers_upstream_and_upgrades_existing_tables() {
        let pool = test_pool_unmigrated().await;
        sqlx::query("CREATE TABLE apikeys (id TEXT PRIMARY KEY, key TEXT UNIQUE NOT NULL, name TEXT, machineid TEXT, isactive BIGINT DEFAULT 1, createdat TEXT NOT NULL)")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO apikeys (id, key, createdat) VALUES ('1', 'secret', 'now')")
            .execute(&pool)
            .await
            .unwrap();
        migrate(&pool).await.unwrap();

        let schema: Value = serde_json::from_str(include_str!("providers/schema.json")).unwrap();
        for (table, def) in schema.as_object().unwrap() {
            let table_lower = table.to_ascii_lowercase();
            let names: Vec<String> = sqlx::query_scalar(
                "SELECT column_name::text FROM information_schema.columns
                 WHERE table_schema = current_schema() AND table_name = $1",
            )
            .bind(&table_lower)
            .fetch_all(&pool)
            .await
            .unwrap();
            for column in def["columns"].as_object().unwrap().keys() {
                assert!(
                    names.contains(&column.to_ascii_lowercase()),
                    "missing {table}.{column}"
                );
            }
        }
        let restricted: i64 = sqlx::query_scalar("SELECT accessRestricted FROM apiKeys WHERE id = '1'")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(restricted, 0);
    }

    #[tokio::test]
    async fn usage_insert_and_summary() {
        let pool = test_pool().await;
        let row = |model: &str, status: i64| UsageRow {
            timestamp: "2026-11-13T00:00:00.000Z".into(),
            provider: "openai".into(),
            model: model.into(),
            prompt_tokens: 10,
            completion_tokens: 4,
            status,
            latency_ms: 12,
            request_id: format!("r-{status}"),
            ..Default::default()
        };
        usage_record(
            &pool,
            &row("gpt", 200),
            &crate::services::pricing::TokenCounts {
                prompt_tokens: 10,
                completion_tokens: 4,
                ..Default::default()
            },
            None,
        )
        .await
        .unwrap();
        usage_record(
            &pool,
            &row("gpt", 502),
            &crate::services::pricing::TokenCounts {
                prompt_tokens: 10,
                completion_tokens: 4,
                ..Default::default()
            },
            None,
        )
        .await
        .unwrap();
        let s = usage_summary(&pool, "2026-01-01T00:00:00.000Z").await.unwrap();
        assert_eq!(s["totalRequests"], 2);
        assert_eq!(s["totalPromptTokens"], 20);
        assert_eq!(s["totalCompletionTokens"], 8);
        assert_eq!(s["totalErrors"], 1);
        assert_eq!(
            usage_summary(&pool, "2027-01-01T00:00:00.000Z").await.unwrap()["totalRequests"],
            0
        );
    }

    #[tokio::test]
    async fn usage_record_rolls_up_daily_and_lifetime_like_upstream() {
        let pool = test_pool().await;
        let row = UsageRow {
            timestamp: "2026-11-13T00:00:00.000Z".into(),
            provider: "openai".into(),
            model: "gpt-4o".into(),
            api_key: Some("sk-abcdefghijklmnop".into()),
            endpoint: Some("/v1/chat/completions".into()),
            request_id: "rollup-1".into(),
            status: 200,
            ..Default::default()
        };
        let t = crate::services::pricing::TokenCounts {
            prompt_tokens: 1000,
            completion_tokens: 500,
            ..Default::default()
        };
        assert!(usage_record(&pool, &row, &t, None).await.unwrap());
        assert!(!usage_record(&pool, &row, &t, None).await.unwrap());
        let (day_json, day_key): (String, String) =
            sqlx::query_as("SELECT data, dateKey FROM usageDaily")
                .fetch_one(&pool)
                .await
                .unwrap();
        let day: Value = serde_json::from_str(&day_json).unwrap();
        assert_eq!(day_key, local_date_of(Some("2026-11-13T00:00:00.000Z")));
        assert_eq!(day["requests"], 1.0);
        assert!((day["cost"].as_f64().unwrap() - 0.0075).abs() < 1e-12);
        assert_eq!(day["byProvider"]["openai"]["requests"], 1.0);
        assert!((day["byModel"]["gpt-4o|openai"]["cost"].as_f64().unwrap() - 0.0075).abs() < 1e-12);
        let ak = day["byApiKey"].as_object().unwrap().keys().next().unwrap().clone();
        assert!(ak.starts_with("sk-abcde***mnop#") && !ak.contains("sk-abcdefghijklmnop"), "{ak}");
        let lifetime: String =
            sqlx::query_scalar("SELECT value FROM _meta WHERE key = 'totalRequestsLifetime'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(lifetime, "1");
        let cost: f64 = sqlx::query_scalar("SELECT cost FROM usageHistory")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!((cost - 0.0075).abs() < 1e-12);
    }

    #[tokio::test]
    async fn settings_roundtrip_and_default() {
        let pool = test_pool().await;
        assert_eq!(settings_get(&pool).await.unwrap(), default_settings());
        settings_put(&pool, &serde_json::json!({"a": 1})).await.unwrap();
        settings_put(&pool, &serde_json::json!({"a": 2})).await.unwrap();
        assert_eq!(settings_get_raw(&pool).await.unwrap(), serde_json::json!({"a": 2}));
        assert_eq!(settings_get(&pool).await.unwrap()["a"], 2);
    }

    #[tokio::test]
    async fn legacy_db_with_unknown_schema_is_refused() {
        let pool = test_pool_unmigrated().await;
        sqlx::query("CREATE TABLE apiKeys (id TEXT PRIMARY KEY, key TEXT)")
            .execute(&pool)
            .await
            .unwrap();
        let err = guard_schema(&pool).await.unwrap_err().to_string();
        assert!(err.contains("refusing to migrate"), "{err}");
    }

    #[tokio::test]
    async fn kv_roundtrip() {
        let pool = test_pool().await;
        assert_eq!(kv_get(&pool, "s", "k").await.unwrap(), None);
        kv_set(&pool, "s", "k", "v1").await.unwrap();
        kv_set(&pool, "s", "k", "v2").await.unwrap();
        assert_eq!(kv_get(&pool, "s", "k").await.unwrap().as_deref(), Some("v2"));
    }

    #[tokio::test]
    async fn combo_name_case_insensitive_unique() {
        let pool = test_pool().await;
        sqlx::query("INSERT INTO combos(id,name,models,createdAt,updatedAt) VALUES($1,$2,'[]','t','t')")
            .bind("1")
            .bind("Fast")
            .execute(&pool)
            .await
            .unwrap();
        let err = sqlx::query("INSERT INTO combos(id,name,models,createdAt,updatedAt) VALUES($1,$2,'[]','t','t')")
            .bind("2")
            .bind("fast")
            .execute(&pool)
            .await
            .unwrap_err();
        assert!(is_unique_violation(&err));
    }
}
