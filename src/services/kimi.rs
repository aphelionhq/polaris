//! Moonshot AI (Kimi) platform vs Kimi Code API-key routing helpers.

pub const KIMI_CODE_API_KEY_PREFIX: &str = "sk-kimi-";
pub const KIMI_PLATFORM_BASE_URL: &str = "https://api.moonshot.ai";
pub const KIMI_PLATFORM_MODELS_URL: &str = "https://api.moonshot.ai/v1/models";
pub const KIMI_VALIDATION_MODEL: &str = "kimi-latest";

pub fn is_kimi_platform_api_key(api_key: &str) -> bool {
    !api_key.is_empty() && !api_key.starts_with(KIMI_CODE_API_KEY_PREFIX)
}

pub fn kimi_platform_endpoint(format: &str) -> Option<&'static str> {
    match format {
        "openai" => Some("https://api.moonshot.ai/v1/chat/completions"),
        "claude" => Some("https://api.moonshot.ai/anthropic/v1/messages"),
        "openai-responses" => Some("https://api.moonshot.ai/v1/responses"),
        _ => None,
    }
}

pub fn is_kimi_api_key_accepted(status: u16) -> bool {
    status != 401 && status != 403
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_platform_keys_from_kimi_code_keys() {
        assert!(!is_kimi_platform_api_key(""));
        assert!(!is_kimi_platform_api_key("sk-kimi-abc123"));
        assert!(is_kimi_platform_api_key("sk-moonshot-xyz"));
    }

    #[test]
    fn maps_platform_endpoints_by_format() {
        assert_eq!(
            kimi_platform_endpoint("claude"),
            Some("https://api.moonshot.ai/anthropic/v1/messages")
        );
        assert_eq!(
            kimi_platform_endpoint("openai"),
            Some("https://api.moonshot.ai/v1/chat/completions")
        );
        assert_eq!(
            kimi_platform_endpoint("openai-responses"),
            Some("https://api.moonshot.ai/v1/responses")
        );
        assert_eq!(kimi_platform_endpoint("gemini"), None);
    }

    #[test]
    fn accepts_non_auth_failure_statuses() {
        assert!(is_kimi_api_key_accepted(200));
        assert!(is_kimi_api_key_accepted(400));
        assert!(is_kimi_api_key_accepted(429));
        assert!(!is_kimi_api_key_accepted(401));
        assert!(!is_kimi_api_key_accepted(403));
    }
}
