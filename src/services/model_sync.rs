//! Provider model catalogs, refreshed every six hours with one available account per provider
//! and kept in `kv` under `providerModels` (upstream `modelCatalog/{sync,discovery}.js`).

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, LazyLock, Mutex, OnceLock},
    time::Duration,
};

use serde_json::{Map, Value, json};
use sqlx::PgPool;

use crate::services::{capabilities::get_capabilities_for_model, codebuddy_models, thinking_levels::thinking_levels};

const SCOPE: &str = "providerModels";
const SYNC_SECS: i64 = 6 * 60 * 60;
const RETRY_SECS: i64 = 30 * 60;
const SCAN_SECS: u64 = 60;

/// OpenAI-style `GET` model lists that take the account's key as a bearer token.
const ENDPOINTS: &[(&str, &str)] = &[
    ("agnes", "https://apihub.agnes-ai.com/v1/models"),
    ("alicode", "https://coding.dashscope.aliyuncs.com/v1/models"),
    ("alicode-intl", "https://coding-intl.dashscope.aliyuncs.com/v1/models"),
    ("alims-intl", "https://dashscope-intl.aliyuncs.com/compatible-mode/v1/models"),
    ("alitp-intl", "https://token-plan.ap-southeast-1.maas.aliyuncs.com/compatible-mode/v1/models"),
    ("api-airforce", "https://api.airforce/v1/models"),
    ("atria", "https://api.atria-asi.ai/v1/models"),
    ("bai", "https://api.b.ai/v1/models"),
    ("baidu", "https://qianfan.baidubce.com/v2/models"),
    ("bazaarlink", "https://bazaarlink.ai/api/v1/models"),
    ("blackbox", "https://api.blackbox.ai/v1/models"),
    ("bluesminds", "https://api.bluesminds.com/v1/models"),
    ("byteplus", "https://ark.ap-southeast.bytepluses.com/api/coding/v3/models"),
    ("cerebras", "https://api.cerebras.ai/v1/models"),
    ("chutes", "https://llm.chutes.ai/v1/models"),
    ("cohere", "https://api.cohere.ai/v1/models"),
    ("dahl", "https://inference.dahl.global/v1/models"),
    ("deeprelay", "https://api.deeprelay.ai/v1/models"),
    ("deepseek", "https://api.deepseek.com/models"),
    ("featherless", "https://api.featherless.ai/v1/models"),
    ("fireworks", "https://api.fireworks.ai/inference/v1/models"),
    ("glm", "https://api.z.ai/api/paas/v4/models"),
    ("glm-cn", "https://open.bigmodel.cn/api/coding/paas/v4/models"),
    ("groq", "https://api.groq.com/openai/v1/models"),
    ("hyperbolic", "https://api.hyperbolic.xyz/v1/models"),
    ("kilo-gateway", "https://api.kilo.ai/api/gateway/models"),
    ("llm7", "https://api.llm7.io/v1/models"),
    ("mistral", "https://api.mistral.ai/v1/models"),
    ("morph", "https://api.morphllm.com/v1/models"),
    ("muse", "https://api.meta.ai/v1/models"),
    ("nebius", "https://api.studio.nebius.ai/v1/models"),
    ("nvidia", "https://integrate.api.nvidia.com/v1/models"),
    ("ollama", "https://ollama.com/api/tags"),
    ("openai", "https://api.openai.com/v1/models"),
    ("opendesign-go", "https://amr-link.open-design.ai/v1/models"),
    ("openrouter", "https://openrouter.ai/api/v1/models"),
    ("perplexity", "https://api.perplexity.ai/models"),
    ("perplexity-agent", "https://api.perplexity.ai/v1/models"),
    ("poolside", "https://inference.poolside.ai/v1/models"),
    ("qwencloud", "https://token-plan.maas.qwencloudapi.com/compatible-mode/v1/models"),
    ("sambanova", "https://api.sambanova.ai/v1/models"),
    ("sensenova", "https://token.sensenova.cn/v1/models"),
    ("sensenova-intl", "https://token.sensenova.ai/v1/models"),
    ("siliconflow", "https://api.siliconflow.com/v1/models"),
    ("synthetic", "https://api.synthetic.new/openai/v1/models"),
    ("tencent", "https://api.hunyuan.cloud.tencent.com/v1/models"),
    ("together", "https://api.together.xyz/v1/models"),
    ("tokenharbor", "https://tokenharbor.ai/v1/models"),
    ("tokenrouter", "https://api.tokenrouter.com/v1/models"),
    ("venice", "https://api.venice.ai/api/v1/models"),
    ("vercel-ai-gateway", "https://ai-gateway.vercel.sh/v1/models"),
    ("volcengine-ark", "https://ark.cn-beijing.volces.com/api/coding/v3/models"),
    ("xai", "https://api.x.ai/v1/models"),
    ("xiaomi-mimo", "https://api.xiaomimimo.com/v1/models"),
];

/// Model lists that need no account credentials.
const PUBLIC_ENDPOINTS: &[(&str, &str)] = &[
    ("commandcode", "https://api.commandcode.ai/provider/v1/models?view=client"),
    ("kilocode", "https://api.kilo.ai/api/gateway/models"),
    ("minimax-code", "https://agent.minimax.cn/mavis/api/v1/models?region=cn&buildEnv=prod"),
    ("minimax-code-global", "https://agent.minimax.io/mavis/api/v1/models?region=en&buildEnv=prod"),
    ("opencode-go", "https://opencode.ai/inference/go/v1/models"),
    ("opencode-zen", "https://opencode.ai/zen/v1/models"),
];

/// Providers with their own request shape, here or in `mgmt_providers::live_models`.
const CUSTOM: &[&str] = &[
    "anthropic", "antigravity", "claude", "cline", "clinepass", "codebuddy-cn", "codebuddy-intl", "codex", "cursor",
    "gemini", "gemini-cli", "github", "grok-cli", "kimchi", "kimi", "kiro", "minimax", "nous", "ollama-local", "qoder",
    "qoder-cn", "xiaomi-tokenplan", "zed",
];

/// OAuth providers whose token is refreshed once when the model list answers 401.
const REFRESHABLE: &[&str] = &["antigravity", "claude", "codebuddy-cn", "codebuddy-intl", "codex", "gemini-cli", "kimi", "xai"];

#[derive(Default)]
struct Health {
    retry_after: i64,
    last_failed: Option<String>,
    accounts: Vec<String>,
}

static HEALTH: LazyLock<Mutex<HashMap<String, Health>>> = LazyLock::new(Default::default);
static LOCKS: LazyLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = LazyLock::new(Default::default);
static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
static STARTED: OnceLock<()> = OnceLock::new();

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

fn with_health<T>(provider: &str, f: impl FnOnce(&mut Health) -> T) -> T {
    let mut map = HEALTH.lock().unwrap_or_else(|e| e.into_inner());
    f(map.entry(provider.to_owned()).or_default())
}

fn table(list: &[(&str, &'static str)], provider: &str) -> Option<&'static str> {
    list.iter().find(|(id, _)| *id == provider).map(|(_, url)| *url)
}

pub fn supports_live_catalog(provider: &str) -> bool {
    CUSTOM.contains(&provider) || table(ENDPOINTS, provider).or_else(|| table(PUBLIC_ENDPOINTS, provider)).is_some()
}

/// True once the scheduler owns discovery, so list requests never wait for a provider.
pub fn is_scheduled() -> bool {
    STARTED.get().is_some()
}

fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v[key].as_str().map(str::trim).filter(|s| !s.is_empty())
}

// ---- storage ----

pub async fn saved_catalog(db: &PgPool, provider: &str) -> Option<Value> {
    let raw = crate::db::kv_get(db, SCOPE, provider).await.ok()??;
    let entry: Value = serde_json::from_str(&raw).ok()?;
    entry["models"].as_array().is_some_and(|m| !m.is_empty()).then_some(entry)
}

/// Stores the list only if the account is still active with the same key and endpoint.
async fn save(db: &PgPool, conn: &Value, entry: &Value) -> sqlx::Result<bool> {
    let mut tx = db.begin().await?;
    let row: Option<(String, Option<i64>)> =
        sqlx::query_as("SELECT data, isActive FROM providerConnections WHERE id = $1 FOR UPDATE")
            .bind(conn["id"].as_str())
            .fetch_optional(&mut *tx)
            .await?;
    let same = row.is_some_and(|(raw, active)| {
        active == Some(1)
            && crate::crypto::parse_data(&raw).is_some_and(|d| {
                d["apiKey"] == conn["apiKey"]
                    && ["baseUrl", "region"].iter().all(|k| d["providerSpecificData"][k] == conn["providerSpecificData"][k])
            })
    });
    if same {
        crate::db::kv_set_tx(&mut tx, SCOPE, conn["provider"].as_str().unwrap_or(""), &entry.to_string())
            .await
            .map_err(|e| sqlx::Error::Protocol(e.to_string()))?;
    }
    tx.commit().await?;
    Ok(same)
}

// ---- account choice ----

async fn accounts(db: &PgPool, provider: &str) -> sqlx::Result<Vec<Value>> {
    let rows: Vec<(String, Option<String>, String)> = sqlx::query_as(
        "SELECT id, email, data FROM providerConnections WHERE provider = $1 AND isActive = 1 ORDER BY priority, createdAt",
    )
    .bind(provider)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(id, email, raw)| {
            let mut data = crate::crypto::parse_data(&raw)?;
            data["id"] = json!(id);
            data["provider"] = json!(provider);
            data["email"] = json!(email);
            Some(data)
        })
        .collect())
}

/// First healthy account in priority order, moving past the one that failed last time.
fn select_account<'a>(accounts: &'a [Value], last_failed: Option<&str>) -> Option<&'a Value> {
    let future = |v: &Value| v.as_str().is_some_and(crate::db::is_future);
    let usable = |c: &&Value| {
        let keyless = c["provider"] == "ollama-local";
        let expiry = text(c, "expiresAt").or_else(|| text(c, "tokenExpiresAt"));
        (keyless || text(c, "apiKey").is_some() || text(c, "accessToken").is_some())
            && !matches!(c["testStatus"].as_str(), Some("error" | "expired" | "failed" | "invalid"))
            && !future(&c["rateLimitedUntil"])
            && !c.as_object().is_some_and(|o| o.iter().any(|(k, v)| k.starts_with("modelLock_") && future(v)))
            && (text(c, "apiKey").is_some() || text(c, "refreshToken").is_some() || expiry.is_none_or(crate::db::is_future))
    };
    let healthy = |c: &&Value| matches!(c["testStatus"].as_str(), Some("active" | "success"));
    let usable: Vec<&Value> = accounts.iter().filter(usable).collect();
    let (good, rest): (Vec<&Value>, Vec<&Value>) = usable.into_iter().partition(healthy);
    let ordered: Vec<&Value> = good.into_iter().chain(rest).collect();
    let next = ordered.iter().position(|c| c["id"].as_str() == last_failed).map_or(0, |i| i + 1);
    ordered.get(next).or_else(|| ordered.first()).copied()
}

// ---- discovery ----

enum Failure {
    Unauthorized,
    Other(String),
}

impl From<reqwest::Error> for Failure {
    fn from(e: reqwest::Error) -> Self {
        Self::Other(if e.is_timeout() { "Model list request timed out" } else { "Model list request failed" }.into())
    }
}

async fn client_for(db: &PgPool, conn: &Value) -> Result<reqwest::Client, Failure> {
    let psd = &conn["providerSpecificData"];
    let pool = match text(psd, "proxyPoolId") {
        Some(id) => sqlx::query_as::<_, (String, i64)>("SELECT data, isActive FROM proxyPools WHERE id = $1")
            .bind(id)
            .fetch_optional(db)
            .await
            .map(|row| {
                row.and_then(|(raw, active)| {
                    let mut pool: Value = serde_json::from_str(&raw).ok()?;
                    pool["isActive"] = json!(active != 0);
                    Some(pool)
                })
            })
            .map_err(|_| ()),
        None => Ok(None),
    };
    let proxy = crate::services::connection_proxy::resolve_connection_proxy_config(psd, pool.as_ref().map(Option::as_ref).map_err(|_| ()));
    crate::services::usage::client_for_proxy_with_redirect(&proxy, false).map_err(Failure::Other)
}

/// Builds the model list request for providers that answer with plain JSON.
fn request(client: &reqwest::Client, conn: &Value) -> Option<reqwest::RequestBuilder> {
    let provider = conn["provider"].as_str()?;
    let psd = &conn["providerSpecificData"];
    let key = text(conn, "apiKey");
    let token = key.or_else(|| text(conn, "accessToken"));
    let json_post = |url: &str, body: Value| client.post(url).header("content-type", "application/json").body(body.to_string());
    Some(match provider {
        "claude" => client
            .get("https://api.anthropic.com/v1/models?limit=1000")
            .header("anthropic-version", "2023-06-01")
            .header("anthropic-beta", "oauth-2025-04-20")
            .bearer_auth(token?),
        "anthropic" => client
            .get("https://api.anthropic.com/v1/models?limit=1000")
            .header("anthropic-version", "2023-06-01")
            .header("x-api-key", token?),
        "gemini" => client
            .get("https://generativelanguage.googleapis.com/v1beta/models?pageSize=1000")
            .header("x-goog-api-key", token?),
        "gemini-cli" => {
            let project = text(conn, "projectId").or_else(|| text(psd, "projectId"));
            json_post("https://cloudcode-pa.googleapis.com/v1internal:fetchAvailableModels", json!({ "project": project }))
                .header("user-agent", "google-api-nodejs-client/9.15.1")
                .header("x-goog-api-client", "google-cloud-sdk vscode_cloudshelleditor/0.1")
                .bearer_auth(token?)
        }
        "antigravity" => json_post("https://daily-cloudcode-pa.googleapis.com/v1internal:fetchAvailableModels", json!({}))
            .header("user-agent", "antigravity/hub/2.24.0 darwin/arm64")
            .header("x-client-name", "antigravity")
            .bearer_auth(token?),
        "codex" => {
            let version = crate::executors::codex::CODEX_CLI_VERSION;
            let req = client
                .get(format!("https://chatgpt.com/backend-api/codex/models?client_version={version}"))
                .header("originator", "codex_cli_rs")
                .bearer_auth(token?);
            match text(psd, "chatgptAccountId") {
                Some(id) => req.header("chatgpt-account-id", id),
                None => req,
            }
        }
        "kimi" => match key {
            Some(k) if crate::services::kimi::is_kimi_platform_api_key(k) => {
                client.get(crate::services::kimi::KIMI_PLATFORM_MODELS_URL).bearer_auth(k)
            }
            Some(k) => client.get("https://api.kimi.com/coding/v1/models").header("x-api-key", k),
            None => crate::oauth::device::kimi_headers(
                client.get("https://api.kimi.com/coding/v1/models").bearer_auth(token?),
                text(psd, "deviceId").unwrap_or(""),
            ),
        },
        "ollama-local" => {
            let host = text(psd, "baseUrl").unwrap_or("http://localhost:11434").trim_end_matches('/');
            client.get(format!("{host}/api/tags"))
        }
        "xiaomi-tokenplan" => {
            let site = match text(psd, "region") {
                Some("cn") => "cn",
                Some("ams") => "ams",
                _ => "sgp",
            };
            client.get(format!("https://token-plan-{site}.xiaomimimo.com/v1/models")).bearer_auth(token?)
        }
        _ => {
            if let Some(url) = table(PUBLIC_ENDPOINTS, provider) {
                return Some(client.get(url));
            }
            let mut url = table(ENDPOINTS, provider)?.to_owned();
            if provider == "llm7"
                && let Some(base) = text(psd, "baseUrl")
            {
                url = format!("{}/models", base.trim_end_matches('/'));
            }
            let req = client.get(url).bearer_auth(token?);
            if provider == "muse" { req.header("x-api-version", "1.0.0") } else { req }
        }
    })
}

/// Turns a provider's response into rows for `normalize`.
fn parse_rows(provider: &str, data: &Value) -> Vec<Value> {
    let list = || {
        [data, &data["data"], &data["models"], &data["results"]].into_iter().find_map(Value::as_array).cloned().unwrap_or_default()
    };
    match provider {
        "gemini" => list()
            .into_iter()
            .filter(|m| m["supportedGenerationMethods"].as_array().is_none_or(|a| a.iter().any(|v| v == "generateContent")))
            .map(|m| {
                json!({ "id": m["name"].as_str().map(|n| n.trim_start_matches("models/")), "name": m["displayName"],
                    "contextLength": m["inputTokenLimit"], "maxOutputTokens": m["outputTokenLimit"] })
            })
            .collect(),
        "gemini-cli" | "antigravity" if data["models"].is_object() => data["models"]
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(id, info)| info["isInternal"] != true && !id.contains("-disabled") && !id.starts_with("tab_"))
            .map(|(id, info)| {
                let mut row = json!({ "id": id, "name": info["displayName"], "contextLength": info["maxTokens"], "maxOutputTokens": info["maxOutputTokens"] });
                if provider == "antigravity" {
                    row["isVL"] = json!(info["supportsImages"] == true);
                    row["isReasoning"] = json!(info["supportsThinking"] == true);
                }
                row
            })
            .collect(),
        "codex" => list()
            .into_iter()
            .filter(|m| m["visibility"] != "hide")
            .flat_map(|m| {
                let Some(id) = row_id(&m).map(str::to_owned) else { return vec![] };
                let name = ["display_name", "displayName", "name"].iter().find_map(|k| text(&m, k)).unwrap_or(&id).to_owned();
                let mut base = m;
                base["id"] = json!(id);
                base["name"] = json!(name);
                if non_chat_kind(&base, &id).is_some() || id.ends_with("-review") {
                    return vec![base];
                }
                let mut review = base.clone();
                review["id"] = json!(format!("{id}-review"));
                review["name"] = json!(format!("{name} Review"));
                review["upstreamModelId"] = json!(id);
                review["quotaFamily"] = json!("review");
                vec![base, review]
            })
            .collect(),
        "commandcode" => list()
            .into_iter()
            .map(|mut m| {
                m["name"] = json!(text(&m["display"], "label").or_else(|| text(&m, "name")));
                m["description"] = m["display"]["description"].clone();
                m["isVL"] = json!(m["inputModalities"].as_array().is_some_and(|a| a.iter().any(|v| v == "image")));
                m["isReasoning"] = json!(m["reasoningEfforts"].as_array().is_some_and(|a| !a.is_empty()));
                m
            })
            .collect(),
        "minimax-code" | "minimax-code-global" => {
            let body = [&data["data"], &data["models"], data].into_iter().find(|v| !v.is_null()).unwrap_or(data);
            let env = body.as_array().and_then(|a| a.first()).unwrap_or(body);
            env["providers"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|p| p["providerId"] == "minimax")
                .and_then(|p| p["config"]["models"].as_object())
                .into_iter()
                .flatten()
                .map(|(id, m)| json!({ "id": id, "name": m["name"], "contextLength": m["limit"]["context"] }))
                .collect()
        }
        "api-airforce" => list()
            .into_iter()
            .filter(|m| {
                (m["tier"] == "free" || m["id"].as_str().is_some_and(|id| id.ends_with(":free")))
                    && m["supports_chat"] == true
                    && matches!(m["media_type"].as_str(), None | Some("" | "chat" | "text"))
            })
            .collect(),
        _ => list(),
    }
}

fn row_id(m: &Value) -> Option<&str> {
    m.as_str().or_else(|| ["id", "slug", "model", "name"].iter().find_map(|k| m[*k].as_str())).map(str::trim).filter(|s| !s.is_empty())
}

fn non_chat_kind(m: &Value, id: &str) -> Option<&'static str> {
    const KINDS: [&str; 7] = ["image", "embedding", "stt", "tts", "video", "systemone", "imageToText"];
    let declared = m["kind"].as_str().or_else(|| m["type"].as_str());
    if let Some(kind) = KINDS.into_iter().find(|k| declared == Some(*k)) {
        return Some(kind);
    }
    let id = id.to_ascii_lowercase();
    let gpt = id.starts_with("gpt-");
    if id.contains("embed") {
        Some("embedding")
    } else if id.starts_with("whisper") || (gpt && id.contains("-transcribe")) {
        Some("stt")
    } else if id.starts_with("tts-") || (gpt && id.contains("-tts")) {
        Some("tts")
    } else if ["gpt-image", "dall-e", "imagen-", "flux-"].iter().any(|p| id.starts_with(p))
        || id.ends_with("-image")
        || id.ends_with("-image-preview")
    {
        Some("image")
    } else {
        None
    }
}

const FIELDS: [&str; 19] = [
    "upstreamModelId", "quotaFamily", "contextLength", "maxOutputTokens", "rateMultiplier", "description", "isVL",
    "isReasoning", "provider", "contextLengthInMaxMode", "supportsTools", "supportsImages", "supportsThinking",
    "supportsDisablingThinking", "supportsFastMode", "supportsServerSideCompaction", "supportedEffortLevels",
    "supportsStreamingTools", "supportsParallelToolCalls",
];

/// One clean row per model, with gaps filled from the local capability tables.
fn normalize(provider: &str, rows: &[Value]) -> Vec<Value> {
    let known: HashMap<&str, &crate::providers::Model> = crate::providers::all()
        .iter()
        .find(|p| p.id == provider)
        .map(|p| p.models.iter().map(|m| (m.id.as_str(), m)).collect())
        .unwrap_or_default();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for m in rows {
        let Some(id) = row_id(m) else { continue };
        let id = id.strip_prefix(&format!("{provider}/")).filter(|_| prefixes_ids(provider)).unwrap_or(id);
        if ["isDisabled", "disabled", "hidden"].iter().any(|k| m[*k] == true) || id.chars().any(char::is_control) {
            continue;
        }
        let original = known.get(id);
        let kind = original
            .and_then(|o| o.metadata.get("kind").or_else(|| o.metadata.get("type")))
            .and_then(Value::as_str)
            .or_else(|| non_chat_kind(m, id));
        let lower = id.to_ascii_lowercase();
        let not_a_model = (kind.is_none()
            && (m["architecture"]["output_modalities"].as_array().is_some_and(|o| !o.iter().any(|v| v == "text"))
                || matches!(m["type"].as_str(), Some("rerank" | "moderation" | "audio" | "realtime" | "fine-tuning"))))
            || (original.is_none()
                && (["omni-moderation", "text-moderation", "sora-"].iter().any(|p| lower.starts_with(p))
                    || (lower.starts_with("gpt-") && lower.contains("-realtime"))));
        if not_a_model || !seen.insert(id.to_owned()) {
            continue;
        }
        let name = ["display_name", "displayName", "name"]
            .iter()
            .find_map(|k| text(m, k))
            .or_else(|| original.and_then(|o| o.name.as_deref()))
            .unwrap_or(id);
        let mut model = Map::from_iter([("id".to_owned(), json!(id)), ("name".to_owned(), json!(name))]);
        if m["isFree"] == true {
            model.insert("isFree".into(), json!(true));
        }
        if let Some(kind) = kind {
            model.insert("kind".into(), json!(kind));
        }
        for key in FIELDS {
            let v = &m[key];
            if v.is_string() || v.is_number() || v.is_boolean() || (key == "supportedEffortLevels" && v.is_array()) {
                model.insert(key.into(), v.clone());
            }
        }
        if provider == "nous" {
            model.insert("upstreamModelId".into(), json!(id));
        }
        if matches!(provider, "kiro" | "kimchi" | "grok-cli") && m["capabilities"].is_object() {
            model.insert("capabilities".into(), m["capabilities"].clone());
        }
        if provider == "zed" && m["supportsTools"] == true {
            model.insert("capabilities".into(), json!({ "tools": true }));
        }

        let caps = get_capabilities_for_model(Some(provider), id, Some(provider));
        let size = |candidates: [&Value; 4]| candidates.into_iter().find_map(|v| v.as_u64().filter(|n| *n > 0));
        let context = size([&m["contextLength"], &m["context_length"], &m["context_window"], &m["maxInputTokens"]])
            .or_else(|| m["limit"]["context"].as_u64().filter(|n| *n > 0));
        model.insert("contextLength".into(), json!(context.unwrap_or(caps.context_window)));
        model.remove("maxOutputTokens");
        let output = size([&m["maxOutputTokens"], &m["max_output_tokens"], &m["top_provider"]["max_completion_tokens"], &m["limit"]["output"]])
            .or_else(|| (provider == "minimax").then_some(caps.max_output));
        if let Some(output) = output {
            model.insert("maxOutputTokens".into(), json!(output));
        }
        let flag = |keys: &[&str], fallback: bool| keys.iter().find_map(|k| m[*k].as_bool()).unwrap_or(fallback);
        model.insert("isVL".into(), json!(flag(&["isVL", "supportsImages"], caps.vision)));
        model.insert("isReasoning".into(), json!(flag(&["isReasoning", "supportsThinking", "supportsReasoning"], caps.reasoning)));
        if let Some(levels) = thinking_levels(provider, id, &caps).filter(|l| !l.is_empty()) {
            model.insert("thinking_levels".into(), json!(levels));
        }
        out.push(Value::Object(model));
    }
    out
}

/// These providers return ids that carry their own name; they are stored without it.
pub fn prefixes_ids(provider: &str) -> bool {
    matches!(provider, "nous" | "qoder" | "qoder-cn")
}

async fn fetch_json(req: reqwest::RequestBuilder) -> Result<Value, Failure> {
    let response = req.timeout(Duration::from_secs(15)).send().await?;
    let status = response.status();
    if status == reqwest::StatusCode::UNAUTHORIZED {
        return Err(Failure::Unauthorized);
    }
    if !status.is_success() {
        return Err(Failure::Other(format!("Failed to fetch models: {}", status.as_u16())));
    }
    serde_json::from_slice(&response.bytes().await?).map_err(|_| Failure::Other("Invalid models response".into()))
}

/// `{models, routable?, metadata?}` for one account.
async fn discover(db: &PgPool, conn: &Value) -> Result<Value, Failure> {
    let provider = conn["provider"].as_str().unwrap_or("");
    let client = client_for(db, conn).await?;
    let mut entry = json!({});
    let rows = if provider.starts_with("codebuddy-") {
        let (rows, metadata) = codebuddy_models::parse(provider, &fetch_json(codebuddy_models::request(&client, conn)).await?);
        entry["metadata"] = json!(metadata);
        rows
    } else if let Some(req) = request(&client, conn) {
        #[cfg(test)]
        let req = tests::redirect(provider, &client, req)?;
        parse_rows(provider, &fetch_json(req).await?)
    } else {
        if provider.starts_with("qoder")
            && let Some(routable) = crate::api::routes::mgmt_providers::live_models(provider, conn, false).await
        {
            entry["routable"] = routable.iter().filter_map(row_id).map(|id| id.trim_start_matches(&format!("{provider}/")).to_owned()).collect();
        }
        crate::api::routes::mgmt_providers::live_models(provider, conn, true).await.unwrap_or_default()
    };
    let models = normalize(provider, &rows);
    if models.is_empty() {
        return Err(Failure::Other("Provider returned no models.".into()));
    }
    entry["models"] = json!(models);
    Ok(entry)
}

/// Runs discovery with one account. `Err((message, true))` means no account could be used.
async fn refresh(db: &PgPool, provider: &str) -> Result<Value, (String, bool)> {
    let accounts = accounts(db, provider).await.map_err(|_| ("Could not load accounts.".to_owned(), true))?;
    let last_failed = with_health(provider, |h| h.last_failed.clone());
    let conn = select_account(&accounts, last_failed.as_deref())
        .ok_or_else(|| ("No available account for model sync.".to_owned(), true))?;
    let id = conn["id"].as_str().unwrap_or("").to_owned();
    with_health(provider, |h| h.last_failed = Some(id.clone()));

    let _slot = SLOTS.acquire().await;
    let mut result = discover(db, conn).await;
    let mut conn = conn.clone();
    if matches!(result, Err(Failure::Unauthorized))
        && text(&conn, "apiKey").is_none()
        && text(&conn, "refreshToken").is_some()
        && REFRESHABLE.contains(&provider)
        && let Ok(fresh) = crate::oauth::force_refresh(db, &id).await
    {
        conn["accessToken"] = fresh.data["accessToken"].clone();
        result = discover(db, &conn).await;
    }
    let mut entry = result.map_err(|e| match e {
        Failure::Unauthorized => ("Failed to fetch models: 401".to_owned(), false),
        Failure::Other(message) => (message, false),
    })?;
    entry["provider"] = json!(provider);
    entry["syncedAt"] = json!(chrono::Utc::now().timestamp_millis());
    match save(db, &conn, &entry).await {
        Ok(true) => Ok(entry),
        Ok(false) => Err(("Connection changed.".into(), true)),
        Err(_) => {
            entry["unsaved"] = json!(true);
            entry["warning"] = json!("Could not save models.");
            Ok(entry)
        }
    }
}

/// The provider's model list: the saved one while it is fresh, otherwise a new sync.
/// Concurrent callers for one provider share a single upstream request.
pub async fn provider_catalog(db: &PgPool, provider: &str, force: bool) -> Value {
    let asked = chrono::Utc::now().timestamp_millis();
    let lock = LOCKS.lock().unwrap_or_else(|e| e.into_inner()).entry(provider.to_owned()).or_default().clone();
    let _guard = lock.lock().await;

    let previous = saved_catalog(db, provider).await;
    let synced = previous.as_ref().and_then(|p| p["syncedAt"].as_i64()).unwrap_or(0);
    let waiting = with_health(provider, |h| h.retry_after) > now();
    let fresh = synced / 1000 + SYNC_SECS > now();
    if synced >= asked || (!force && (fresh || waiting)) {
        return previous.unwrap_or_else(|| json!({ "models": [], "warning": "Previous sync failed. Use Refresh to retry." }));
    }
    match refresh(db, provider).await {
        Ok(entry) => {
            with_health(provider, |h| (h.retry_after, h.last_failed) = (0, None));
            if let Some(metadata) = entry["metadata"].as_array() {
                codebuddy_models::restore(provider, metadata);
            }
            entry
        }
        Err((message, unavailable)) => {
            tracing::warn!("model sync for {provider} failed: {message}");
            with_health(provider, |h| h.retry_after = now() + if unavailable { SCAN_SECS as i64 } else { RETRY_SECS });
            match previous {
                Some(mut p) => {
                    p["warning"] = json!("Could not sync models. Showing the last saved list.");
                    p
                }
                None => json!({ "models": [], "warning": message }),
            }
        }
    }
}

/// Saved rows plus the local entries a provider never lists: media models and routing variants.
pub fn merged_models(provider: &str, entry: &Value) -> Vec<Value> {
    let mut models = entry["models"].as_array().cloned().unwrap_or_default();
    let mut ids: HashSet<String> = models.iter().filter_map(|m| m["id"].as_str().map(str::to_owned)).collect();
    for id in entry["routable"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        if ids.insert(id.to_owned()) {
            models.push(json!({ "id": id }));
        }
    }
    if models.is_empty() {
        return models;
    }
    let live = ids.clone();
    for m in crate::providers::all().iter().find(|p| p.id == provider).into_iter().flat_map(|p| &p.models) {
        let media = m.metadata.get("kind").or_else(|| m.metadata.get("type")).and_then(Value::as_str).is_some_and(|k| k != "llm");
        let base = m.metadata.get("upstreamModelId").and_then(Value::as_str).or_else(|| m.id.strip_suffix("[1m]"));
        if (media || base.is_some_and(|b| live.contains(b))) && ids.insert(m.id.clone()) {
            let mut row = Map::from_iter(m.metadata.clone());
            row.insert("id".into(), json!(m.id));
            row.insert("name".into(), json!(m.name.as_deref().unwrap_or(&m.id)));
            models.push(Value::Object(row));
        }
    }
    models
}

/// Saved lists for every active provider, keyed by provider id.
pub async fn live_models_by_provider(db: &PgPool) -> Map<String, Value> {
    let mut out = Map::new();
    for provider in active_providers(db).await.unwrap_or_default().into_keys() {
        if let Some(entry) = saved_catalog(db, &provider).await {
            let models = merged_models(&provider, &entry);
            out.insert(provider, json!(models));
        }
    }
    out
}

// ---- schedule ----

async fn active_providers(db: &PgPool) -> sqlx::Result<HashMap<String, Vec<String>>> {
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT provider, id FROM providerConnections WHERE isActive = 1 ORDER BY id").fetch_all(db).await?;
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    for (provider, id) in rows.into_iter().filter(|(p, _)| supports_live_catalog(p)) {
        out.entry(provider).or_default().push(id);
    }
    Ok(out)
}

async fn scan(db: &PgPool) -> sqlx::Result<()> {
    let active = active_providers(db).await?;
    HEALTH.lock().unwrap_or_else(|e| e.into_inner()).retain(|p, _| active.contains_key(p));
    for (provider, ids) in active {
        // Added, removed or re-enabled accounts can see different models, so do not wait six hours.
        let changed = with_health(&provider, |h| {
            let changed = !h.accounts.is_empty() && h.accounts != ids;
            if changed {
                (h.retry_after, h.last_failed) = (0, None);
            }
            h.accounts = ids;
            changed
        });
        let db = db.clone();
        tokio::spawn(async move { provider_catalog(&db, &provider, changed).await });
    }
    Ok(())
}

/// Starts the scheduler once. `PROVIDER_MODEL_SYNC=off` keeps discovery on request only.
pub fn start(db: PgPool) {
    if std::env::var("PROVIDER_MODEL_SYNC").is_ok_and(|v| v.eq_ignore_ascii_case("off")) || STARTED.set(()).is_err() {
        return;
    }
    tokio::spawn(async move {
        for provider in ["codebuddy-cn", "codebuddy-intl"] {
            if let Some(metadata) = saved_catalog(&db, provider).await.and_then(|e| e["metadata"].as_array().cloned()) {
                codebuddy_models::restore(provider, &metadata);
            }
        }
        loop {
            if let Err(e) = scan(&db).await {
                tracing::warn!("model sync scan failed: {e}");
            }
            tokio::time::sleep(Duration::from_secs(SCAN_SECS)).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::{Router, http::HeaderMap, routing::get};

    use super::*;

    static MOCKS: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Default::default);

    /// Tests never reach a real provider: requests go to a registered mock or fail.
    pub(super) fn redirect(provider: &str, client: &reqwest::Client, req: reqwest::RequestBuilder) -> Result<reqwest::RequestBuilder, Failure> {
        let url = MOCKS.lock().unwrap().get(provider).cloned().ok_or_else(|| Failure::Other("offline".into()))?;
        let headers = req.build()?.headers().clone();
        Ok(client.get(url).headers(headers))
    }

    async fn pool() -> PgPool {
        crate::db::test_pool().await
    }

    async fn add(db: &PgPool, id: &str, provider: &str, priority: i64, data: Value) {
        sqlx::query("INSERT INTO providerConnections(id,provider,authType,name,priority,isActive,data,createdAt,updatedAt) VALUES($1,$2,'apikey',$1,$3,1,$4,'t','t')")
            .bind(id)
            .bind(provider)
            .bind(priority)
            .bind(data.to_string())
            .execute(db)
            .await
            .unwrap();
    }

    #[test]
    fn account_choice_skips_unusable_and_rotates_after_failure() {
        let accounts = [
            json!({"id":"locked","apiKey":"k","testStatus":"active","modelLock_x":"2099-01-01T00:00:00Z"}),
            json!({"id":"expired","accessToken":"t","expiresAt":"2000-01-01T00:00:00Z"}),
            json!({"id":"bad","apiKey":"k","testStatus":"error"}),
            json!({"id":"unknown","apiKey":"k"}),
            json!({"id":"good","apiKey":"k","testStatus":"active"}),
        ];
        let pick = |last| select_account(&accounts, last).map(|c| c["id"].as_str().unwrap());
        assert_eq!(pick(None), Some("good"));
        assert_eq!(pick(Some("good")), Some("unknown"));
        assert_eq!(pick(Some("unknown")), Some("good"));
        assert_eq!(select_account(&accounts[..3], None), None);
    }

    #[test]
    fn rows_are_cleaned_and_filled() {
        let rows = parse_rows("openai", &json!({"data":[
            {"id":"gpt-6-sol"}, {"id":"gpt-6-sol"}, {"id":"text-embedding-9"}, {"id":"gpt-9-realtime"},
            {"id":"omni-moderation-latest"}, {"id":"off","disabled":true}, {"id":"new-model","context_length":1234},
        ]}));
        let models = normalize("openai", &rows);
        let ids: Vec<_> = models.iter().map(|m| m["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["gpt-6-sol", "text-embedding-9", "new-model"]);
        assert_eq!(models[1]["kind"], "embedding");
        assert_eq!(models[2]["contextLength"], 1234);
        assert_eq!(models[0]["isReasoning"], true);
        assert!(models[0]["thinking_levels"].is_array());
    }

    #[test]
    fn provider_specific_lists_parse() {
        let ids = |p: &str, v: Value| normalize(p, &parse_rows(p, &v)).iter().map(|m| m["id"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
        assert_eq!(ids("codex", json!({"models":[{"slug":"gpt-7"},{"slug":"secret","visibility":"hide"}]})), ["gpt-7", "gpt-7-review"]);
        assert_eq!(ids("antigravity", json!({"models":{"a":{},"tab_x":{},"b":{"isInternal":true}}})), ["a"]);
        assert_eq!(ids("gemini", json!({"models":[{"name":"models/g"},{"name":"models/e","supportedGenerationMethods":["countTokens"]}]})), ["g"]);
        assert_eq!(ids("commandcode", json!({"data":[{"id":"v/m","display":{"label":"M"}},{"id":"h","hidden":true}]})), ["v/m"]);
        assert_eq!(ids("minimax-code", json!({"data":{"providers":[{"providerId":"minimax","config":{"models":{"M9":{"limit":{"context":5}}}}}]}})), ["M9"]);
    }

    #[test]
    fn merged_list_keeps_media_and_routing_variants() {
        let merged = merged_models("codex", &json!({"models":[{"id":"gpt-6-sol"}]}));
        let has = |id: &str| merged.iter().any(|m| m["id"] == id);
        assert!(has("gpt-6-sol") && has("gpt-6-sol[1m]") && has("gpt-image-2"));
        assert!(!has("gpt-6-luna") && !has("gpt-6-luna[1m]"));
        assert!(merged_models("codex", &json!({"models":[]})).is_empty());
    }

    #[tokio::test]
    async fn one_request_per_refresh_then_saved_list_survives_failure() {
        static HITS: AtomicUsize = AtomicUsize::new(0);
        let app = Router::new().route(
            "/ok",
            get(|headers: HeaderMap| async move {
                HITS.fetch_add(1, Ordering::SeqCst);
                assert_eq!(headers["authorization"], "Bearer first");
                r#"{"data":[{"id":"llama-live"}]}"#
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        MOCKS.lock().unwrap().insert("groq".into(), format!("{base}/ok"));

        let db = pool().await;
        add(&db, "sync-1", "groq", 1, json!({"apiKey":"first"})).await;
        add(&db, "sync-2", "groq", 2, json!({"apiKey":"second"})).await;
        let (a, b) = tokio::join!(provider_catalog(&db, "groq", false), provider_catalog(&db, "groq", false));
        assert_eq!(a["models"][0]["id"], "llama-live");
        assert_eq!(a["models"], b["models"]);
        assert_eq!(HITS.load(Ordering::SeqCst), 1);

        MOCKS.lock().unwrap().insert("groq".into(), format!("{base}/missing"));
        let kept = provider_catalog(&db, "groq", true).await;
        assert_eq!(kept["models"][0]["id"], "llama-live");
        assert!(kept["warning"].is_string());
        assert_eq!(live_models_by_provider(&db).await["groq"][0]["id"], "llama-live");
    }

    #[tokio::test]
    async fn list_is_not_saved_after_the_key_changes() {
        let db = pool().await;
        add(&db, "sync-3", "mistral", 1, json!({"apiKey":"new"})).await;
        let entry = json!({"provider":"mistral","models":[{"id":"m"}]});
        assert!(!save(&db, &json!({"id":"sync-3","provider":"mistral","apiKey":"old"}), &entry).await.unwrap());
        assert!(saved_catalog(&db, "mistral").await.is_none());
        assert!(save(&db, &json!({"id":"sync-3","provider":"mistral","apiKey":"new"}), &entry).await.unwrap());
        assert!(saved_catalog(&db, "mistral").await.is_some());
    }
}
