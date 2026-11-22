use super::{empty_stats, names};
use crate::db::{api_key_bucket, mask_key};
use rusqlite::{Connection, params_from_iter};
use serde_json::{Value, json};
use std::collections::HashMap;

fn text<'a>(value: &'a Value, field: &str) -> &'a str {
    value[field]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or("")
}

fn add(target: &mut Value, source: &Value) {
    for field in [
        "requests",
        "promptTokens",
        "completionTokens",
        "cachedTokens",
    ] {
        target[field] = json!(target[field].as_i64().unwrap_or(0) + count(&source[field]));
    }
    target["cost"] =
        json!(target["cost"].as_f64().unwrap_or(0.0) + source["cost"].as_f64().unwrap_or(0.0));
}

pub(in crate::api::routes::obs_usage) fn count(value: &Value) -> i64 {
    value
        .as_i64()
        .unwrap_or_else(|| value.as_f64().unwrap_or(0.0) as i64)
}

// The stored bucket's mask may contain '#', so split at the final hash separator.
fn bucket_parts(segment: &str) -> Option<(&str, &str)> {
    let (mask, hash) = segment.rsplit_once('#')?;
    let (prefix, suffix) = mask.split_once("***")?;
    (hash.len() == 10
        && hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        && (1..=8).contains(&prefix.chars().count())
        && suffix.chars().count() <= 4)
        .then_some((mask, hash))
}

pub(super) fn aggregate_daily(
    db: &Connection,
    start: Option<&str>,
    end: Option<&str>,
    connections: &HashMap<String, String>,
) -> rusqlite::Result<Value> {
    let transaction = db.unchecked_transaction()?;
    let nodes = names(
        db,
        "SELECT id,name FROM providerNodes WHERE name IS NOT NULL AND name != ''",
    );
    let keys = names(
        db,
        "SELECT trim(key),name FROM apiKeys WHERE name IS NOT NULL AND name != ''",
    );
    let hashes: HashMap<String, String> = keys
        .iter()
        .map(|(key, name)| {
            let bucket = api_key_bucket(key, "", "");
            let hash = bucket
                .split('|')
                .next()
                .unwrap()
                .rsplit_once('#')
                .unwrap()
                .1;
            (hash.to_owned(), name.clone())
        })
        .collect();
    let mut conditions = Vec::new();
    let mut params = Vec::new();
    if let Some(start) = start {
        conditions.push("dateKey >= ?");
        params.push(start);
    }
    if let Some(end) = end {
        conditions.push("dateKey <= ?");
        params.push(end);
    }
    let filter = if conditions.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", conditions.join(" AND "))
    };
    let mut out = empty_stats();
    let mut stmt = db.prepare(&format!(
        "SELECT dateKey,data FROM usageDaily {filter} ORDER BY dateKey ASC"
    ))?;
    let mut rows = stmt.query(params_from_iter(params))?;
    while let Some(row) = rows.next()? {
        let date: String = row.get(0)?;
        let data: String = row.get(1)?;
        let day: Value = serde_json::from_str(&data).unwrap_or(Value::Null);
        for (total, field) in [
            ("totalRequests", "requests"),
            ("totalPromptTokens", "promptTokens"),
            ("totalCompletionTokens", "completionTokens"),
            ("totalCachedTokens", "cachedTokens"),
        ] {
            out[total] = json!(out[total].as_i64().unwrap_or(0) + count(&day[field]));
        }
        out["totalCost"] =
            json!(out["totalCost"].as_f64().unwrap_or(0.0) + day["cost"].as_f64().unwrap_or(0.0));
        for section in [
            "byProvider",
            "byModel",
            "byAccount",
            "byApiKey",
            "byEndpoint",
        ] {
            let Some(entries) = day[section].as_object() else {
                continue;
            };
            for (stored_key, entry) in entries {
                let parts: Vec<&str> = stored_key.split('|').collect();
                let mut model = text(entry, "rawModel");
                let mut provider = text(entry, "provider");
                if section == "byModel" {
                    if model.is_empty() {
                        model = parts[0];
                    }
                    if provider.is_empty() {
                        provider = parts.get(1).copied().unwrap_or("");
                    }
                }
                let display = nodes.get(provider).map(String::as_str).unwrap_or(provider);
                let mut meta = json!({"rawModel":model,"provider":display,"providerRaw":provider,"lastUsed":date});
                let key = match section {
                    "byProvider" => {
                        meta = json!({});
                        stored_key.clone()
                    }
                    "byModel" => {
                        if provider.is_empty() {
                            model.to_owned()
                        } else {
                            format!("{model} ({provider})")
                        }
                    }
                    "byAccount" => {
                        let name = connections
                            .get(stored_key)
                            .cloned()
                            .unwrap_or_else(|| format!("Account {stored_key}..."));
                        meta["connectionId"] = json!(stored_key);
                        meta["accountName"] = json!(name);
                        format!("{model} ({provider} - {name})")
                    }
                    "byApiKey" => {
                        let (masked, name, key) = if let Some((mask, hash)) = bucket_parts(parts[0])
                        {
                            (
                                json!(mask),
                                hashes.get(hash).cloned().unwrap_or_else(|| mask.to_owned()),
                                stored_key.clone(),
                            )
                        } else {
                            let raw = text(entry, "apiKey").trim();
                            let raw = if !raw.is_empty() {
                                Some(raw)
                            } else {
                                parts
                                    .first()
                                    .copied()
                                    .filter(|s| !s.is_empty() && *s != "local-no-key")
                            };
                            match raw {
                                Some(raw) => {
                                    let mask = mask_key(raw);
                                    (
                                        json!(mask),
                                        keys.get(raw).cloned().unwrap_or(mask),
                                        api_key_bucket(
                                            raw,
                                            model,
                                            if provider.is_empty() {
                                                "unknown"
                                            } else {
                                                provider
                                            },
                                        ),
                                    )
                                }
                                None => (
                                    entry
                                        .get("apiKeyMasked")
                                        .filter(|v| !v.is_null())
                                        .cloned()
                                        .unwrap_or(Value::Null),
                                    "Local (No API Key)".to_owned(),
                                    stored_key.clone(),
                                ),
                            }
                        };
                        meta["apiKeyKey"] = if masked.as_str().is_some_and(|s| !s.is_empty()) {
                            masked.clone()
                        } else {
                            json!("local-no-key")
                        };
                        meta["apiKeyMasked"] = masked;
                        meta["keyName"] = json!(name);
                        key
                    }
                    _ => {
                        let endpoint = text(entry, "endpoint");
                        let endpoint = if endpoint.is_empty() {
                            parts
                                .first()
                                .copied()
                                .filter(|s| !s.is_empty())
                                .unwrap_or("Unknown")
                        } else {
                            endpoint
                        };
                        meta["endpoint"] = json!(endpoint);
                        stored_key.clone()
                    }
                };
                let target = out[section]
                    .as_object_mut()
                    .unwrap()
                    .entry(key)
                    .or_insert(meta);
                add(target, entry);
                if section != "byProvider"
                    && date.as_str() > target["lastUsed"].as_str().unwrap_or("")
                {
                    target["lastUsed"] = json!(date);
                }
            }
        }
    }
    drop(rows);
    drop(stmt);
    // ponytail: only recent history supplies exact timestamps, older entries retain dateKey.
    // Node deliberately does not constrain this overlay to a custom range.
    let mut stmt = db.prepare("SELECT MAX(timestamp),provider,model,connectionId,apiKey,endpoint FROM usageHistory WHERE timestamp >= strftime('%Y-%m-%dT%H:%M:%fZ','now','-2 days') GROUP BY provider,model,connectionId,apiKey,endpoint")?;
    let mut compare = db.prepare("SELECT julianday(?1) > julianday(?2)")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let ts: String = row.get(0)?;
        let provider: Option<String> = row.get(1)?;
        let model: Option<String> = row.get(2)?;
        let connection: Option<String> = row.get(3)?;
        let api_key: Option<String> = row.get(4)?;
        let endpoint: Option<String> = row.get(5)?;
        let provider = provider.as_deref().unwrap_or("");
        let model = model.as_deref().unwrap_or("null");
        let fallback = if provider.is_empty() {
            "unknown"
        } else {
            provider
        };
        let mut targets = vec![
            (
                "byModel",
                if provider.is_empty() {
                    model.to_owned()
                } else {
                    format!("{model} ({provider})")
                },
            ),
            (
                "byApiKey",
                match api_key.as_deref().filter(|s| !s.is_empty()) {
                    Some(key) => api_key_bucket(key, model, fallback),
                    None => format!("local-no-key|{model}|{fallback}"),
                },
            ),
            (
                "byEndpoint",
                format!(
                    "{}|{model}|{fallback}",
                    endpoint
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .unwrap_or("Unknown")
                ),
            ),
        ];
        if let Some(cid) = connection.filter(|s| !s.is_empty()) {
            let name = connections
                .get(&cid)
                .cloned()
                .unwrap_or_else(|| format!("Account {cid}..."));
            targets.push(("byAccount", format!("{model} ({provider} - {name})")));
        }
        for (section, key) in targets {
            if let Some(target) = out[section].get_mut(&key) {
                let newer: bool = compare
                    .query_row([&ts, target["lastUsed"].as_str().unwrap_or("")], |r| {
                        r.get::<_, Option<bool>>(0)
                    })
                    .map(|v| v.unwrap_or(false))?;
                if newer {
                    target["lastUsed"] = json!(ts);
                }
            }
        }
    }
    drop(rows);
    drop(stmt);
    drop(compare);
    transaction.commit()?;
    Ok(out)
}
