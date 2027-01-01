# Merge log

Every feature branch merges into `develop` as a squash commit titled `improved: #<PR number>`.
One line per merge, added in the PR itself right before it is merged (`develop` only accepts PRs).

| PR | Branch | Title | Merged |
|----|--------|-------|--------|
| #1 | `PLS-001/ci-merge-subject-guard` | ci: enforce improved subject and lock master | 2026-11-15 |
| #2 | `PLS-002/ci-fix-merge-subject-yaml` | ci: fix merge subject workflow yaml | 2026-11-15 |
| #3 | `PLS-005/fix-upstream-media-api` | fix: upstream media and api issues | 2026-11-15 |
| #4 | `PLS-003/fix-upstream-stream-translator` | fix: upstream stream and translator issues | 2026-11-15 |
| #5 | `PLS-006/feat-upstream-small-fixes` | feat: prompt injection per combo | 2026-11-15 |
| #6 | `PLS-007/fix-headroom-status-shape` | fix: token saver headroom status parity and no pro badge | 2026-11-15 |
| #7 | `PLS-008/feat-ui-remove-donate` | feat(ui): no donate, reset color, own changelog | 2026-11-15 |
| #8 | `PLS-012/fix-token-saver-parity` | fix: token saver parity (rtk default on, real test bench) | 2026-11-15 |
| #9 | `PLS-004/fix-upstream-providers` | fix: upstream kiro, qoder and kimi issues | 2026-11-15 |
| #10 | `PLS-009/feat-claude-code-latest` | Claude Code latest headers/models + quota stale fallback | 2026-11-15 |
| #11 | `PLS-010/feat-codex-latest` | Codex 0.167.1 + upstream catalog | 2026-11-15 |
| #12 | `PLS-011/feat-antigravity-gemini-latest` | feat: antigravity and gemini latest identity and catalogs | 2026-11-15 |
| #13 | `PLS-012/fix-token-saver-prod-layout` | fix: token saver layout matches prod | 2026-11-15 |
| #14 | `PLS-013/fix-sidebar-mac-dots` | fix: restore macOS dots in sidebar | 2026-11-15 |
| #15 | `PLS-015/feat-decolua-theme` | feat: decolua light/dark theme, neutral icons, header search fix | 2026-11-15 |
| #16 | `PLS-014/fix-oauth-start-flows` | fix: oauth start flows, identity and google params | 2026-11-15 |
| #17 | `PLS-016/fix-conn-search-empty` | fix: provider search box survives empty results | 2026-11-15 |
| #18 | `PLS-017/fix-model-test-via-router` | fix: model Test pings through the router like Node | 2026-11-15 |
| #19 | `PLS-018/fix-upstream-model-id` | fix: antigravity sends upstream model id like Node | 2026-11-15 |
| #20 | `PLS-019/feat-usage-live-active` | feat: usage page live in-flight requests | 2026-11-15 |
| #21 | `PLS-020/feat-usage-recent-requests` | feat: usage Recent Requests live | 2026-11-15 |
| #22 | `PLS-023/perf-db-read-pool-sol` | perf: read-only sqlite pool for dashboard reads | 2026-11-15 |
| #23 | `PLS-024/perf-usage-stats` | perf: sql-aggregated usage stats with short cache | 2026-11-15 |
| #24 | `PLS-025/perf-usage-daily-rollup` | perf: usage stats from daily rollups like Node | 2026-11-15 |
| #26 | `PLS-027/ci-repository-governance` | ci: align security-first contribution and review practices | 2026-11-16 |
| #27 | `PLS-028/fix-aphelion-branding` | fix: aphelion31 branding and Rust development version | 2026-11-16 |
| #25 | `PLS-026/fix-upstream-rtk-antigravity` | fix: preserve Gemini image responses and bound RTK tool output traversal | 2026-11-16 |
| #28 | `PLS-029/fix-claude-cache-breakpoints` | fix: cache Claude tools and conversation history like Node | 2026-11-17 |
| #29 | `PLS-030/fix-headroom-cache-prefix` | fix: skip Headroom when prompt caching is in use | 2026-11-17 |
| #30 | `PLS-031/fix-codex-unsupported-fallback` | fix: fall back to next Codex account when model unsupported for that account | 2026-11-20 |
| #31 | `PLS-032/fix-codex-effort-clamp` | fix: clamp gpt-6.2 none/minimal reasoning effort to low | 2026-11-21 |
| #32 | `PLS-033/feat-dashboard-upstream-parity` | feat: dashboard upstream parity (console log filters, usage details, reasoning pricing, Headroom detect, catalog sync, backups) | 2026-11-22 |
| #35 | `PLS-034/chore-release-notes` | chore: grouped GitHub release notes and bump rule | 2026-11-22 |
| #36 | `PLS-035/fix-dashboard-system-usage` | fix: dashboard RAM/CPU/load/uptime and 7-day usage chart | 2026-11-22 |
| #39 | `PLS-036/fix-claude-reset-labels` | fix: distinguish Fable-only and full weekly Claude resets | 2026-11-22 |
| #40 | `PLS-037/fix-deepseek-web-count` | fix: count legacy DeepSeek Web connections | 2026-11-22 |
| #41 | `PLS-038/fix-web-login-ui` | fix: clarify unsupported DeepSeek Web login | 2026-11-22 |
| #42 | `PLS-039/fix-muse-web-login` | fix: clarify unsupported Muse AI Web login | 2026-11-22 |

| #43 | `PLS-040/fix-muse-discovery` | fix: link Muse Web media settings from Providers | 2026-11-22 |
| #44 | `PLS-041/fix-muse-provider-section` | fix: show Muse Web under API Key Providers | 2026-11-22 |
| #45 | `PLS-042/fix-muse-standard-card` | fix: use the standard provider card for Muse Web | 2026-11-22 |
| #46 | `PLS-044/docs-readme-stars` | docs: revamp README with CLI demo and star history | 2026-11-27 |
| #47 | `PLS-043/fix-claude5-effort` | fix: map reasoning effort to adaptive thinking for Claude 5.x | 2026-11-27 |
| #48 | `PLS-048/docs-ui-demo` | docs: add dashboard walkthrough | 2026-11-27 |
| #49 | `PLS-049/chore-rename-polaris` | chore: rename 9router to polaris and migrate branch prefix to PLS | 2026-11-27 |
| #50 | `PLS-050/fix-v1-body-limit` | fix(server): raise v1 request body limit to 64 MiB | 2026-11-30 |
| #51 | `PLS-051/perf-reduce-memory-footprint` | perf(runtime): use mimalloc and bound workers and sqlite cache | 2026-12-04 |
| #52 | `PLS-052/chore-docker-orc-log-limits` | chore(docker): add compose, healthcheck, log limits, and orc | 2026-12-05 |
| #53 | `PLS-053/feat-rtk-upstream-v0-5-128` | feat(rtk): add pytest/go-test filters, normalization, and read exemption | 2026-12-06 |
| #54 | `PLS-054/feat-claude-pricing-capabilities-catalog` | feat(claude): port OAuth fingerprint, catalog v3, capabilities, and pricing updates | 2026-12-06 |
| #55 | `PLS-055/fix-antigravity-gemini-codex-executors` | fix(executors): port antigravity, gemini, codex, azure, and codebuddy updates | 2026-12-06 |
| #56 | `PLS-056/feat-oauth-reconnect-ssrf-search` | feat(oauth): add reconnect in place, kiro error tests, and ssrf trusted origins | 2026-12-06 |
| #62 | `PLS-061/fix-polaris-branding-flash` | fix(ui): rewrite 9router branding server-side to stop refresh flash | 2026-12-08 |
| #63 | `PLS-062/feat-monitoring-disk-partitions` | feat(monitoring): show all mounted disk partitions in dashboard | 2026-12-08 |
| #64 | `PLS-063/feat-keys-quota-proxy-headroom` | feat(auth): add key limits, 429 recovery, proxy replay, and pipx | 2026-12-12 |
| #65 | `PLS-064/feat-claude-thinking-codex-mistral-responses` | feat(executors): add claude thinking, codex hardening, mistral, timeout | 2026-12-12 |
| #66 | `PLS-065/feat-google-ai-plan-minimax-kiro-caps-opencode` | feat(providers): add google-ai-plan, minimax live, kiro, caps, opencode | 2026-12-12 |
| #67 | `PLS-066/feat-media-desearch-xai-openrouter-hf-gemini-stt` | feat(media): add desearch, xai audio, openrouter tts, hf fal-ai | 2026-12-12 |
| #68 | `PLS-067/chore-bump-1-1-0` | chore(release): bump version to 1.1.0 | 2026-12-12 |
| #70 | `PLS-068/feat-codex-kimi-kiro-antigravity-cursor-v0-6-2` | feat(providers): port codex 0.177.1, kimi platform, kiro, ag, cursor | 2026-12-14 |
| #71 | `PLS-069/feat-chatgpt-plan-gaip-usage-opendesign-oauth` | feat(oauth): port chatgpt plan, google-ai-plan usage, opendesign oauth | 2026-12-14 |
| #72 | `PLS-070/chore-bump-1-2-0` | chore(release): bump version to 1.2.0 | 2026-12-14 |
| #75 | `PLS-072/fix-codex-overload-peek-and-breaker` | fix(codex): raise sse peek buffer and drop 429 from provider breaker | 2026-12-17 |
| #76 | `PLS-073/feat-9router-v0-6-3-parity` | feat(parity): port 9router v0.6.3 backend updates | 2026-12-17 |
| #77 | `PLS-074/chore-bump-1-3-0` | chore(release): bump version to 1.3.0 | 2026-12-17 |
| #79 | `PLS-079/feat-9router-v0-6-5-parity` | feat(parity): port 9router v0.6.4 and v0.6.5 backend updates | 2026-12-22 |
| #80 | `PLS-080/chore-bump-1-4-0` | chore(release): bump version to 1.4.0 | 2026-12-22 |
| #81 | `PLS-081/docs-agent-guide` | docs: add agent guide with claude and gemini pointers | 2026-12-22 |
| #82 | `PLS-082/fix-per-model-quota` | fix(routing): scope explicit model quota cooldowns | 2026-12-29 |
| #83 | `PLS-083/chore-bump-1-5-0` | chore(release): bump version to 1.5.0 | 2026-12-29 |
| #84 | `PLS-084/fix-key-usage-by-id` | fix(api): count usage stored under the key id in /v1/usage | 2026-12-31 |
| #85 | `PLS-085/chore-bump-1-6-0` | chore(release): bump version to 1.6.0 | 2026-12-31 |
| #86 | `PLS-086/feat-account-usage` | feat(api): quota of every Codex account for listed keys, 1.7.0 | 2026-12-31 |
| #88 | `PLS-088/docs-apache-license` | docs: change the license to Apache 2.0 | 2027-01-01 |
| #89 | `PLS-089/fix-codex-model-cooldown` | fix(routing): keep one refused Codex model from freezing accounts | 2027-01-01 |
