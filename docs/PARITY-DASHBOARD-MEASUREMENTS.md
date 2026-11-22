# Pro-to-Rust inventory and dashboard loading

- API checklist covers 196/196 Pro route files; 194/196 marked done (99.0%), 2 unsupported (`/api/providers/web-login`, `/api/version/update`). This is checklist coverage, not a differential behavior test.
- Native UI route comparison: 30/30 Pro page paths registered in `src/server.rs` after normalizing parameters and removing Next.js route groups. `/landing`, `/callback`, `/dashboard/settings/pricing` now have native handlers. Route coverage does not imply visual or functional parity.
- Cache regression check: `dashboard_assets_revalidate_without_payload` covers stale/current ETags for app.js, style.css, session.js and Codex icon. The three native code assets total 30,318 bytes uncompressed; on successful conditional revalidation their combined HTTP body is 0 bytes (not a latency measurement).
- Overview simulation: with health pending, keys, providers and combos render before health completes.
- Offline Rust build passed; isolated suite 504/504. Native page tests cover public landing/callback, callback privacy headers, and pricing authentication. Callback relay was simulated with synthetic values, not a live provider. No deployed browser timing or side-by-side Pro measurement; catalog overrides, provider flows and cross-version recovery still require verification. Do not test with the production database.
