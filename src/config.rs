// Ported from open-sse/config/runtimeConfig.js and lib/dataDir.js.

pub const DEFAULT_PORT: u16 = 20127;
pub const DEFAULT_HOST: &str = "127.0.0.1";
pub const DEFAULT_MAX_TOKENS: u32 = 64_000;
pub const DEFAULT_MIN_TOKENS: u32 = 32_000;
pub const TOKEN_SAVER_HEADER: &str = "x-9router-token-saver";

// Timeouts in ms (same defaults as runtimeConfig.js).
pub const STREAM_STALL_TIMEOUT_MS: u64 = 360 * 1000;
pub const STREAM_FIRST_CHUNK_TIMEOUT_MS: u64 = 200 * 1000;
pub const EMPTY_PEEK_DEADLINE_MS: u64 = 45 * 1000;
pub const COMBO_FIRST_RESPONSE_TIMEOUT_MS: u64 = 60 * 1000;
pub const COMBO_FIRST_RESPONSE_GRACE_MS: u64 = 5 * 60 * 1000;
pub const FETCH_CONNECT_TIMEOUT_MS: u64 = 60 * 1000;
pub const TOTAL_REQUEST_TIMEOUT_MS: u64 = 30 * 60 * 1000;
pub const DEFAULT_KEEPALIVE_TIMEOUT_MS: u64 = 4 * 1000;
pub const DEFAULT_RESPONSES_JSON_IDLE_TIMEOUT_MS: u64 = 120 * 1000;
pub const DEFAULT_CLAUDE_TLS_POOL_IDLE_TIMEOUT_MS: u64 = 90 * 1000;

/// Cap idle socket reuse (`FETCH_KEEPALIVE_TIMEOUT_MS`, default 4s) to reduce dead keep-alive hits.
pub fn fetch_keepalive_timeout_ms() -> u64 {
    std::env::var("FETCH_KEEPALIVE_TIMEOUT_MS")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(DEFAULT_KEEPALIVE_TIMEOUT_MS)
}

/// Replay replayable requests once on a fresh socket after a stale-socket failure (`FETCH_FRESH_RETRY`, default on).
pub fn is_fresh_socket_replay_enabled() -> bool {
    !matches!(
        std::env::var("FETCH_FRESH_RETRY")
            .ok()
            .map(|s| s.trim().to_ascii_lowercase())
            .as_deref(),
        Some("off" | "0" | "false" | "no")
    )
}

/// Idle timeout per chunk when buffering `/v1/responses` SSE for non-stream JSON replies.
pub fn responses_json_idle_timeout_ms() -> u64 {
    std::env::var("RESPONSES_JSON_IDLE_TIMEOUT_MS")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(DEFAULT_RESPONSES_JSON_IDLE_TIMEOUT_MS)
}

/// Pool idle timeout for first-party Anthropic HTTP/1.1 requests.
pub fn claude_tls_pool_idle_timeout_ms() -> u64 {
    std::env::var("CLAUDE_TLS_POOL_IDLE_TIMEOUT_MS")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(DEFAULT_CLAUDE_TLS_POOL_IDLE_TIMEOUT_MS)
}

/// MiniMax Code gateways can delay response headers until generation has finished.
pub fn minimax_code_response_headers_timeout_ms() -> u64 {
    std::env::var("MINIMAX_CODE_RESPONSE_HEADERS_TIMEOUT_MS")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(FETCH_CONNECT_TIMEOUT_MS)
}

/// First SSE chunk timeout for Antigravity streaming responses.
pub fn antigravity_stream_readiness_timeout_ms() -> u64 {
    std::env::var("ANTIGRAVITY_STREAM_READINESS_TIMEOUT_MS")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(STREAM_FIRST_CHUNK_TIMEOUT_MS)
}

/// Bind host: `HOST` env, else loopback. Set `HOST=0.0.0.0` to expose on the network.
pub fn host() -> String {
    std::env::var("HOST")
        .ok()
        .map(|h| h.trim().to_owned())
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| DEFAULT_HOST.to_owned())
}

/// Listen port: `PORT` env, else 20127.
pub fn port() -> u16 {
    std::env::var("PORT")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(DEFAULT_PORT)
}
