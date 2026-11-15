use super::super::build_usage_stats_old;
use super::*;

fn seed(db: &Connection, count: usize) {
    crate::db::migrate(db).unwrap();
    db.execute_batch("INSERT INTO providerConnections(id,name,email,provider,authType,data,createdAt,updatedAt) VALUES('c0','shared',NULL,'p0','apikey','{}','now','now'),('c1','shared','email','p0','apikey','{}','now','now'),('c2',NULL,'email','p0','apikey','{}','now','now');
        INSERT INTO providerNodes(id,name,data,createdAt,updatedAt) VALUES('p0','Provider Zero','{}','now','now');
        INSERT INTO apiKeys(id,key,name,createdAt) VALUES('k0','abcdefgh-first-1234','first','now'),('k1','abcdefgh-other-1234','second','now');").unwrap();
    db.execute_batch("BEGIN").unwrap();
    let mut stmt = db.prepare("INSERT INTO usageHistory(timestamp,provider,model,connectionId,apiKey,endpoint,promptTokens,completionTokens,cost,tokens) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)").unwrap();
    let providers = [Some("p0"), Some("p1"), None, Some("unknown")];
    let models = [Some("model-a"), Some("model-b"), None, Some("unknown")];
    let connections = [Some("c0"), Some("c1"), Some("c2"), Some("missing"), None];
    let keys = [
        Some("abcdefgh-first-1234"),
        Some("abcdefgh-other-1234"),
        Some(" short "),
        Some(" "),
        None,
    ];
    let tokens = [
        None,
        Some("broken"),
        Some("{}"),
        Some("{\"cached_tokens\":12}"),
        Some("{\"cache_read_input_tokens\":7}"),
        Some("{\"cached_tokens\":null,\"cache_read_input_tokens\":9}"),
        Some("{\"cached_tokens\":1.5}"),
        Some("{\"cached_tokens\":\"3\"}"),
        Some("{\"cached_tokens\":true}"),
        Some("{\"cached_tokens\":-2}"),
        Some("{\"cached_tokens\":9223372036854775808}"),
        Some("[1,2]"),
    ];
    for i in 0..count {
        // Deliberately shuffled dates exercise indexed vs table scan lastUsed/cost order.
        let timestamp = format!("2026-11-{:02}T{:02}:00:00.000Z", 1 + (i * 17 % 28), i % 24);
        stmt.execute(rusqlite::params![
            timestamp,
            providers[i % 4],
            models[(i / 4) % 4],
            connections[(i / 16) % 5],
            keys[(i / 80) % 5],
            [None, Some("/chat"), Some("/responses")][(i / 400) % 3],
            if i % 7 == 0 {
                None
            } else {
                Some((i % 113) as i64)
            },
            if i % 11 == 0 {
                None
            } else {
                Some((i % 53) as i64)
            },
            if i % 13 == 0 {
                None
            } else {
                Some([0.1, 0.000003, 1.7, 1e-12][i % 4])
            },
            tokens[i % tokens.len()]
        ])
        .unwrap();
    }
    db.execute_batch("COMMIT").unwrap();
}

fn historical(mut value: Value) -> Value {
    for key in [
        "activeRequests",
        "recentRequests",
        "pending",
        "errorProvider",
        "last10Minutes",
    ] {
        value.as_object_mut().unwrap().remove(key);
    }
    value
}

#[test]
fn sql_stats_match_legacy() {
    let db = Connection::open_in_memory().unwrap();
    seed(&db, 2_000);
    for (start, end) in [
        (None, None),
        (Some("2026-11-07"), None),
        (None, Some("2026-11-22")),
        (Some("2026-11-07"), Some("2026-11-22")),
        (Some("2027"), None),
    ] {
        let expected = historical(build_usage_stats_old(&db, start, end));
        let actual = historical(build_usage_stats(&db, "24h", start, end));
        assert_eq!(actual, expected, "bounds {start:?} {end:?}");
    }
    let plan: String = db.query_row("EXPLAIN QUERY PLAN SELECT COUNT(*) FROM usageHistory WHERE timestamp >= ?1 AND timestamp <= ?2 GROUP BY provider,model,connectionId,apiKey,endpoint", ["2026-11-07","2026-11-22"], |r| r.get(3)).unwrap();
    assert!(plan.contains("idx_uh_ts"), "{plan}");
}

#[test]
fn stats_timing_50k() {
    let db = Connection::open_in_memory().unwrap();
    seed(&db, 50_000);
    for start in [None, Some("2026-11-07")] {
        let now = Instant::now();
        let old = historical(build_usage_stats_old(&db, start, None));
        let old_time = now.elapsed();
        let now = Instant::now();
        let new = historical(build_usage_stats(&db, "24h", start, None));
        let new_time = now.elapsed();
        assert_eq!(new, old);
        eprintln!(
            "50k bounds={start:?}: old={old_time:?} new={new_time:?} speedup={:.2}x",
            old_time.as_secs_f64() / new_time.as_secs_f64()
        );
    }
}

#[test]
fn cache_keeps_recent_requests_fresh_and_expires() {
    let path = std::env::temp_dir().join(format!(
        "ninerouter-stats-{}-{}.sqlite",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let db = Connection::open(&path).unwrap();
    seed(&db, 50_000);
    let first = build_usage_stats(&db, "24h", None, None);
    db.execute(
        "INSERT INTO usageHistory(timestamp,model,provider) VALUES('2099-01-01','fresh','p0')",
        [],
    )
    .unwrap();
    let pending = crate::services::pending::start(
        "stats-cache-connection",
        "stats-cache-model",
        "stats-cache-provider",
    );
    let now = Instant::now();
    let second = build_usage_stats(&db, "24h", None, None);
    eprintln!("cache hit: {:?}", now.elapsed());
    assert_eq!(second["totalRequests"], first["totalRequests"]);
    assert_eq!(second["recentRequests"][0]["model"], "fresh");
    assert_eq!(
        second["pending"]["byModel"]["stats-cache-model (stats-cache-provider)"],
        1
    );
    assert!(
        second["activeRequests"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["model"] == "stats-cache-model")
    );
    drop(pending);
    let third = build_usage_stats(&db, "24h", None, None);
    assert!(third["pending"]["byModel"]["stats-cache-model (stats-cache-provider)"].is_null());
    let cache = CACHE.get().unwrap().lock().unwrap();
    let key = (
        path.to_str().unwrap().to_owned(),
        "24h".to_owned(),
        (None, None),
    );
    for field in [
        "activeRequests",
        "recentRequests",
        "pending",
        "errorProvider",
        "last10Minutes",
    ] {
        assert!(cache[&key].1.get(field).is_none());
    }
    drop(cache);
    CACHE
        .get()
        .unwrap()
        .lock()
        .unwrap()
        .get_mut(&key)
        .unwrap()
        .0 = Instant::now() - Duration::from_secs(4);
    assert_eq!(
        build_usage_stats(&db, "24h", None, None)["totalRequests"],
        50_001
    );
    drop(db);
    std::fs::remove_file(path).unwrap();
}

fn put_day(db: &Connection, date: &str, requests: i64) {
    // Existing Rust writer serializes counters as floating-point JSON numbers.
    let counts = json!({"requests":requests as f64,"promptTokens":(requests*10) as f64,"completionTokens":(requests*2) as f64,"cachedTokens":(requests*3) as f64,"cost":requests as f64*0.1});
    let mut day = counts.clone();
    let mut bucket = counts.clone();
    bucket["rawModel"] = json!("model-a");
    bucket["provider"] = json!("p0");
    day["byProvider"] = json!({"p0":counts});
    day["byModel"] = json!({"model-a|p0":bucket});
    day["byAccount"] = json!({"c0":bucket});
    let key = crate::db::api_key_bucket("abcdefgh-first-1234", "model-a", "p0");
    day["byApiKey"] = json!({key:bucket,"local-no-key|model-a|p0":bucket});
    day["byEndpoint"] = json!({"/chat|model-a|p0":bucket});
    db.execute(
        "INSERT INTO usageDaily(dateKey,data) VALUES(?1,?2)",
        [date, &day.to_string()],
    )
    .unwrap();
}

#[test]
fn daily_matches_node_shapes_and_overlay_range_semantics() {
    let db = Connection::open_in_memory().unwrap();
    seed(&db, 0);
    put_day(&db, "2000-01-01", 2);
    put_day(&db, "2000-01-02", 3);
    // Legacy raw buckets resolve to the same hash bucket, never expose the secret.
    let raw = "abcdefgh-first-1234";
    let legacy = json!({"requests":1,"byApiKey":{format!("{raw}|model-a|p0"):{"requests":1,"rawModel":"model-a","provider":"p0"}},"byModel":{"older|p0":{"requests":1}}});
    db.execute(
        "INSERT INTO usageDaily(dateKey,data) VALUES('2000-01-03',?1)",
        [legacy.to_string()],
    )
    .unwrap();
    let old = build_usage_stats(&db, "all", None, None);
    assert_eq!(old["totalRequests"], 6);
    assert_eq!(old["byModel"]["model-a (p0)"]["lastUsed"], "2000-01-02");
    assert_eq!(old["byModel"]["older (p0)"]["rawModel"], "older");
    assert_eq!(
        old["byAccount"]["model-a (p0 - shared)"]["connectionId"],
        "c0"
    );
    assert_eq!(old["byModel"]["model-a (p0)"]["provider"], "Provider Zero");
    let key = crate::db::api_key_bucket(raw, "model-a", "p0");
    assert_eq!(old["byApiKey"][&key]["requests"], 6);
    assert_eq!(old["byApiKey"][&key]["keyName"], "first");
    assert_eq!(
        old["byApiKey"]["local-no-key|model-a|p0"]["apiKeyMasked"],
        Value::Null
    );
    assert!(!old.to_string().contains(raw));
    db.execute_batch("INSERT INTO usageHistory(timestamp,model,provider,connectionId,apiKey,endpoint,promptTokens) VALUES(strftime('%Y-%m-%dT%H:%M:%fZ','now','-1 hour'),'model-a','p0','c0','abcdefgh-first-1234','/chat',999);
        INSERT INTO usageHistory(timestamp,model,provider) VALUES('2000-01-04T12:00:00.000Z','older','p0');").unwrap();
    let out = build_usage_stats(&db, "custom", Some("2000-01-01"), Some("2000-01-02"));
    assert_eq!(out["totalRequests"], 5);
    assert_eq!(out["totalPromptTokens"], 50);
    assert_eq!(out["totalCachedTokens"], 15);
    for (section, key) in [
        ("byModel", "model-a (p0)"),
        ("byAccount", "model-a (p0 - shared)"),
        ("byApiKey", key.as_str()),
        ("byEndpoint", "/chat|model-a|p0"),
    ] {
        assert!(
            out[section][key]["lastUsed"]
                .as_str()
                .unwrap()
                .contains('T')
        );
        assert_eq!(out[section][key]["requests"], 5);
    }
    let live = build_usage_stats(&db, "24h", Some("2001"), None);
    assert_eq!(live["totalRequests"], 1);
    assert_eq!(live["totalPromptTokens"], 999);
    let all = build_usage_stats(&db, "all", None, None);
    assert_eq!(all["byModel"]["older (p0)"]["lastUsed"], "2000-01-03");
    let single = build_usage_stats(&db, "custom", Some("2000-01-02"), Some("2000-01-02"));
    assert_eq!(single["totalRequests"], 3);
    db.execute_batch("INSERT INTO usageHistory(timestamp,model,provider,promptTokens,completionTokens,cost) VALUES(strftime('%Y-%m-%dT%H:%M:%fZ','now'),'live','p0',7,2,0.5)").unwrap();
    let refreshed = build_usage_stats(&db, "all", None, None);
    assert_eq!(refreshed["last10Minutes"].as_array().unwrap().len(), 10);
    assert_eq!(refreshed["last10Minutes"][9]["requests"], 1);
    assert_eq!(refreshed["last10Minutes"][9]["promptTokens"], 7);
    assert_eq!(refreshed["totalRequests"], 6);
}

#[test]
fn daily_timing_76k() {
    let db = Connection::open_in_memory().unwrap();
    seed(&db, 0);
    db.execute_batch("BEGIN;
        WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i+1 FROM n WHERE i<75999)
        INSERT INTO usageHistory(timestamp,model,provider,connectionId,apiKey,endpoint,promptTokens,completionTokens,cost)
        SELECT strftime('%Y-%m-%dT12:00:00.000Z','now',printf('-%d days',i%60)), 'model-a','p0','c0','abcdefgh-first-1234','/chat',10,2,0.1 FROM n;
        COMMIT;").unwrap();
    for offset in 0..60 {
        let date: String = db
            .query_row(
                "SELECT date('now','localtime',?1)",
                [format!("-{offset} days")],
                |r| r.get(0),
            )
            .unwrap();
        put_day(&db, &date, if offset < 40 { 1267 } else { 1266 });
    }
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM usageHistory", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        76_000
    );
    for (period, days) in [("7d", 7), ("30d", 30), ("60d", 60)] {
        let (start, end) = super::super::stats_bounds(&db, period, None, None).unwrap();
        let expected: String = db
            .query_row(
                "SELECT date('now','localtime',?1)",
                [format!("-{} days", days - 1)],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(start.as_deref(), Some(expected.as_str()));
        let now = Instant::now();
        let out = build_usage_stats(&db, period, start.as_deref(), end.as_deref());
        let elapsed = now.elapsed();
        eprintln!(
            "76k daily {period}: {:.3} ms (uncached, debug)",
            elapsed.as_secs_f64() * 1000.0
        );
        assert_eq!(
            out["totalRequests"],
            if days == 60 { 76_000 } else { days * 1267 }
        );
        assert!(!out["recentRequests"].as_array().unwrap().is_empty());
    }
}
