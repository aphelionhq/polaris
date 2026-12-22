use crate::handlers::{BoxFuture, Executor, ExecutorBody, ExecutorRequest, ExecutorResponse};

/// Bridges the chat pipeline to the upstream HTTP transport.
pub struct HttpExecutor {
    pub client: reqwest::Client,
    pub db: Option<sqlx::PgPool>,
}

impl HttpExecutor {
    pub fn new(client: reqwest::Client, db: sqlx::PgPool) -> Self {
        Self {
            client,
            db: Some(db),
        }
    }

    pub fn with_client(client: reqwest::Client) -> Self {
        Self { client, db: None }
    }
}

impl Executor for HttpExecutor {
    fn execute<'a>(
        &'a self,
        req: ExecutorRequest,
    ) -> BoxFuture<'a, Result<ExecutorResponse, String>> {
        Box::pin(async move {
            let bedrock_xai = req.provider == "bedrock-xai";
            let vertex = matches!(req.provider.as_str(), "vertex" | "vertex-partner");
            let bedrock_stream = (req.provider == "bedrock" || bedrock_xai) && req.stream;
            let commandcode_stream = req.provider == "commandcode" && req.stream;
            let qoder_stream = matches!(req.provider.as_str(), "qoder" | "qoder-cn") && req.stream;
            let cursor_stream = req.provider == "cursor" && req.stream;
            let deepseek_stream = req.provider == "deepseek-web" && req.stream;
            let grok_stream = req.provider == "grok-web" && req.stream;
            let perplexity_stream = req.provider == "perplexity-web" && req.stream;
            let trae_provider = req.provider == "trae";
            let windsurf_provider = req.provider == "windsurf";
            let response_format = (req.provider == "github"
                && req.model.to_ascii_lowercase().contains("claude"))
            .then(|| "claude".to_string())
            .or_else(|| {
                (commandcode_stream || trae_provider || windsurf_provider)
                    .then(|| "openai".to_string())
            });
            let base_url = (req.provider != "ollama-local").then(|| req
                .credentials
                .provider_specific_data
                .get("baseUrl")
                .and_then(|v| v.as_str())
                .map(str::to_owned)).flatten();
            let model = req.model.clone();
            let proxy = &req.credentials.provider_specific_data;
            let relay = proxy["vercelRelayUrl"].as_str().is_some_and(|s| !s.trim().is_empty());
            let claude_http1 = req.provider == "claude"
                && base_url
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .is_none_or(|u| u.starts_with("https://api.anthropic.com"));
            let connection_id = Some(req.credentials.connection_id.clone()).filter(|s| !s.is_empty());
            let mut proxy_builder = if relay {
                Some(
                    reqwest::Client::builder()
                        .redirect(reqwest::redirect::Policy::none())
                        .connect_timeout(std::time::Duration::from_millis(crate::config::FETCH_CONNECT_TIMEOUT_MS))
                        .pool_idle_timeout(std::time::Duration::from_millis(
                            if claude_http1 {
                                crate::config::claude_tls_pool_idle_timeout_ms()
                            } else {
                                crate::config::fetch_keepalive_timeout_ms()
                            },
                        )),
                )
            } else if proxy["connectionProxyEnabled"] == true || proxy["strictProxy"] == true {
                if proxy["connectionProxyEnabled"] != true { return Err("Strict proxy is unavailable".into()); }
                let url = proxy["connectionProxyUrl"].as_str().filter(|s| !s.is_empty()).ok_or("Proxy URL is missing")?;
                let no_proxy = proxy["connectionNoProxy"].as_str().and_then(reqwest::NoProxy::from_string);
                Some(
                    reqwest::Client::builder()
                        .connect_timeout(std::time::Duration::from_millis(crate::config::FETCH_CONNECT_TIMEOUT_MS))
                        .pool_idle_timeout(std::time::Duration::from_millis(
                            if claude_http1 {
                                crate::config::claude_tls_pool_idle_timeout_ms()
                            } else {
                                crate::config::fetch_keepalive_timeout_ms()
                            },
                        ))
                        .proxy(reqwest::Proxy::all(url).map_err(|e| e.to_string())?.no_proxy(no_proxy)),
                )
            } else if claude_http1 {
                Some(
                    reqwest::Client::builder()
                        .connect_timeout(std::time::Duration::from_millis(crate::config::FETCH_CONNECT_TIMEOUT_MS))
                        .pool_idle_timeout(std::time::Duration::from_millis(
                            crate::config::claude_tls_pool_idle_timeout_ms(),
                        )),
                )
            } else {
                None
            };
            if claude_http1 && let Some(b) = proxy_builder.take() {
                proxy_builder = Some(b.http1_only());
            }
            let proxy_client = match proxy_builder {
                Some(b) => Some(b.build().map_err(|e| e.to_string())?),
                None => None,
            };
            let provider_name = req.provider.clone();
            let available_account_count = req.credentials.available_account_count;
            let session_id = req.body.get("request").and_then(|r| r.get("sessionId")).and_then(|v| v.as_str()).map(str::to_owned);
            let replay = req.replay.clone().zip(connection_id.clone()).zip(req.provider_session_id.clone());
            let active_client = proxy_client.as_ref().unwrap_or(&self.client);
            let mut exec_req = crate::executors::ExecutorRequest {
                provider: req.provider,
                model: req.model,
                body: req.body,
                stream: req.stream,
                api_key: req.credentials.api_key,
                access_token: req.credentials.access_token,
                base_url,
                provider_specific_data: Some(req.credentials.provider_specific_data),
                connection_id: connection_id.clone(),
                refresh_token: req.credentials.refresh_token,
                raw_headers: req.credentials.raw_headers,
            };
            let buffers_json = !req.client_requested_streaming;
            if provider_name == "claude" && let Some(((context, connection), session)) = &replay {
                context.restore_claude(connection, session, &model, &mut exec_req.body).await;
            }
            let mut codex_overload_attempt = 0usize;
            let (mut response, codex_prefix) = loop {
                let resp = crate::executors::execute(active_client, exec_req.clone())
                    .await
                    .map_err(|e| e.to_string())?;
                let st = resp.status().as_u16();
                if provider_name == "codex"
                    && req.stream
                    && (200..300).contains(&st)
                    && resp
                        .headers()
                        .get(reqwest::header::CONTENT_TYPE)
                        .and_then(|v| v.to_str().ok())
                        .is_none_or(|v| v.to_ascii_lowercase().contains("text/event-stream"))
                {
                    match crate::executors::codex::peek_startup_overload(resp, buffers_json).await {
                        crate::executors::codex::CodexPeekResult::Overload { message, account_fallback } => {
                            if available_account_count <= 1 && !account_fallback && codex_overload_attempt < 3 {
                                codex_overload_attempt += 1;
                                tokio::time::sleep(std::time::Duration::from_millis(2000)).await;
                                continue;
                            }
                            return Ok(ExecutorResponse {
                                status: 503,
                                headers: vec![("content-type".into(), "application/json".into())],
                                body: ExecutorBody::Json(serde_json::json!({
                                    "error": {
                                        "type": "server_error",
                                        "code": if account_fallback { "model_at_capacity" } else { "service_unavailable" },
                                        "message": message
                                    }
                                })),
                                url: None,
                                response_format: None,
                            });
                        }
                        crate::executors::codex::CodexPeekResult::Timeout(message) => {
                            return Ok(ExecutorResponse {
                                status: 504,
                                headers: vec![("content-type".into(), "application/json".into())],
                                body: ExecutorBody::Json(serde_json::json!({
                                    "error": { "code": 504, "message": message }
                                })),
                                url: None,
                                response_format: None,
                            });
                        }
                        crate::executors::codex::CodexPeekResult::Stream { buffered, response: next_resp } => {
                            break (next_resp, (!buffered.is_empty()).then_some(buffered));
                        }
                        crate::executors::codex::CodexPeekResult::Error(e) => return Err(e),
                    }
                }
                break (resp, None);
            };
            if provider_name == "claude" && response.status().as_u16() == 400 {
                let err_headers: Vec<(String, String)> = response
                    .headers()
                    .iter()
                    .filter_map(|(k, v)| v.to_str().ok().map(|v| (k.to_string(), v.to_string())))
                    .collect();
                let err_url = (!relay).then(|| response.url().to_string());
                let raw_err = response.bytes().await.map_err(|e| e.to_string())?.to_vec();
                let err_txt = String::from_utf8_lossy(&raw_err);
                if let Some(recovery_body) =
                    crate::services::claude_thinking_store::build_thinking_recovery_body(&err_txt, &exec_req.body)
                {
                    tracing::warn!("claude | retrying once after stripping rejected stored thinking blocks");
                    exec_req.body = recovery_body;
                    response = crate::executors::execute(active_client, exec_req)
                        .await
                        .map_err(|e| e.to_string())?;
                } else {
                    return Ok(ExecutorResponse {
                        status: 400,
                        headers: err_headers,
                        body: ExecutorBody::Bytes(raw_err),
                        url: err_url,
                        response_format: None,
                    });
                }
            }
            let status = response.status().as_u16();
            let mut response_url = response.url().clone();
            if vertex && response_url.query().is_some() {
                let pairs: Vec<(String, String)> = response_url
                    .query_pairs()
                    .filter(|(name, _)| name != "key")
                    .map(|(name, value)| (name.into_owned(), value.into_owned()))
                    .collect();
                response_url.set_query(None);
                if !pairs.is_empty() {
                    response_url.query_pairs_mut().extend_pairs(pairs);
                }
            }
            let url = (!relay).then(|| response_url.to_string());
            let mut headers: Vec<(String, String)> = response
                .headers()
                .iter()
                .filter_map(|(k, v)| v.to_str().ok().map(|v| (k.to_string(), v.to_string())))
                .collect();
            if provider_name == "google-ai-plan" {
                return handle_google_ai_plan_response(response, status, headers, url, req.stream).await;
            }
            let bedrock_stream = bedrock_stream && (200..300).contains(&status);
            let commandcode_stream = commandcode_stream && (200..300).contains(&status);
            let qoder_stream = qoder_stream && (200..300).contains(&status);
            let cursor_stream = cursor_stream && (200..300).contains(&status);
            let deepseek_stream = deepseek_stream && (200..300).contains(&status);
            let grok_stream = grok_stream && (200..300).contains(&status);
            let perplexity_stream = perplexity_stream && (200..300).contains(&status);
            let trae_ok = trae_provider && (200..300).contains(&status);
            let windsurf_ok = windsurf_provider && (200..300).contains(&status);
            let codebuddy_ok = provider_name == "codebuddy-cn"
                && req.stream
                && (200..300).contains(&status)
                && headers.iter().any(|(k, v)| {
                    k.eq_ignore_ascii_case("content-type")
                        && v.to_ascii_lowercase().contains("text/event-stream")
                });
            if codebuddy_ok {
                headers.retain(|(k, _)| {
                    !k.eq_ignore_ascii_case("content-length")
                        && !k.eq_ignore_ascii_case("content-encoding")
                });
            }
            if req.stream
                && (bedrock_stream
                    || commandcode_stream
                    || qoder_stream
                    || cursor_stream
                    || deepseek_stream
                    || grok_stream
                    || perplexity_stream
                    || trae_ok
                    || windsurf_ok)
            {
                headers.retain(|(k, _)| !k.eq_ignore_ascii_case("content-type"));
                headers.push(("content-type".into(), "text/event-stream".into()));
            }
            let mut first_ag_chunk: Option<Vec<u8>> = None;
            if provider_name == "antigravity" && req.stream && (200..300).contains(&status) {
                let timeout_ms = crate::config::antigravity_stream_readiness_timeout_ms();
                let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
                loop {
                    match tokio::time::timeout_at(deadline, response.chunk()).await {
                        Ok(Ok(Some(bytes))) if bytes.is_empty() => continue,
                        Ok(Ok(Some(bytes))) => {
                            first_ag_chunk = Some(bytes.to_vec());
                            break;
                        }
                        Ok(Ok(None)) | Ok(Err(_)) => {
                            return Ok(ExecutorResponse {
                                status: 502,
                                headers: vec![("content-type".into(), "application/json".into())],
                                body: ExecutorBody::Json(serde_json::json!({
                                    "error": { "code": 502, "message": "Antigravity closed the stream before sending any data." }
                                })),
                                url,
                                response_format: None,
                            });
                        }
                        Err(_) => {
                            return Ok(ExecutorResponse {
                                status: 504,
                                headers: vec![("content-type".into(), "application/json".into())],
                                body: ExecutorBody::Json(serde_json::json!({
                                    "error": { "code": 504, "message": "Antigravity accepted the request but returned no stream data before the readiness timeout." }
                                })),
                                url,
                                response_format: None,
                            });
                        }
                    }
                }
            }
            let body = if req.stream {
                let (tx, rx) = tokio::sync::mpsc::channel(16);
                tokio::spawn(async move {
                    let mut response = response;
                    let is_antigravity = provider_name == "antigravity";
                    let is_claude_ok = provider_name == "claude" && (200..300).contains(&status);
                    let mut claude_asm = is_claude_ok
                        .then(crate::services::claude_thinking_store::ClaudeSseThinkingAssembler::default);
                    let mut ag_sig_buf = Vec::new();
                    if let Some(prefix) = codex_prefix
                        && tx.send(Ok(prefix)).await.is_err()
                    {
                        return;
                    }
                    if let Some(first) = first_ag_chunk {
                        record_ag_sse_signatures(&mut ag_sig_buf, &first, session_id.as_deref(), &model);
                        if !first.is_empty() && tx.send(Ok(first)).await.is_err() {
                            return;
                        }
                    }
                    let mut decoder = bedrock_stream
                        .then(|| crate::executors::bedrock::Decoder::new(bedrock_xai));
                    let mut cc_decoder = commandcode_stream
                        .then(|| crate::executors::commandcode::Decoder::new(&model));
                    let mut qoder_decoder = qoder_stream
                        .then(|| crate::executors::qoder::Decoder::new(&model));
                    let mut cursor_decoder = cursor_stream
                        .then(|| crate::executors::cursor::Decoder::new(&model));
                    let mut deepseek_decoder = deepseek_stream
                        .then(|| crate::executors::deepseek_web::Decoder::new(&model));
                    let mut grok_decoder = grok_stream
                        .then(|| crate::executors::grok_web::Decoder::new(&model, false));
                    let mut perplexity_decoder = perplexity_stream
                        .then(|| crate::executors::perplexity_web::Decoder::new(&model));
                    let mut trae_decoder = trae_ok
                        .then(|| crate::executors::trae::Decoder::new(&model));
                    let mut ws_decoder = windsurf_ok
                        .then(|| crate::executors::windsurf::Decoder::new(&model));
                    let mut cb_normalizer = codebuddy_ok
                        .then(crate::executors::codebuddy_cn::SseNormalizer::new);
                    loop {
                        let next_chunk = tokio::select! {
                            _ = tx.closed() => break,
                            res = response.chunk() => res,
                        };
                        match next_chunk {
                            Ok(Some(bytes)) => {
                                if is_antigravity {
                                    record_ag_sse_signatures(&mut ag_sig_buf, &bytes, session_id.as_deref(), &model);
                                }
                                if let Some(asm) = claude_asm.as_mut() {
                                    asm.push(&bytes);
                                }
                                let bytes = if let Some(decoder) = decoder.as_mut() {
                                    match decoder.push(&bytes) {
                                        Ok(bytes) => bytes,
                                        Err(error) => {
                                            let _ = tx.send(Err(error.to_string())).await;
                                            break;
                                        }
                                    }
                                } else if let Some(decoder) = grok_decoder.as_mut() {
                                    match decoder.push(&bytes) {
                                        Ok(bytes) => bytes,
                                        Err(error) => {
                                            let _ = tx.send(Err(error.to_string())).await;
                                            break;
                                        }
                                    }
                                } else if let Some(decoder) = perplexity_decoder.as_mut() {
                                    match decoder.push(&bytes) {
                                        Ok(bytes) => bytes,
                                        Err(error) => {
                                            let _ = tx.send(Err(error.to_string())).await;
                                            break;
                                        }
                                    }
                                } else if let Some(decoder) = deepseek_decoder.as_mut() {
                                    match decoder.push(&bytes) {
                                        Ok(bytes) => bytes,
                                        Err(error) => {
                                            let _ = tx.send(Err(error.to_string())).await;
                                            break;
                                        }
                                    }
                                } else if let Some(decoder) = cursor_decoder.as_mut() {
                                    match decoder.push(&bytes) {
                                        Ok(bytes) => bytes,
                                        Err(error) => {
                                            let _ = tx.send(Err(error.to_string())).await;
                                            break;
                                        }
                                    }
                                } else if let Some(decoder) = qoder_decoder.as_mut() {
                                    match decoder.push(&bytes) {
                                        Ok(bytes) => bytes,
                                        Err(error) => {
                                            let _ = tx.send(Err(error.to_string())).await;
                                            break;
                                        }
                                    }
                                } else if let Some(decoder) = cc_decoder.as_mut() {
                                    match decoder.push(&bytes) {
                                        Ok(bytes) => bytes,
                                        Err(error) => {
                                            let _ = tx.send(Err(error.to_string())).await;
                                            break;
                                        }
                                    }
                                } else if let Some(decoder) = trae_decoder.as_mut() {
                                    match decoder.push(&bytes) {
                                        Ok(bytes) => bytes,
                                        Err(error) => {
                                            let _ = tx.send(Err(error.to_string())).await;
                                            break;
                                        }
                                    }
                                } else if let Some(decoder) = ws_decoder.as_mut() {
                                    match decoder.push(&bytes) {
                                        Ok(bytes) => bytes,
                                        Err(error) => {
                                            let _ = tx.send(Err(error.to_string())).await;
                                            break;
                                        }
                                    }
                                } else if let Some(norm) = cb_normalizer.as_mut() {
                                    norm.push(&bytes)
                                } else {
                                    bytes.to_vec()
                                };
                                if !bytes.is_empty() && tx.send(Ok(bytes)).await.is_err() {
                                    break;
                                }
                            }
                            Ok(None) => {
                                if let Some(decoder) = decoder.as_ref() {
                                    if let Err(error) = decoder.finish() {
                                        let _ = tx.send(Err(error.to_string())).await;
                                    } else if bedrock_xai {
                                        let _ = tx.send(Ok(b"data: [DONE]\n\n".to_vec())).await;
                                    }
                                } else if let Some(decoder) = grok_decoder.as_mut() {
                                    let tail = decoder.finish();
                                    if !tail.is_empty() {
                                        let _ = tx.send(Ok(tail)).await;
                                    }
                                } else if let Some(decoder) = perplexity_decoder.as_mut() {
                                    let tail = decoder.finish();
                                    if !tail.is_empty() {
                                        let _ = tx.send(Ok(tail)).await;
                                    }
                                } else if let Some(decoder) = deepseek_decoder.as_mut() {
                                    let tail = decoder.finish();
                                    if !tail.is_empty() {
                                        let _ = tx.send(Ok(tail)).await;
                                    }
                                } else if let Some(decoder) = cursor_decoder.as_mut() {
                                    let tail = decoder.finish();
                                    if !tail.is_empty() {
                                        let _ = tx.send(Ok(tail)).await;
                                    }
                                } else if let Some(decoder) = qoder_decoder.as_mut() {
                                    let tail = decoder.finish();
                                    if !tail.is_empty() {
                                        let _ = tx.send(Ok(tail)).await;
                                    }
                                } else if let Some(decoder) = cc_decoder.as_mut() {
                                    match decoder.finish() {
                                        Ok(tail) if !tail.is_empty() => {
                                            let _ = tx.send(Ok(tail)).await;
                                        }
                                        Ok(_) => {}
                                        Err(error) => {
                                            let _ = tx.send(Err(error.to_string())).await;
                                        }
                                    }
                                } else if let Some(decoder) = trae_decoder.as_mut() {
                                    let tail = decoder.finish();
                                    if !tail.is_empty() {
                                        let _ = tx.send(Ok(tail)).await;
                                    }
                                } else if let Some(decoder) = ws_decoder.as_mut() {
                                    let tail = decoder.finish();
                                    if !tail.is_empty() {
                                        let _ = tx.send(Ok(tail)).await;
                                    }
                                } else if let Some(norm) = cb_normalizer.as_mut() {
                                    let tail = norm.finish();
                                    if !tail.is_empty() {
                                        let _ = tx.send(Ok(tail)).await;
                                    }
                                }
                                if let Some(asm) = claude_asm.take() {
                                    if let Some(((context, connection), session)) = &replay {
                                        context.remember_claude(connection, session, &model, &asm.into_content()).await;
                                    }
                                }
                                break;
                            }
                            Err(e) => {
                                let _ = tx.send(Err(e.to_string())).await;
                                break;
                            }
                        }
                    }
                });
                ExecutorBody::Stream(rx)
            } else {
                let raw = response.bytes().await.map_err(|e| e.to_string())?.to_vec();
                if provider_name == "antigravity"
                    && (200..300).contains(&status)
                    && let Ok(parsed) = serde_json::from_slice::<serde_json::Value>(&raw)
                {
                    crate::services::thought_signature_store::record_signatures_from_response_json(
                        &parsed,
                        session_id.as_deref(),
                        Some(&model),
                    );
                }
                if provider_name == "claude"
                    && (200..300).contains(&status)
                    && let Ok(parsed) = serde_json::from_slice::<serde_json::Value>(&raw)
                {
                    if let Some(((context, connection), session)) = &replay
                        && let Some(content) = parsed["content"].as_array()
                    {
                        context.remember_claude(connection, session, &model, content).await;
                    }
                }
                if trae_ok {
                    ExecutorBody::Bytes(crate::executors::trae::decode_non_stream(&raw, &model))
                } else if windsurf_ok {
                    ExecutorBody::Bytes(crate::executors::windsurf::decode_non_stream(&raw, &model))
                } else {
                    ExecutorBody::Bytes(raw)
                }
            };
            Ok(ExecutorResponse {
                status,
                headers,
                body,
                url,
                response_format,
            })
        })
    }

    /// Upstream 401/403 path: force an OAuth refresh (persisted, encrypted) and hand back the token.
    fn refresh_credentials<'a>(
        &'a self,
        credentials: &'a crate::handlers::Credentials,
    ) -> BoxFuture<'a, Result<Option<crate::handlers::RefreshedCredentials>, String>> {
        Box::pin(async move {
            if credentials.refresh_token.is_none() {
                return Ok(None);
            }
            let pool = self.db.as_ref().ok_or_else(|| "database unavailable".to_owned())?;
            let mut conn = crate::oauth::force_refresh(pool, &credentials.connection_id)
                .await
                .map_err(|e| e.to_string())?;
            if conn.provider == "github" {
                conn = crate::oauth::refresh_copilot(conn, "https://api.github.com/copilot_internal/v2/token").await.map_err(|e| e.to_string())?;
            }
            let s = |k: &str| conn.data[k].as_str().map(str::to_owned);
            let copilot = conn.data["providerSpecificData"]["copilotToken"].as_str().map(str::to_owned);
            Ok(Some(crate::handlers::RefreshedCredentials {
                access_token: copilot.clone().or_else(|| s("accessToken")),
                refresh_token: s("refreshToken"),
                expires_at: s("expiresAt"),
                copilot_token: copilot,
            }))
        })
    }
}

fn record_ag_sse_signatures(buf: &mut Vec<u8>, chunk: &[u8], session_id: Option<&str>, model: &str) {
    if chunk.is_empty() {
        return;
    }
    buf.extend_from_slice(chunk);
    while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
        let line: Vec<u8> = buf.drain(..=pos).collect();
        let text = String::from_utf8_lossy(&line);
        let trimmed = text.trim();
        let Some(data) = trimmed.strip_prefix("data:").map(str::trim) else {
            continue;
        };
        if data.is_empty() || data == "[DONE]" || !data.contains("thoughtSignature") {
            continue;
        }
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(data) {
            crate::services::thought_signature_store::record_signatures_from_response_json(
                &v,
                session_id,
                Some(model),
            );
        }
    }
}

async fn handle_google_ai_plan_response(
    mut response: reqwest::Response,
    status: u16,
    mut headers: Vec<(String, String)>,
    url: Option<String>,
    stream: bool,
) -> Result<ExecutorResponse, String> {
    use crate::executors::google_ai_plan::{
        HEAD_BUFFER_MAX_MS, InteractionsToGemini, fold_gemini_chunks, parse_interactions_error,
    };

    if !(200..300).contains(&status) {
        let retry_after = headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("retry-after"))
            .map(|(_, v)| v.as_str())
            .map(str::to_owned);
        let raw_err = response.bytes().await.map_err(|e| e.to_string())?.to_vec();
        let err_txt = String::from_utf8_lossy(&raw_err);
        let (mapped, msg, resets_at) =
            parse_interactions_error(status, &err_txt, retry_after.as_deref());
        let mut err_obj = serde_json::json!({ "code": mapped, "message": msg });
        if let Some(ra) = resets_at {
            err_obj["resetsAt"] = serde_json::json!(ra);
        }
        return Ok(ExecutorResponse {
            status: mapped,
            headers: vec![("content-type".into(), "application/json".into())],
            body: ExecutorBody::Json(serde_json::json!({ "error": err_obj })),
            url,
            response_format: None,
        });
    }

    let mut conv = InteractionsToGemini::default();
    let mut sse_buf = String::new();
    let mut head_chunks: Vec<serde_json::Value> = Vec::new();
    let deadline = tokio::time::Instant::now()
        + std::time::Duration::from_millis(HEAD_BUFFER_MAX_MS);

    let parse_sse_lines = |buf: &mut String,
                           conv: &mut InteractionsToGemini,
                           out: &mut Vec<serde_json::Value>,
                           eof: bool|
     -> Result<(), (u16, String)> {
        loop {
            let line = if let Some(pos) = buf.find('\n') {
                let l = buf[..pos].trim_end_matches('\r').to_string();
                buf.drain(..=pos);
                l
            } else if eof && !buf.is_empty() {
                let l = buf.trim_end_matches('\r').to_string();
                buf.clear();
                l
            } else {
                break;
            };
            let trimmed = line.trim();
            let Some(data) = trimmed.strip_prefix("data:").map(str::trim) else {
                continue;
            };
            if data.is_empty() || data == "[DONE]" {
                continue;
            }
            if let Ok(ev) = serde_json::from_str::<serde_json::Value>(data) {
                out.extend(conv.push_event(&ev)?);
            }
        }
        Ok(())
    };

    let mut stream_eof = false;
    while head_chunks.is_empty() {
        let next = tokio::time::timeout_at(deadline, response.chunk()).await;
        match next {
            Err(_) => {
                return Ok(ExecutorResponse {
                    status: 504,
                    headers: vec![("content-type".into(), "application/json".into())],
                    body: ExecutorBody::Json(serde_json::json!({
                        "error": { "code": 504, "message": "Google AI Plan stream readiness timeout." }
                    })),
                    url,
                    response_format: None,
                });
            }
            Ok(Ok(None)) => {
                stream_eof = true;
                if let Err((code, msg)) = parse_sse_lines(&mut sse_buf, &mut conv, &mut head_chunks, true) {
                    return Ok(ExecutorResponse {
                        status: code,
                        headers: vec![("content-type".into(), "application/json".into())],
                        body: ExecutorBody::Json(serde_json::json!({
                            "error": { "code": code, "message": msg }
                        })),
                        url,
                        response_format: None,
                    });
                }
                break;
            }
            Ok(Err(e)) => return Err(e.to_string()),
            Ok(Ok(Some(bytes))) => {
                sse_buf.push_str(&String::from_utf8_lossy(&bytes));
                if let Err((code, msg)) = parse_sse_lines(&mut sse_buf, &mut conv, &mut head_chunks, false) {
                    return Ok(ExecutorResponse {
                        status: code,
                        headers: vec![("content-type".into(), "application/json".into())],
                        body: ExecutorBody::Json(serde_json::json!({
                            "error": { "code": code, "message": msg }
                        })),
                        url,
                        response_format: None,
                    });
                }
            }
        }
    }

    if !stream {
        while !stream_eof {
            match response.chunk().await {
                Ok(None) => {
                    stream_eof = true;
                    if let Err((code, msg)) = parse_sse_lines(&mut sse_buf, &mut conv, &mut head_chunks, true) {
                        return Ok(ExecutorResponse {
                            status: code,
                            headers: vec![("content-type".into(), "application/json".into())],
                            body: ExecutorBody::Json(serde_json::json!({
                                "error": { "code": code, "message": msg }
                            })),
                            url,
                            response_format: None,
                        });
                    }
                }
                Err(e) => return Err(e.to_string()),
                Ok(Some(bytes)) => {
                    sse_buf.push_str(&String::from_utf8_lossy(&bytes));
                    if let Err((code, msg)) = parse_sse_lines(&mut sse_buf, &mut conv, &mut head_chunks, false) {
                        return Ok(ExecutorResponse {
                            status: code,
                            headers: vec![("content-type".into(), "application/json".into())],
                            body: ExecutorBody::Json(serde_json::json!({
                                "error": { "code": code, "message": msg }
                            })),
                            url,
                            response_format: None,
                        });
                    }
                }
            }
        }
        if head_chunks.is_empty() {
            return Ok(ExecutorResponse {
                status: 502,
                headers: vec![("content-type".into(), "application/json".into())],
                body: ExecutorBody::Json(serde_json::json!({
                    "error": { "code": 502, "message": "Google AI Plan returned no response chunks." }
                })),
                url,
                response_format: None,
            });
        }
        let folded = fold_gemini_chunks(&head_chunks);
        return Ok(ExecutorResponse {
            status: 200,
            headers: vec![("content-type".into(), "application/json".into())],
            body: ExecutorBody::Json(folded),
            url,
            response_format: None,
        });
    }

    headers.retain(|(k, _)| {
        !k.eq_ignore_ascii_case("content-length") && !k.eq_ignore_ascii_case("content-encoding")
    });
    if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("content-type")) {
        headers.push(("content-type".into(), "text/event-stream".into()));
    }
    let (tx, rx) = tokio::sync::mpsc::channel(32);
    tokio::spawn(async move {
        for chunk in head_chunks {
            let line = format!("data: {}\n\n", chunk);
            if tx.send(Ok(line.into_bytes())).await.is_err() {
                return;
            }
        }
        if stream_eof {
            return;
        }
        loop {
            match response.chunk().await {
                Ok(Some(bytes)) => {
                    let mut out = Vec::new();
                    sse_buf.push_str(&String::from_utf8_lossy(&bytes));
                    if let Err((_, msg)) = parse_sse_lines(&mut sse_buf, &mut conv, &mut out, false) {
                        let _ = tx.send(Err(msg)).await;
                        return;
                    }
                    for chunk in out {
                        let line = format!("data: {chunk}\n\n");
                        if tx.send(Ok(line.into_bytes())).await.is_err() {
                            return;
                        }
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    let _ = tx.send(Err(e.to_string())).await;
                    return;
                }
            }
        }
        let mut tail = Vec::new();
        if parse_sse_lines(&mut sse_buf, &mut conv, &mut tail, true).is_ok() {
            for chunk in tail {
                let line = format!("data: {}\n\n", chunk);
                if tx.send(Ok(line.into_bytes())).await.is_err() {
                    break;
                }
            }
        }
    });
    Ok(ExecutorResponse {
        status: 200,
        headers,
        body: ExecutorBody::Stream(rx),
        url,
        response_format: None,
    })
}

#[cfg(test)]
mod relay_tests {
    use super::*;
    use crate::handlers::Credentials;
    use axum::{Router, routing::post, http::HeaderMap, body::Bytes};
    use serde_json::json;

    #[tokio::test]
    async fn chat_relay_wire_format_and_passthrough() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route("/relay", post(|headers: HeaderMap, body: Bytes| async move {
            assert_eq!(headers["x-relay-target"], "https://example.com");
            assert_eq!(headers["x-relay-path"], "/v1/chat/completions");
            assert_eq!(headers["authorization"], "Bearer secret");
            assert_eq!(headers["content-type"], "application/json");
            let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
            if body["stream"] == true { "data: hello\n\ndata: [DONE]\n\n" } else { "{\"ok\":true}" }
        }));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let executor = HttpExecutor::with_client(reqwest::Client::new());
        for stream in [false, true] {
            let response = executor.execute(ExecutorRequest {
                provider: "openai-compatible-test".into(), model: "test".into(),
                body: json!({"model":"test", "stream":stream}), stream,
                client_requested_streaming: stream,
                credentials: Credentials { api_key: Some("secret".into()), provider_specific_data: json!({"baseUrl":"https://example.com/v1", "vercelRelayUrl":format!("http://{addr}/relay")}), ..Default::default() },
                provider_session_id: None, replay: None, client_tool: None,
            }).await.unwrap();
            assert_eq!(response.status, 200);
            let bytes = match response.body {
                ExecutorBody::Bytes(bytes) => bytes,
                ExecutorBody::Stream(mut rx) => { let mut all = Vec::new(); while let Some(chunk) = rx.recv().await { all.extend(chunk.unwrap()); } all },
                ExecutorBody::Json(_) => panic!("unexpected JSON body"),
            };
            assert_eq!(bytes, if stream { b"data: hello\n\ndata: [DONE]\n\n".as_slice() } else { b"{\"ok\":true}".as_slice() });
        }
        server.abort();
    }

    #[tokio::test]
    async fn antigravity_premature_close_returns_502() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route(
            "/v1internal:streamGenerateContent",
            post(|| async move {
                (
                    axum::http::StatusCode::OK,
                    [("content-type", "text/event-stream")],
                    "",
                )
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let executor = HttpExecutor::with_client(reqwest::Client::new());
        let response = executor
            .execute(ExecutorRequest {
                provider: "antigravity".into(),
                model: "claude-sonnet-4-6".into(),
                body: json!({"request":{"contents":[{"role":"user","parts":[{"text":"hi"}]}]}}),
                stream: true,
                client_requested_streaming: true,
                credentials: Credentials {
                    access_token: Some("tok".into()),
                    provider_specific_data: json!({"projectId":"p1","baseUrl":format!("http://{addr}")}),
                    ..Default::default()
                },
                provider_session_id: None, replay: None,
                client_tool: None,
            })
            .await
            .unwrap();
        assert_eq!(response.status, 502);
        server.abort();
    }
}
