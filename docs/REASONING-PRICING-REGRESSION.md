# Dashboard reasoning pricing — PR #5634

Nested Responses reasoning is included in output. Chat Completions reasoning is included unless total_tokens explicitly accounts for it separately. Rust partitions priced output without altering dashboard token counts. Existing rows are not repriced.

Verified: `reasoning_cost_respects_provider_output_accounting`, `codex_responses_tokens_reach_recent_and_totals` (stream/non-stream, 24h/7d), isolated full suite 507 passed, offline build and diff check passed. No live provider or deployment.
