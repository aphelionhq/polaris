// Port of 9router-pro open-sse/providers/pricing.js. Rates are $/1M tokens.
// Lookup order (first match wins): PROVIDER_PRICING, free namespaces ($0),
// MODEL_PRICING (vendor prefix stripped), PATTERN_PRICING (glob).
// Tables are generated from the upstream module; regenerate, don't hand-edit.

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LongContextPrice {
    pub threshold: i64,
    pub input: f64,
    pub output: f64,
    pub cached: Option<f64>,
    pub reasoning: Option<f64>,
    pub cache_creation: Option<f64>,
    pub cache_creation_1h: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Price {
    pub input: f64,
    pub output: f64,
    pub cached: Option<f64>,
    pub reasoning: Option<f64>,
    pub cache_creation: Option<f64>,
    pub cache_creation_1h: Option<f64>,
    pub long_context: Option<LongContextPrice>,
}

pub const FREE_MODEL_NAMESPACES: &[&str] = &["cline-free/"];
pub const ZERO_PRICING: Price = Price { input: 0.0, output: 0.0, cached: Some(0.0), reasoning: Some(0.0), cache_creation: Some(0.0), cache_creation_1h: None, long_context: None };

pub static MODEL_PRICING: &[(&str, Price)] = &[
    ("claude-opus-4-6", Price { input: 5.0, output: 25.0, cached: Some(0.5), reasoning: Some(25.0), cache_creation: Some(6.25), cache_creation_1h: None, long_context: None }),
    ("claude-opus-4-5-20251101", Price { input: 5.0, output: 25.0, cached: Some(0.5), reasoning: Some(25.0), cache_creation: Some(6.25), cache_creation_1h: None, long_context: None }),
    ("claude-sonnet-4-6", Price { input: 3.0, output: 15.0, cached: Some(0.3), reasoning: Some(15.0), cache_creation: Some(3.75), cache_creation_1h: None, long_context: None }),
    ("claude-sonnet-4-5-20250929", Price { input: 3.0, output: 15.0, cached: Some(0.3), reasoning: Some(15.0), cache_creation: Some(3.75), cache_creation_1h: None, long_context: None }),
    ("claude-haiku-4-5-20251001", Price { input: 1.0, output: 5.0, cached: Some(0.1), reasoning: Some(5.0), cache_creation: Some(1.25), cache_creation_1h: None, long_context: None }),
    ("claude-sonnet-4-20250514", Price { input: 3.0, output: 15.0, cached: Some(1.5), reasoning: Some(15.0), cache_creation: Some(3.0), cache_creation_1h: None, long_context: None }),
    ("claude-opus-4-20250514", Price { input: 15.0, output: 25.0, cached: Some(7.5), reasoning: Some(112.5), cache_creation: Some(15.0), cache_creation_1h: None, long_context: None }),
    ("claude-3-5-sonnet-20241022", Price { input: 3.0, output: 15.0, cached: Some(1.5), reasoning: Some(15.0), cache_creation: Some(3.0), cache_creation_1h: None, long_context: None }),
    ("claude-haiku-4.5", Price { input: 0.5, output: 2.5, cached: Some(0.05), reasoning: Some(3.75), cache_creation: Some(0.5), cache_creation_1h: None, long_context: None }),
    ("claude-opus-4.1", Price { input: 5.0, output: 25.0, cached: Some(0.5), reasoning: Some(37.5), cache_creation: Some(5.0), cache_creation_1h: None, long_context: None }),
    ("claude-opus-4.5", Price { input: 5.0, output: 25.0, cached: Some(0.5), reasoning: Some(37.5), cache_creation: Some(5.0), cache_creation_1h: None, long_context: None }),
    ("claude-opus-4.6", Price { input: 5.0, output: 25.0, cached: Some(0.5), reasoning: Some(37.5), cache_creation: Some(5.0), cache_creation_1h: None, long_context: None }),
    ("claude-sonnet-4", Price { input: 3.0, output: 15.0, cached: Some(0.3), reasoning: Some(22.5), cache_creation: Some(3.0), cache_creation_1h: None, long_context: None }),
    ("claude-sonnet-4.5", Price { input: 3.0, output: 15.0, cached: Some(0.3), reasoning: Some(22.5), cache_creation: Some(3.0), cache_creation_1h: None, long_context: None }),
    ("claude-sonnet-4.6", Price { input: 3.0, output: 15.0, cached: Some(0.3), reasoning: Some(22.5), cache_creation: Some(3.0), cache_creation_1h: None, long_context: None }),
    ("claude-opus-4-5-thinking", Price { input: 5.0, output: 25.0, cached: Some(0.5), reasoning: Some(37.5), cache_creation: Some(5.0), cache_creation_1h: None, long_context: None }),
    ("claude-opus-4-6-thinking", Price { input: 5.0, output: 25.0, cached: Some(0.5), reasoning: Some(37.5), cache_creation: Some(5.0), cache_creation_1h: None, long_context: None }),
    ("claude-opus-5-5-thinking", Price { input: 4.0, output: 20.0, cached: Some(0.2), reasoning: Some(20.0), cache_creation: Some(5.0), cache_creation_1h: None, long_context: None }),
    ("claude-opus-5-6", Price { input: 4.0, output: 20.0, cached: Some(0.2), reasoning: Some(20.0), cache_creation: Some(5.0), cache_creation_1h: None, long_context: None }),
    ("claude-opus-5-5", Price { input: 4.0, output: 20.0, cached: Some(0.2), reasoning: Some(20.0), cache_creation: Some(5.0), cache_creation_1h: None, long_context: None }),
    ("claude-opus-5-5-max", Price { input: 4.0, output: 20.0, cached: Some(0.2), reasoning: Some(20.0), cache_creation: Some(5.0), cache_creation_1h: None, long_context: None }),
    ("claude-opus-5-5-high", Price { input: 4.0, output: 20.0, cached: Some(0.2), reasoning: Some(20.0), cache_creation: Some(5.0), cache_creation_1h: None, long_context: None }),
    ("claude-opus-5-5-medium", Price { input: 4.0, output: 20.0, cached: Some(0.2), reasoning: Some(20.0), cache_creation: Some(5.0), cache_creation_1h: None, long_context: None }),
    ("claude-opus-5-5-low", Price { input: 4.0, output: 20.0, cached: Some(0.2), reasoning: Some(20.0), cache_creation: Some(5.0), cache_creation_1h: None, long_context: None }),
    ("claude-opus-5", Price { input: 5.0, output: 25.0, cached: Some(0.5), reasoning: Some(25.0), cache_creation: Some(6.25), cache_creation_1h: None, long_context: None }),
    ("claude-opus-4-8", Price { input: 5.0, output: 25.0, cached: Some(0.5), reasoning: Some(25.0), cache_creation: Some(6.25), cache_creation_1h: None, long_context: None }),
    ("claude-opus-4-7", Price { input: 5.0, output: 25.0, cached: Some(0.5), reasoning: Some(25.0), cache_creation: Some(6.25), cache_creation_1h: None, long_context: None }),
    ("claude-mythos-5-2", Price { input: 8.0, output: 40.0, cached: Some(0.2), reasoning: Some(40.0), cache_creation: Some(10.0), cache_creation_1h: None, long_context: None }),
    ("claude-mythos-5-1", Price { input: 10.0, output: 50.0, cached: Some(0.25), reasoning: Some(50.0), cache_creation: Some(12.5), cache_creation_1h: None, long_context: None }),
    ("claude-mythos-5", Price { input: 10.0, output: 50.0, cached: Some(1.0), reasoning: Some(50.0), cache_creation: Some(12.5), cache_creation_1h: None, long_context: None }),
    ("claude-fable-5-2", Price { input: 8.0, output: 40.0, cached: Some(0.2), reasoning: Some(40.0), cache_creation: Some(10.0), cache_creation_1h: None, long_context: None }),
    ("claude-fable-5-1", Price { input: 10.0, output: 50.0, cached: Some(0.25), reasoning: Some(50.0), cache_creation: Some(12.5), cache_creation_1h: None, long_context: None }),
    ("claude-fable-5", Price { input: 10.0, output: 50.0, cached: Some(1.0), reasoning: Some(50.0), cache_creation: Some(12.5), cache_creation_1h: None, long_context: None }),
    ("claude-haiku-5-5", Price { input: 0.1, output: 0.5, cached: Some(0.01), reasoning: Some(0.5), cache_creation: Some(0.125), cache_creation_1h: None, long_context: Some(LongContextPrice { threshold: 100000, input: 0.5, output: 2.5, cached: Some(0.05), reasoning: Some(2.5), cache_creation: Some(0.625), cache_creation_1h: None }) }),
    ("claude-sonnet-5-6", Price { input: 2.0, output: 10.0, cached: Some(0.1), reasoning: Some(10.0), cache_creation: Some(2.5), cache_creation_1h: None, long_context: None }),
    ("claude-sonnet-5-5", Price { input: 2.0, output: 10.0, cached: Some(0.1), reasoning: Some(10.0), cache_creation: Some(2.5), cache_creation_1h: None, long_context: None }),
    ("claude-sonnet-5-5-thinking", Price { input: 2.0, output: 10.0, cached: Some(0.1), reasoning: Some(10.0), cache_creation: Some(2.5), cache_creation_1h: None, long_context: None }),
    ("claude-sonnet-5-5-max", Price { input: 2.0, output: 10.0, cached: Some(0.1), reasoning: Some(10.0), cache_creation: Some(2.5), cache_creation_1h: None, long_context: None }),
    ("claude-sonnet-5-5-high", Price { input: 2.0, output: 10.0, cached: Some(0.1), reasoning: Some(10.0), cache_creation: Some(2.5), cache_creation_1h: None, long_context: None }),
    ("claude-sonnet-5-5-medium", Price { input: 2.0, output: 10.0, cached: Some(0.1), reasoning: Some(10.0), cache_creation: Some(2.5), cache_creation_1h: None, long_context: None }),
    ("claude-sonnet-5-5-low", Price { input: 2.0, output: 10.0, cached: Some(0.1), reasoning: Some(10.0), cache_creation: Some(2.5), cache_creation_1h: None, long_context: None }),
    ("claude-sonnet-5", Price { input: 2.0, output: 10.0, cached: Some(0.2), reasoning: Some(10.0), cache_creation: Some(2.5), cache_creation_1h: None, long_context: None }),
    ("gpt-3.5-turbo", Price { input: 0.5, output: 1.5, cached: Some(0.25), reasoning: Some(2.25), cache_creation: Some(0.5), cache_creation_1h: None, long_context: None }),
    ("gpt-4", Price { input: 2.5, output: 10.0, cached: Some(1.25), reasoning: Some(15.0), cache_creation: Some(2.5), cache_creation_1h: None, long_context: None }),
    ("gpt-4-turbo", Price { input: 10.0, output: 30.0, cached: Some(5.0), reasoning: Some(45.0), cache_creation: Some(10.0), cache_creation_1h: None, long_context: None }),
    ("gpt-4o", Price { input: 2.5, output: 10.0, cached: Some(1.25), reasoning: Some(15.0), cache_creation: Some(2.5), cache_creation_1h: None, long_context: None }),
    ("gpt-4o-mini", Price { input: 0.15, output: 0.6, cached: Some(0.075), reasoning: Some(0.9), cache_creation: Some(0.15), cache_creation_1h: None, long_context: None }),
    ("gpt-4.1", Price { input: 2.5, output: 10.0, cached: Some(1.25), reasoning: Some(15.0), cache_creation: Some(2.5), cache_creation_1h: None, long_context: None }),
    ("gpt-5", Price { input: 1.25, output: 10.0, cached: Some(0.625), reasoning: Some(10.0), cache_creation: Some(1.25), cache_creation_1h: None, long_context: None }),
    ("gpt-5-mini", Price { input: 0.25, output: 2.0, cached: Some(0.125), reasoning: Some(2.0), cache_creation: Some(0.25), cache_creation_1h: None, long_context: None }),
    ("gpt-5-codex", Price { input: 1.25, output: 10.0, cached: Some(0.625), reasoning: Some(10.0), cache_creation: Some(1.25), cache_creation_1h: None, long_context: None }),
    ("gpt-5.1", Price { input: 1.25, output: 10.0, cached: Some(0.625), reasoning: Some(10.0), cache_creation: Some(1.25), cache_creation_1h: None, long_context: None }),
    ("gpt-5.1-codex", Price { input: 1.25, output: 10.0, cached: Some(0.625), reasoning: Some(10.0), cache_creation: Some(1.25), cache_creation_1h: None, long_context: None }),
    ("gpt-5.1-codex-mini", Price { input: 1.5, output: 6.0, cached: Some(0.75), reasoning: Some(9.0), cache_creation: Some(1.5), cache_creation_1h: None, long_context: None }),
    ("gpt-5.1-codex-mini-high", Price { input: 2.0, output: 8.0, cached: Some(1.0), reasoning: Some(12.0), cache_creation: Some(2.0), cache_creation_1h: None, long_context: None }),
    ("gpt-5.1-codex-max", Price { input: 8.0, output: 32.0, cached: Some(4.0), reasoning: Some(48.0), cache_creation: Some(8.0), cache_creation_1h: None, long_context: None }),
    ("gpt-5.2", Price { input: 1.75, output: 14.0, cached: Some(0.175), reasoning: Some(14.0), cache_creation: Some(1.75), cache_creation_1h: None, long_context: None }),
    ("gpt-5.2-codex", Price { input: 1.75, output: 14.0, cached: Some(0.175), reasoning: Some(14.0), cache_creation: Some(1.75), cache_creation_1h: None, long_context: None }),
    ("gpt-5.3-codex", Price { input: 1.75, output: 14.0, cached: Some(0.175), reasoning: Some(14.0), cache_creation: Some(1.75), cache_creation_1h: None, long_context: None }),
    ("gpt-5.3-codex-spark", Price { input: 3.0, output: 12.0, cached: Some(0.3), reasoning: Some(12.0), cache_creation: Some(3.0), cache_creation_1h: None, long_context: None }),
    ("gpt-5.6", Price { input: 2.5, output: 15.0, cached: Some(0.25), reasoning: Some(15.0), cache_creation: Some(2.5), cache_creation_1h: None, long_context: None }),
    ("gpt-5.6-luna", Price { input: 1.0, output: 6.0, cached: Some(0.1), reasoning: Some(6.0), cache_creation: Some(1.0), cache_creation_1h: None, long_context: None }),
    ("gpt-5.6-terra", Price { input: 2.5, output: 15.0, cached: Some(0.25), reasoning: Some(15.0), cache_creation: Some(2.5), cache_creation_1h: None, long_context: None }),
    ("gpt-5.6-sol", Price { input: 5.0, output: 30.0, cached: Some(0.5), reasoning: Some(30.0), cache_creation: Some(5.0), cache_creation_1h: None, long_context: None }),
    ("gpt-6-astra", Price { input: 10.0, output: 50.0, cached: Some(1.0), reasoning: Some(50.0), cache_creation: Some(12.5), cache_creation_1h: None, long_context: None }),
    ("gpt-6.1-sol", Price { input: 2.0, output: 10.0, cached: Some(0.1), reasoning: Some(10.0), cache_creation: Some(2.5), cache_creation_1h: None, long_context: None }),
    ("gpt-6.1-terra", Price { input: 1.0, output: 5.0, cached: Some(0.05), reasoning: Some(5.0), cache_creation: Some(1.25), cache_creation_1h: None, long_context: None }),
    ("gpt-6-sol", Price { input: 2.0, output: 10.0, cached: Some(0.2), reasoning: Some(10.0), cache_creation: Some(2.5), cache_creation_1h: None, long_context: None }),
    ("gpt-6-luna", Price { input: 0.1, output: 0.5, cached: Some(0.01), reasoning: Some(0.5), cache_creation: Some(0.125), cache_creation_1h: None, long_context: None }),
    ("gpt-6.3-astra", Price { input: 8.0, output: 40.0, cached: Some(0.4), reasoning: Some(40.0), cache_creation: Some(10.0), cache_creation_1h: None, long_context: Some(LongContextPrice { threshold: 272000, input: 16.0, output: 60.0, cached: Some(0.8), reasoning: Some(60.0), cache_creation: Some(20.0), cache_creation_1h: None }) }),
    ("gpt-6.2-astra", Price { input: 8.0, output: 40.0, cached: Some(0.4), reasoning: Some(40.0), cache_creation: Some(10.0), cache_creation_1h: None, long_context: Some(LongContextPrice { threshold: 272000, input: 16.0, output: 60.0, cached: Some(0.8), reasoning: Some(60.0), cache_creation: Some(20.0), cache_creation_1h: None }) }),
    ("gpt-6.2-sol", Price { input: 2.0, output: 10.0, cached: Some(0.1), reasoning: Some(10.0), cache_creation: Some(2.5), cache_creation_1h: None, long_context: Some(LongContextPrice { threshold: 272000, input: 4.0, output: 15.0, cached: Some(0.2), reasoning: Some(15.0), cache_creation: Some(5.0), cache_creation_1h: None }) }),
    ("o1", Price { input: 15.0, output: 60.0, cached: Some(7.5), reasoning: Some(90.0), cache_creation: Some(15.0), cache_creation_1h: None, long_context: None }),
    ("o1-mini", Price { input: 3.0, output: 12.0, cached: Some(1.5), reasoning: Some(18.0), cache_creation: Some(3.0), cache_creation_1h: None, long_context: None }),
    ("gemini-3.8-flash", Price { input: 1.5, output: 7.5, cached: Some(0.15), reasoning: Some(11.25), cache_creation: Some(1.875), cache_creation_1h: None, long_context: None }),
    ("gemini-3.8-flash-high", Price { input: 1.5, output: 7.5, cached: Some(0.15), reasoning: Some(11.25), cache_creation: Some(1.875), cache_creation_1h: None, long_context: None }),
    ("gemini-3.8-flash-medium", Price { input: 1.5, output: 7.5, cached: Some(0.15), reasoning: Some(11.25), cache_creation: Some(1.875), cache_creation_1h: None, long_context: None }),
    ("gemini-3.8-flash-low", Price { input: 1.5, output: 7.5, cached: Some(0.15), reasoning: Some(11.25), cache_creation: Some(1.875), cache_creation_1h: None, long_context: None }),
    ("gemini-3.7-flash", Price { input: 1.5, output: 7.5, cached: Some(0.15), reasoning: Some(11.25), cache_creation: Some(1.875), cache_creation_1h: None, long_context: None }),
    ("gemini-3.7-flash-high", Price { input: 1.5, output: 7.5, cached: Some(0.15), reasoning: Some(11.25), cache_creation: Some(1.875), cache_creation_1h: None, long_context: None }),
    ("gemini-3.7-flash-medium", Price { input: 1.5, output: 7.5, cached: Some(0.15), reasoning: Some(11.25), cache_creation: Some(1.875), cache_creation_1h: None, long_context: None }),
    ("gemini-3.7-flash-low", Price { input: 1.5, output: 7.5, cached: Some(0.15), reasoning: Some(11.25), cache_creation: Some(1.875), cache_creation_1h: None, long_context: None }),
    ("gemini-3.6-flash", Price { input: 1.5, output: 7.5, cached: Some(0.15), reasoning: Some(11.25), cache_creation: Some(1.875), cache_creation_1h: None, long_context: None }),
    ("gemini-3.6-flash-high", Price { input: 1.5, output: 7.5, cached: Some(0.15), reasoning: Some(11.25), cache_creation: Some(1.875), cache_creation_1h: None, long_context: None }),
    ("gemini-3.6-flash-medium", Price { input: 1.5, output: 7.5, cached: Some(0.15), reasoning: Some(11.25), cache_creation: Some(1.875), cache_creation_1h: None, long_context: None }),
    ("gemini-3.6-flash-low", Price { input: 1.5, output: 7.5, cached: Some(0.15), reasoning: Some(11.25), cache_creation: Some(1.875), cache_creation_1h: None, long_context: None }),
    ("gemini-3.5-flash-lite", Price { input: 0.3, output: 2.5, cached: Some(0.03), reasoning: Some(3.75), cache_creation: Some(0.375), cache_creation_1h: None, long_context: None }),
    ("gemini-3.5-flash-high", Price { input: 0.5, output: 3.0, cached: Some(0.03), reasoning: Some(4.5), cache_creation: Some(0.5), cache_creation_1h: None, long_context: None }),
    ("gemini-3-flash-preview", Price { input: 0.5, output: 3.0, cached: Some(0.03), reasoning: Some(4.5), cache_creation: Some(0.5), cache_creation_1h: None, long_context: None }),
    ("gemini-3-pro-preview", Price { input: 2.0, output: 12.0, cached: Some(0.25), reasoning: Some(18.0), cache_creation: Some(2.0), cache_creation_1h: None, long_context: None }),
    ("gemini-3.1-pro-low", Price { input: 2.0, output: 12.0, cached: Some(0.25), reasoning: Some(18.0), cache_creation: Some(2.0), cache_creation_1h: None, long_context: None }),
    ("gemini-3.1-pro-high", Price { input: 4.0, output: 18.0, cached: Some(0.5), reasoning: Some(27.0), cache_creation: Some(4.0), cache_creation_1h: None, long_context: None }),
    ("gemini-pro-agent", Price { input: 4.0, output: 18.0, cached: Some(0.5), reasoning: Some(27.0), cache_creation: Some(4.0), cache_creation_1h: None, long_context: None }),
    ("gemini-3-flash-agent", Price { input: 0.5, output: 3.0, cached: Some(0.03), reasoning: Some(4.5), cache_creation: Some(0.5), cache_creation_1h: None, long_context: None }),
    ("gemini-3.5-flash-low", Price { input: 0.5, output: 3.0, cached: Some(0.03), reasoning: Some(4.5), cache_creation: Some(0.5), cache_creation_1h: None, long_context: None }),
    ("gemini-3.5-flash-extra-low", Price { input: 0.5, output: 3.0, cached: Some(0.03), reasoning: Some(4.5), cache_creation: Some(0.5), cache_creation_1h: None, long_context: None }),
    ("gemini-3-flash", Price { input: 0.5, output: 3.0, cached: Some(0.03), reasoning: Some(4.5), cache_creation: Some(0.5), cache_creation_1h: None, long_context: None }),
    ("gemini-2.5-pro", Price { input: 2.0, output: 12.0, cached: Some(0.25), reasoning: Some(18.0), cache_creation: Some(2.0), cache_creation_1h: None, long_context: None }),
    ("gemini-2.5-flash", Price { input: 0.3, output: 2.5, cached: Some(0.03), reasoning: Some(3.75), cache_creation: Some(0.3), cache_creation_1h: None, long_context: None }),
    ("gemini-2.5-flash-lite", Price { input: 0.15, output: 1.25, cached: Some(0.015), reasoning: Some(1.875), cache_creation: Some(0.15), cache_creation_1h: None, long_context: None }),
    ("qwen3-coder-plus", Price { input: 1.0, output: 4.0, cached: Some(0.5), reasoning: Some(6.0), cache_creation: Some(1.0), cache_creation_1h: None, long_context: None }),
    ("qwen3-coder-flash", Price { input: 0.5, output: 2.0, cached: Some(0.25), reasoning: Some(3.0), cache_creation: Some(0.5), cache_creation_1h: None, long_context: None }),
    ("kimi-k3", Price { input: 3.0, output: 15.0, cached: Some(0.3), reasoning: Some(15.0), cache_creation: Some(3.0), cache_creation_1h: None, long_context: None }),
    ("k3", Price { input: 3.0, output: 15.0, cached: Some(0.3), reasoning: Some(15.0), cache_creation: Some(3.0), cache_creation_1h: None, long_context: None }),
    ("kimi-k3.1-pro", Price { input: 2.0, output: 10.0, cached: Some(0.2), reasoning: Some(10.0), cache_creation: Some(2.0), cache_creation_1h: None, long_context: None }),
    ("kimi-k2.7-code", Price { input: 0.95, output: 4.0, cached: Some(0.19), reasoning: Some(4.0), cache_creation: Some(0.95), cache_creation_1h: None, long_context: None }),
    ("kimi-k2.7-code-highspeed", Price { input: 1.9, output: 8.0, cached: Some(0.38), reasoning: Some(8.0), cache_creation: Some(1.9), cache_creation_1h: None, long_context: None }),
    ("kimi-for-coding", Price { input: 0.95, output: 4.0, cached: Some(0.19), reasoning: Some(4.0), cache_creation: Some(0.95), cache_creation_1h: None, long_context: None }),
    ("kimi-for-coding-highspeed", Price { input: 1.9, output: 8.0, cached: Some(0.38), reasoning: Some(8.0), cache_creation: Some(1.9), cache_creation_1h: None, long_context: None }),
    ("kimi-k2", Price { input: 1.0, output: 4.0, cached: Some(0.5), reasoning: Some(6.0), cache_creation: Some(1.0), cache_creation_1h: None, long_context: None }),
    ("kimi-k2-thinking", Price { input: 1.5, output: 6.0, cached: Some(0.75), reasoning: Some(9.0), cache_creation: Some(1.5), cache_creation_1h: None, long_context: None }),
    ("kimi-k2.5", Price { input: 1.2, output: 4.8, cached: Some(0.6), reasoning: Some(7.2), cache_creation: Some(1.2), cache_creation_1h: None, long_context: None }),
    ("kimi-k2.5-thinking", Price { input: 1.8, output: 7.2, cached: Some(0.9), reasoning: Some(10.8), cache_creation: Some(1.8), cache_creation_1h: None, long_context: None }),
    ("kimi-k2.6", Price { input: 1.0, output: 4.0, cached: Some(0.5), reasoning: Some(6.0), cache_creation: Some(1.0), cache_creation_1h: None, long_context: None }),
    ("kimi-latest", Price { input: 1.0, output: 4.0, cached: Some(0.5), reasoning: Some(6.0), cache_creation: Some(1.0), cache_creation_1h: None, long_context: None }),
    ("deepseek-chat", Price { input: 0.14, output: 0.28, cached: Some(0.0028), reasoning: Some(0.28), cache_creation: Some(0.14), cache_creation_1h: None, long_context: None }),
    ("deepseek-reasoner", Price { input: 0.14, output: 0.28, cached: Some(0.0028), reasoning: Some(0.28), cache_creation: Some(0.14), cache_creation_1h: None, long_context: None }),
    ("deepseek-r1", Price { input: 0.14, output: 0.28, cached: Some(0.0028), reasoning: Some(0.28), cache_creation: Some(0.14), cache_creation_1h: None, long_context: None }),
    ("deepseek-v3.2-chat", Price { input: 0.14, output: 0.28, cached: Some(0.0028), reasoning: Some(0.28), cache_creation: Some(0.14), cache_creation_1h: None, long_context: None }),
    ("deepseek-v3.2-reasoner", Price { input: 0.14, output: 0.28, cached: Some(0.0028), reasoning: Some(0.28), cache_creation: Some(0.14), cache_creation_1h: None, long_context: None }),
    ("deepseek-v4-flash", Price { input: 0.14, output: 0.28, cached: Some(0.0028), reasoning: Some(0.28), cache_creation: Some(0.14), cache_creation_1h: None, long_context: None }),
    ("deepseek-v4.1-flash", Price { input: 0.14, output: 0.28, cached: Some(0.0028), reasoning: Some(0.28), cache_creation: Some(0.14), cache_creation_1h: None, long_context: None }),
    ("deepseek-flash", Price { input: 0.14, output: 0.28, cached: Some(0.0028), reasoning: Some(0.28), cache_creation: Some(0.14), cache_creation_1h: None, long_context: None }),
    ("deepseek-v4-pro", Price { input: 0.66, output: 1.98, cached: Some(0.022), reasoning: Some(1.98), cache_creation: Some(0.66), cache_creation_1h: None, long_context: None }),
    ("glm-4.6", Price { input: 0.5, output: 2.0, cached: Some(0.25), reasoning: Some(3.0), cache_creation: Some(0.5), cache_creation_1h: None, long_context: None }),
    ("glm-4.6v", Price { input: 0.75, output: 3.0, cached: Some(0.375), reasoning: Some(4.5), cache_creation: Some(0.75), cache_creation_1h: None, long_context: None }),
    ("glm-4.7", Price { input: 0.75, output: 3.0, cached: Some(0.375), reasoning: Some(4.5), cache_creation: Some(0.75), cache_creation_1h: None, long_context: None }),
    ("glm-5", Price { input: 1.0, output: 4.0, cached: Some(0.5), reasoning: Some(6.0), cache_creation: Some(1.0), cache_creation_1h: None, long_context: None }),
    ("MiniMax-M3", Price { input: 0.3, output: 1.2, cached: Some(0.06), reasoning: Some(1.8), cache_creation: Some(0.3), cache_creation_1h: None, long_context: None }),
    ("MiniMax-M2.1", Price { input: 0.5, output: 2.0, cached: Some(0.25), reasoning: Some(3.0), cache_creation: Some(0.5), cache_creation_1h: None, long_context: None }),
    ("MiniMax-M2.5", Price { input: 0.5, output: 2.0, cached: Some(0.25), reasoning: Some(3.0), cache_creation: Some(0.5), cache_creation_1h: None, long_context: None }),
    ("MiniMax-M2.7", Price { input: 0.5, output: 2.0, cached: Some(0.25), reasoning: Some(3.0), cache_creation: Some(0.5), cache_creation_1h: None, long_context: None }),
    ("minimax-m2.1", Price { input: 0.5, output: 2.0, cached: Some(0.25), reasoning: Some(3.0), cache_creation: Some(0.5), cache_creation_1h: None, long_context: None }),
    ("minimax-m2.5", Price { input: 0.6, output: 2.4, cached: Some(0.3), reasoning: Some(3.6), cache_creation: Some(0.6), cache_creation_1h: None, long_context: None }),
    ("grok-code-fast-1", Price { input: 0.5, output: 2.0, cached: Some(0.25), reasoning: Some(3.0), cache_creation: Some(0.5), cache_creation_1h: None, long_context: None }),
    ("muse-ember-1.1", Price { input: 0.07, output: 0.35, cached: Some(0.002), reasoning: Some(0.35), cache_creation: None, cache_creation_1h: None, long_context: None }),
    ("muse-ember-1.0", Price { input: 0.1, output: 0.5, cached: Some(0.004), reasoning: Some(0.5), cache_creation: None, cache_creation_1h: None, long_context: Some(LongContextPrice { threshold: 200000, input: 0.3, output: 1.5, cached: Some(0.012), reasoning: Some(1.5), cache_creation: None, cache_creation_1h: None }) }),
    ("muse-wonder-1.0", Price { input: 4.0, output: 20.0, cached: Some(0.2), reasoning: Some(20.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
    ("muse-spark-1.3", Price { input: 1.25, output: 4.25, cached: Some(0.15), reasoning: Some(4.25), cache_creation: Some(0.0), cache_creation_1h: None, long_context: None }),
    ("muse-spark-1.2", Price { input: 1.25, output: 4.25, cached: Some(0.15), reasoning: Some(4.25), cache_creation: Some(0.0), cache_creation_1h: None, long_context: None }),
    ("muse-spark-1.1", Price { input: 1.25, output: 4.25, cached: Some(0.15), reasoning: Some(4.25), cache_creation: Some(0.0), cache_creation_1h: None, long_context: None }),
    ("muse-spark-1.3-contributor", Price { input: 0.1, output: 0.2, cached: Some(0.002), reasoning: Some(0.2), cache_creation: Some(0.0), cache_creation_1h: None, long_context: None }),
    ("muse-spark-1.2-contributor", Price { input: 0.1, output: 0.2, cached: Some(0.002), reasoning: Some(0.2), cache_creation: Some(0.0), cache_creation_1h: None, long_context: None }),
    ("auto", Price { input: 2.0, output: 8.0, cached: Some(1.0), reasoning: Some(12.0), cache_creation: Some(2.0), cache_creation_1h: None, long_context: None }),
    ("mistral-5-nano", Price { input: 0.105, output: 0.3, cached: Some(0.0125), reasoning: Some(0.3), cache_creation: None, cache_creation_1h: None, long_context: None }),
    ("mistral-5-flash", Price { input: 0.21, output: 0.6, cached: Some(0.025), reasoning: Some(0.6), cache_creation: None, cache_creation_1h: None, long_context: None }),
    ("zai-glm-5-4", Price { input: 1.4, output: 4.4, cached: Some(0.18), reasoning: Some(4.4), cache_creation: None, cache_creation_1h: None, long_context: None }),
    ("mai-code-2", Price { input: 1.0, output: 5.0, cached: Some(0.05), reasoning: Some(5.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
    ("mai-code-2-flash", Price { input: 0.1, output: 0.5, cached: Some(0.01), reasoning: Some(0.5), cache_creation: None, cache_creation_1h: None, long_context: None }),
    ("grok-4.7", Price { input: 2.0, output: 6.0, cached: Some(0.5), reasoning: Some(6.0), cache_creation: None, cache_creation_1h: None, long_context: Some(LongContextPrice { threshold: 200000, input: 4.0, output: 12.0, cached: Some(1.0), reasoning: Some(12.0), cache_creation: None, cache_creation_1h: None }) }),
    ("step-5", Price { input: 1.0, output: 2.7, cached: Some(0.1), reasoning: Some(2.7), cache_creation: None, cache_creation_1h: None, long_context: None }),
    ("glm-5.4", Price { input: 1.4, output: 4.4, cached: Some(0.26), reasoning: Some(4.4), cache_creation: None, cache_creation_1h: None, long_context: None }),
    ("minimax-m4", Price { input: 0.8, output: 3.1, cached: Some(0.05), reasoning: Some(3.1), cache_creation: None, cache_creation_1h: None, long_context: None }),
    ("glm-5.3-fast", Price { input: 2.8, output: 8.8, cached: Some(0.52), reasoning: Some(8.8), cache_creation: None, cache_creation_1h: None, long_context: None }),
    ("kimi-k3.1-pro-fast", Price { input: 4.0, output: 20.0, cached: Some(0.4), reasoning: Some(20.0), cache_creation: Some(4.0), cache_creation_1h: None, long_context: None }),
    ("amazon-ergo-1.0", Price { input: 1.1, output: 3.3, cached: Some(0.033), reasoning: Some(3.3), cache_creation: Some(1.375), cache_creation_1h: None, long_context: None }),
    ("ergo", Price { input: 1.1, output: 3.3, cached: Some(0.033), reasoning: Some(3.3), cache_creation: None, cache_creation_1h: None, long_context: None }),
    ("deepseek-v4.1-flash:1214", Price { input: 0.15, output: 0.6, cached: Some(0.003), reasoning: Some(0.6), cache_creation: None, cache_creation_1h: None, long_context: None }),
    ("minimax-m3.1-flash", Price { input: 0.15, output: 0.6, cached: Some(0.015), reasoning: Some(0.6), cache_creation: None, cache_creation_1h: None, long_context: None }),
    ("inkling-2-small", Price { input: 0.3, output: 1.0, cached: Some(0.03), reasoning: Some(1.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
    ("morph-ergo", Price { input: 1.0, output: 3.0, cached: Some(0.03), reasoning: Some(3.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
    ("morph-dsv41flash-1214", Price { input: 0.12, output: 0.8, cached: Some(0.008), reasoning: Some(0.8), cache_creation: None, cache_creation_1h: None, long_context: None }),
    ("morph-kimik31", Price { input: 2.5, output: 14.0, cached: Some(0.29), reasoning: Some(14.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
    ("morph-qwen4-35b-a3b", Price { input: 0.06, output: 0.36, cached: Some(0.003), reasoning: Some(0.36), cache_creation: None, cache_creation_1h: None, long_context: None }),
    ("oswe-vscode-prime", Price { input: 1.0, output: 4.0, cached: Some(0.5), reasoning: Some(6.0), cache_creation: Some(1.0), cache_creation_1h: None, long_context: None }),
    ("gpt-oss-120b-medium", Price { input: 0.5, output: 2.0, cached: Some(0.25), reasoning: Some(3.0), cache_creation: Some(0.5), cache_creation_1h: None, long_context: None }),
    ("vision-model", Price { input: 1.5, output: 6.0, cached: Some(0.75), reasoning: Some(9.0), cache_creation: Some(1.5), cache_creation_1h: None, long_context: None }),
    ("coder-model", Price { input: 1.5, output: 6.0, cached: Some(0.75), reasoning: Some(9.0), cache_creation: Some(1.5), cache_creation_1h: None, long_context: None }),
];
pub static PROVIDER_PRICING: &[(&str, &[(&str, Price)])] = &[
    ("gemini", &[
        ("gemini-4-carbon", Price { input: 4.0, output: 20.0, cached: Some(0.2), reasoning: Some(20.0), cache_creation: Some(4.0), cache_creation_1h: None, long_context: None }),
        ("gemini-4-neon", Price { input: 3.0, output: 15.0, cached: Some(0.15), reasoning: Some(15.0), cache_creation: Some(3.0), cache_creation_1h: None, long_context: None }),
    ]),
    ("minimax", &[
        ("MiniMax-M4", Price { input: 0.8, output: 3.1, cached: Some(0.05), reasoning: Some(3.1), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("MiniMax-M4-Highspeed", Price { input: 1.6, output: 6.2, cached: Some(0.1), reasoning: Some(6.2), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("DeepSeek-Flash", Price { input: 0.15, output: 0.6, cached: Some(0.003), reasoning: Some(0.6), cache_creation: None, cache_creation_1h: None, long_context: None }),
    ]),
    ("minimax-cn", &[
        ("MiniMax-M4", Price { input: 0.8, output: 3.1, cached: Some(0.05), reasoning: Some(3.1), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("MiniMax-M4-Highspeed", Price { input: 1.4981, output: 5.9925, cached: Some(0.0899), reasoning: Some(5.9925), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("DeepSeek-Flash", Price { input: 0.1498, output: 0.5993, cached: Some(0.003), reasoning: Some(0.5993), cache_creation: None, cache_creation_1h: None, long_context: None }),
    ]),
    ("minimax-code", &[
        ("MiniMax-M4", Price { input: 0.0, output: 0.0, cached: Some(0.0), reasoning: Some(0.0), cache_creation: Some(0.0), cache_creation_1h: None, long_context: None }),
        ("MiniMax-M3.1-Flash", Price { input: 0.0, output: 0.0, cached: Some(0.0), reasoning: Some(0.0), cache_creation: Some(0.0), cache_creation_1h: None, long_context: None }),
    ]),
    ("minimax-code-global", &[
        ("MiniMax-M4", Price { input: 0.0, output: 0.0, cached: Some(0.0), reasoning: Some(0.0), cache_creation: Some(0.0), cache_creation_1h: None, long_context: None }),
        ("MiniMax-M3.1-Flash", Price { input: 0.0, output: 0.0, cached: Some(0.0), reasoning: Some(0.0), cache_creation: Some(0.0), cache_creation_1h: None, long_context: None }),
    ]),
    ("openai", &[
        ("gpt-6.1-sol", Price { input: 2.0, output: 10.0, cached: Some(0.1), reasoning: Some(10.0), cache_creation: Some(2.5), cache_creation_1h: None, long_context: Some(LongContextPrice { threshold: 272000, input: 4.0, output: 15.0, cached: Some(0.2), reasoning: Some(15.0), cache_creation: Some(5.0), cache_creation_1h: None }) }),
        ("gpt-6.1-terra", Price { input: 1.0, output: 5.0, cached: Some(0.05), reasoning: Some(5.0), cache_creation: Some(1.25), cache_creation_1h: None, long_context: Some(LongContextPrice { threshold: 272000, input: 2.0, output: 7.5, cached: Some(0.1), reasoning: Some(7.5), cache_creation: Some(2.5), cache_creation_1h: None }) }),
        ("gpt-6-luna", Price { input: 0.1, output: 0.5, cached: Some(0.01), reasoning: Some(0.5), cache_creation: Some(0.125), cache_creation_1h: None, long_context: Some(LongContextPrice { threshold: 272000, input: 0.2, output: 0.75, cached: Some(0.02), reasoning: Some(0.75), cache_creation: Some(0.25), cache_creation_1h: None }) }),
    ]),
    ("opencode-go", &[
        ("qwen4-max", Price { input: 1.5, output: 4.5, cached: Some(0.075), reasoning: Some(4.5), cache_creation: Some(1.875), cache_creation_1h: None, long_context: None }),
        ("deepseek-v4.1-flash-fast", Price { input: 0.3, output: 1.2, cached: Some(0.006), reasoning: Some(1.2), cache_creation: None, cache_creation_1h: None, long_context: None }),
    ]),
    ("opencode-zen", &[
        ("deepseek-v4.1-flash-fast", Price { input: 0.6, output: 2.4, cached: Some(0.012), reasoning: Some(2.4), cache_creation: None, cache_creation_1h: None, long_context: None }),
    ]),
    ("nvidia", &[
        ("qwen/qwen4-35b-a3b", Price { input: 0.0, output: 0.0, cached: Some(0.0), reasoning: Some(0.0), cache_creation: Some(0.0), cache_creation_1h: None, long_context: None }),
        ("stepfun-ai/step-5-preview", Price { input: 0.0, output: 0.0, cached: Some(0.0), reasoning: Some(0.0), cache_creation: Some(0.0), cache_creation_1h: None, long_context: None }),
        ("thinkingmachines/inkling-2-mini", Price { input: 0.0, output: 0.0, cached: Some(0.0), reasoning: Some(0.0), cache_creation: Some(0.0), cache_creation_1h: None, long_context: None }),
        ("thinkingmachines/inkling-2-small", Price { input: 0.0, output: 0.0, cached: Some(0.0), reasoning: Some(0.0), cache_creation: Some(0.0), cache_creation_1h: None, long_context: None }),
        ("nvidia/nemotron-3.5-super-vl-120b-a12b", Price { input: 0.0, output: 0.0, cached: Some(0.0), reasoning: Some(0.0), cache_creation: Some(0.0), cache_creation_1h: None, long_context: None }),
        ("moonshotai/kimi-k3.1-pro", Price { input: 0.0, output: 0.0, cached: Some(0.0), reasoning: Some(0.0), cache_creation: Some(0.0), cache_creation_1h: None, long_context: None }),
        ("z-ai/glm-5.3-flash", Price { input: 0.0, output: 0.0, cached: Some(0.0), reasoning: Some(0.0), cache_creation: Some(0.0), cache_creation_1h: None, long_context: None }),
    ]),
    ("cloudflare-ai", &[
        ("@cf/thinkingmachines/inkling-2-small", Price { input: 0.3, output: 1.0, cached: Some(0.1), reasoning: Some(1.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("@cf/deepseek-ai/deepseek-v4.1-flash-1214", Price { input: 0.3, output: 1.2, cached: Some(0.006), reasoning: Some(1.2), cache_creation: None, cache_creation_1h: None, long_context: None }),
    ]),
    ("alicode", &[
        ("qwen3.7-plus", Price { input: 0.0, output: 0.0, cached: Some(0.0), reasoning: Some(0.0), cache_creation: Some(0.0), cache_creation_1h: None, long_context: None }),
        ("qwen3.6-plus", Price { input: 0.0, output: 0.0, cached: Some(0.0), reasoning: Some(0.0), cache_creation: Some(0.0), cache_creation_1h: None, long_context: None }),
    ]),
    ("alicode-intl", &[
        ("qwen3.7-plus", Price { input: 0.0, output: 0.0, cached: Some(0.0), reasoning: Some(0.0), cache_creation: Some(0.0), cache_creation_1h: None, long_context: None }),
        ("qwen3.6-plus", Price { input: 0.0, output: 0.0, cached: Some(0.0), reasoning: Some(0.0), cache_creation: Some(0.0), cache_creation_1h: None, long_context: None }),
    ]),
    ("alims-intl", &[
        ("qwen4-max", Price { input: 1.413, output: 4.24, cached: Some(0.071), reasoning: Some(4.24), cache_creation: Some(1.767), cache_creation_1h: None, long_context: None }),
        ("glm-5.4", Price { input: 1.4, output: 4.4, cached: Some(0.28), reasoning: Some(4.4), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("kimi-k3.1-pro", Price { input: 1.837, output: 9.611, cached: Some(0.184), reasoning: Some(9.611), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("deepseek-v4.1-flash-1214", Price { input: 0.3, output: 1.2, cached: Some(0.006), reasoning: Some(1.2), cache_creation: None, cache_creation_1h: None, long_context: None }),
    ]),
    ("volcengine-ark", &[
        ("doubao-seed-2.1-pro", Price { input: 0.0, output: 0.0, cached: Some(0.0), reasoning: Some(0.0), cache_creation: Some(0.0), cache_creation_1h: None, long_context: None }),
        ("doubao-seed-2.1-lite", Price { input: 0.0, output: 0.0, cached: Some(0.0), reasoning: Some(0.0), cache_creation: Some(0.0), cache_creation_1h: None, long_context: None }),
        ("glm-5.4", Price { input: 0.0, output: 0.0, cached: Some(0.0), reasoning: Some(0.0), cache_creation: Some(0.0), cache_creation_1h: None, long_context: None }),
        ("deepseek-v4.1-flash-1214", Price { input: 0.0, output: 0.0, cached: Some(0.0), reasoning: Some(0.0), cache_creation: Some(0.0), cache_creation_1h: None, long_context: None }),
        ("kimi-k3.1-pro", Price { input: 0.0, output: 0.0, cached: Some(0.0), reasoning: Some(0.0), cache_creation: Some(0.0), cache_creation_1h: None, long_context: None }),
    ]),
    ("cerebras", &[
        ("inkling-2-small", Price { input: 0.19, output: 1.5, cached: Some(0.19), reasoning: Some(1.5), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("qwen-3.8-27b", Price { input: 0.99, output: 1.49, cached: Some(0.99), reasoning: Some(1.49), cache_creation: None, cache_creation_1h: None, long_context: None }),
    ]),
    ("groq", &[
        ("qwen/qwen3.8-27b", Price { input: 0.8, output: 4.0, cached: None, reasoning: Some(4.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
    ]),
    ("sambanova", &[
        ("MiniMax-M3.1-Flash", Price { input: 0.3, output: 1.2, cached: Some(0.03), reasoning: Some(1.2), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("GLM-5.3", Price { input: 2.8, output: 8.8, cached: Some(0.14), reasoning: Some(8.8), cache_creation: None, cache_creation_1h: None, long_context: None }),
    ]),
    ("fireworks", &[
        ("accounts/fireworks/models/deepseek-v4p1-flash-1214", Price { input: 0.15, output: 0.6, cached: Some(0.003), reasoning: Some(0.6), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("accounts/fireworks/models/kimi-k3p1-pro", Price { input: 2.0, output: 10.0, cached: Some(0.2), reasoning: Some(10.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("accounts/fireworks/models/minimax-m3p1-flash", Price { input: 0.15, output: 0.6, cached: Some(0.015), reasoning: Some(0.6), cache_creation: None, cache_creation_1h: None, long_context: None }),
    ]),
    ("together", &[
        ("deepseek-ai/DeepSeek-V4.1-Flash-1214", Price { input: 0.24, output: 0.96, cached: Some(0.0048), reasoning: Some(0.96), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("stepfun-ai/Step-5", Price { input: 1.0, output: 2.7, cached: Some(0.1), reasoning: Some(2.7), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("thinkingmachines/Inkling-2-Small", Price { input: 0.3, output: 1.0, cached: Some(0.03), reasoning: Some(1.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("moonshotai/Kimi-K3.1-Pro", Price { input: 2.0, output: 10.0, cached: Some(0.2), reasoning: Some(10.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("MiniMaxAI/MiniMax-M3.1-Flash", Price { input: 0.15, output: 0.6, cached: Some(0.015), reasoning: Some(0.6), cache_creation: None, cache_creation_1h: None, long_context: None }),
    ]),
    ("synthetic", &[
        ("hf:Amazon-FMR/Ergo", Price { input: 1.0, output: 3.0, cached: Some(0.03), reasoning: Some(3.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("hf:deepseek-ai/DeepSeek-V4.1-Flash-1214", Price { input: 0.6, output: 1.2, cached: Some(0.03), reasoning: Some(1.2), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("hf:moonshotai/Kimi-K3.1-Pro", Price { input: 2.0, output: 10.0, cached: Some(0.2), reasoning: Some(10.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
    ]),
    ("featherless", &[
        ("Amazon-FMR/Ergo", Price { input: 1.0, output: 3.0, cached: None, reasoning: Some(3.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("deepseek-ai/DeepSeek-V4.1-Flash-1214", Price { input: 0.1, output: 0.6, cached: None, reasoning: Some(0.6), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("moonshotai/Kimi-K3.1-Pro", Price { input: 2.0, output: 10.0, cached: None, reasoning: Some(10.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("Qwen/Qwen4-35B-A3B", Price { input: 0.06, output: 0.36, cached: None, reasoning: Some(0.36), cache_creation: None, cache_creation_1h: None, long_context: None }),
    ]),
    ("deeprelay", &[
        ("glm-5.4", Price { input: 1.22, output: 3.83, cached: Some(0.2262), reasoning: Some(3.83), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("deepseek-v4.1-flash-1214", Price { input: 0.12, output: 0.48, cached: Some(0.0024), reasoning: Some(0.48), cache_creation: None, cache_creation_1h: None, long_context: None }),
    ]),
    ("runcrate", &[
        ("deepseek-ai/DeepSeek-V4.1-Flash-1214", Price { input: 0.1029, output: 0.3087, cached: Some(0.003087), reasoning: Some(0.3087), cache_creation: Some(0.1029), cache_creation_1h: None, long_context: None }),
        ("Qwen/Qwen3.8-27B", Price { input: 0.1575, output: 1.96875, cached: Some(0.039375), reasoning: Some(1.96875), cache_creation: Some(0.1575), cache_creation_1h: None, long_context: None }),
        ("MiniMaxAI/minimax-m3-1-flash", Price { input: 0.1575, output: 0.63, cached: Some(0.01575), reasoning: Some(0.63), cache_creation: Some(0.1575), cache_creation_1h: None, long_context: None }),
    ]),
    ("bazaarlink", &[
        ("deepseek-v4.1-flash-1214", Price { input: 0.05, output: 0.15, cached: Some(0.00375), reasoning: Some(0.15), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("qwen4-35b-a3b", Price { input: 0.06, output: 0.36, cached: Some(0.003), reasoning: Some(0.36), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("qwen4-max", Price { input: 1.413, output: 4.24, cached: Some(0.071), reasoning: Some(4.24), cache_creation: Some(1.767), cache_creation_1h: None, long_context: None }),
        ("gpt-6.3-astra", Price { input: 8.0, output: 40.0, cached: Some(0.4), reasoning: Some(40.0), cache_creation: Some(10.0), cache_creation_1h: None, long_context: None }),
    ]),
    ("llm7", &[
        ("ergo", Price { input: 0.3, output: 0.9, cached: Some(0.04), reasoning: Some(0.9), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("glm-5.4", Price { input: 0.35, output: 1.2, cached: Some(0.3), reasoning: Some(1.2), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("gpt-6.3-astra", Price { input: 1.6, output: 5.0, cached: Some(0.2), reasoning: Some(5.0), cache_creation: Some(1.0), cache_creation_1h: None, long_context: None }),
        ("kimi-k3.1-pro", Price { input: 0.8, output: 4.0, cached: Some(0.2), reasoning: Some(4.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("minimax-m3.1-flash", Price { input: 0.07, output: 0.25, cached: Some(0.03), reasoning: Some(0.25), cache_creation: None, cache_creation_1h: None, long_context: None }),
    ]),
    ("kilo-gateway", &[
        ("prime-intellect/intellect-4:free", Price { input: 0.0, output: 0.0, cached: Some(0.0), reasoning: Some(0.0), cache_creation: Some(0.0), cache_creation_1h: None, long_context: None }),
        ("recursive/flint-v1.1:free", Price { input: 0.0, output: 0.0, cached: Some(0.0), reasoning: Some(0.0), cache_creation: Some(0.0), cache_creation_1h: None, long_context: None }),
        ("nvidia/nemotron-3.5-super-vl:free", Price { input: 0.0, output: 0.0, cached: Some(0.0), reasoning: Some(0.0), cache_creation: Some(0.0), cache_creation_1h: None, long_context: None }),
        ("nvidia/nemotron-3.5-lightning:free", Price { input: 0.0, output: 0.0, cached: Some(0.0), reasoning: Some(0.0), cache_creation: Some(0.0), cache_creation_1h: None, long_context: None }),
    ]),
    ("gh", &[
        ("gpt-6.1-terra", Price { input: 1.0, output: 5.0, cached: Some(0.05), reasoning: Some(5.0), cache_creation: Some(1.25), cache_creation_1h: None, long_context: Some(LongContextPrice { threshold: 272000, input: 2.0, output: 7.5, cached: Some(0.1), reasoning: Some(7.5), cache_creation: Some(2.5), cache_creation_1h: None }) }),
        ("gpt-5.3-codex", Price { input: 1.75, output: 14.0, cached: Some(0.175), reasoning: Some(14.0), cache_creation: Some(1.75), cache_creation_1h: None, long_context: None }),
    ]),
    ("tokenrouter", &[
        ("MiniMax-M3", Price { input: 0.3, output: 1.2, cached: Some(0.06), reasoning: Some(1.2), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("anthropic/claude-fable-5", Price { input: 10.0, output: 50.0, cached: Some(1.0), reasoning: Some(50.0), cache_creation: Some(12.5), cache_creation_1h: None, long_context: None }),
        ("anthropic/claude-haiku-4.5", Price { input: 1.0, output: 5.0, cached: Some(0.1), reasoning: Some(5.0), cache_creation: Some(1.25), cache_creation_1h: None, long_context: None }),
        ("anthropic/claude-opus-4.5", Price { input: 5.0, output: 25.0, cached: Some(0.5), reasoning: Some(25.0), cache_creation: Some(6.25), cache_creation_1h: None, long_context: None }),
        ("anthropic/claude-opus-4.6", Price { input: 5.0, output: 25.0, cached: Some(0.5), reasoning: Some(25.0), cache_creation: Some(6.25), cache_creation_1h: None, long_context: None }),
        ("anthropic/claude-opus-4.7", Price { input: 5.0, output: 25.0, cached: Some(0.5), reasoning: Some(25.0), cache_creation: Some(6.25), cache_creation_1h: None, long_context: None }),
        ("anthropic/claude-opus-4.7-fast", Price { input: 30.0, output: 150.0, cached: Some(3.0), reasoning: Some(150.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("anthropic/claude-opus-4.8", Price { input: 5.0, output: 25.0, cached: Some(0.5), reasoning: Some(25.0), cache_creation: Some(6.25), cache_creation_1h: None, long_context: None }),
        ("anthropic/claude-opus-4.8-fast", Price { input: 10.0, output: 50.0, cached: Some(1.0), reasoning: Some(50.0), cache_creation: Some(12.5), cache_creation_1h: None, long_context: None }),
        ("anthropic/claude-opus-5", Price { input: 5.0, output: 25.0, cached: Some(0.5), reasoning: Some(25.0), cache_creation: Some(6.25), cache_creation_1h: None, long_context: None }),
        ("anthropic/claude-opus-5-fast", Price { input: 10.0, output: 50.0, cached: Some(1.0), reasoning: Some(50.0), cache_creation: Some(12.5), cache_creation_1h: None, long_context: None }),
        ("anthropic/claude-sonnet-4", Price { input: 3.0, output: 15.0, cached: Some(0.3), reasoning: Some(15.0), cache_creation: Some(3.75), cache_creation_1h: None, long_context: None }),
        ("anthropic/claude-sonnet-4.5", Price { input: 3.0, output: 15.0, cached: Some(0.3), reasoning: Some(15.0), cache_creation: Some(3.75), cache_creation_1h: None, long_context: None }),
        ("anthropic/claude-sonnet-4.6", Price { input: 3.0, output: 15.0, cached: Some(0.3), reasoning: Some(15.0), cache_creation: Some(3.75), cache_creation_1h: None, long_context: None }),
        ("anthropic/claude-sonnet-5", Price { input: 2.0, output: 10.0, cached: Some(0.2), reasoning: Some(10.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("claude-opus-4-8-m-aws", Price { input: 5.0, output: 25.0, cached: Some(0.5), reasoning: Some(25.0), cache_creation: Some(6.25), cache_creation_1h: None, long_context: None }),
        ("deepseek/deepseek-v3.2", Price { input: 0.26, output: 0.38, cached: Some(0.13), reasoning: Some(0.38), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("deepseek/deepseek-v4-flash", Price { input: 0.14, output: 0.28, cached: Some(0.0028), reasoning: Some(0.28), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("deepseek/deepseek-v4-flash-0731", Price { input: 0.14, output: 0.28, cached: Some(0.0028), reasoning: Some(0.28), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("deepseek/deepseek-v4-pro", Price { input: 0.435, output: 0.87, cached: Some(0.003625), reasoning: Some(0.87), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("ex/gpt-5.4", Price { input: 2.5, output: 15.0, cached: Some(0.25), reasoning: Some(15.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("google/gemini-2.5-flash-image", Price { input: 0.3, output: 2.5, cached: None, reasoning: Some(2.5), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("google/gemini-3-flash-preview", Price { input: 0.5, output: 3.0, cached: Some(0.05), reasoning: Some(3.0), cache_creation: Some(0.08333), cache_creation_1h: None, long_context: None }),
        ("google/gemini-3-pro-image-preview", Price { input: 2.0, output: 12.0, cached: None, reasoning: Some(12.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("google/gemini-3.1-flash-image-preview", Price { input: 0.5, output: 3.0, cached: None, reasoning: Some(3.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("google/gemini-3.1-flash-lite-image", Price { input: 0.25, output: 1.5, cached: None, reasoning: Some(1.5), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("google/gemini-3.1-pro-preview", Price { input: 2.0, output: 12.0, cached: Some(0.2), reasoning: Some(12.0), cache_creation: Some(0.375), cache_creation_1h: None, long_context: None }),
        ("google/gemini-3.5-flash", Price { input: 1.5, output: 9.0, cached: Some(0.15), reasoning: Some(9.0), cache_creation: Some(0.08333), cache_creation_1h: None, long_context: None }),
        ("google/gemini-3.5-flash-lite", Price { input: 0.3, output: 2.5, cached: Some(0.03), reasoning: Some(2.5), cache_creation: Some(0.08333), cache_creation_1h: None, long_context: None }),
        ("google/gemini-3.6-flash", Price { input: 1.5, output: 7.5, cached: Some(0.15), reasoning: Some(7.5), cache_creation: Some(0.08333), cache_creation_1h: None, long_context: None }),
        ("google/gemini-embedding-2", Price { input: 1.0, output: 6.0, cached: Some(0.1), reasoning: Some(6.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("google/gemma-4-26b-a4b-it", Price { input: 0.06, output: 0.33, cached: None, reasoning: Some(0.33), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("kling-3.0-turbo", Price { input: 2.1, output: 2.1, cached: None, reasoning: Some(2.1), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("microsoft/mai-image-2.5", Price { input: 5.0, output: 47.0, cached: None, reasoning: Some(47.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("minimax/minimax-m2-her", Price { input: 0.3, output: 1.2, cached: Some(0.03), reasoning: Some(1.2), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("minimax/minimax-m2.1", Price { input: 0.3, output: 1.2, cached: Some(0.03), reasoning: Some(1.2), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("minimax/minimax-m2.1-highspeed", Price { input: 0.6, output: 2.4, cached: Some(0.06), reasoning: Some(2.4), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("minimax/minimax-m2.5", Price { input: 0.3, output: 1.2, cached: Some(0.03), reasoning: Some(1.2), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("minimax/minimax-m2.7", Price { input: 0.3, output: 1.2, cached: Some(0.06), reasoning: Some(1.2), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("minimax/minimax-m2.7-highspeed", Price { input: 0.6, output: 2.4, cached: Some(0.06), reasoning: Some(2.4), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("miromind/mirothinker-1-7-deepresearch", Price { input: 4.0, output: 25.0, cached: None, reasoning: Some(25.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("miromind/mirothinker-1-7-deepresearch-mini", Price { input: 1.25, output: 10.0, cached: None, reasoning: Some(10.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("mistralai/devstral-2512", Price { input: 0.4, output: 2.0, cached: Some(0.04), reasoning: Some(2.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("mistralai/mistral-medium-3-5", Price { input: 1.5, output: 7.5, cached: None, reasoning: Some(7.5), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("mistralai/mistral-small-2603", Price { input: 0.15, output: 0.6, cached: Some(0.015), reasoning: Some(0.6), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("mistralai/voxtral-small-24b-2507", Price { input: 0.1, output: 0.3, cached: Some(0.01), reasoning: Some(0.3), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("moonshotai/kimi-k2.5", Price { input: 0.6, output: 3.0, cached: Some(0.1), reasoning: Some(3.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("moonshotai/kimi-k2.6", Price { input: 0.95, output: 4.0, cached: Some(0.16), reasoning: Some(4.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("moonshotai/kimi-k2.7-code", Price { input: 0.9286, output: 3.8571, cached: Some(0.1857), reasoning: Some(3.8571), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("moonshotai/kimi-k3", Price { input: 3.0, output: 15.0, cached: Some(0.3), reasoning: Some(15.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("nvidia/nemotron-3-super-120b-a12b", Price { input: 0.3, output: 0.9, cached: Some(0.1), reasoning: Some(0.9), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("openai/gpt-4o-mini", Price { input: 0.15, output: 0.6, cached: Some(0.075), reasoning: Some(0.6), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("openai/gpt-5", Price { input: 1.25, output: 10.0, cached: Some(0.125), reasoning: Some(10.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("openai/gpt-5-image", Price { input: 10.0, output: 40.0, cached: Some(2.5), reasoning: Some(40.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("openai/gpt-5-image-mini", Price { input: 2.5, output: 8.0, cached: Some(0.25), reasoning: Some(8.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("openai/gpt-5-mini", Price { input: 0.25, output: 2.0, cached: Some(0.025), reasoning: Some(2.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("openai/gpt-5.2", Price { input: 1.75, output: 14.0, cached: Some(0.175), reasoning: Some(14.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("openai/gpt-5.3-codex", Price { input: 1.75, output: 14.0, cached: Some(0.175), reasoning: Some(14.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("openai/gpt-5.4", Price { input: 2.5, output: 15.0, cached: Some(0.25), reasoning: Some(15.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("openai/gpt-5.4-image-2", Price { input: 8.0, output: 30.0, cached: Some(2.0), reasoning: Some(30.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("openai/gpt-5.4-mini", Price { input: 0.75, output: 4.5, cached: Some(0.075), reasoning: Some(4.5), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("openai/gpt-5.4-nano", Price { input: 0.2, output: 1.25, cached: Some(0.02), reasoning: Some(1.25), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("openai/gpt-5.4-pro", Price { input: 30.0, output: 180.0, cached: None, reasoning: Some(180.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("openai/gpt-5.5", Price { input: 5.0, output: 30.0, cached: Some(0.5), reasoning: Some(30.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("openai/gpt-5.5-pro", Price { input: 30.0, output: 180.0, cached: None, reasoning: Some(180.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("openai/gpt-5.6-luna", Price { input: 0.2, output: 1.2, cached: Some(0.02), reasoning: Some(1.2), cache_creation: Some(0.25), cache_creation_1h: None, long_context: None }),
        ("openai/gpt-5.6-sol", Price { input: 5.0, output: 30.0, cached: Some(0.5), reasoning: Some(30.0), cache_creation: Some(6.25), cache_creation_1h: None, long_context: None }),
        ("openai/gpt-5.6-terra", Price { input: 2.0, output: 12.0, cached: Some(0.2), reasoning: Some(12.0), cache_creation: Some(2.5), cache_creation_1h: None, long_context: None }),
        ("openai/gpt-audio", Price { input: 2.5, output: 10.0, cached: None, reasoning: Some(10.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("openai/gpt-audio-mini", Price { input: 0.6, output: 2.4, cached: None, reasoning: Some(2.4), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("openai/gpt-oss-120b", Price { input: 0.039, output: 0.18, cached: None, reasoning: Some(0.18), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("qwen/qwen3-coder-next", Price { input: 0.12, output: 0.75, cached: Some(0.06), reasoning: Some(0.75), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("qwen/qwen3.5-122b-a10b", Price { input: 0.26, output: 2.08, cached: None, reasoning: Some(2.08), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("qwen/qwen3.5-35b-a3b", Price { input: 0.1625, output: 1.3, cached: None, reasoning: Some(1.3), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("qwen/qwen3.5-397b-a17b", Price { input: 0.39, output: 2.34, cached: None, reasoning: Some(2.34), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("qwen/qwen3.5-9b", Price { input: 0.1, output: 0.15, cached: None, reasoning: Some(0.15), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("qwen/qwen3.5-flash", Price { input: 0.1048, output: 0.4194, cached: None, reasoning: Some(0.4194), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("qwen/qwen3.5-plus-02-15", Price { input: 0.26, output: 1.56, cached: None, reasoning: Some(1.56), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("qwen/qwen3.6-plus", Price { input: 0.54, output: 3.21, cached: None, reasoning: Some(3.21), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("qwen/qwen3.7-max", Price { input: 1.25, output: 3.75, cached: Some(0.25), reasoning: Some(3.75), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("qwen/qwen3.7-plus", Price { input: 0.4, output: 1.6, cached: Some(0.08), reasoning: Some(1.6), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("qwen/qwen3.8-max", Price { input: 2.0, output: 6.0, cached: Some(0.25), reasoning: Some(6.0), cache_creation: Some(2.5), cache_creation_1h: None, long_context: None }),
        ("qwen3.5-omni-plus", Price { input: 1.0, output: 5.7143, cached: None, reasoning: Some(5.7143), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("qwen3.6-flash", Price { input: 0.171, output: 1.029, cached: Some(0.017), reasoning: Some(1.029), cache_creation: Some(0.214), cache_creation_1h: None, long_context: None }),
        ("sakana/fugu-ultra", Price { input: 5.0, output: 30.0, cached: Some(0.5), reasoning: Some(30.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("seed-2-0-code-preview-260328", Price { input: 1.0, output: 6.0, cached: Some(0.2), reasoning: Some(6.0), cache_creation: Some(0.008333), cache_creation_1h: None, long_context: None }),
        ("seed-2-0-lite-260428", Price { input: 0.5, output: 4.0, cached: Some(0.1), reasoning: Some(4.0), cache_creation: Some(0.008333), cache_creation_1h: None, long_context: None }),
        ("seed-2-0-mini-260428", Price { input: 0.2, output: 0.8, cached: Some(0.04), reasoning: Some(0.8), cache_creation: Some(0.00833), cache_creation_1h: None, long_context: None }),
        ("seed-2-0-pro-260328", Price { input: 1.0, output: 6.0, cached: Some(0.2), reasoning: Some(6.0), cache_creation: Some(0.008333), cache_creation_1h: None, long_context: None }),
        ("stepfun/step-3.5-flash", Price { input: 0.1, output: 0.3, cached: Some(0.02), reasoning: Some(0.3), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("stepfun/step-3.7-flash", Price { input: 0.2, output: 1.15, cached: Some(0.04), reasoning: Some(1.15), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("tencent/hy3-preview", Price { input: 0.066, output: 0.26, cached: Some(0.029), reasoning: Some(0.26), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("x-ai/grok-4.1-fast", Price { input: 0.2, output: 0.5, cached: Some(0.05), reasoning: Some(0.5), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("x-ai/grok-4.20-beta", Price { input: 2.0, output: 6.0, cached: Some(0.2), reasoning: Some(6.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("x-ai/grok-4.3", Price { input: 1.25, output: 2.5, cached: Some(0.2), reasoning: Some(2.5), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("x-ai/grok-4.5", Price { input: 2.0, output: 6.0, cached: Some(0.5), reasoning: Some(6.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("x-ai/grok-build-0.1", Price { input: 1.0, output: 2.0, cached: Some(0.2), reasoning: Some(2.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("xiaomi/mimo-v2-flash", Price { input: 0.1, output: 0.3, cached: Some(0.01), reasoning: Some(0.3), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("xiaomi/mimo-v2-omni", Price { input: 0.4, output: 2.0, cached: Some(0.08), reasoning: Some(2.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("xiaomi/mimo-v2-pro", Price { input: 1.0, output: 3.0, cached: Some(0.2), reasoning: Some(3.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("xiaomi/mimo-v2.5", Price { input: 0.4, output: 2.0, cached: Some(0.08), reasoning: Some(2.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("xiaomi/mimo-v2.5-pro", Price { input: 1.0, output: 3.0, cached: Some(0.2), reasoning: Some(3.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("z-ai/glm-4.5-air", Price { input: 0.13, output: 0.85, cached: Some(0.025), reasoning: Some(0.85), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("z-ai/glm-4.6", Price { input: 0.6, output: 2.2, cached: Some(0.11), reasoning: Some(2.2), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("z-ai/glm-4.6v", Price { input: 0.3, output: 0.9, cached: None, reasoning: Some(0.9), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("z-ai/glm-4.7", Price { input: 0.6, output: 2.2, cached: Some(0.11), reasoning: Some(2.2), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("z-ai/glm-5", Price { input: 1.0, output: 3.2, cached: Some(0.2), reasoning: Some(3.2), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("z-ai/glm-5-turbo", Price { input: 1.2, output: 4.0, cached: Some(0.24), reasoning: Some(4.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("z-ai/glm-5.1", Price { input: 1.05, output: 3.5, cached: Some(0.525), reasoning: Some(3.5), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("z-ai/glm-5.2", Price { input: 1.4, output: 4.4, cached: Some(0.26), reasoning: Some(4.4), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("z-ai/glm-5.3-free", Price { input: 0.0, output: 0.0, cached: Some(0.0), reasoning: Some(0.0), cache_creation: None, cache_creation_1h: None, long_context: None }),
    ]),
    ("github", &[
        ("gpt-6.1-terra", Price { input: 1.0, output: 5.0, cached: Some(0.05), reasoning: Some(5.0), cache_creation: Some(1.25), cache_creation_1h: None, long_context: Some(LongContextPrice { threshold: 272000, input: 2.0, output: 7.5, cached: Some(0.1), reasoning: Some(7.5), cache_creation: Some(2.5), cache_creation_1h: None }) }),
        ("gpt-5.3-codex", Price { input: 1.75, output: 14.0, cached: Some(0.175), reasoning: Some(14.0), cache_creation: Some(1.75), cache_creation_1h: None, long_context: None }),
    ]),
    ("mm", &[
        ("MiniMax-M4", Price { input: 0.0, output: 0.0, cached: Some(0.0), reasoning: Some(0.0), cache_creation: Some(0.0), cache_creation_1h: None, long_context: None }),
        ("MiniMax-M3.1-Flash", Price { input: 0.0, output: 0.0, cached: Some(0.0), reasoning: Some(0.0), cache_creation: Some(0.0), cache_creation_1h: None, long_context: None }),
    ]),
    ("mmg", &[
        ("MiniMax-M4", Price { input: 0.0, output: 0.0, cached: Some(0.0), reasoning: Some(0.0), cache_creation: Some(0.0), cache_creation_1h: None, long_context: None }),
        ("MiniMax-M3.1-Flash", Price { input: 0.0, output: 0.0, cached: Some(0.0), reasoning: Some(0.0), cache_creation: Some(0.0), cache_creation_1h: None, long_context: None }),
    ]),
    ("ocz", &[
        ("deepseek-v4.1-flash-fast", Price { input: 0.6, output: 2.4, cached: Some(0.012), reasoning: Some(2.4), cache_creation: None, cache_creation_1h: None, long_context: None }),
    ]),
    ("kgw", &[
        ("prime-intellect/intellect-4:free", Price { input: 0.0, output: 0.0, cached: Some(0.0), reasoning: Some(0.0), cache_creation: Some(0.0), cache_creation_1h: None, long_context: None }),
        ("recursive/flint-v1.1:free", Price { input: 0.0, output: 0.0, cached: Some(0.0), reasoning: Some(0.0), cache_creation: Some(0.0), cache_creation_1h: None, long_context: None }),
        ("nvidia/nemotron-3.5-super-vl:free", Price { input: 0.0, output: 0.0, cached: Some(0.0), reasoning: Some(0.0), cache_creation: Some(0.0), cache_creation_1h: None, long_context: None }),
        ("nvidia/nemotron-3.5-lightning:free", Price { input: 0.0, output: 0.0, cached: Some(0.0), reasoning: Some(0.0), cache_creation: Some(0.0), cache_creation_1h: None, long_context: None }),
    ]),
    ("bzl", &[
        ("deepseek-v4.1-flash-1214", Price { input: 0.05, output: 0.15, cached: Some(0.00375), reasoning: Some(0.15), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("qwen4-35b-a3b", Price { input: 0.06, output: 0.36, cached: Some(0.003), reasoning: Some(0.36), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("qwen4-max", Price { input: 1.413, output: 4.24, cached: Some(0.071), reasoning: Some(4.24), cache_creation: Some(1.767), cache_creation_1h: None, long_context: None }),
        ("gpt-6.3-astra", Price { input: 8.0, output: 40.0, cached: Some(0.4), reasoning: Some(40.0), cache_creation: Some(10.0), cache_creation_1h: None, long_context: None }),
    ]),
    ("samba", &[
        ("MiniMax-M3.1-Flash", Price { input: 0.3, output: 1.2, cached: Some(0.03), reasoning: Some(1.2), cache_creation: None, cache_creation_1h: None, long_context: None }),
        ("GLM-5.3", Price { input: 2.8, output: 8.8, cached: Some(0.14), reasoning: Some(8.8), cache_creation: None, cache_creation_1h: None, long_context: None }),
    ]),
];
pub static PATTERN_PRICING: &[(&str, Price)] = &[
    ("*-codex-xhigh", Price { input: 10.0, output: 40.0, cached: Some(5.0), reasoning: Some(60.0), cache_creation: Some(10.0), cache_creation_1h: None, long_context: None }),
    ("*-codex-high", Price { input: 8.0, output: 32.0, cached: Some(4.0), reasoning: Some(48.0), cache_creation: Some(8.0), cache_creation_1h: None, long_context: None }),
    ("*-codex-max", Price { input: 8.0, output: 32.0, cached: Some(4.0), reasoning: Some(48.0), cache_creation: Some(8.0), cache_creation_1h: None, long_context: None }),
    ("*-codex-mini-*", Price { input: 1.5, output: 6.0, cached: Some(0.75), reasoning: Some(9.0), cache_creation: Some(1.5), cache_creation_1h: None, long_context: None }),
    ("*-codex-mini", Price { input: 1.5, output: 6.0, cached: Some(0.75), reasoning: Some(9.0), cache_creation: Some(1.5), cache_creation_1h: None, long_context: None }),
    ("*-codex-low", Price { input: 1.75, output: 14.0, cached: Some(0.175), reasoning: Some(14.0), cache_creation: Some(1.75), cache_creation_1h: None, long_context: None }),
    ("*-codex-none", Price { input: 1.75, output: 14.0, cached: Some(0.175), reasoning: Some(14.0), cache_creation: Some(1.75), cache_creation_1h: None, long_context: None }),
    ("*-codex-spark", Price { input: 3.0, output: 12.0, cached: Some(0.3), reasoning: Some(12.0), cache_creation: Some(3.0), cache_creation_1h: None, long_context: None }),
    ("codex-*", Price { input: 1.75, output: 14.0, cached: Some(0.175), reasoning: Some(14.0), cache_creation: Some(1.75), cache_creation_1h: None, long_context: None }),
    ("*-codex", Price { input: 1.75, output: 14.0, cached: Some(0.175), reasoning: Some(14.0), cache_creation: Some(1.75), cache_creation_1h: None, long_context: None }),
    ("claude-opus-*", Price { input: 5.0, output: 25.0, cached: Some(0.5), reasoning: Some(25.0), cache_creation: Some(6.25), cache_creation_1h: None, long_context: None }),
    ("claude-sonnet-*", Price { input: 3.0, output: 15.0, cached: Some(0.3), reasoning: Some(15.0), cache_creation: Some(3.75), cache_creation_1h: None, long_context: None }),
    ("claude-haiku-*", Price { input: 1.0, output: 5.0, cached: Some(0.1), reasoning: Some(5.0), cache_creation: Some(1.25), cache_creation_1h: None, long_context: None }),
    ("claude-*", Price { input: 3.0, output: 15.0, cached: Some(0.3), reasoning: Some(15.0), cache_creation: Some(3.75), cache_creation_1h: None, long_context: None }),
    ("gemini-*-flash-lite", Price { input: 0.15, output: 1.25, cached: Some(0.015), reasoning: Some(1.875), cache_creation: Some(0.15), cache_creation_1h: None, long_context: None }),
    ("gemini-*-flash", Price { input: 0.3, output: 2.5, cached: Some(0.03), reasoning: Some(3.75), cache_creation: Some(0.3), cache_creation_1h: None, long_context: None }),
    ("gemini-*-pro", Price { input: 2.0, output: 12.0, cached: Some(0.25), reasoning: Some(18.0), cache_creation: Some(2.0), cache_creation_1h: None, long_context: None }),
    ("gemini-helium*", Price { input: 1.5, output: 7.5, cached: Some(0.075), reasoning: Some(7.5), cache_creation: Some(1.5), cache_creation_1h: None, long_context: None }),
    ("gemini-4-hydrogen*", Price { input: 1.5, output: 7.5, cached: Some(0.075), reasoning: Some(7.5), cache_creation: Some(1.5), cache_creation_1h: None, long_context: None }),
    ("gemini-4-*", Price { input: 2.0, output: 10.0, cached: Some(0.1), reasoning: Some(10.0), cache_creation: Some(0.1875), cache_creation_1h: None, long_context: None }),
    ("gemini-3-*", Price { input: 0.5, output: 3.0, cached: Some(0.03), reasoning: Some(4.5), cache_creation: Some(0.5), cache_creation_1h: None, long_context: None }),
    ("gemini-2.5-*", Price { input: 0.3, output: 2.5, cached: Some(0.03), reasoning: Some(3.75), cache_creation: Some(0.3), cache_creation_1h: None, long_context: None }),
    ("gemini-*", Price { input: 0.5, output: 3.0, cached: Some(0.03), reasoning: Some(4.5), cache_creation: Some(0.5), cache_creation_1h: None, long_context: None }),
    ("gpt-5.6-*", Price { input: 2.5, output: 15.0, cached: Some(0.25), reasoning: Some(15.0), cache_creation: Some(2.5), cache_creation_1h: None, long_context: None }),
    ("gpt-5.3-*", Price { input: 1.75, output: 14.0, cached: Some(0.175), reasoning: Some(14.0), cache_creation: Some(1.75), cache_creation_1h: None, long_context: None }),
    ("gpt-5.2-*", Price { input: 1.75, output: 14.0, cached: Some(0.175), reasoning: Some(14.0), cache_creation: Some(1.75), cache_creation_1h: None, long_context: None }),
    ("gpt-5.1-*", Price { input: 1.25, output: 10.0, cached: Some(0.625), reasoning: Some(10.0), cache_creation: Some(1.25), cache_creation_1h: None, long_context: None }),
    ("gpt-5-*", Price { input: 1.25, output: 10.0, cached: Some(0.625), reasoning: Some(10.0), cache_creation: Some(1.25), cache_creation_1h: None, long_context: None }),
    ("gpt-5*", Price { input: 1.25, output: 10.0, cached: Some(0.625), reasoning: Some(10.0), cache_creation: Some(1.25), cache_creation_1h: None, long_context: None }),
    ("gpt-4o-*", Price { input: 0.15, output: 0.6, cached: Some(0.075), reasoning: Some(0.9), cache_creation: Some(0.15), cache_creation_1h: None, long_context: None }),
    ("gpt-4o", Price { input: 2.5, output: 10.0, cached: Some(1.25), reasoning: Some(15.0), cache_creation: Some(2.5), cache_creation_1h: None, long_context: None }),
    ("gpt-4*", Price { input: 2.5, output: 10.0, cached: Some(1.25), reasoning: Some(15.0), cache_creation: Some(2.5), cache_creation_1h: None, long_context: None }),
    ("o1-*", Price { input: 3.0, output: 12.0, cached: Some(1.5), reasoning: Some(18.0), cache_creation: Some(3.0), cache_creation_1h: None, long_context: None }),
    ("o1", Price { input: 15.0, output: 60.0, cached: Some(7.5), reasoning: Some(90.0), cache_creation: Some(15.0), cache_creation_1h: None, long_context: None }),
    ("o3-*", Price { input: 10.0, output: 40.0, cached: Some(5.0), reasoning: Some(60.0), cache_creation: Some(10.0), cache_creation_1h: None, long_context: None }),
    ("o4-*", Price { input: 2.0, output: 8.0, cached: Some(1.0), reasoning: Some(12.0), cache_creation: Some(2.0), cache_creation_1h: None, long_context: None }),
    ("qwen3-coder-*", Price { input: 1.0, output: 4.0, cached: Some(0.5), reasoning: Some(6.0), cache_creation: Some(1.0), cache_creation_1h: None, long_context: None }),
    ("qwen*-coder-*", Price { input: 1.0, output: 4.0, cached: Some(0.5), reasoning: Some(6.0), cache_creation: Some(1.0), cache_creation_1h: None, long_context: None }),
    ("qwen*", Price { input: 0.5, output: 2.0, cached: Some(0.25), reasoning: Some(3.0), cache_creation: Some(0.5), cache_creation_1h: None, long_context: None }),
    ("kimi-*-thinking", Price { input: 1.8, output: 7.2, cached: Some(0.9), reasoning: Some(10.8), cache_creation: Some(1.8), cache_creation_1h: None, long_context: None }),
    ("kimi-k3*", Price { input: 3.0, output: 15.0, cached: Some(0.3), reasoning: Some(15.0), cache_creation: Some(3.0), cache_creation_1h: None, long_context: None }),
    ("kimi-k2*", Price { input: 1.2, output: 4.8, cached: Some(0.6), reasoning: Some(7.2), cache_creation: Some(1.2), cache_creation_1h: None, long_context: None }),
    ("kimi-*", Price { input: 1.0, output: 4.0, cached: Some(0.5), reasoning: Some(6.0), cache_creation: Some(1.0), cache_creation_1h: None, long_context: None }),
    ("deepseek-*reasoner*", Price { input: 0.14, output: 0.28, cached: Some(0.0028), reasoning: Some(0.28), cache_creation: Some(0.14), cache_creation_1h: None, long_context: None }),
    ("deepseek-r*", Price { input: 0.14, output: 0.28, cached: Some(0.0028), reasoning: Some(0.28), cache_creation: Some(0.14), cache_creation_1h: None, long_context: None }),
    ("deepseek-v*", Price { input: 0.14, output: 0.28, cached: Some(0.0028), reasoning: Some(0.28), cache_creation: Some(0.14), cache_creation_1h: None, long_context: None }),
    ("deepseek-*", Price { input: 0.14, output: 0.28, cached: Some(0.0028), reasoning: Some(0.28), cache_creation: Some(0.14), cache_creation_1h: None, long_context: None }),
    ("glm-5*", Price { input: 1.0, output: 4.0, cached: Some(0.5), reasoning: Some(6.0), cache_creation: Some(1.0), cache_creation_1h: None, long_context: None }),
    ("glm-4*", Price { input: 0.75, output: 3.0, cached: Some(0.375), reasoning: Some(4.5), cache_creation: Some(0.75), cache_creation_1h: None, long_context: None }),
    ("glm-*", Price { input: 0.5, output: 2.0, cached: Some(0.25), reasoning: Some(3.0), cache_creation: Some(0.5), cache_creation_1h: None, long_context: None }),
    ("MiniMax-*", Price { input: 0.5, output: 2.0, cached: Some(0.25), reasoning: Some(3.0), cache_creation: Some(0.5), cache_creation_1h: None, long_context: None }),
    ("minimax-*", Price { input: 0.5, output: 2.0, cached: Some(0.25), reasoning: Some(3.0), cache_creation: Some(0.5), cache_creation_1h: None, long_context: None }),
    ("grok-code-*", Price { input: 0.5, output: 2.0, cached: Some(0.25), reasoning: Some(3.0), cache_creation: Some(0.5), cache_creation_1h: None, long_context: None }),
    ("grok-*", Price { input: 0.5, output: 2.0, cached: Some(0.25), reasoning: Some(3.0), cache_creation: Some(0.5), cache_creation_1h: None, long_context: None }),
];

pub fn is_free_model(model: &str) -> bool {
    let lower = model.to_ascii_lowercase();
    FREE_MODEL_NAMESPACES.iter().any(|ns| lower.starts_with(ns))
}

/// Upstream `matchPattern`: `*` is a wildcard, everything else literal, case-insensitive.
pub fn match_pattern(pattern: &str, model: &str) -> bool {
    let pat = pattern.to_ascii_lowercase();
    let text = model.to_ascii_lowercase();
    let parts: Vec<&str> = pat.split('*').collect();
    if parts.len() == 1 {
        return text == pat;
    }
    // Upstream builds `^a.*b.*c$`: first segment anchors the start, last anchors the end,
    // middle segments must appear in order between them.
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !text.starts_with(first) || !text.ends_with(last) || text.len() < first.len() + last.len() {
        return false;
    }
    let mut rest = &text[first.len()..text.len() - last.len()];
    for mid in &parts[1..parts.len() - 1] {
        match rest.find(mid) {
            Some(i) => rest = &rest[i + mid.len()..],
            None => return false,
        }
    }
    true
}

fn lookup_table<'a>(table: &'a [(&str, Price)], key: &str) -> Option<&'a Price> {
    table.iter().find(|(k, _)| *k == key).map(|(_, p)| p)
}

pub fn provider_pricing_only(provider: &str, model: &str) -> Option<Price> {
    if model.is_empty() {
        return None;
    }
    PROVIDER_PRICING
        .iter()
        .find(|(p, _)| *p == provider)
        .and_then(|(_, models)| lookup_table(models, model).copied())
}

pub fn static_model_pricing(model: &str) -> Option<Price> {
    if model.is_empty() {
        return None;
    }
    if is_free_model(model) {
        return Some(ZERO_PRICING);
    }
    let base = model.rsplit('/').next().unwrap_or(model);
    if let Some(p) = lookup_table(MODEL_PRICING, base).or_else(|| lookup_table(MODEL_PRICING, model)) {
        return Some(*p);
    }
    PATTERN_PRICING
        .iter()
        .find(|(pat, _)| match_pattern(pat, base) || match_pattern(pat, model))
        .map(|(_, p)| *p)
}

/// Upstream `getPricingForModel` (static tables only; user overrides merge in the caller).
pub fn get_pricing_for_model(provider: &str, model: &str) -> Option<Price> {
    if model.is_empty() {
        return None;
    }
    provider_pricing_only(provider, model).or_else(|| static_model_pricing(model))
}

/// Upstream `calculateCostFromTokens`. `prompt_tokens` is cache-inclusive, so
/// cached and cache-creation are subtracted from the full-rate input count.
/// `cached`, `reasoning` and `cache_creation` fall back like JS `||`: a zero
/// or missing rate falls back to the input or output rate.
pub fn calculate_cost_from_tokens(t: &crate::services::pricing::TokenCounts, p: &Price) -> f64 {
    let m = 1_000_000.0;
    let or = |v: Option<f64>, fallback: f64| v.filter(|x| *x != 0.0).unwrap_or(fallback);
    let cached = t.cached_tokens as f64;
    let cache_creation = t.cache_creation_tokens as f64;
    let non_cached = (t.prompt_tokens as f64 - cached - cache_creation).max(0.0);

    let active_tier = p
        .long_context
        .filter(|lc| t.prompt_tokens > lc.threshold);
    let r_input = active_tier.map_or(p.input, |lc| lc.input);
    let r_output = active_tier.map_or(p.output, |lc| lc.output);
    let r_cached = active_tier.map_or(p.cached, |lc| lc.cached.or(p.cached));
    let r_reasoning = active_tier.map_or(p.reasoning, |lc| lc.reasoning.or(p.reasoning));
    let r_cache_creation = active_tier.map_or(p.cache_creation, |lc| lc.cache_creation.or(p.cache_creation));
    let r_cache_creation_1h = active_tier.map_or(p.cache_creation_1h, |lc| lc.cache_creation_1h.or(p.cache_creation_1h));

    let mut cost = non_cached * (r_input / m);
    if t.cached_tokens > 0 {
        cost += cached * (or(r_cached, r_input) / m);
    }
    let output = t.completion_tokens.max(0);
    let mut reasoning = t.reasoning_tokens.max(0);
    let visible_output = if t.reasoning_included_in_output {
        reasoning = reasoning.min(output);
        output - reasoning
    } else {
        output
    };
    cost += visible_output as f64 * (r_output / m);
    cost += reasoning as f64 * (or(r_reasoning, r_output) / m);
    if t.cache_creation_tokens > 0 {
        let one_hour = t.cache_creation_1h_tokens.max(0).min(t.cache_creation_tokens);
        let five_minute = t.cache_creation_tokens - one_hour;
        cost += (five_minute as f64) * (or(r_cache_creation, r_input) / m);
        cost += (one_hour as f64) * (or(r_cache_creation_1h, r_input * 2.0) / m);
    }
    cost
}

/// Token counts after upstream `canonicalizeUsage` (cache-inclusive prompt).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TokenCounts {
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub cached_tokens: i64,
    pub cache_creation_tokens: i64,
    pub cache_creation_1h_tokens: i64,
    pub reasoning_tokens: i64,
    pub reasoning_included_in_output: bool,
}

/// Upstream `canonicalizeUsage`: fold Claude-style cache fields into a cache-inclusive prompt.
/// Accepts OpenAI, Anthropic and nested `prompt_tokens_details` shapes.
pub fn canonicalize_usage(u: &serde_json::Value) -> TokenCounts {
    let num = |k: &str| u.get(k).and_then(serde_json::Value::as_f64).filter(|n| n.is_finite()).map(|n| n as i64);
    let nested = |group: &str, k: &str| u.get(group).and_then(|d| d.get(k)).and_then(serde_json::Value::as_i64);
    let completion = num("completion_tokens").or(num("output_tokens")).unwrap_or(0);
    let response_reasoning = nested("output_tokens_details", "reasoning_tokens").filter(|&n| n > 0);
    let chat_reasoning = nested("completion_tokens_details", "reasoning_tokens").filter(|&n| n > 0);
    let reasoning = response_reasoning.or(chat_reasoning).or(num("reasoning_tokens")).unwrap_or(0);
    let raw_prompt = num("prompt_tokens").or(num("input_tokens")).unwrap_or(0);
    let reasoning_included_in_output = reasoning > 0 && (
        response_reasoning.is_some()
        || (chat_reasoning.is_some() && num("total_tokens") != Some(raw_prompt.saturating_add(completion).saturating_add(reasoning)))
        || u["reasoning_included_in_output"].as_bool() == Some(true)
        || num("reasoning_included_in_output") == Some(1)
    );
    let cache_creation = num("cache_creation_input_tokens").or(nested("prompt_tokens_details", "cache_creation_tokens")).unwrap_or(0);
    let cache_creation_1h = nested("cache_creation", "ephemeral_1h_input_tokens")
        .or_else(|| num("cache_creation_1h_input_tokens"))
        .filter(|&n| n > 0)
        .unwrap_or(0);
    let mut prompt = raw_prompt;
    let cached;
    if num("cached_tokens").is_none() && (num("cache_read_input_tokens").is_some() || num("cache_creation_input_tokens").is_some()) {
        cached = num("cache_read_input_tokens").unwrap_or(0);
        prompt += cached + cache_creation;
    } else {
        cached = num("cached_tokens").or(nested("prompt_tokens_details", "cached_tokens")).or(nested("input_tokens_details", "cached_tokens")).unwrap_or(0);
    }
    TokenCounts { prompt_tokens: prompt, completion_tokens: completion, cached_tokens: cached, cache_creation_tokens: cache_creation, cache_creation_1h_tokens: cache_creation_1h, reasoning_tokens: reasoning, reasoning_included_in_output }
}

#[cfg(test)]
#[test]
fn reasoning_cost_respects_provider_output_accounting() {
    use serde_json::json;
    let price = Price { output: 10.0, reasoning: Some(20.0), ..ZERO_PRICING };
    for (usage, cost) in [
        (json!({"output_tokens":200,"output_tokens_details":{"reasoning_tokens":50}}), 0.0025),
        (json!({"completion_tokens":200,"completion_tokens_details":{"reasoning_tokens":50},"total_tokens":250}), 0.003),
        (json!({"completion_tokens":200,"completion_tokens_details":{"reasoning_tokens":50}}), 0.0025),
        (json!({"completion_tokens":200,"reasoning_tokens":50}), 0.003),
    ] {
        let tokens = canonicalize_usage(&usage);
        assert_eq!(tokens.completion_tokens, 200);
        assert!((calculate_cost_from_tokens(&tokens, &price) - cost).abs() < 1e-9);
    }
}

/// Upstream `getPricingForModel` with user overrides & models.dev catalog fallback:
/// user DB override -> PROVIDER_PRICING -> synced catalog pricing -> static MODEL_PRICING/PATTERN_PRICING.
pub async fn resolve_price(pool: &sqlx::PgPool, provider: &str, model: &str) -> Option<Price> {
    if let Ok(Some(raw)) = crate::db::kv_get(pool, "pricing", provider).await {
        if let Ok(serde_json::Value::Object(models)) = serde_json::from_str::<serde_json::Value>(&raw) {
            if let Some(p) = models.get(model).and_then(parse_user_price) {
                return Some(p);
            }
        }
    }
    if let Some(p) = provider_pricing_only(provider, model) {
        return Some(p);
    }
    if is_free_model(model) {
        return Some(ZERO_PRICING);
    }
    if let Some(v) = crate::services::catalog_override::get_catalog_pricing(provider, model)
        && let Some(p) = parse_user_price(&v)
    {
        return Some(p);
    }
    static_model_pricing(model)
}

fn parse_user_price(v: &serde_json::Value) -> Option<Price> {
    let f = |k: &str| v.get(k).and_then(serde_json::Value::as_f64).filter(|n| n.is_finite() && *n >= 0.0);
    let long_context = v.get("long_context").and_then(|lc| {
        let threshold = lc.get("threshold").and_then(serde_json::Value::as_i64)?;
        let lf = |k: &str| lc.get(k).and_then(serde_json::Value::as_f64).filter(|n| n.is_finite() && *n >= 0.0);
        Some(LongContextPrice {
            threshold,
            input: lf("input")?,
            output: lf("output")?,
            cached: lf("cached"),
            reasoning: lf("reasoning"),
            cache_creation: lf("cache_creation"),
            cache_creation_1h: lf("cache_creation_1h"),
        })
    });
    Some(Price {
        input: f("input")?,
        output: f("output")?,
        cached: f("cached"),
        reasoning: f("reasoning"),
        cache_creation: f("cache_creation"),
        cache_creation_1h: f("cache_creation_1h"),
        long_context,
    })
}

/// Cost in USD for one usage row. Unpriced models cost 0, as upstream does.
pub async fn cost_for(pool: &sqlx::PgPool, provider: &str, model: &str, t: &TokenCounts) -> f64 {
    if provider.is_empty() || model.is_empty() {
        return 0.0;
    }
    resolve_price(pool, provider, model).await.map_or(0.0, |p| calculate_cost_from_tokens(t, &p))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Oracle values computed by 9router-pro open-sse/providers/pricing.js (node, same tables).
    #[test]
    fn cost_matches_upstream_calculate_cost_from_tokens() {
        // getPricingForModel("openai","gpt-4o") -> MODEL_PRICING; 1000*2.5/1e6 + 500*10/1e6
        let p = get_pricing_for_model("openai", "gpt-4o").unwrap();
        let t = TokenCounts { prompt_tokens: 1000, completion_tokens: 500, ..Default::default() };
        assert!((calculate_cost_from_tokens(&t, &p) - 0.0075).abs() < 1e-12);
        // Claude cache: prompt 1000 includes 400 cached + 100 cache-creation.
        let p = get_pricing_for_model("anthropic", "claude-sonnet-4-6").unwrap();
        let t = canonicalize_usage(&serde_json::json!({"prompt_tokens":1000,"completion_tokens":200,"cached_tokens":400,"cache_creation_input_tokens":100}));
        assert!((calculate_cost_from_tokens(&t, &p) - 0.004995).abs() < 1e-12);
    }

    // Oracle (node, upstream getPricingForModel("nope", m)): these must match exactly.
    #[test]
    fn unknown_and_pattern_models_match_upstream_lookup() {
        assert!(get_pricing_for_model("nope", "unknown-model-x").is_none());
        let g = get_pricing_for_model("nope", "gpt-4o").unwrap();
        assert_eq!((g.input, g.output, g.cached, g.reasoning, g.cache_creation), (2.5, 10.0, Some(1.25), Some(15.0), Some(2.5)));
        let g = get_pricing_for_model("nope", "vendor/gpt-4o-mini").unwrap();
        assert_eq!(g.input, 0.15);
        let g = get_pricing_for_model("nope", "codex-mini").unwrap();
        assert_eq!(g.input, 1.75);
        let g = get_pricing_for_model("nope", "qwen3-coder-plus").unwrap();
        assert_eq!(g.input, 1.0);
        let g = get_pricing_for_model("nope", "deepseek-reasoner-x").unwrap();
        assert_eq!(g.input, 0.14);
    }

    // Oracle: getPricingForModel("cline","cline-free/deepseek-v4.1-flash") -> ZERO_PRICING.
    #[test]
    fn free_namespace_never_inherits_paid_rate() {
        let p = get_pricing_for_model("cline", "cline-free/deepseek-v4.1-flash").unwrap();
        assert_eq!(p, ZERO_PRICING);
        assert!(get_pricing_for_model("nope", "unknown-model-x").is_none());
    }

    // Oracle: getPricingForModel("gh","gpt-5.3-codex") -> PROVIDER_PRICING override (1M/1M -> 15.75).
    #[test]
    fn provider_override_beats_canonical_table() {
        let p = get_pricing_for_model("gh", "gpt-5.3-codex").unwrap();
        let t = TokenCounts { prompt_tokens: 1_000_000, completion_tokens: 1_000_000, ..Default::default() };
        assert!((calculate_cost_from_tokens(&t, &p) - 15.75).abs() < 1e-9);
    }

    #[test]
    fn claude_published_rates_1h_cache_and_long_context_tier() {
        assert_eq!(get_pricing_for_model("claude", "claude-sonnet-5-5").unwrap().cached, Some(0.10));
        assert_eq!(get_pricing_for_model("claude", "claude-fable-5-1").unwrap().cached, Some(0.25));

        let haiku = get_pricing_for_model("claude", "claude-haiku-5-5").unwrap();
        let under = canonicalize_usage(&serde_json::json!({
            "input_tokens": 50_000,
            "output_tokens": 1_000,
            "cache_creation_input_tokens": 10_000,
            "cache_creation": { "ephemeral_1h_input_tokens": 4_000 }
        }));
        assert_eq!(under.cache_creation_1h_tokens, 4_000);
        let cost_under = calculate_cost_from_tokens(&under, &haiku);
        // 50000*0.10 + 6000*0.125 + 4000*0.20 + 1000*0.50 = 0.00705
        assert!((cost_under - 0.00705).abs() < 1e-9, "{cost_under}");

        let over = TokenCounts {
            prompt_tokens: 120_000,
            completion_tokens: 1_000,
            ..Default::default()
        };
        let cost_over = calculate_cost_from_tokens(&over, &haiku);
        // 5x long_context tier: 120000*0.50 + 1000*2.50 = 0.0625
        assert!((cost_over - 0.0625).abs() < 1e-9, "{cost_over}");
    }
}
