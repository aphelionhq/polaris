use super::*;
use std::sync::Arc;

const SIG: &str = "provider-signature-0001";

struct Case<'a> { provider: &'a str, model: &'a str, source: &'a str, target: &'a str }
const CLAUDE: Case = Case { provider: "claude", model: "claude-opus-5-5", source: "openai", target: "claude" };
const CODEX: Case = Case { provider: "codex", model: "gpt-6.1-sol", source: "openai", target: "openai-responses" };
const GEMINI: Case = Case { provider: "gemini", model: "gemini-3-pro", source: "openai", target: "gemini" };

fn credentials(connection: &str, session: &str) -> Credentials {
    Credentials {
        connection_id: connection.into(),
        raw_headers: HashMap::from([("x-session-id".to_string(), session.to_string())]),
        ..Default::default()
    }
}

fn context(db: &PgPool, caller: Option<&str>) -> ReplayContext {
    ReplayContext { db: db.clone(), secret: Some([7; 32]), caller: caller.map(str::to_owned), account_changed: false }
}

fn scope(case: &Case, context: &ReplayContext, credentials: &Credentials, body: &Value) -> ReplayScope {
    ReplayScope::new(ScopeInput {
        provider: case.provider, model: case.model, source: case.source, target: case.target,
        body, credentials, client_tool: None, context: Some(context),
    })
}

async fn turn(scope: &ReplayScope, sse: &str) {
    let mut observer = scope.observer(false);
    // Split mid-line to prove chunk borders do not matter.
    let (a, b) = sse.as_bytes().split_at(sse.len() / 2);
    let turn = match observer.push(a) { Some(t) => Some(t), None => observer.push(b).or_else(|| observer.finish()) };
    if let Some(turn) = turn { scope.remember(turn).await; }
}

fn sse(events: &[Value]) -> String {
    events.iter().map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap_or("message"))).collect()
}

fn claude_first() -> Value {
    json!({"system":"s","thinking":{"type":"adaptive"},"messages":[{"role":"user","content":"time?"}]})
}
fn claude_next() -> Value {
    json!({"system":"s","thinking":{"type":"adaptive"},"messages":[
        {"role":"user","content":[{"type":"text","text":"time?","cache_control":{"type":"ephemeral"}}]},
        {"role":"assistant","content":[{"type":"tool_use","id":"toolu_1","name":"get_time","input":{"zone":1.0}}]},
        {"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"12:00"}]}]})
}
fn claude_stream(stop: &str) -> String {
    sse(&[
        json!({"type":"message_start","message":{"id":"m"}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":SIG}}),
        json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_1","name":"get_time","input":{}}}),
        json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"zone\":"}}),
        json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"1}"}}),
        json!({"type":"message_delta","delta":{"stop_reason":stop}}),
        json!({"type":"message_stop"}),
    ])
}
fn kinds(body: &Value) -> Vec<&str> {
    body["messages"][1]["content"].as_array().unwrap().iter().map(|b| b["type"].as_str().unwrap()).collect()
}

async fn claude_saved(db: &PgPool) -> (ReplayContext, Credentials) {
    let (context, creds) = (context(db, Some("key-a")), credentials("conn-a", "thread-a"));
    let mut body = claude_first();
    let mut first = scope(&CLAUDE, &context, &creds, &body);
    first.prepare(&mut body).await;
    turn(&first, &claude_stream("tool_use")).await;
    (context, creds)
}

#[tokio::test]
async fn claude_turn_is_restored_only_in_the_same_scope_and_history() {
    let db = crate::db::test_pool().await;
    let (ctx, creds) = claude_saved(&db).await;
    let mut body = claude_next();
    let mut same = scope(&CLAUDE, &ctx, &creds, &body);
    same.prepare(&mut body).await;
    assert_eq!(kinds(&body), ["thinking", "tool_use"]);
    assert_eq!(body["messages"][1]["content"][0]["signature"], SIG);

    let mut changed = claude_next();
    changed["messages"][0]["content"] = json!("another question");
    let sonnet = Case { model: "claude-sonnet-5-5", ..CLAUDE };
    let moved = ReplayContext { account_changed: true, ..ctx.clone() };
    for (case, ctx, creds, mut body) in [
        (&CLAUDE, context(&db, Some("key-b")), creds.clone(), claude_next()),
        (&CLAUDE, ctx.clone(), credentials("conn-b", "thread-a"), claude_next()),
        (&CLAUDE, ctx.clone(), credentials("conn-a", "thread-b"), claude_next()),
        (&sonnet, ctx.clone(), creds.clone(), claude_next()),
        (&CLAUDE, ctx.clone(), creds.clone(), changed),
        (&CLAUDE, moved, creds.clone(), claude_next()),
        (&CLAUDE, context(&db, None), creds.clone(), claude_next()),
    ] {
        let mut other = scope(case, &ctx, &creds, &body);
        other.prepare(&mut body).await;
        assert_eq!(kinds(&body), ["tool_use"]);
    }
}

#[tokio::test]
async fn unfinished_or_malformed_streams_store_nothing() {
    let db = crate::db::test_pool().await;
    let (ctx, creds) = (context(&db, Some("key-a")), credentials("conn-a", "thread-a"));
    let whole = claude_stream("tool_use");
    let cut = whole[..whole.find("event: message_stop").unwrap()].to_string();
    let failed = format!("{cut}event: error\ndata: {{\"type\":\"error\",\"error\":{{}}}}\n\n{whole}");
    for stream in [claude_stream("max_tokens"), cut, failed, "data: {broken\n\n".into()] {
        let mut body = claude_first();
        let mut first = scope(&CLAUDE, &ctx, &creds, &body);
        first.prepare(&mut body).await;
        turn(&first, &stream).await;
    }
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM thinkingcache").fetch_one(&db).await.unwrap();
    assert_eq!(rows, 0);
}

#[tokio::test]
async fn claude_rejection_drops_only_restored_blocks_and_forgets_them() {
    let db = crate::db::test_pool().await;
    let (ctx, creds) = claude_saved(&db).await;
    let mut body = claude_next();
    let mut scoped = scope(&CLAUDE, &ctx, &creds, &body);
    scoped.prepare(&mut body).await;
    let error = r#"{"error":{"message":"messages.1.content.0: Invalid `signature` in `thinking` block"}}"#;
    assert!(scoped.claude_recovery("max_tokens: too large", &body).await.is_none());
    assert!(scoped.claude_recovery(&error.replace("messages.1", "messages.0"), &body).await.is_none());
    let retry = scoped.claude_recovery(error, &body).await.unwrap();
    assert_eq!(kinds(&retry), ["tool_use"]);
    let mut again = claude_next();
    scope(&CLAUDE, &ctx, &creds, &claude_next()).prepare(&mut again).await;
    assert_eq!(kinds(&again), ["tool_use"]);
}

#[tokio::test]
async fn signatures_we_issued_are_kept_and_foreign_ones_are_dropped() {
    let db = crate::db::test_pool().await;
    let (ctx, creds) = claude_saved(&db).await;
    let native = Case { source: "claude", ..CLAUDE };
    let body = || {
        let mut body = claude_next();
        body["messages"][1]["content"].as_array_mut().unwrap().insert(0, json!({"type":"thinking","thinking":"","signature":SIG,"_issued":true}));
        body
    };
    let mut own = body();
    scope(&native, &ctx, &creds, &own).isolate(&mut own).await;
    crate::translator::claude::normalize_claude_passthrough(&mut own, native.model, "claude");
    assert_eq!(kinds(&own), ["thinking", "tool_use"]);
    assert!(!own.to_string().contains(ISSUED));

    // Known to belong to another conversation.
    let mut foreign = body();
    scope(&native, &ctx, &credentials("conn-a", "thread-b"), &foreign).isolate(&mut foreign).await;
    assert_eq!(kinds(&foreign), ["tool_use"]);
    // Never seen: a client cannot vouch for it with the internal marker.
    let mut unknown: Value = serde_json::from_str(&body().to_string().replace(SIG, "future-format-signature")).unwrap();
    scope(&native, &ctx, &creds, &unknown).isolate(&mut unknown).await;
    crate::translator::claude::normalize_claude_passthrough(&mut unknown, native.model, "claude");
    assert_eq!(kinds(&unknown), ["tool_use"]);
}

fn codex_next() -> Value {
    json!({"instructions":"i","input":[
        {"type":"message","role":"user","content":[{"type":"input_text","text":"hi"}]},
        {"type":"function_call","call_id":"c1","name":"ls","arguments":"{\"a\":1}"},
        {"type":"function_call_output","call_id":"c1","output":"ok"}]})
}

#[tokio::test]
async fn codex_reasoning_is_restored_across_accounts_and_rejected_per_account() {
    let db = crate::db::test_pool().await;
    let ctx = context(&db, Some("key-a"));
    let source = json!({"messages":[]});
    let mut body = json!({"instructions":"i","input":[{"type":"message","role":"user","content":"hi"}]});
    let mut first = scope(&CODEX, &ctx, &credentials("conn-a", "t"), &source);
    first.prepare(&mut body).await;
    turn(&first, &sse(&[
        json!({"type":"response.output_item.done","output_index":0,"item":{"type":"reasoning","id":"rs_1","encrypted_content":SIG,"summary":[]}}),
        json!({"type":"response.output_item.done","output_index":1,"item":{"type":"function_call","call_id":"c1","name":"ls","arguments":"{\"a\": 1}"}}),
        json!({"type":"response.completed","response":{"status":"completed","output":[]}}),
    ])).await;

    let moved = ReplayContext { account_changed: true, ..ctx.clone() };
    let mut next = codex_next();
    let mut second = scope(&CODEX, &moved, &credentials("conn-b", "t"), &source);
    second.prepare(&mut next).await;
    assert_eq!(next["input"][1], json!({"type":"reasoning","encrypted_content":SIG,"summary":[]}));

    let retry = second.codex_recovery(&next).await.unwrap();
    assert_eq!(retry["input"], codex_next()["input"]);
    assert!(second.codex_recovery(&retry).await.is_none());
    for (connection, restored) in [("conn-b", 3), ("conn-a", 4)] {
        let mut again = codex_next();
        scope(&CODEX, &ctx, &credentials(connection, "t"), &source).prepare(&mut again).await;
        assert_eq!(again["input"].as_array().unwrap().len(), restored, "{connection}");
    }
}

#[tokio::test]
async fn native_responses_history_keeps_only_plausible_codex_reasoning() {
    let db = crate::db::test_pool().await;
    let native = Case { source: "openai-responses", ..CODEX };
    // 57 bytes of framing plus one cipher block is 73 bytes, or 98 characters.
    let valid = format!("{CODEX_PREFIX}{}", "A".repeat(93));
    assert!(native_envelope(&valid) && !native_envelope(&valid[..90]) && !native_envelope("AAAA"));
    let mut body = json!({"input":[
        {"type":"reasoning","id":"rs_1","encrypted_content":valid,"summary":[]},
        {"type":"reasoning","id":"rs_0a1b2c3d-0000-4000-8000-00000000000a","encrypted_content":valid,"summary":[{"type":"summary_text","text":"why"}]},
        {"type":"reasoning","id":"rs_2","encrypted_content":"foreign","summary":[]},
        {"role":"assistant","content":[{"type":"output_text","text":"ok"}],"reasoning_opaque":"x"}]});
    let request = body.clone();
    scope(&native, &context(&db, Some("k")), &credentials("c", "t"), &request).prepare(&mut body).await;
    assert_eq!(body["input"], json!([
        {"type":"reasoning","encrypted_content":valid,"summary":[]},
        {"type":"reasoning","summary":[{"type":"summary_text","text":"why"}]},
        {"role":"assistant","content":[{"type":"output_text","text":"ok"}]}]));
}

fn gemini_next() -> Value {
    json!({"contents":[
        {"role":"user","parts":[{"text":"hi"}]},
        {"role":"model","parts":[{"text":"ok then"},{"functionCall":{"name":"a","args":{"x":1}}},{"functionCall":{"name":"b","args":{}}}]},
        {"role":"user","parts":[{"functionResponse":{"name":"a","response":{}}},{"functionResponse":{"name":"b","response":{}}}]}]})
}

#[tokio::test]
async fn gemini_restores_real_signatures_before_the_import_marker() {
    let db = crate::db::test_pool().await;
    let (ctx, creds) = (context(&db, Some("key-a")), credentials("conn-a", "t"));
    let mut body = json!({"contents":[{"role":"user","parts":[{"text":"hi"}]}]});
    let request = body.clone();
    let mut first = scope(&GEMINI, &ctx, &creds, &request);
    first.prepare(&mut body).await;
    let part = |parts: Value| json!({"candidates":[{"content":{"parts":parts}}]});
    let mut last = part(json!([{"functionCall":{"name":"a","args":{"x":1.0}},"thoughtSignature":SIG},{"functionCall":{"name":"b","args":{}}}]));
    last["candidates"][0]["finishReason"] = json!("STOP");
    turn(&first, &sse(&[part(json!([{"text":"ok "}])), part(json!([{"text":"then"}])), last])).await;

    let mut next = gemini_next();
    scope(&GEMINI, &ctx, &creds, &gemini_next()).prepare(&mut next).await;
    let parts = &next["contents"][1]["parts"];
    assert_eq!((&parts[0]["text"], &parts[1]["thoughtSignature"]), (&json!("ok then"), &json!(SIG)));
    assert!(parts[2].get("thoughtSignature").is_none());

    // Another session has no signature, so only the first call gets Google's documented marker.
    let mut imported = gemini_next();
    scope(&GEMINI, &ctx, &credentials("conn-a", "other"), &gemini_next()).prepare(&mut imported).await;
    let parts = &imported["contents"][1]["parts"];
    assert_eq!(parts[1]["thoughtSignature"], IMPORTED_HISTORY);
    assert!(parts[2].get("thoughtSignature").is_none());

    // No reply yet, or a model that does not check signatures: no marker.
    let mut open = gemini_next();
    open["contents"].as_array_mut().unwrap().pop();
    scope(&GEMINI, &ctx, &credentials("conn-a", "other"), &gemini_next()).prepare(&mut open).await;
    let old = Case { model: "gemini-2.5-pro", ..GEMINI };
    let mut older = gemini_next();
    scope(&old, &ctx, &creds, &gemini_next()).prepare(&mut older).await;
    assert!(!open.to_string().contains(IMPORTED_HISTORY) && !older.to_string().contains(IMPORTED_HISTORY));
}

#[tokio::test]
async fn antigravity_envelope_drops_placeholders_without_a_caller() {
    let db = crate::db::test_pool().await;
    let case = Case { provider: "antigravity", model: "gemini-pro-agent", source: "openai", target: "antigravity" };
    let mut body = json!({"request":gemini_next()});
    body["request"]["contents"][1]["parts"][2]["thoughtSignature"] = json!(defaults::DEFAULT_THINKING_AG_SIGNATURE);
    let request = body.clone();
    scope(&case, &context(&db, None), &credentials("c", "t"), &request).prepare(&mut body).await;
    let parts = &body["request"]["contents"][1]["parts"];
    assert_eq!(parts[1]["thoughtSignature"], IMPORTED_HISTORY);
    assert!(parts[2].get("thoughtSignature").is_none());
}

#[tokio::test]
async fn chat_signatures_survive_a_client_that_drops_them() {
    let db = crate::db::test_pool().await;
    let (ctx, creds) = (context(&db, Some("key-a")), credentials("conn-a", "t"));
    let chat = Case { provider: "openrouter", model: "x/y", source: "openai", target: "openai" };
    let mut body = json!({"messages":[{"role":"user","content":"hi"}]});
    let request = body.clone();
    let mut first = scope(&chat, &ctx, &creds, &request);
    first.prepare(&mut body).await;
    let delta = |delta: Value, finish: Value| json!({"choices":[{"index":0,"delta":delta,"finish_reason":finish}]});
    turn(&first, &sse(&[
        delta(json!({"reasoning_details":[{"type":"reasoning.text","index":0,"text":"a"}]}), Value::Null),
        delta(json!({"reasoning_details":[{"type":"reasoning.text","index":0,"text":"b","signature":SIG}]}), Value::Null),
        delta(json!({"tool_calls":[{"index":0,"id":"c1","function":{"name":"ls","arguments":"{\"a\""},"extra_content":{"google":{"thought_signature":"tool-signature"}}}]}), Value::Null),
        delta(json!({"tool_calls":[{"index":0,"function":{"arguments":":1}"}}]}), json!("tool_calls")),
    ])).await;
    let next = || json!({"messages":[{"role":"user","content":"hi"},
        {"role":"assistant","content":null,"tool_calls":[{"id":"c1","type":"function","function":{"name":"ls","arguments":"{\"a\": 1}"}}]},
        {"role":"tool","tool_call_id":"c1","content":"ok"}]});
    let mut restored = next();
    scope(&chat, &ctx, &creds, &next()).prepare(&mut restored).await;
    let message = &restored["messages"][1];
    assert_eq!(message["reasoning_details"], json!([{"type":"reasoning.text","index":0,"text":"ab","signature":SIG}]));
    assert_eq!(message["tool_calls"][0]["extra_content"]["google"]["thought_signature"], "tool-signature");
    let mut other = next();
    scope(&chat, &context(&db, Some("key-b")), &creds, &next()).prepare(&mut other).await;
    assert_eq!(other, next());
}

#[tokio::test]
async fn deepseek_reasoning_text_returns_for_tool_turns_only() {
    let db = crate::db::test_pool().await;
    let (ctx, creds) = (context(&db, Some("key-a")), credentials("conn-a", "t"));
    let case = Case { provider: "deepseek", model: "deepseek-v4", source: "openai", target: "openai" };
    let tools = json!([{"type":"function","function":{"name":"ls"}}]);
    let mut body = json!({"tools":tools,"messages":[{"role":"user","content":"hi"}]});
    let request = body.clone();
    let mut first = scope(&case, &ctx, &creds, &request);
    first.prepare(&mut body).await;
    let mut observer = first.observer(true);
    observer.push(json!({"choices":[{"message":{"content":"done","reasoning_content":"why"},"finish_reason":"stop"}]}).to_string().as_bytes());
    first.remember(observer.finish().unwrap()).await;
    let next = json!({"tools":tools,"messages":[{"role":"user","content":"hi"},{"role":"assistant","content":"done"},{"role":"user","content":"more"}]});
    let mut on = next.clone();
    scope(&case, &ctx, &creds, &next).prepare(&mut on).await;
    assert_eq!(on["messages"][1]["reasoning_content"], "why");
    let mut off = next.clone();
    off["thinking"] = json!({"type":"disabled"});
    scope(&case, &ctx, &creds, &next).prepare(&mut off).await;
    assert!(off["messages"][1].get("reasoning_content").is_none());
}

#[test]
fn only_explicit_conversations_qualify() {
    let none = HashMap::new();
    assert_eq!(conversation_id(&none, &json!({"prompt_cache_key":"shared","metadata":{"user_id":"someone"}})), None);
    assert_eq!(conversation_id(&HashMap::from([("X-Client-Request-Id".into(), "r".into())]), &json!({})), None);
    assert_eq!(conversation_id(&none, &json!({"metadata":{"user_id":"u_session_ab-12"}})).as_deref(), Some("claude:ab-12"));
    assert_eq!(conversation_id(&HashMap::from([("X-Session-Id".into(), "s".into())]), &json!({})).as_deref(), Some("s"));
}

#[tokio::test]
async fn a_dead_database_never_fails_the_request() {
    let db = crate::db::test_pool().await;
    let (ctx, creds) = claude_saved(&db).await;
    db.close().await;
    let mut body = claude_next();
    let scoped = Arc::new({
        let mut s = scope(&CLAUDE, &ctx, &creds, &body);
        s.prepare(&mut body).await;
        s
    });
    assert_eq!(kinds(&body), ["tool_use"]);
    turn(&scoped, &claude_stream("tool_use")).await;
}

/// Full path: HTTP executor, capture from the stream, restore, provider rejection, one clean retry.
#[tokio::test]
async fn rejected_replay_is_retried_once_through_the_real_executor() {
    use crate::handlers::chat_core::{ChatCoreHooks, ChatCoreOptions, ChatCoreResult, handle_chat_core};
    use axum::{Json, Router, response::IntoResponse};
    let codex_stream = sse(&[
        json!({"type":"response.created","response":{"id":"r"}}),
        json!({"type":"response.output_item.done","output_index":0,"item":{"type":"reasoning","id":"rs_1","encrypted_content":SIG,"summary":[]}}),
        json!({"type":"response.output_item.added","output_index":1,"item":{"type":"function_call","id":"fc_1","call_id":"toolu_1","name":"get_time","arguments":""}}),
        json!({"type":"response.function_call_arguments.delta","output_index":1,"item_id":"fc_1","delta":"{\"zone\":1}"}),
        json!({"type":"response.output_item.done","output_index":1,"item":{"type":"function_call","call_id":"toolu_1","name":"get_time","arguments":"{\"zone\":1}"}}),
        json!({"type":"response.completed","response":{"id":"r","status":"completed","output":[]}}),
    ]);
    for (case, stream, status, rejection) in [
        (&CLAUDE, claude_stream("tool_use"), 400, json!({"error":{"message":"messages.1.content.0: Invalid `signature` in `thinking` block"}}).to_string()),
        (&CODEX, codex_stream.clone(), 400, json!({"error":{"code":"invalid_encrypted_content","message":"no"}}).to_string()),
        (&CODEX, codex_stream, 200, sse(&[json!({"type":"response.failed","response":{"error":{"code":"invalid_encrypted_content"}}})])),
    ] {
        let seen: Arc<std::sync::Mutex<Vec<bool>>> = Default::default();
        let log = Arc::clone(&seen);
        let app = Router::new().fallback(move |Json(body): Json<Value>| {
            let signed = body.to_string().contains(SIG);
            log.lock().unwrap().push(signed);
            let (status, text) = if signed { (status, rejection.clone()) } else { (200, stream.clone()) };
            let kind = if status == 200 { "text/event-stream" } else { "application/json" };
            async move { (axum::http::StatusCode::from_u16(status).unwrap(), [("content-type", kind)], text).into_response() }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let db = crate::db::test_pool().await;
        let executor = crate::api::executor::HttpExecutor::with_client(reqwest::Client::new());
        let first = json!({"model":"m","stream":true,"messages":[{"role":"user","content":"time?"}]});
        let mut second = first.clone();
        second["messages"].as_array_mut().unwrap().extend([
            json!({"role":"assistant","content":null,"tool_calls":[{"id":"toolu_1","type":"function","function":{"name":"get_time","arguments":"{\"zone\": 1}"}}]}),
            json!({"role":"tool","tool_call_id":"toolu_1","content":"12:00"}),
        ]);
        for body in [first, second] {
            let options = ChatCoreOptions {
                body, provider: case.provider.into(), model: case.model.into(),
                credentials: Credentials { access_token: Some("synthetic".into()), provider_specific_data: json!({"baseUrl":base}), available_account_count: 1, ..credentials("conn-a", "thread-a") },
                source_format_override: Some("openai".into()), endpoint_path: None, accept_header: None, user_agent: None, client_tool: None,
                provider_session_id: None, replay: Some(context(&db, Some("key-a"))), first_response_timeout: None, token_saver: None, prompt_injections: vec![],
            };
            match handle_chat_core(options, &executor, &ChatCoreHooks::default()).await {
                ChatCoreResult::Success(response) => {
                    let text = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
                    assert!(String::from_utf8_lossy(&text).contains("get_time"), "{}", case.provider);
                }
                ChatCoreResult::Error { status, message, .. } => panic!("{} {status}: {message}", case.provider),
            }
        }
        server.abort();
        assert_eq!(*seen.lock().unwrap(), [false, true, false], "{} {status}", case.provider);
    }
}

#[test]
fn key_file_is_private_stable_and_never_replaced() {
    let dir = std::env::temp_dir().join(format!("polaris-replay-{}", crate::server::uuid_like()));
    let key = load_secret(&dir).unwrap();
    assert_eq!(load_secret(&dir).unwrap(), key);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    #[cfg(unix)]
    assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(dir.join("thinking-cache.key")).unwrap().permissions()) & 0o777, 0o600);
    std::fs::write(dir.join("thinking-cache.key"), b"short").unwrap();
    assert!(load_secret(&dir).is_err());
    std::fs::remove_dir_all(&dir).unwrap();
}
