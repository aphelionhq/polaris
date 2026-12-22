# AGENTS.md

Guidance for AI agents working in this repository (`polaris`).

## What this is

Polaris is an AI routing gateway: one Rust binary (axum + sqlx on PostgreSQL) with an embedded dashboard. It is a
rewrite of [9Router](https://github.com/decolua/9router) and
[9router-pro](https://github.com/giienew/9router-pro) that keeps their data model, bcrypt dashboard passwords,
provider registry and `/v1` + `/api` shapes. There is no Node.js at runtime. It serves OpenAI, Anthropic, Gemini and
Responses compatible APIs, with provider and account fallback, cooldowns, a token saver and usage tracking.

Two routes are intentionally unsupported: `/api/providers/web-login` (needs an interactive browser) and
`/api/version/update` (self-replacing binary).

## Layout

| Path | Role |
| --- | --- |
| `src/main.rs`, `src/config.rs` | CLI (`polaris [serve]`), environment |
| `src/server.rs` | Router: public APIs, management APIs, dashboard pages, `/api/health` |
| `src/db.rs` | PostgreSQL persistence |
| `src/crypto.rs`, `src/ssrf.rs` | Credential encryption, outbound request guard |
| `src/api/` | `/v1` and `/api` routes, grouped in `src/api/routes/` |
| `src/handlers/` | Chat core, SSE streaming; `media/` for TTS, STT, images, videos, embeddings |
| `src/translator/` | Format translation with OpenAI as the pivot (Claude, Gemini, Responses, Kiro, Cursor, ...) |
| `src/executors/` | One upstream executor per provider protocol |
| `src/providers/` | Provider registry, schema and pricing JSON |
| `src/routing/` | Combo and account fallback, cooldowns, 429 classification |
| `src/services/` | Token saver (RTK, Headroom), model catalogs, rate limits; `usage/` for per-provider quota |
| `src/oauth/` | OAuth flows and token refresh |
| `src/dashboard/` | Dashboard in plain HTML, JS and CSS, embedded with `include_str!` |
| `scripts/` | Branch and commit checks, release notes, deploy, SQLite to PostgreSQL migration, upstream diff helpers |
| `docs/` | Parity checklists, merge log, Git process, brand assets |

## Non-negotiables

1. **Review security first.** Check, in order: authentication and authorization, credential encryption and leaks,
   forwarding-header trust, SSRF, token refresh. Then check routing, translation, streaming and error handling.
2. **Never commit or print secrets.** No `.env`, tokens, cookies, database files or production payloads in code,
   logs, issues or PRs. Use synthetic fixtures. Secrets come from the environment or the data directory only.
3. **Preserve API behavior** unless the change explicitly fixes it. Existing 9Router clients must keep working.
4. **Keep fixes small and include a regression test** with a reproducer. Link upstream issues with full URLs.
5. **Tests use `TEST_DATABASE_URL`, never a production database.** Live provider checks are opt-in and can consume
   account quota. Never rotate production tokens or change production data in a test.
6. **`master` is locked.** Never push to it, merge into it or bypass its ruleset. Do not deploy from a PR.
7. **History pruning is permanent.** Do not enable it without an independent `pg_dump` backup.

## Commands

```bash
cargo build --locked
cargo test --locked
cargo clippy --all-targets

export DATABASE_URL=postgres://polaris:change-me@127.0.0.1:5432/polaris
cargo run -- serve --port 20127 --data-dir ./data
curl -fsS http://127.0.0.1:20127/api/health
```

CLI flags override environment variables: `--port`, `--data-dir`, `--host`, `--database-url`.
`bun run up|down|restart|logs|rollback` calls `orc` on the VPS and `docker compose` elsewhere (`rollback` is VPS only).

## Configuration

| Variable | Default | Purpose |
| --- | --- | --- |
| `DATABASE_URL` | required | PostgreSQL URL (`POLARIS_DATABASE_URL` takes precedence) |
| `PORT`, `HOST` | `20127`, `127.0.0.1` | Listen address. Use `0.0.0.0` only in containers or behind a firewall |
| `DATA_DIR` | `~/.9router` | `jwt-secret`, `auth/thinking-cache.key`, catalog overrides, supervised process state |
| `DASHBOARD_PASSWORD` | none | Dashboard password. Falls back to the one in the `settings` row |
| `JWT_SECRET` | `<DATA_DIR>/jwt-secret` | Signs dashboard sessions |
| `GEMINI_CLI_OAUTH_CLIENT_*`, `ANTIGRAVITY_OAUTH_CLIENT_*`, `IFLOW_OAUTH_CLIENT_SECRET` | none | Provider OAuth clients |
| `RUST_LOG` | `polaris=info` | Log filter |

See `.env.example` for the rest.

## API and routing behavior

- `POST /v1/chat/completions`, `/v1/messages`, `/v1/responses` and `/v1beta/models/*` need
  `Authorization: Bearer <key>` or `x-api-key`. `GET /v1/models` needs an API key too.
- `/api/*` management routes use the dashboard session. `GET /api/health` is the liveness check.
- A combo falls back to its next member when a member sends no first response within 60 s, or when an account is
  rate limited. `retry-after` and `resets_in_seconds` set the cooldown.

## Branch, commit and PR rules

Install the hooks once per clone: `git config core.hooksPath .githooks`.

1. **Branch:** `PLS-NNN/<type>-<kebab-description>` cut from an up-to-date `origin/develop`, for example with
   `scripts/new-branch.sh feat-my-change`. Types: `feat`, `fix`, `refactor`, `perf`, `docs`, `test`, `build`, `ci`,
   `chore`, `core`, `style`, `revert`.
2. **Commit:** Conventional Commits in English: `<type>(<scope>): <subject>`. Imperative, lowercase start, no
   trailing period, 72 characters or fewer. `core` is a branch type only. Scopes include `api`, `dashboard`, `db`,
   `providers`, `translator`, `executors`, `handlers`, `routing`, `oauth`, `ci`.
3. **Never add an AI co-author line.** The `commit-msg` hook rejects it. Disclose AI use in the PR description.
4. **Stage files explicitly** and review `git diff --cached`. One commit per coherent change.
5. **PR into `develop`** with a Conventional Commit title and the template filled in: security impact, test commands
   and observed results. Add the PR's line to `docs/MERGES.md` and resolve review conversations before merging.
6. **Squash merge** with the exact subject `improved: #N`:
   `gh pr merge N --squash --subject "improved: #N"`. Feature branches are never deleted.

The release and hotfix flows to `master` are on hold while it is locked.

## Documentation

| Document | Content |
| --- | --- |
| [`README.md`](README.md) | Features, quick start, Docker, configuration |
| [`CONTRIBUTING.md`](CONTRIBUTING.md) | Contribution and security review rules |
| [`docs/github/`](docs/github/) | Full commit, branch and PR rules |
| [`docs/MERGES.md`](docs/MERGES.md) | One line per merged PR |
| [`docs/PARITY-API.md`](docs/PARITY-API.md) | Route by route port status |
| [`docs/PARITY-EXECUTORS.md`](docs/PARITY-EXECUTORS.md) | Executor port status |
| [`docs/PARITY-SERVICES.md`](docs/PARITY-SERVICES.md) | Service port status |
| [`docs/PARITY-DASHBOARD.md`](docs/PARITY-DASHBOARD.md) | Dashboard pages and routes |
| [`docs/PARITY-DASHBOARD-MEASUREMENTS.md`](docs/PARITY-DASHBOARD-MEASUREMENTS.md) | What the parity counts do and do not prove |
| [`docs/GAP-REA.md`](docs/GAP-REA.md) | Heuristic gap report. Check each row by hand |
| [`docs/DASHBOARD-UPSTREAM-TRIAGE.md`](docs/DASHBOARD-UPSTREAM-TRIAGE.md) | Upstream issues reviewed for the dashboard |
| [`docs/REASONING-PRICING-REGRESSION.md`](docs/REASONING-PRICING-REGRESSION.md) | How reasoning tokens are priced |

Update the matching parity file when you port or change an upstream behavior.
