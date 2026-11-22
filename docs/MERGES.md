# Merge log

Every feature branch merges into `develop` as a squash commit titled `improved: #<PR number>`.
One line per merge, added in the PR itself right before it is merged (`develop` only accepts PRs).

| PR | Branch | Title | Merged |
|----|--------|-------|--------|
| #1 | `NRR-001/ci-merge-subject-guard` | ci: enforce improved subject and lock master | 2026-11-15 |
| #2 | `NRR-002/ci-fix-merge-subject-yaml` | ci: fix merge subject workflow yaml | 2026-11-15 |
| #3 | `NRR-005/fix-upstream-media-api` | fix: upstream media and api issues | 2026-11-15 |
| #4 | `NRR-003/fix-upstream-stream-translator` | fix: upstream stream and translator issues | 2026-11-15 |
| #5 | `NRR-006/feat-upstream-small-fixes` | feat: prompt injection per combo | 2026-11-15 |
| #6 | `NRR-007/fix-headroom-status-shape` | fix: token saver headroom status parity and no pro badge | 2026-11-15 |
| #7 | `NRR-008/feat-ui-remove-donate` | feat(ui): no donate, reset color, own changelog | 2026-11-15 |
| #8 | `NRR-012/fix-token-saver-parity` | fix: token saver parity (rtk default on, real test bench) | 2026-11-15 |
| #9 | `NRR-004/fix-upstream-providers` | fix: upstream kiro, qoder and kimi issues | 2026-11-15 |
| #10 | `NRR-009/feat-claude-code-latest` | Claude Code latest headers/models + quota stale fallback | 2026-11-15 |
| #11 | `NRR-010/feat-codex-latest` | Codex 0.167.1 + upstream catalog | 2026-11-15 |
| #12 | `NRR-011/feat-antigravity-gemini-latest` | feat: antigravity and gemini latest identity and catalogs | 2026-11-15 |
| #13 | `NRR-012/fix-token-saver-prod-layout` | fix: token saver layout matches prod | 2026-11-15 |
| #14 | `NRR-013/fix-sidebar-mac-dots` | fix: restore macOS dots in sidebar | 2026-11-15 |
| #15 | `NRR-015/feat-decolua-theme` | feat: decolua light/dark theme, neutral icons, header search fix | 2026-11-15 |
| #16 | `NRR-014/fix-oauth-start-flows` | fix: oauth start flows, identity and google params | 2026-11-15 |
| #17 | `NRR-016/fix-conn-search-empty` | fix: provider search box survives empty results | 2026-11-15 |
| #18 | `NRR-017/fix-model-test-via-router` | fix: model Test pings through the router like Node | 2026-11-15 |
| #19 | `NRR-018/fix-upstream-model-id` | fix: antigravity sends upstream model id like Node | 2026-11-15 |
| #20 | `NRR-019/feat-usage-live-active` | feat: usage page live in-flight requests | 2026-11-15 |
| #21 | `NRR-020/feat-usage-recent-requests` | feat: usage Recent Requests live | 2026-11-15 |
| #22 | `NRR-023/perf-db-read-pool-sol` | perf: read-only sqlite pool for dashboard reads | 2026-11-15 |
| #23 | `NRR-024/perf-usage-stats` | perf: sql-aggregated usage stats with short cache | 2026-11-15 |
| #24 | `NRR-025/perf-usage-daily-rollup` | perf: usage stats from daily rollups like Node | 2026-11-15 |
| #26 | `NRR-027/ci-repository-governance` | ci: align security-first contribution and review practices | 2026-11-16 |
| #27 | `NRR-028/fix-aphelion-branding` | fix: aphelion31 branding and Rust development version | 2026-11-16 |
| #25 | `NRR-026/fix-upstream-rtk-antigravity` | fix: preserve Gemini image responses and bound RTK tool output traversal | 2026-11-16 |
| #28 | `NRR-029/fix-claude-cache-breakpoints` | fix: cache Claude tools and conversation history like Node | 2026-11-17 |
| #29 | `NRR-030/fix-headroom-cache-prefix` | fix: skip Headroom when prompt caching is in use | 2026-11-17 |
| #30 | `NRR-031/fix-codex-unsupported-fallback` | fix: fall back to next Codex account when model unsupported for that account | 2026-11-20 |
| #31 | `NRR-032/fix-codex-effort-clamp` | fix: clamp gpt-6.2 none/minimal reasoning effort to low | 2026-11-21 |
| #32 | `NRR-033/feat-dashboard-upstream-parity` | feat: dashboard upstream parity (console log filters, usage details, reasoning pricing, Headroom detect, catalog sync, backups) | 2026-11-22 |
| #35 | `NRR-034/chore-release-notes` | chore: grouped GitHub release notes and bump rule | 2026-11-22 |
| #36 | `NRR-035/fix-dashboard-system-usage` | fix: dashboard RAM/CPU/load/uptime and 7-day usage chart | 2026-11-22 |
| #39 | `NRR-036/fix-claude-reset-labels` | fix: distinguish Fable-only and full weekly Claude resets | 2026-11-22 |
| #40 | `NRR-037/fix-deepseek-web-count` | fix: count legacy DeepSeek Web connections | 2026-11-22 |
| #41 | `NRR-038/fix-web-login-ui` | fix: clarify unsupported DeepSeek Web login | 2026-11-22 |
| #42 | `NRR-039/fix-muse-web-login` | fix: clarify unsupported Muse AI Web login | 2026-11-22 |

| #43 | `NRR-040/fix-muse-discovery` | fix: link Muse Web media settings from Providers | 2026-11-22 |
| #44 | `NRR-041/fix-muse-provider-section` | fix: show Muse Web under API Key Providers | 2026-11-22 |
| #45 | `NRR-042/fix-muse-standard-card` | fix: use the standard provider card for Muse Web | 2026-11-22 |
