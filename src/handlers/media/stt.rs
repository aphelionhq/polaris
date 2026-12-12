// Port of sttCore.js + codexStt.js + geminiLiveStt.js

use axum::{
    Json,
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use base64::Engine as _;
use serde_json::{Value, json};

use crate::handlers::media::common::{
    AttemptOutcome, RequestJsonExt, for_each_account, http_client, media_error, read_json,
    split_provider_model,
};
use crate::handlers::media::multipart::{MultipartBuilder, MultipartForm, extract_boundary, parse_multipart};
use crate::server::AppState;

fn resolve_audio_content_type(ct: Option<&str>, filename: Option<&str>) -> String {
    if let Some(t) = ct {
        let lower = t.to_ascii_lowercase();
        if lower.starts_with("audio/") {
            return lower;
        }
    }
    let ext = filename
        .and_then(|n| n.rsplit_once('.').map(|x| x.1.to_ascii_lowercase()))
        .unwrap_or_default();
    match ext.as_str() {
        "mp3" => "audio/mpeg",
        "mp4" | "m4a" => "audio/mp4",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "flac" => "audio/flac",
        "webm" => "audio/webm",
        "aac" => "audio/aac",
        "opus" => "audio/opus",
        _ => "application/octet-stream",
    }
    .to_owned()
}

struct SttProviderCfg {
    base_url: &'static str,
    format: &'static str,
    auth_header: &'static str,
}

fn default_stt_config(provider: &str) -> Option<SttProviderCfg> {
    match provider {
        "openai" => Some(SttProviderCfg {
            base_url: "https://api.openai.com/v1/audio/transcriptions",
            format: "openai",
            auth_header: "bearer",
        }),
        "groq" => Some(SttProviderCfg {
            base_url: "https://api.groq.com/openai/v1/audio/transcriptions",
            format: "openai",
            auth_header: "bearer",
        }),
        "deepgram" => Some(SttProviderCfg {
            base_url: "https://api.deepgram.com/v1/listen",
            format: "deepgram",
            auth_header: "token",
        }),
        "elevenlabs" => Some(SttProviderCfg {
            base_url: "https://api.elevenlabs.io/v1/speech-to-text",
            format: "elevenlabs-stt",
            auth_header: "xi-api-key",
        }),
        "gemini" => Some(SttProviderCfg {
            base_url: "https://generativelanguage.googleapis.com/v1beta/models",
            format: "gemini-stt",
            auth_header: "query",
        }),
        "nvidia" => Some(SttProviderCfg {
            base_url: "https://integrate.api.nvidia.com/v1/audio/transcriptions",
            format: "nvidia-asr",
            auth_header: "bearer",
        }),
        "huggingface" => Some(SttProviderCfg {
            base_url: "https://router.huggingface.co/hf-inference/models",
            format: "huggingface-asr",
            auth_header: "bearer",
        }),
        "codex" => Some(SttProviderCfg {
            base_url: "https://chatgpt.com/backend-api/transcribe",
            format: "codex-transcribe",
            auth_header: "bearer",
        }),
        "xai" => Some(SttProviderCfg {
            base_url: "https://api.x.ai/v1/stt",
            format: "xai-stt",
            auth_header: "bearer",
        }),
        _ => None,
    }
}

fn apply_auth(req: reqwest::RequestBuilder, auth_header: &str, token: &str) -> reqwest::RequestBuilder {
    match auth_header {
        "token" => req.header("Authorization", format!("Token {token}")),
        "x-api-key" => req.header("x-api-key", token),
        "xi-api-key" => req.header("xi-api-key", token),
        "key" => req.header("Authorization", format!("Key {token}")),
        _ => req.bearer_auth(token),
    }
}

fn add_timestamp_granularities(mut builder: MultipartBuilder, form: &MultipartForm) -> MultipartBuilder {
    for part in &form.parts {
        if matches!(part.name.as_str(), "timestamp_granularities" | "timestamp_granularities[]") && part.filename.is_none() {
            if let Ok(value) = std::str::from_utf8(&part.data) {
                if !value.is_empty() { builder = builder.field("timestamp_granularities[]", value); }
            }
        }
    }
    builder
}

fn add_elevenlabs_options(mut builder: MultipartBuilder, form: &MultipartForm) -> MultipartBuilder {
    for key in ["timestamps_granularity", "tag_audio_events", "diarize", "num_speakers", "with_timestamps"] {
        if let Some(value) = form.get_text(key).filter(|v| !v.is_empty()) {
            builder = builder.field(key, &value);
        }
    }
    if form.get_text("with_timestamps").is_none()
        && matches!(form.get_text("timestamps_granularity").as_deref(), Some("word" | "character")) {
        builder = builder.field("with_timestamps", "true");
    }
    builder
}

pub async fn audio_transcriptions(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(boundary) = extract_boundary(&headers) else {
        return media_error(StatusCode::BAD_REQUEST, "Expected multipart/form-data with boundary");
    };
    let form = match parse_multipart(&body, &boundary) {
        Ok(f) => f,
        Err(e) => return media_error(StatusCode::BAD_REQUEST, e),
    };
    let Some(file) = form.get_file("file") else {
        return media_error(StatusCode::BAD_REQUEST, "Missing required field: file");
    };
    let raw_model = form.get_text("model").unwrap_or_else(|| "openai/whisper-1".into());
    let (provider, model) = split_provider_model(&raw_model, "openai");

    let Some(cfg) = default_stt_config(&provider) else {
        return media_error(
            StatusCode::BAD_REQUEST,
            format!("Provider '{provider}' does not support STT"),
        );
    };
    if cfg.format == "huggingface-asr" && (model.contains("..") || model.contains("//")) {
        return media_error(StatusCode::BAD_REQUEST, "Invalid model ID");
    }

    let audio_ct = resolve_audio_content_type(file.content_type.as_deref(), file.filename.as_deref());
    let filename = file.filename.as_deref().unwrap_or("audio.wav");

    for_each_account(
        &state,
        &provider,
        &model,
        false,
        || {
            media_error(
                StatusCode::UNAUTHORIZED,
                format!("No credentials for STT provider: {provider}"),
            )
        },
        |creds| {
            let state = &state;
            let headers = &headers;
            let form = &form;
            let provider = &provider;
            let model = &model;
            let cfg = &cfg;
            let audio_ct = &audio_ct;
            async move {
                let override_url = creds
                    .as_ref()
                    .and_then(|c| c.provider_specific_data.get("baseUrl").and_then(Value::as_str))
                    .map(|s| s.trim_end_matches('/').to_owned());
                let base_url = override_url.as_deref().unwrap_or(cfg.base_url);

                let token = creds
                    .as_ref()
                    .and_then(|c| c.api_key.as_deref().or(c.access_token.as_deref()));
                let Some(token) = token else {
                    let msg = format!("No credentials for STT provider: {provider}");
                    return AttemptOutcome::Failure {
                        status: StatusCode::UNAUTHORIZED,
                        message: msg.clone(),
                        response: media_error(StatusCode::UNAUTHORIZED, msg),
                    };
                };

                let client = http_client();
                let key_id = crate::server::api_key_id(state, headers).await;
                let conn_id = creds.as_ref().map(|c| c.connection_id.as_str());

                match cfg.format {
                    "deepgram" => {
                        let mut url = format!("{base_url}?model={model}&smart_format=true&punctuate=true");
                        if let Some(lang) = form.get_text("language").filter(|s| !s.trim().is_empty()) {
                            url.push_str(&format!("&language={}", lang.trim()));
                        } else {
                            url.push_str("&detect_language=true");
                        }
                        let req = apply_auth(client.post(url), cfg.auth_header, token)
                            .header("Content-Type", audio_ct.as_str())
                            .body(file.data.clone());
                        match req.send().await {
                            Ok(res) if res.status().is_success() => {
                                let data: Value = read_json(res).await.unwrap_or(Value::Null);
                                let text = data["results"]["channels"][0]["alternatives"][0]["transcript"]
                                    .as_str()
                                    .unwrap_or("");
                                let tokens = crate::services::modality_usage::estimate_tokens_from_text(text);
                                crate::services::modality_usage::record_modality_usage(
                                    state, provider, model, conn_id, key_id.as_deref(),
                                    "/v1/audio/transcriptions", 0, tokens, "estimated",
                                ).await;
                                AttemptOutcome::Success((StatusCode::OK, Json(json!({ "text": text }))).into_response())
                            }
                            Ok(res) => {
                                let st = StatusCode::from_u16(res.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
                                let msg = res.text().await.unwrap_or_default();
                                AttemptOutcome::Failure {
                                    status: st,
                                    message: msg.clone(),
                                    response: media_error(st, msg),
                                }
                            }
                            Err(e) => {
                                let msg = e.to_string();
                                AttemptOutcome::Failure {
                                    status: StatusCode::BAD_GATEWAY,
                                    message: msg.clone(),
                                    response: media_error(StatusCode::BAD_GATEWAY, msg),
                                }
                            }
                        }
                    }
                    "xai-stt" => {
                        match build_xai_stt_multipart(model, form, filename, audio_ct, &file.data) {
                            Err(msg) => AttemptOutcome::Failure {
                                status: StatusCode::BAD_REQUEST,
                                message: msg.clone(),
                                response: media_error(StatusCode::BAD_REQUEST, msg),
                            },
                            Ok((ct, payload, response_format)) => {
                                let no_redirect = reqwest::Client::builder()
                                    .redirect(reqwest::redirect::Policy::none())
                                    .timeout(std::time::Duration::from_secs(60))
                                    .build()
                                    .unwrap_or_else(|_| client.clone());
                                match apply_auth(no_redirect.post(base_url), cfg.auth_header, token)
                                    .header("Content-Type", ct)
                                    .body(payload)
                                    .send()
                                    .await
                                {
                                    Ok(r) if r.status().is_success() => {
                                        let mut data: Value = read_json(r).await.unwrap_or(Value::Null);
                                        let Some(text) = data["text"].as_str().map(str::to_owned) else {
                                            let msg = "xAI did not return a transcript".to_string();
                                            return AttemptOutcome::Failure {
                                                status: StatusCode::BAD_GATEWAY,
                                                message: msg.clone(),
                                                response: media_error(StatusCode::BAD_GATEWAY, msg),
                                            };
                                        };
                                        let tokens = crate::services::modality_usage::estimate_tokens_from_text(&text);
                                        crate::services::modality_usage::record_modality_usage(
                                            state, provider, model, conn_id, key_id.as_deref(),
                                            "/v1/audio/transcriptions", 0, tokens, "estimated",
                                        ).await;
                                        if response_format == "text" {
                                            let mut h = HeaderMap::new();
                                            h.insert("Content-Type", "text/plain; charset=utf-8".parse().unwrap());
                                            h.insert("Access-Control-Allow-Origin", "*".parse().unwrap());
                                            return AttemptOutcome::Success((StatusCode::OK, h, text).into_response());
                                        }
                                        if response_format == "verbose_json"
                                            && let Some(words) = data.get_mut("words").and_then(Value::as_array_mut)
                                        {
                                            for w in words.iter_mut() {
                                                if let Some(t) = w.get("text").and_then(Value::as_str).map(str::to_owned)
                                                    && let Some(obj) = w.as_object_mut()
                                                {
                                                    obj.insert("word".into(), json!(t));
                                                }
                                            }
                                        }
                                        AttemptOutcome::Success((StatusCode::OK, Json(data)).into_response())
                                    }
                                    Ok(r) => {
                                        let raw_code = r.status().as_u16();
                                        let st = if raw_code >= 400 {
                                            StatusCode::from_u16(raw_code).unwrap_or(StatusCode::BAD_GATEWAY)
                                        } else {
                                            StatusCode::BAD_GATEWAY
                                        };
                                        let msg = "xAI transcription request failed".to_string();
                                        AttemptOutcome::Failure {
                                            status: st,
                                            message: msg.clone(),
                                            response: media_error(st, msg),
                                        }
                                    }
                                    Err(_) => {
                                        let msg = "xAI transcription endpoint unavailable".to_string();
                                        AttemptOutcome::Failure {
                                            status: StatusCode::BAD_GATEWAY,
                                            message: msg.clone(),
                                            response: media_error(StatusCode::BAD_GATEWAY, msg),
                                        }
                                    }
                                }
                            }
                        }
                    }
                    "gemini-stt" => {
                        // ponytail: gemini-3.5-transcribe-live WebSocket (:bidiGenerateContent) deferred to keep Cargo.lock untouched (no WS crate in lockfile).
                        let b64 = base64::engine::general_purpose::STANDARD.encode(&file.data);
                        let mut prompt = form
                            .get_text("prompt")
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or_else(|| {
                                "Generate a transcript of the speech. Return only the transcribed text, no commentary."
                                    .into()
                            });
                        if let Some(lang) = form.get_text("language").filter(|s| !s.trim().is_empty()) {
                            prompt.push_str(&format!(" Language: {}.", lang.trim()));
                        }
                        let url = format!("{base_url}/{model}:generateContent?key={token}");
                        let res = client
                            .post(url)
                            .json_body(&json!({
                                "contents": [{ "parts": [{ "text": prompt }, { "inline_data": { "mime_type": audio_ct, "data": b64 } }] }]
                            }))
                            .send()
                            .await;
                        match res {
                            Ok(r) if r.status().is_success() => {
                                let data: Value = read_json(r).await.unwrap_or(Value::Null);
                                let text = data["candidates"][0]["content"]["parts"]
                                    .as_array()
                                    .map(|arr| {
                                        arr.iter()
                                            .filter_map(|p| p["text"].as_str())
                                            .collect::<Vec<_>>()
                                            .join("")
                                    })
                                    .unwrap_or_default();
                                let tokens = crate::services::modality_usage::estimate_tokens_from_text(&text);
                                crate::services::modality_usage::record_modality_usage(
                                    state, provider, model, conn_id, key_id.as_deref(),
                                    "/v1/audio/transcriptions", 0, tokens, "estimated",
                                ).await;
                                AttemptOutcome::Success((StatusCode::OK, Json(json!({ "text": text }))).into_response())
                            }
                            Ok(r) => {
                                let st = StatusCode::from_u16(r.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
                                let msg = r.text().await.unwrap_or_default();
                                AttemptOutcome::Failure {
                                    status: st,
                                    message: msg.clone(),
                                    response: media_error(st, msg),
                                }
                            }
                            Err(e) => {
                                let msg = e.to_string();
                                AttemptOutcome::Failure {
                                    status: StatusCode::BAD_GATEWAY,
                                    message: msg.clone(),
                                    response: media_error(StatusCode::BAD_GATEWAY, msg),
                                }
                            }
                        }
                    }
                    "huggingface-asr" => {
                        let url = format!("{base_url}/{model}");
                        match apply_auth(client.post(url), cfg.auth_header, token)
                            .header("Content-Type", audio_ct.as_str())
                            .body(file.data.clone())
                            .send()
                            .await
                        {
                            Ok(r) if r.status().is_success() => {
                                let data: Value = read_json(r).await.unwrap_or(Value::Null);
                                let text = data["text"].as_str().unwrap_or("");
                                let tokens = crate::services::modality_usage::estimate_tokens_from_text(text);
                                crate::services::modality_usage::record_modality_usage(
                                    state, provider, model, conn_id, key_id.as_deref(),
                                    "/v1/audio/transcriptions", 0, tokens, "estimated",
                                ).await;
                                AttemptOutcome::Success(
                                    (StatusCode::OK, Json(json!({ "text": data["text"].as_str().unwrap_or("") })))
                                        .into_response(),
                                )
                            }
                            Ok(r) => {
                                let st = StatusCode::from_u16(r.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
                                let msg = r.text().await.unwrap_or_default();
                                AttemptOutcome::Failure {
                                    status: st,
                                    message: msg.clone(),
                                    response: media_error(st, msg),
                                }
                            }
                            Err(e) => {
                                let msg = e.to_string();
                                AttemptOutcome::Failure {
                                    status: StatusCode::BAD_GATEWAY,
                                    message: msg.clone(),
                                    response: media_error(StatusCode::BAD_GATEWAY, msg),
                                }
                            }
                        }
                    }
                    _ => {
                        let mut builder = MultipartBuilder::new("----9router-stt-boundary")
                            .file("file", filename, audio_ct, &file.data);
                        if cfg.format == "elevenlabs-stt" {
                            builder = builder.field("model_id", model);
                            builder = add_elevenlabs_options(builder, form);
                            if let Some(lang) = form.get_text("language").filter(|s| !s.trim().is_empty()) {
                                builder = builder.field("language_code", lang.trim());
                            }
                        } else {
                            builder = builder.field("model", model);
                            for k in ["language", "prompt", "response_format", "temperature"] {
                                if let Some(val) = form.get_text(k).filter(|s| !s.is_empty()) {
                                    builder = builder.field(k, &val);
                                }
                            }
                            builder = add_timestamp_granularities(builder, form);
                        }
                        let (ct, payload) = builder.finish();
                        match apply_auth(client.post(base_url), cfg.auth_header, token)
                            .header("Content-Type", ct)
                            .body(payload)
                            .send()
                            .await
                        {
                            Ok(r) if r.status().is_success() => {
                                let rct = r
                                    .headers()
                                    .get("content-type")
                                    .and_then(|v| v.to_str().ok())
                                    .unwrap_or("application/json")
                                    .to_owned();
                                let txt = r.text().await.unwrap_or_default();
                                let parsed: Value = serde_json::from_str(&txt).unwrap_or(Value::Null);
                                let tokens = crate::services::modality_usage::estimate_tokens_from_text(
                                    parsed["text"]
                                        .as_str()
                                        .unwrap_or(if rct.starts_with("text/") { &txt } else { "" }),
                                );
                                crate::services::modality_usage::record_modality_usage(
                                    state, provider, model, conn_id, key_id.as_deref(),
                                    "/v1/audio/transcriptions", 0, tokens, "estimated",
                                ).await;
                                let mut h = HeaderMap::new();
                                h.insert("Content-Type", rct.parse().unwrap());
                                h.insert("Access-Control-Allow-Origin", "*".parse().unwrap());
                                AttemptOutcome::Success((StatusCode::OK, h, txt).into_response())
                            }
                            Ok(r) => {
                                let st = StatusCode::from_u16(r.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
                                let msg = r.text().await.unwrap_or_default();
                                AttemptOutcome::Failure {
                                    status: st,
                                    message: msg.clone(),
                                    response: media_error(st, msg),
                                }
                            }
                            Err(e) => {
                                let msg = e.to_string();
                                AttemptOutcome::Failure {
                                    status: StatusCode::BAD_GATEWAY,
                                    message: msg.clone(),
                                    response: media_error(StatusCode::BAD_GATEWAY, msg),
                                }
                            }
                        }
                    }
                }
            }
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forwards_repeated_timestamp_granularities() {
        let (_, body) = MultipartBuilder::new("in").field("timestamp_granularities[]", "word").field("timestamp_granularities", "segment").finish();
        let form = parse_multipart(&body, "in").unwrap();
        let (_, body) = add_timestamp_granularities(MultipartBuilder::new("out"), &form).finish();
        let forwarded = parse_multipart(&body, "out").unwrap();
        assert_eq!(forwarded.count("timestamp_granularities[]"), 2);
        assert_eq!(forwarded.parts[1].data, b"segment");
    }

    #[test]
    fn elevenlabs_forwards_timing_options() {
        let (_, body) = MultipartBuilder::new("in").field("timestamps_granularity", "character").field("diarize", "true").finish();
        let form = parse_multipart(&body, "in").unwrap();
        let (_, body) = add_elevenlabs_options(MultipartBuilder::new("out"), &form).finish();
        let forwarded = parse_multipart(&body, "out").unwrap();
        assert_eq!(forwarded.get_text("timestamps_granularity").as_deref(), Some("character"));
        assert_eq!(forwarded.get_text("with_timestamps").as_deref(), Some("true"));
        assert_eq!(forwarded.get_text("diarize").as_deref(), Some("true"));
    }

    #[test]
    fn xai_stt_puts_file_last_and_validates_params() {
        let (_, body) = MultipartBuilder::new("in")
            .field("response_format", "verbose_json")
            .field("timestamp_granularities", "word")
            .field("keyterm", "polaris")
            .field("keyterm", "rust")
            .finish();
        let form = parse_multipart(&body, "in").unwrap();
        let (_, out, rf) = build_xai_stt_multipart("grok-voice-transcribe-2.0", &form, "a.wav", "audio/wav", b"123").unwrap();
        assert_eq!(rf, "verbose_json");
        let parsed = parse_multipart(&out, "----9router-stt-boundary").unwrap();
        assert_eq!(parsed.parts.first().map(|p| p.name.as_str()), Some("model"));
        assert_eq!(parsed.parts.last().map(|p| p.name.as_str()), Some("file"));

        let (_, bad_body) = MultipartBuilder::new("in")
            .field("timestamp_granularities", "segment")
            .finish();
        let bad_form = parse_multipart(&bad_body, "in").unwrap();
        assert!(build_xai_stt_multipart("grok-voice-transcribe-2.0", &bad_form, "a.wav", "audio/wav", b"1").is_err());
    }
}

fn build_xai_stt_multipart(
    model: &str,
    form: &MultipartForm,
    filename: &str,
    audio_ct: &str,
    file_data: &[u8],
) -> Result<(String, Vec<u8>, String), String> {
    if file_data.is_empty() {
        return Err("Expected a non-empty audio file".into());
    }
    let response_format = form
        .get_text("response_format")
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "json".into());
    if !matches!(response_format.as_str(), "json" | "text" | "verbose_json")
        || form.get_text("stream").as_deref() == Some("true")
    {
        return Err("xAI file transcription supports json, text, and verbose_json without streaming".into());
    }
    let mut timestamps = form.get_all_text("timestamp_granularities");
    timestamps.extend(form.get_all_text("timestamp_granularities[]"));
    if timestamps.iter().any(|v| v != "word") {
        return Err("xAI file transcription supports word timestamps".into());
    }

    let mut builder = MultipartBuilder::new("----9router-stt-boundary").field("model", model);
    for key in [
        "language",
        "format",
        "multichannel",
        "channels",
        "diarize",
        "filler_words",
        "vad_threshold",
        "show_redacted_text",
        "keyterm",
        "redact",
    ] {
        let values = form.get_all_text(key);
        let repeatable = matches!(key, "keyterm" | "redact");
        if (!repeatable && values.len() > 1) || values.iter().any(|v| v.trim().is_empty()) {
            return Err(format!("Invalid xAI transcription parameter: {key}"));
        }
        for v in values {
            builder = builder.field(key, &v);
        }
    }
    let (ct, payload) = builder.file("file", filename, audio_ct, file_data).finish();
    Ok((ct, payload, response_format))
}
