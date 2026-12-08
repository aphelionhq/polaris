use crate::server::AppState;
use axum::{
    Json, Router,
    extract::{Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::IntoResponse,
    routing::get,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/monitoring", get(monitoring))
        .route("/api/security-log", get(security_log))
        .route("/api/notifications", get(notifications_get).post(notifications_post))
}

fn no_store_json(status: StatusCode, body: Value) -> impl IntoResponse {
    let mut headers = HeaderMap::new();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    (status, headers, Json(body))
}

// ---- /api/monitoring ----

static START_TIME: OnceLock<Instant> = OnceLock::new();
static MONITORING_CACHE: OnceLock<Mutex<(Instant, Value)>> = OnceLock::new();

/// Linux `/proc/meminfo` value (kB) in bytes; None off Linux, like Node falls back.
fn meminfo_bytes(meminfo: &str, key: &str) -> Option<u64> {
    meminfo.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix(':')?.split_whitespace().next()?.parse::<u64>().ok()).map(|kb| kb * 1024)
}

fn cpu_model(cpuinfo: &str) -> Option<String> {
    cpuinfo.lines().find_map(|l| l.strip_prefix("model name")?.split_once(':').map(|(_, v)| v.trim().to_string()))
}

fn app_uptime_sec() -> u64 {
    START_TIME.get_or_init(Instant::now).elapsed().as_secs()
}

struct DiskInfo {
    mount: String,
    fs: String,
    total_bytes: u64,
    used_bytes: u64,
    avail_bytes: u64,
}

fn is_ignored_mount(mount: &str) -> bool {
    const IGNORED_EXACT: &[&str] = &["/boot", "/dev", "/proc", "/sys", "/run", "/etc", "/sbin", "/snap"];
    const IGNORED_PREFIXES: &[&str] = &[
        "/boot/",
        "/dev/",
        "/proc/",
        "/sys/",
        "/run/",
        "/etc/",
        "/sbin/",
        "/snap/",
        "/var/lib/docker/",
        "/var/lib/containerd/",
        "/System/Volumes/",
    ];
    IGNORED_EXACT.contains(&mount) || IGNORED_PREFIXES.iter().any(|p| mount.starts_with(p))
}

fn is_real_fs(fs: &str, mount: &str) -> bool {
    if mount == "/" {
        return true;
    }
    fs.starts_with("/dev/")
        && !fs.starts_with("/dev/loop")
        && !fs.starts_with("/dev/sr")
        && !is_ignored_mount(mount)
}

fn mount_rank(mount: &str) -> (usize, usize, &str) {
    if mount == "/" {
        (0, 0, mount)
    } else {
        (mount.matches('/').count(), mount.len(), mount)
    }
}

fn parse_df_disks(text: &str) -> Vec<DiskInfo> {
    let mut by_fs: HashMap<String, DiskInfo> = HashMap::new();
    for line in text.lines().skip(1) {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 6 {
            continue;
        }
        let fs = parts[0];
        let (Ok(total_kb), Ok(used_kb), Ok(avail_kb)) = (
            parts[1].parse::<u64>(),
            parts[2].parse::<u64>(),
            parts[3].parse::<u64>(),
        ) else {
            continue;
        };
        if total_kb == 0 {
            continue;
        }
        let mount = parts[5..].join(" ");
        if !is_real_fs(fs, &mount) {
            continue;
        }
        let candidate = DiskInfo {
            mount,
            fs: fs.to_string(),
            total_bytes: total_kb * 1024,
            used_bytes: used_kb * 1024,
            avail_bytes: avail_kb * 1024,
        };
        match by_fs.get(fs) {
            Some(existing) if mount_rank(&existing.mount) <= mount_rank(&candidate.mount) => {}
            _ => {
                by_fs.insert(fs.to_string(), candidate);
            }
        }
    }

    let mut disks: Vec<DiskInfo> = by_fs.into_values().collect();
    if let Some(root_tuple) = disks
        .iter()
        .find(|d| d.mount == "/" && !d.fs.starts_with("/dev/"))
        .map(|d| (d.total_bytes, d.used_bytes, d.avail_bytes))
    {
        disks.retain(|d| d.mount == "/" || (d.total_bytes, d.used_bytes, d.avail_bytes) != root_tuple);
    }

    disks.sort_by(|a, b| {
        let rank_a = if a.mount == "/" { 0 } else { 1 };
        let rank_b = if b.mount == "/" { 0 } else { 1 };
        rank_a.cmp(&rank_b).then_with(|| a.mount.cmp(&b.mount))
    });
    disks
}

fn get_disks() -> Vec<DiskInfo> {
    if let Ok(out) = std::process::Command::new("df").args(["-kP"]).output()
        && out.status.success()
    {
        let parsed = parse_df_disks(&String::from_utf8_lossy(&out.stdout));
        if !parsed.is_empty() {
            return parsed;
        }
    }
    let Ok(out) = std::process::Command::new("df").args(["-k", "/"]).output() else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    parse_df_disks(&String::from_utf8_lossy(&out.stdout))
}

fn disk_to_json(d: &DiskInfo) -> Value {
    json!({
        "mount": d.mount,
        "fs": d.fs,
        "totalBytes": d.total_bytes,
        "usedBytes": d.used_bytes,
        "availBytes": d.avail_bytes,
    })
}

fn mask_key(raw: &str) -> String {
    if raw.len() <= 8 {
        return "****".to_string();
    }
    format!("{}...{}", &raw[..4], &raw[raw.len() - 4..])
}

pub(crate) fn percentile(sorted_asc: &[f64], p: f64) -> Option<f64> {
    if sorted_asc.is_empty() {
        return None;
    }
    let idx = ((p / 100.0) * sorted_asc.len() as f64).ceil() as usize;
    let idx = idx.saturating_sub(1).min(sorted_asc.len() - 1);
    Some(sorted_asc[idx])
}

async fn monitoring(State(state): State<AppState>) -> impl IntoResponse {
    let cache = MONITORING_CACHE.get_or_init(|| {
        Mutex::new((Instant::now() - Duration::from_secs(10), Value::Null))
    });
    if let Ok(guard) = cache.lock()
        && !guard.1.is_null()
        && guard.0.elapsed() < Duration::from_secs(5)
    {
        return no_store_json(StatusCode::OK, guard.1.clone());
    }

    let db_ok = sqlx::query_scalar::<_, i32>("SELECT 1")
        .fetch_one(&state.db)
        .await
        .is_ok();

    let since_7d = crate::db::iso_offset_days(-7);

    // providerConnections
    let mut total_conns: i64 = 0;
    let mut active_conns: i64 = 0;
    let mut conns_by_provider: HashMap<String, (i64, i64)> = HashMap::new();
    if let Ok(rows) = sqlx::query_as::<_, (String, Option<i64>)>(
        "SELECT provider, isActive FROM providerConnections",
    )
    .fetch_all(&state.db)
    .await
    {
        for (provider, active_opt) in rows {
            total_conns += 1;
            let is_act = active_opt.unwrap_or(1) != 0;
            if is_act {
                active_conns += 1;
            }
            let entry = conns_by_provider.entry(provider).or_insert((0, 0));
            entry.0 += 1;
            if is_act {
                entry.1 += 1;
            }
        }
    }

    // proxyPools
    let mut pools_total: i64 = 0;
    let mut pools_active: i64 = 0;
    let mut total_proxies: usize = 0;
    if let Ok(rows) =
        sqlx::query_as::<_, (Option<i64>, String)>("SELECT isActive, data FROM proxyPools")
            .fetch_all(&state.db)
            .await
    {
        for (is_act_opt, data_str) in rows {
            pools_total += 1;
            if is_act_opt.unwrap_or(0) == 1 {
                pools_active += 1;
            }
            if let Ok(v) = serde_json::from_str::<Value>(&data_str)
                && let Some(url) = v.get("proxyUrl").and_then(Value::as_str)
            {
                total_proxies += url
                    .split(|c: char| c.is_whitespace() || c == ',' || c == ';')
                    .filter(|s| !s.is_empty())
                    .count();
            }
        }
    }

    let combos_total: i64 = sqlx::query_scalar("SELECT COUNT(*)::bigint FROM combos")
        .fetch_one(&state.db)
        .await
        .unwrap_or(0);
    let keys_total: i64 = sqlx::query_scalar("SELECT COUNT(*)::bigint FROM apiKeys")
        .fetch_one(&state.db)
        .await
        .unwrap_or(0);

    let mut provider_names: HashMap<String, String> = HashMap::new();
    if let Ok(rows) = sqlx::query_as::<_, (String, String)>(
        "SELECT id, name FROM providerNodes WHERE name IS NOT NULL",
    )
    .fetch_all(&state.db)
    .await
    {
        for (id, name) in rows {
            provider_names.insert(id, name);
        }
    }
    let resolve_name = |id: &str| -> String {
        provider_names
            .get(id)
            .cloned()
            .unwrap_or_else(|| id.to_string())
    };

    // fastest provider from requestDetails
    let mut lat_by_provider: HashMap<String, Vec<f64>> = HashMap::new();
    if let Ok(rows) = sqlx::query_scalar::<_, String>(
        "SELECT data FROM requestDetails WHERE timestamp >= $1 ORDER BY timestamp DESC LIMIT 5000",
    )
    .bind(&since_7d)
    .fetch_all(&state.db)
    .await
    {
        for data_str in rows {
            if let Ok(d) = serde_json::from_str::<Value>(&data_str)
                && let Some(total) = d.pointer("/latency/total").and_then(Value::as_f64)
                && total > 0.0
            {
                let p = d
                    .get("provider")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_string();
                lat_by_provider.entry(p).or_default().push(total);
            }
        }
    }
    let mut lat_entries: Vec<(String, usize, f64)> = lat_by_provider
        .into_iter()
        .filter_map(|(id, mut vals)| {
            if vals.is_empty() {
                return None;
            }
            vals.sort_by(|a, b| a.total_cmp(b));
            let p50 = percentile(&vals, 50.0)?;
            Some((id, vals.len(), p50))
        })
        .collect();
    let has_reliable = lat_entries.iter().any(|e| e.1 >= 5);
    if has_reliable {
        lat_entries.retain(|e| e.1 >= 5);
    }
    lat_entries.sort_by(|a, b| a.2.total_cmp(&b.2));
    let fastest = lat_entries.first().map(|(id, samples, p50)| {
        json!({
            "id": id,
            "name": resolve_name(id),
            "p50Ms": p50.round() as i64,
            "samples": samples,
        })
    });

    // mostUsed & mostUsedKey from usageHistory
    let total_requests_7d: i64 =
        sqlx::query_scalar("SELECT COUNT(*)::bigint FROM usageHistory WHERE timestamp >= $1")
            .bind(&since_7d)
            .fetch_one(&state.db)
            .await
            .unwrap_or(0);

    let most_used = sqlx::query_as::<_, (String, i64, i64)>(
        "SELECT provider, COUNT(*)::bigint as c, (COALESCE(SUM(promptTokens),0)+COALESCE(SUM(completionTokens),0))::bigint
         FROM usageHistory WHERE timestamp >= $1 AND provider IS NOT NULL
         GROUP BY provider ORDER BY c DESC LIMIT 1",
    )
    .bind(&since_7d)
    .fetch_optional(&state.db)
    .await
    .ok()
    .flatten()
    .map(|(id, reqs, toks)| {
        let share = if total_requests_7d > 0 {
            Some(((reqs as f64 / total_requests_7d as f64) * 100.0).round() as i64)
        } else {
            None
        };
        json!({
            "id": id,
            "name": resolve_name(&id),
            "requests": reqs,
            "tokens": toks,
            "sharePct": share,
        })
    });

    let most_used_key = sqlx::query_as::<_, (String, Option<String>, Option<String>, i64, i64)>(
        "SELECT u.apiKey, MAX(ak.name), MAX(u.provider), COUNT(*)::bigint as c, (COALESCE(SUM(u.promptTokens),0)+COALESCE(SUM(u.completionTokens),0))::bigint
         FROM usageHistory u
         LEFT JOIN apiKeys ak ON ak.key = u.apiKey
         WHERE u.timestamp >= $1 AND u.apiKey IS NOT NULL AND u.apiKey <> '' AND u.apiKey <> 'local-no-key'
         GROUP BY u.apiKey ORDER BY c DESC LIMIT 1",
    )
    .bind(&since_7d)
    .fetch_optional(&state.db)
    .await
    .ok()
    .flatten()
    .map(|(raw_key, key_name, provider, reqs, toks)| {
        let name = key_name.unwrap_or_else(|| mask_key(&raw_key));
        let share = if total_requests_7d > 0 {
            Some(((reqs as f64 / total_requests_7d as f64) * 100.0).round() as i64)
        } else {
            None
        };
        json!({
            "name": name,
            "provider": provider,
            "requests": reqs,
            "tokens": toks,
            "sharePct": share,
        })
    });

    let mut ranked_keys: Vec<(String, i64, i64)> = conns_by_provider
        .into_iter()
        .map(|(id, (tot, act))| (id, tot, act))
        .collect();
    ranked_keys.sort_by(|a, b| b.1.cmp(&a.1));
    let most_keys = ranked_keys.first().filter(|e| e.1 > 0).map(|(id, tot, act)| {
        let share = if total_conns > 0 {
            Some(((*tot as f64 / total_conns as f64) * 100.0).round() as i64)
        } else {
            None
        };
        json!({
            "id": id,
            "name": resolve_name(id),
            "total": tot,
            "active": act,
            "sharePct": share,
        })
    });

    let cpu_cores = std::thread::available_parallelism().map(|n| n.get()).ok();
    let hostname = std::env::var("HOSTNAME").ok();
    let proc = |p: &str| std::fs::read_to_string(p).unwrap_or_default();
    let (meminfo, loadavg, uptime) = (proc("/proc/meminfo"), proc("/proc/loadavg"), proc("/proc/uptime"));
    let load: Vec<f64> = loadavg.split_whitespace().take(3).filter_map(|v| v.parse().ok()).collect();
    let disks = tokio::task::spawn_blocking(get_disks).await.unwrap_or_default();
    let disk = disks
        .iter()
        .find(|d| d.mount == "/")
        .or_else(|| disks.first())
        .map(disk_to_json)
        .unwrap_or(Value::Null);
    let disks_json: Vec<Value> = disks.iter().map(disk_to_json).collect();
    let system = json!({
        "cpuModel": cpu_model(&proc("/proc/cpuinfo")),
        "cpuCores": cpu_cores,
        "load": if load.len() == 3 { load } else { vec![0.0; 3] },
        "memTotalBytes": meminfo_bytes(&meminfo, "MemTotal"),
        "memFreeBytes": meminfo_bytes(&meminfo, "MemAvailable"),
        "disk": disk,
        "disks": disks_json,
        "uptimeSec": uptime.split_whitespace().next().and_then(|v| v.parse::<f64>().ok()).map(|s| s as u64),
        "appUptimeSec": app_uptime_sec(),
        "os": format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
        "hostname": hostname,
    });

    let data = json!({
        "system": system,
        "providers": { "total": total_conns, "active": active_conns },
        "proxies": { "pools": pools_total, "activePools": pools_active, "totalProxies": total_proxies },
        "combos": { "total": combos_total },
        "keys": { "total": keys_total },
        "fastest": fastest,
        "mostUsed": most_used,
        "mostUsedKey": most_used_key,
        "mostKeys": most_keys,
        "providerNames": provider_names,
        "health": { "db": if db_ok { "ok" } else { "error" }, "breakersOpen": crate::services::provider_breaker::global().lock().map(|mut b| b.snapshot(crate::routing::classify::now_ms()).as_object().map(|m| m.values().filter(|v| v["state"] == "open").count()).unwrap_or(0)).unwrap_or(0) },
    });

    if let Ok(mut guard) = cache.lock() {
        *guard = (Instant::now(), data.clone());
    }
    no_store_json(StatusCode::OK, data)
}

// ---- /api/security-log ----

async fn security_log(State(state): State<AppState>) -> impl IntoResponse {
    let Ok(raw_rows) = sqlx::query_as::<_, (i64, String, Option<String>, Option<String>, Option<String>, i64, String)>(
        "SELECT id, event, ip, userAgent, detail, breach, createdAt FROM securityLog ORDER BY createdAt DESC, id DESC LIMIT 100",
    )
    .fetch_all(&state.db)
    .await
    else {
        return no_store_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error": "failed"}));
    };
    let rows: Vec<Value> = raw_rows
        .into_iter()
        .map(|(id, event, ip, user_agent, detail, breach, created_at)| {
            json!({
                "id": id,
                "event": event,
                "ip": ip,
                "userAgent": user_agent,
                "detail": detail,
                "breach": breach == 1,
                "createdAt": created_at,
            })
        })
        .collect();
    no_store_json(StatusCode::OK, json!({ "events": rows }))
}

// ---- /api/notifications ----

#[derive(Deserialize)]
struct NotificationsQuery {
    unread: Option<String>,
}

async fn notifications_get(
    State(state): State<AppState>,
    Query(q): Query<NotificationsQuery>,
) -> impl IntoResponse {
    let unread_only = q.unread.as_deref() == Some("1");
    let sql = if unread_only {
        "SELECT id, kind, level, subject, title, detail, createdAt, read FROM trustEvents WHERE read = 0 ORDER BY createdAt DESC, id DESC LIMIT 100"
    } else {
        "SELECT id, kind, level, subject, title, detail, createdAt, read FROM trustEvents ORDER BY createdAt DESC, id DESC LIMIT 100"
    };
    let events: Vec<Value> = sqlx::query_as::<_, (i64, String, String, Option<String>, String, Option<String>, String, i64)>(sql)
        .fetch_all(&state.db)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|(id, kind, level, subject, title, detail, created_at, read)| {
            json!({
                "id": id,
                "kind": kind,
                "level": level,
                "subject": subject,
                "title": title,
                "detail": detail,
                "createdAt": created_at,
                "read": read == 1,
            })
        })
        .collect();
    let unread: i64 = sqlx::query_scalar("SELECT COUNT(*)::bigint FROM trustEvents WHERE read = 0")
        .fetch_one(&state.db)
        .await
        .unwrap_or(0);
    no_store_json(StatusCode::OK, json!({ "events": events, "unread": unread }))
}

async fn notifications_post(
    State(state): State<AppState>,
    body: axum::body::Bytes,
) -> impl IntoResponse {
    let body: Value = serde_json::from_slice(&body).unwrap_or(json!({}));
    let action = body.get("action").and_then(Value::as_str).unwrap_or("");

    match action {
        "read" => {
            let Some(id) = body.get("id").and_then(|v| {
                v.as_i64()
                    .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
            }) else {
                return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Unknown action" })));
            };
            let changes = sqlx::query("UPDATE trustEvents SET read = 1 WHERE id = $1")
                .bind(id)
                .execute(&state.db)
                .await
                .map(|r| r.rows_affected())
                .unwrap_or(0);
            if changes == 0 {
                return (
                    StatusCode::NOT_FOUND,
                    Json(json!({ "error": "Notification not found" })),
                );
            }
            (StatusCode::OK, Json(json!({ "ok": true })))
        }
        "read-all" => {
            let cleared = sqlx::query("UPDATE trustEvents SET read = 1 WHERE read = 0")
                .execute(&state.db)
                .await
                .map(|r| r.rows_affected())
                .unwrap_or(0);
            (StatusCode::OK, Json(json!({ "ok": true, "cleared": cleared })))
        }
        "clear-subject" => {
            let kind = body.get("kind").and_then(Value::as_str).unwrap_or("");
            let subject = body.get("subject").and_then(Value::as_str).unwrap_or("");
            if kind.is_empty() || subject.is_empty() {
                return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Unknown action" })));
            }
            let cleared = sqlx::query(
                "UPDATE trustEvents SET read = 1 WHERE kind = $1 AND COALESCE(subject, '') = $2 AND read = 0",
            )
            .bind(kind)
            .bind(subject)
            .execute(&state.db)
            .await
            .map(|r| r.rows_affected())
            .unwrap_or(0);
            (StatusCode::OK, Json(json!({ "ok": true, "cleared": cleared })))
        }
        "event" => {
            let kind = body.get("kind").and_then(Value::as_str).unwrap_or("");
            let title = body.get("title").and_then(Value::as_str).unwrap_or("");
            if !matches!(kind, "quota" | "failed-request" | "security" | "job") || title.is_empty() {
                return (StatusCode::BAD_REQUEST, Json(json!({ "error": "Unknown action" })));
            }
            let level = body.get("level").and_then(Value::as_str).unwrap_or("info");
            let subject = body.get("subject").and_then(Value::as_str);
            let title_trunc: String = title.chars().take(200).collect();
            let detail_trunc: Option<String> = body
                .get("detail")
                .and_then(Value::as_str)
                .map(|s| s.chars().take(500).collect());

            let existing: Option<i64> = sqlx::query_scalar(
                "SELECT id FROM trustEvents WHERE kind = $1 AND COALESCE(subject, '') = $2 AND level = $3 AND read = 0 ORDER BY id DESC LIMIT 1",
            )
            .bind(kind)
            .bind(subject.unwrap_or(""))
            .bind(level)
            .fetch_optional(&state.db)
            .await
            .ok()
            .flatten();
            if let Some(id) = existing {
                return (StatusCode::OK, Json(json!({ "ok": true, "id": id })));
            }
            let now = crate::db::now_iso();
            let id: Option<i64> = sqlx::query_scalar(
                "INSERT INTO trustEvents(kind, level, subject, title, detail, createdAt, read) VALUES($1, $2, $3, $4, $5, $6, 0) RETURNING id",
            )
            .bind(kind)
            .bind(level)
            .bind(subject)
            .bind(title_trunc)
            .bind(detail_trunc)
            .bind(&now)
            .fetch_one(&state.db)
            .await
            .ok();
            (StatusCode::OK, Json(json!({ "ok": id.is_some(), "id": id })))
        }
        _ => (StatusCode::BAD_REQUEST, Json(json!({ "error": "Unknown action" }))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::executor::HttpExecutor;
    use axum::{body::to_bytes, http::Request};
    use sqlx::PgPool;
    use std::sync::Arc;
    use tower::ServiceExt;

    #[test]
    fn proc_parsers_read_linux_format() {
        let mem = "MemTotal:        8126764 kB\nMemFree:          199132 kB\nMemAvailable:    1973064 kB\n";
        assert_eq!(meminfo_bytes(mem, "MemTotal"), Some(8126764 * 1024));
        assert_eq!(meminfo_bytes(mem, "MemAvailable"), Some(1973064 * 1024));
        assert_eq!(meminfo_bytes("", "MemTotal"), None);
        assert_eq!(cpu_model("processor\t: 0\nmodel name\t: Common KVM processor\n").as_deref(), Some("Common KVM processor"));
    }

    #[test]
    fn parse_df_disks_handles_container_and_host_partitions() {
        let container_df = "\
Filesystem           1024-blocks    Used Available Capacity Mounted on
overlay               60782776  26971644  33794748  44% /
tmpfs                    65536         0     65536   0% /dev
shm                      65536         0     65536   0% /dev/shm
/dev/sda1             60782776  26971644  33794748  44% /sbin/docker-init
/dev/sdb              61611820   1237504  57212204   2% /data
/dev/sdb              61611820   1237504  57212204   2% /app/ui
/dev/sdb              61611820   1237504  57212204   2% /app/polaris
/dev/sda1             60782776  26971644  33794748  44% /etc/hosts
";
        let disks = parse_df_disks(container_df);
        let mounts: Vec<&str> = disks.iter().map(|d| d.mount.as_str()).collect();
        assert_eq!(mounts, vec!["/", "/data"]);

        let host_df = "\
Filesystem     1024-blocks     Used Available Capacity Mounted on
tmpfs               812676     8484    804192       2% /run
/dev/sda1         60782776 26971644  33794748      45% /
/dev/sda15          107356     6216    101140       6% /boot/efi
/dev/sdb          61611820  1237504  57212204       3% /data
/dev/loop0           33280    33280         0     100% /snap/snapd/28332
";
        let host_disks = parse_df_disks(host_df);
        let host_mounts: Vec<&str> = host_disks.iter().map(|d| d.mount.as_str()).collect();
        assert_eq!(host_mounts, vec!["/", "/data"]);
    }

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
    async fn monitoring_returns_counts_and_health() {
        let (app, pool) = test_app().await;
        sqlx::query(
            "INSERT INTO providerConnections(id,provider,authType,isActive,data,createdAt,updatedAt) VALUES('c1','codex','oauth',1,'{}','now','now')",
        )
        .execute(&pool)
        .await
        .unwrap();
        let res = app
            .oneshot(Request::get("/api/monitoring").body(axum::body::Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let v: Value = serde_json::from_slice(&to_bytes(res.into_body(), 65536).await.unwrap()).unwrap();
        assert_eq!(v["health"]["db"], "ok");
        assert!(v["providers"]["total"].as_i64().unwrap() >= 1);
    }

    #[tokio::test]
    async fn security_log_lists_events() {
        let (app, pool) = test_app().await;
        sqlx::query(
            "INSERT INTO securityLog(event,ip,userAgent,detail,breach,createdAt) VALUES('login-failed','127.0.0.1','curl','bad pw',1,'2026-01-01T00:00:00Z')",
        )
        .execute(&pool)
        .await
        .unwrap();
        let res = app
            .oneshot(Request::get("/api/security-log").body(axum::body::Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let v: Value = serde_json::from_slice(&to_bytes(res.into_body(), 65536).await.unwrap()).unwrap();
        assert_eq!(v["events"][0]["event"], "login-failed");
        assert_eq!(v["events"][0]["breach"], true);
    }

    #[tokio::test]
    async fn notifications_create_dedup_and_read() {
        let (app, _) = test_app().await;
        let req = Request::post("/api/notifications")
            .header("content-type", "application/json")
            .body(axum::body::Body::from(
                r#"{"action":"event","kind":"quota","level":"warn","subject":"openai","title":"90% used"}"#,
            ))
            .unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let v: Value = serde_json::from_slice(&to_bytes(res.into_body(), 65536).await.unwrap()).unwrap();
        assert_eq!(v["ok"], true);
        let id = v["id"].as_i64().unwrap();

        let res = app
            .clone()
            .oneshot(Request::get("/api/notifications?unread=1").body(axum::body::Body::empty()).unwrap())
            .await
            .unwrap();
        let list: Value = serde_json::from_slice(&to_bytes(res.into_body(), 65536).await.unwrap()).unwrap();
        assert_eq!(list["unread"], 1);

        let res = app
            .clone()
            .oneshot(
                Request::post("/api/notifications")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(format!(r#"{{"action":"read","id":{id}}}"#)))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);

        let res = app
            .oneshot(
                Request::post("/api/notifications")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(r#"{"action":"read","id":99999}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
    }
}
