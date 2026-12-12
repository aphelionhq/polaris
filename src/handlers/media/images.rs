// Port of imageGenerationCore.js + imageProviders/*

use axum::{
    Json,
    extract::{State, RawQuery},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use base64::Engine as _;
use serde_json::{Value, json};

use crate::handlers::media::common::{
    AttemptOutcome, RequestJsonExt, for_each_account, http_client, media_error, read_json,
    split_provider_model,
};
use crate::server::AppState;

fn default_image_url(provider: &str, model: &str) -> Option<String> {
    match provider {
        "openai" => Some("https://api.openai.com/v1/images/generations".into()),
        "xai" => Some("https://api.x.ai/v1/images/generations".into()),
        "together" => Some("https://api.together.xyz/v1/images/generations".into()),
        "fireworks" => Some(format!("https://api.fireworks.ai/inference/v1/workflows/{model}/text_to_image")),
        "nebius" => Some("https://api.studio.nebius.ai/v1/images/generations".into()),
        "openrouter" => Some("https://openrouter.ai/api/v1/chat/completions".into()),
        "gemini" | "nanobanana" => Some(format!(
            "https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent"
        )),
        "huggingface" => Some(format!(
            "https://router.huggingface.co/hf-inference/models/{model}"
        )),
        "black-forest-labs" => Some(format!("https://api.bfl.ai/v1/{model}")),
        "fal-ai" => Some(format!("https://fal.run/{model}")),
        "stability-ai" => Some(format!(
            "https://api.stability.ai/v2beta/stable-image/generate/{model}"
        )),
        "runwayml" => Some("https://api.dev.runwayml.com/v1/text_to_image".into()),
        "sdwebui" => Some("http://127.0.0.1:7860/sdapi/v1/txt2img".into()),
        "comfyui" => Some("http://127.0.0.1:8188/prompt".into()),
        _ => None,
    }
}

fn normalize_openai_shape(data: Value, _prompt: &str) -> Value {
    if data["created"].is_number() && data["data"].is_array() {
        return data;
    }
    let created = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // Gemini / NanoBanana inlineData
    if let Some(parts) = data["candidates"][0]["content"]["parts"].as_array() {
        let items: Vec<Value> = parts
            .iter()
            .filter_map(|p| {
                p["inlineData"]["data"]
                    .as_str()
                    .or_else(|| p["inline_data"]["data"].as_str())
                    .map(|b64| json!({ "b64_json": b64 }))
            })
            .collect();
        if !items.is_empty() {
            return json!({ "created": created, "data": items });
        }
    }
    // fal-ai / black-forest-labs / generic { images: [{ url }] } or { image: { url } }
    let imgs_opt = data["images"]
        .as_array()
        .cloned()
        .or_else(|| data["image"].is_object().then(|| vec![data["image"].clone()]));
    if let Some(imgs) = imgs_opt {
        let items: Vec<Value> = imgs
            .iter()
            .filter_map(|img| {
                if let Some(u) = img["url"].as_str() {
                    if let Some((_, b64)) = u.split_once(";base64,") {
                        Some(json!({ "b64_json": b64 }))
                    } else {
                        Some(json!({ "url": u }))
                    }
                } else {
                    img.as_str().map(|b| json!({ "b64_json": b }))
                }
            })
            .collect();
        return json!({ "created": created, "data": items });
    }
    // OpenRouter chat completions image output
    if let Some(imgs) = data["choices"][0]["message"]["images"].as_array() {
        let items: Vec<Value> = imgs
            .iter()
            .filter_map(|i| {
                i["image_url"]["url"].as_str().map(|u| {
                    if let Some((_, b64)) = u.split_once(";base64,") {
                        json!({ "b64_json": b64 })
                    } else {
                        json!({ "url": u })
                    }
                })
            })
            .collect();
        return json!({ "created": created, "data": items });
    }
    data
}

struct HfModelMapping {
    path: &'static str,
    is_edit: bool,
    image_field: &'static str,
}

fn hf_model_mapping(model: &str) -> Option<HfModelMapping> {
    let m = match model {
        "black-forest-labs/FLUX.1-schnell" => ("fal-ai/fal-ai/flux/schnell", false, "image_urls"),
        "black-forest-labs/FLUX.1-dev" => ("fal-ai/fal-ai/flux/dev", false, "image_urls"),
        "black-forest-labs/FLUX.1-Krea-dev" => ("fal-ai/fal-ai/flux/krea", false, "image_urls"),
        "black-forest-labs/FLUX.1-Kontext-dev" => ("fal-ai/fal-ai/flux-kontext/dev", true, "image_url"),
        "black-forest-labs/FLUX.2-dev" => ("fal-ai/fal-ai/flux-2/edit", true, "image_urls"),
        "black-forest-labs/FLUX.2-klein-9B" => ("fal-ai/fal-ai/flux-2/klein/9b/edit", true, "image_urls"),
        "black-forest-labs/FLUX.2-klein-4B" => ("fal-ai/fal-ai/flux-2/klein/4b/distilled/edit", true, "image_urls"),
        "black-forest-labs/FLUX.2-klein-base-9B" => ("fal-ai/fal-ai/flux-2/klein/9b/base/edit", true, "image_urls"),
        "black-forest-labs/FLUX.2-klein-base-4B" => ("fal-ai/fal-ai/flux-2/klein/4b/base/edit", true, "image_urls"),
        "stabilityai/stable-diffusion-xl-base-1.0" => ("fal-ai/fal-ai/fast-sdxl", false, "image_urls"),
        "stabilityai/stable-diffusion-3.5-large" => ("fal-ai/fal-ai/stable-diffusion-v35-large", false, "image_urls"),
        "stabilityai/stable-diffusion-3.5-large-turbo" => ("fal-ai/fal-ai/stable-diffusion-v35-large/turbo", false, "image_urls"),
        "Qwen/Qwen-Image" => ("fal-ai/fal-ai/qwen-image", false, "image_urls"),
        "Qwen/Qwen-Image-2512" => ("fal-ai/fal-ai/qwen-image-2512", false, "image_urls"),
        "Qwen/Qwen-Image-Edit" => ("fal-ai/fal-ai/qwen-image-edit", true, "image_urls"),
        "Qwen/Qwen-Image-Edit-2509" => ("fal-ai/fal-ai/qwen-image-edit-2509", true, "image_urls"),
        "Qwen/Qwen-Image-Edit-2511" => ("fal-ai/fal-ai/qwen-image-edit-plus", true, "image_urls"),
        "ideogram-ai/ideogram-4-fp8" => ("fal-ai/ideogram/v4", false, "image_urls"),
        "tencent/HunyuanImage-3.0" => ("fal-ai/fal-ai/hunyuan-image/v3/text-to-image", false, "image_urls"),
        "Tongyi-MAI/Z-Image-Turbo" => ("fal-ai/fal-ai/z-image/turbo", false, "image_urls"),
        "krea/Krea-2-Turbo" => ("fal-ai/fal-ai/krea-2/turbo", false, "image_urls"),
        "HiDream-ai/HiDream-I1-Fast" => ("fal-ai/fal-ai/hidream-i1-fast", false, "image_urls"),
        "playgroundai/playground-v2.5-1024px-aesthetic" => ("fal-ai/fal-ai/playground-v25", false, "image_urls"),
        _ => return None,
    };
    Some(HfModelMapping { path: m.0, is_edit: m.1, image_field: m.2 })
}

fn fal_image_ref(val: &str) -> String {
    let trimmed = val.trim();
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") || trimmed.starts_with("data:") {
        trimmed.to_owned()
    } else {
        format!("data:image/png;base64,{trimmed}")
    }
}

fn source_image_refs(body: &Value) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(s) = body["image"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
        out.push(s.to_owned());
    }
    if let Some(arr) = body["images"].as_array() {
        for v in arr {
            if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                out.push(s.to_owned());
            }
        }
    }
    out
}

fn build_hf_image_request(
    model: &str,
    prompt: &str,
    body: &Value,
    override_url: Option<&str>,
) -> Result<(String, Value), String> {
    if let Some(ov) = override_url {
        if model.contains("..") || model.contains("//") || model.contains('?') || model.contains('#') {
            return Err(format!("HuggingFace: invalid model ID \"{model}\""));
        }
        let target = format!("{}/{}", ov.trim_end_matches('/'), model);
        let refs = source_image_refs(body);
        let is_edit = hf_model_mapping(model).is_some_and(|m| m.is_edit);
        if is_edit {
            let first = refs.first().ok_or_else(|| {
                format!("HuggingFace: model \"{model}\" requires a source image. Send it as \"image\" (or \"images\") in the request body.")
            })?;
            let raw = first.split_once(";base64,").map_or(first.as_str(), |x| x.1);
            return Ok((target, json!({ "inputs": raw, "parameters": { "prompt": prompt } })));
        }
        return Ok((target, json!({ "inputs": prompt })));
    }
    let Some(mapping) = hf_model_mapping(model) else {
        return Ok((
            format!("https://router.huggingface.co/hf-inference/models/{model}"),
            json!({ "inputs": prompt }),
        ));
    };
    let target = format!("https://router.huggingface.co/{}", mapping.path);
    let mut req = json!({ "prompt": prompt, "sync_mode": true });
    if let Some(n) = body["n"].as_u64().filter(|&n| n > 1) {
        req["num_images"] = json!(n);
    }
    if let Some(sz) = body["size"].as_str().map(str::trim)
        && let Some((w, h)) = sz.split_once('x')
        && let (Ok(wi), Ok(hi)) = (w.parse::<u64>(), h.parse::<u64>())
    {
        req["image_size"] = json!({ "width": wi, "height": hi });
    }
    if mapping.is_edit {
        let refs = source_image_refs(body);
        if refs.is_empty() {
            return Err(format!(
                "HuggingFace: model \"{model}\" requires a source image. Send it as \"image\" (or \"images\") in the request body."
            ));
        }
        if mapping.image_field == "image_url" {
            req["image_url"] = json!(fal_image_ref(&refs[0]));
        } else {
            let mapped: Vec<String> = refs.iter().map(|r| fal_image_ref(r)).collect();
            req[mapping.image_field] = json!(mapped);
        }
    }
    Ok((target, req))
}

fn binary_image(bytes: Vec<u8>, usage: Option<&Value>) -> Response {
    let mime = crate::handlers::media::config::detect_image_mime(&bytes).unwrap_or("application/octet-stream");
    let ext = match mime {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/bmp" => "bmp",
        _ => "bin",
    };
    let mut headers = axum::http::HeaderMap::new();
    headers.insert("Content-Type", mime.parse().unwrap());
    headers.insert("Content-Disposition", format!("inline; filename=\"image.{ext}\"").parse().unwrap());
    headers.insert("Access-Control-Allow-Origin", "*".parse().unwrap());
    if let Some(u) = usage.filter(|u| u.is_object()) {
        let (prompt_tokens, completion_tokens) = crate::services::modality_usage::reported_tokens(u);
        headers.insert("X-Usage-Prompt-Tokens", prompt_tokens.to_string().parse().unwrap());
        headers.insert("X-Usage-Completion-Tokens", completion_tokens.to_string().parse().unwrap());
        let mut exposed = vec!["X-Usage-Prompt-Tokens", "X-Usage-Completion-Tokens"];
        if let Some(total) = u["total_tokens"].as_u64() {
            headers.insert("X-Usage-Total-Tokens", total.to_string().parse().unwrap());
            exposed.push("X-Usage-Total-Tokens");
        }
        headers.insert("Access-Control-Expose-Headers", exposed.join(", ").parse().unwrap());
    }
    (StatusCode::OK, headers, bytes).into_response()
}

pub async fn image_generations(State(state): State<AppState>, headers: axum::http::HeaderMap, RawQuery(query): RawQuery, Json(body): Json<Value>) -> Response {
    let binary = query.as_deref().is_some_and(|q| q.split('&').any(|part| part == "response_format=binary"));
    let prompt = body["prompt"].as_str().unwrap_or("");
    if prompt.trim().is_empty() {
        return media_error(StatusCode::BAD_REQUEST, "Missing required field: prompt");
    }

    let raw_model = body["model"].as_str().unwrap_or("openai/dall-e-3");
    let (provider, model) = split_provider_model(raw_model, "openai");
    let allow_noauth = matches!(provider.as_str(), "sdwebui" | "comfyui");
    let req_body = match provider.as_str() {
        "gemini" | "nanobanana" => json!({
            "contents": [{ "parts": [{ "text": prompt }] }],
            "generationConfig": { "responseModalities": ["IMAGE", "TEXT"] }
        }),
        "openrouter" => json!({
            "model": model,
            "modalities": ["image", "text"],
            "messages": [{ "role": "user", "content": prompt }]
        }),
        "huggingface" | "cloudflare-ai" => json!({ "prompt": prompt }),
        "fal-ai" => json!({ "prompt": prompt, "num_images": body["n"].as_u64().unwrap_or(1) }),
        "sdwebui" => json!({
            "prompt": prompt,
            "steps": body["steps"].as_u64().unwrap_or(20),
            "batch_size": body["n"].as_u64().unwrap_or(1)
        }),
        _ => {
            let mut o = json!({
                "model": model,
                "prompt": prompt,
                "n": body["n"].as_u64().unwrap_or(1),
            });
            if let Some(sz) = body["size"].as_str() {
                o["size"] = json!(sz);
            }
            if let Some(rf) = body["response_format"].as_str() {
                o["response_format"] = json!(rf);
            }
            o
        }
    };

    let body_ref = &body;
    for_each_account(
        &state,
        &provider,
        &model,
        allow_noauth,
        || {
            media_error(
                StatusCode::UNAUTHORIZED,
                format!("No credentials for image provider: {provider}"),
            )
        },
        |creds| {
            let state = &state;
            let headers = &headers;
            let provider = &provider;
            let model = &model;
            let req_body = &req_body;
            async move {
                let override_url = creds
                    .as_ref()
                    .and_then(|c| c.provider_specific_data.get("baseUrl").and_then(Value::as_str))
                    .map(|s| s.trim_end_matches('/').to_owned());

                let token = creds
                    .as_ref()
                    .and_then(|c| c.api_key.as_deref().or(c.access_token.as_deref()));

                let (target_url, effective_body) = if provider == "huggingface" {
                    match build_hf_image_request(model, prompt, body_ref, override_url.as_deref()) {
                        Ok(pair) => pair,
                        Err(msg) => {
                            return AttemptOutcome::Failure {
                                status: StatusCode::BAD_REQUEST,
                                message: msg.clone(),
                                response: media_error(StatusCode::BAD_REQUEST, msg),
                            };
                        }
                    }
                } else if provider == "cloudflare-ai" {
                    let Some(acct) = creds
                        .as_ref()
                        .and_then(|c| c.provider_specific_data.get("accountId").and_then(Value::as_str))
                    else {
                        let msg = "cloudflare-ai requires providerSpecificData.accountId".to_owned();
                        return AttemptOutcome::Failure {
                            status: StatusCode::BAD_REQUEST,
                            message: msg.clone(),
                            response: media_error(StatusCode::BAD_REQUEST, msg),
                        };
                    };
                    let u = override_url.unwrap_or_else(|| {
                        format!("https://api.cloudflare.com/client/v4/accounts/{acct}/ai/run/{model}")
                    });
                    (u, req_body.clone())
                } else if let Some(ov) = override_url {
                    let u = if ov.contains("/images/generations")
                        || ov.contains("/chat/completions")
                        || ov.contains(":generateContent")
                    {
                        ov
                    } else {
                        format!("{ov}/v1/images/generations")
                    };
                    (u, req_body.clone())
                } else if let Some(u) = default_image_url(provider, model) {
                    (u, req_body.clone())
                } else {
                    let msg = format!("Provider '{provider}' does not support image generation");
                    return AttemptOutcome::Failure {
                        status: StatusCode::BAD_REQUEST,
                        message: msg.clone(),
                        response: media_error(StatusCode::BAD_REQUEST, msg),
                    };
                };

                if token.is_none() && !allow_noauth {
                    let msg = format!("No credentials for image provider: {provider}");
                    return AttemptOutcome::Failure {
                        status: StatusCode::UNAUTHORIZED,
                        message: msg.clone(),
                        response: media_error(StatusCode::UNAUTHORIZED, msg),
                    };
                }

                let final_url = if (provider == "gemini" || provider == "nanobanana")
                    && !target_url.contains("key=")
                {
                    format!("{target_url}?key={}", token.unwrap_or_default())
                } else {
                    target_url
                };

                let mut req = http_client().post(final_url).json_body(&effective_body);
                if let Some(t) = token {
                    req = match provider.as_str() {
                        "gemini" | "nanobanana" => req,
                        "black-forest-labs" => req.header("x-key", t),
                        "fal-ai" => req.header("Authorization", format!("Key {t}")),
                        _ => req.bearer_auth(t),
                    };
                }

                match req.send().await {
                    Ok(res) if res.status().is_success() => {
                        let ct = res
                            .headers()
                            .get("content-type")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("")
                            .to_owned();
                        if ct.starts_with("image/") {
                            let bytes = res.bytes().await.unwrap_or_default();
                            let key_id = crate::server::api_key_id(state, headers).await;
                            crate::services::modality_usage::record_modality_usage(
                                state,
                                provider,
                                model,
                                creds.as_ref().map(|c| c.connection_id.as_str()),
                                key_id.as_deref(),
                                "/v1/images/generations",
                                0,
                                0,
                                "request-only",
                            ).await;
                            if binary { return AttemptOutcome::Success(binary_image(bytes.to_vec(), None)); }
                            let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
                            let created = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map(|d| d.as_secs())
                                .unwrap_or(0);
                            return AttemptOutcome::Success(
                                (
                                    StatusCode::OK,
                                    [("Access-Control-Allow-Origin", "*")],
                                    Json(json!({ "created": created, "data": [{ "b64_json": b64 }] })),
                                )
                                    .into_response(),
                            );
                        }
                        match read_json(res).await {
                            Ok(data) => {
                                let (prompt_tokens, completion_tokens) =
                                    crate::services::modality_usage::reported_tokens(&data["usage"]);
                                let key_id = crate::server::api_key_id(state, headers).await;
                                crate::services::modality_usage::record_modality_usage(
                                    state,
                                    provider,
                                    model,
                                    creds.as_ref().map(|c| c.connection_id.as_str()),
                                    key_id.as_deref(),
                                    "/v1/images/generations",
                                    prompt_tokens,
                                    completion_tokens,
                                    if data["usage"].is_object() {
                                        "reported"
                                    } else {
                                        "request-only"
                                    },
                                ).await;
                                let usage_val = data["usage"].clone();
                                let normalized = normalize_openai_shape(data, prompt);
                                if binary {
                                    if let Some(bytes) = normalized["data"][0]["b64_json"].as_str().and_then(|s| base64::engine::general_purpose::STANDARD.decode(s).ok()) {
                                        return AttemptOutcome::Success(binary_image(bytes, Some(&usage_val)));
                                    }
                                    return AttemptOutcome::Failure { status: StatusCode::BAD_GATEWAY, message: "No binary image data returned".into(), response: media_error(StatusCode::BAD_GATEWAY, "No binary image data returned") };
                                }
                                AttemptOutcome::Success(
                                    (
                                        StatusCode::OK,
                                        [("Access-Control-Allow-Origin", "*")],
                                        Json(normalized),
                                    )
                                        .into_response(),
                                )
                            }
                            Err(e) => AttemptOutcome::Failure {
                                status: StatusCode::BAD_GATEWAY,
                                message: e.clone(),
                                response: media_error(StatusCode::BAD_GATEWAY, e),
                            },
                        }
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
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_image_detects_jpeg_and_unknown_and_exposes_usage() {
        assert_eq!(binary_image(vec![0xff, 0xd8, 0xff, 0xe0], None).headers()["content-type"], "image/jpeg");
        assert_eq!(binary_image(vec![0, 1], None).headers()["content-type"], "application/octet-stream");
        let usage = json!({ "input_tokens": 12, "output_tokens": 34, "total_tokens": 46 });
        let resp = binary_image(vec![0xff, 0xd8, 0xff, 0xe0], Some(&usage));
        assert_eq!(resp.headers()["x-usage-prompt-tokens"], "12");
        assert_eq!(resp.headers()["x-usage-completion-tokens"], "34");
        assert_eq!(resp.headers()["x-usage-total-tokens"], "46");
        assert!(resp.headers()["access-control-expose-headers"].to_str().unwrap().contains("X-Usage-Total-Tokens"));
    }

    #[test]
    fn huggingface_fal_ai_mapping_and_data_uri_normalization() {
        let (url, body) = build_hf_image_request(
            "black-forest-labs/FLUX.1-Kontext-dev",
            "edit hat",
            &json!({ "image": "YWJj", "size": "1024x768" }),
            None,
        ).unwrap();
        assert_eq!(url, "https://router.huggingface.co/fal-ai/fal-ai/flux-kontext/dev");
        assert_eq!(body["sync_mode"], true);
        assert_eq!(body["image_url"], "data:image/png;base64,YWJj");
        assert_eq!(body["image_size"], json!({ "width": 1024, "height": 768 }));

        let norm = normalize_openai_shape(
            json!({ "images": [{ "url": "data:image/png;base64,AAAA" }] }),
            "p",
        );
        assert_eq!(norm["data"][0]["b64_json"], "AAAA");
    }
}
