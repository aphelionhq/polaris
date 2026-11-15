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
        let actual = historical(build_usage_stats(&db, start, end));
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
        let new = historical(build_usage_stats(&db, start, None));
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
    let first = build_usage_stats(&db, None, None);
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
    let second = build_usage_stats(&db, None, None);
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
    let third = build_usage_stats(&db, None, None);
    assert!(third["pending"]["byModel"]["stats-cache-model (stats-cache-provider)"].is_null());
    let cache = CACHE.get().unwrap().lock().unwrap();
    let key = (path.to_str().unwrap().to_owned(), (None, None));
    for field in [
        "activeRequests",
        "recentRequests",
        "pending",
        "errorProvider",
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
    assert_eq!(build_usage_stats(&db, None, None)["totalRequests"], 50_001);
    drop(db);
    std::fs::remove_file(path).unwrap();
}
