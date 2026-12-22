use super::super::build_usage_stats_old;
use super::*;

async fn seed(db: &PgPool, count: usize) {
    sqlx::query(
        "INSERT INTO providerConnections(id,name,email,provider,authType,data,createdAt,updatedAt) VALUES('c0','shared',NULL,'p0','apikey','{}','now','now'),('c1','shared','email','p0','apikey','{}','now','now'),('c2',NULL,'email','p0','apikey','{}','now','now')",
    )
    .execute(db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO providerNodes(id,name,data,createdAt,updatedAt) VALUES('p0','Provider Zero','{}','now','now')",
    )
    .execute(db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO apiKeys(id,key,name,createdAt) VALUES('k0','abcdefgh-first-1234','first','now'),('k1','abcdefgh-other-1234','second','now')",
    )
    .execute(db)
    .await
    .unwrap();

    if count == 0 {
        return;
    }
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
    let mut ts_arr: Vec<String> = Vec::with_capacity(count);
    let mut p_arr: Vec<Option<String>> = Vec::with_capacity(count);
    let mut m_arr: Vec<Option<String>> = Vec::with_capacity(count);
    let mut c_arr: Vec<Option<String>> = Vec::with_capacity(count);
    let mut k_arr: Vec<Option<String>> = Vec::with_capacity(count);
    let mut e_arr: Vec<Option<String>> = Vec::with_capacity(count);
    let mut pt_arr: Vec<Option<i64>> = Vec::with_capacity(count);
    let mut ct_arr: Vec<Option<i64>> = Vec::with_capacity(count);
    let mut cost_arr: Vec<Option<f64>> = Vec::with_capacity(count);
    let mut tk_arr: Vec<Option<String>> = Vec::with_capacity(count);
    for i in 0..count {
        ts_arr.push(format!("2026-11-{:02}T{:02}:00:00.000Z", 1 + (i * 17 % 28), i % 24));
        p_arr.push(providers[i % 4].map(str::to_owned));
        m_arr.push(models[(i / 4) % 4].map(str::to_owned));
        c_arr.push(connections[(i / 16) % 5].map(str::to_owned));
        k_arr.push(keys[(i / 80) % 5].map(str::to_owned));
        e_arr.push([None, Some("/chat"), Some("/responses")][(i / 400) % 3].map(str::to_owned));
        pt_arr.push(if i % 7 == 0 { None } else { Some((i % 113) as i64) });
        ct_arr.push(if i % 11 == 0 { None } else { Some((i % 53) as i64) });
        cost_arr.push(if i % 13 == 0 { None } else { Some([0.1, 0.000003, 1.7, 1e-12][i % 4]) });
        tk_arr.push(tokens[i % tokens.len()].map(str::to_owned));
    }
    sqlx::query(
        "INSERT INTO usageHistory(timestamp,provider,model,connectionId,apiKey,endpoint,promptTokens,completionTokens,cost,tokens)
         SELECT * FROM UNNEST($1::text[],$2::text[],$3::text[],$4::text[],$5::text[],$6::text[],$7::bigint[],$8::bigint[],$9::double precision[],$10::text[])",
    )
    .bind(&ts_arr)
    .bind(&p_arr)
    .bind(&m_arr)
    .bind(&c_arr)
    .bind(&k_arr)
    .bind(&e_arr)
    .bind(&pt_arr)
    .bind(&ct_arr)
    .bind(&cost_arr)
    .bind(&tk_arr)
    .execute(db)
    .await
    .unwrap();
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

#[tokio::test]
async fn sql_stats_match_legacy() {
    let db = crate::db::test_pool().await;
    seed(&db, 2_000).await;
    for (start, end) in [
        (None, None),
        (Some("2026-11-07"), None),
        (None, Some("2026-11-22")),
        (Some("2026-11-07"), Some("2026-11-22")),
        (Some("2027"), None),
    ] {
        let expected = historical(build_usage_stats_old(&db, start, end).await);
        let actual = historical(build_usage_stats(&db, "24h", start, end).await);
        assert_eq!(actual, expected, "bounds {start:?} {end:?}");
    }
    let idx_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM pg_indexes WHERE schemaname = current_schema() AND indexname = 'idx_uh_ts'",
    )
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(idx_count, 1);
}

#[tokio::test]
async fn stats_timing_50k() {
    let db = crate::db::test_pool().await;
    seed(&db, 50_000).await;
    for start in [None, Some("2026-11-07")] {
        let now = Instant::now();
        let old = historical(build_usage_stats_old(&db, start, None).await);
        let old_time = now.elapsed();
        let now = Instant::now();
        let new = historical(build_usage_stats(&db, "24h", start, None).await);
        let new_time = now.elapsed();
        assert_eq!(new, old);
        eprintln!(
            "50k bounds={start:?}: old={old_time:?} new={new_time:?} speedup={:.2}x",
            old_time.as_secs_f64() / new_time.as_secs_f64()
        );
    }
}

#[tokio::test]
async fn cache_keeps_recent_requests_fresh_and_expires() {
    let db = crate::db::test_pool().await;
    seed(&db, 50_000).await;
    let first = build_usage_stats(&db, "24h", None, None).await;
    sqlx::query("INSERT INTO usageHistory(timestamp,model,provider) VALUES('2099-01-01','fresh','p0')")
        .execute(&db)
        .await
        .unwrap();
    let pending = crate::services::pending::start(
        "stats-cache-connection",
        "stats-cache-model",
        "stats-cache-provider",
    );
    let now = Instant::now();
    let second = build_usage_stats(&db, "24h", None, None).await;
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
    let third = build_usage_stats(&db, "24h", None, None).await;
    assert!(third["pending"]["byModel"]["stats-cache-model (stats-cache-provider)"].is_null());
    let scope = super::cache_key_scope(&db).await;
    let key = (scope, "24h".to_owned(), (None, None));
    {
        let cache = CACHE.get().unwrap().lock().unwrap();
        for field in [
            "activeRequests",
            "recentRequests",
            "pending",
            "errorProvider",
            "last10Minutes",
        ] {
            assert!(cache[&key].1.get(field).is_none());
        }
    }
    CACHE
        .get()
        .unwrap()
        .lock()
        .unwrap()
        .get_mut(&key)
        .unwrap()
        .0 = Instant::now() - Duration::from_secs(4);
    assert_eq!(
        build_usage_stats(&db, "24h", None, None).await["totalRequests"],
        50_001
    );
}

async fn put_day(db: &PgPool, date: &str, requests: i64) {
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
    sqlx::query("INSERT INTO usageDaily(dateKey,data) VALUES($1,$2)")
        .bind(date)
        .bind(day.to_string())
        .execute(db)
        .await
        .unwrap();
}

#[tokio::test]
async fn daily_matches_node_shapes_and_overlay_range_semantics() {
    let db = crate::db::test_pool().await;
    seed(&db, 0).await;
    put_day(&db, "2000-01-01", 2).await;
    put_day(&db, "2000-01-02", 3).await;
    // Legacy raw buckets resolve to the same hash bucket, never expose the secret.
    let raw = "abcdefgh-first-1234";
    let legacy = json!({"requests":1,"byApiKey":{format!("{raw}|model-a|p0"):{"requests":1,"rawModel":"model-a","provider":"p0"}},"byModel":{"older|p0":{"requests":1}}});
    sqlx::query("INSERT INTO usageDaily(dateKey,data) VALUES('2000-01-03',$1)")
        .bind(legacy.to_string())
        .execute(&db)
        .await
        .unwrap();
    let old = build_usage_stats(&db, "all", None, None).await;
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
    sqlx::query("INSERT INTO usageHistory(timestamp,model,provider,connectionId,apiKey,endpoint,promptTokens) VALUES($1,'model-a','p0','c0','abcdefgh-first-1234','/chat',999)")
        .bind(crate::db::iso_offset_secs(-3600))
        .execute(&db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO usageHistory(timestamp,model,provider) VALUES('2000-01-04T12:00:00.000Z','older','p0')")
        .execute(&db)
        .await
        .unwrap();
    let out = build_usage_stats(&db, "custom", Some("2000-01-01"), Some("2000-01-02")).await;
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
    let live = build_usage_stats(&db, "24h", Some("2001"), None).await;
    assert_eq!(live["totalRequests"], 1);
    assert_eq!(live["totalPromptTokens"], 999);
    let all = build_usage_stats(&db, "all", None, None).await;
    assert_eq!(all["byModel"]["older (p0)"]["lastUsed"], "2000-01-03");
    let single = build_usage_stats(&db, "custom", Some("2000-01-02"), Some("2000-01-02")).await;
    assert_eq!(single["totalRequests"], 3);
    sqlx::query("INSERT INTO usageHistory(timestamp,model,provider,promptTokens,completionTokens,cost) VALUES($1,'live','p0',7,2,0.5)")
        .bind(crate::db::now_iso())
        .execute(&db)
        .await
        .unwrap();
    let refreshed = build_usage_stats(&db, "all", None, None).await;
    assert_eq!(refreshed["last10Minutes"].as_array().unwrap().len(), 10);
    assert_eq!(refreshed["last10Minutes"][9]["requests"], 1);
    assert_eq!(refreshed["last10Minutes"][9]["promptTokens"], 7);
    assert_eq!(refreshed["totalRequests"], 6);
}

#[tokio::test]
async fn daily_timing_76k() {
    let db = crate::db::test_pool().await;
    seed(&db, 0).await;
    let ts_values: Vec<String> = (0..60)
        .map(|d| format!("{}T12:00:00.000Z", crate::db::local_date_offset_days(-d)))
        .collect();
    sqlx::query(
        "INSERT INTO usageHistory(timestamp,model,provider,connectionId,apiKey,endpoint,promptTokens,completionTokens,cost)
         SELECT ($1::text[])[(i % 60) + 1], 'model-a', 'p0', 'c0', 'abcdefgh-first-1234', '/chat', 10, 2, 0.1
         FROM generate_series(0, 75999) AS i",
    )
    .bind(&ts_values)
    .execute(&db)
    .await
    .unwrap();
    for offset in 0..60 {
        let date = crate::db::local_date_offset_days(-offset);
        put_day(&db, &date, if offset < 40 { 1267 } else { 1266 }).await;
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*)::bigint FROM usageHistory")
            .fetch_one(&db)
            .await
            .unwrap(),
        76_000
    );
    for (period, days) in [("7d", 7), ("30d", 30), ("60d", 60)] {
        let (start, end) = super::super::stats_bounds(period, None, None).unwrap();
        let expected = crate::db::local_date_offset_days(-(days - 1));
        assert_eq!(start.as_deref(), Some(expected.as_str()));
        let now = Instant::now();
        let out = build_usage_stats(&db, period, start.as_deref(), end.as_deref()).await;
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

#[tokio::test]
async fn key_report_combines_legacy_and_id_attribution_without_exposing_secrets() {
    let db = crate::db::test_pool().await;
    seed(&db, 0).await;
    let ts = crate::db::now_iso();
    sqlx::query("INSERT INTO usageHistory(timestamp,apiKey,model,promptTokens) VALUES ($1,'k0','current',3),($1,'abcdefgh-first-1234','legacy',2),($1,NULL,'local',8)")
        .bind(ts).execute(&db).await.unwrap();
    let rows = super::super::key_report(&db, "all", None).await.unwrap();
    assert_eq!(rows[0]["requests"], 2);
    assert_eq!(rows[0]["promptTokens"], 5);
    assert_eq!(rows[1]["requests"], 0);
    assert!(rows[1]["lastUsed"].is_null());
    let stats = build_key_stats(&db, None, None, "k0", "abcdefgh-first-1234").await.unwrap();
    assert_eq!(stats["totalRequests"], 2);
    assert_eq!(stats["recentRequests"].as_array().unwrap().len(), 2);
    assert!(!stats.to_string().contains("abcdefgh-first-1234"));
    assert!(!json!(rows).to_string().contains("abcdefgh-first-1234"));
}
