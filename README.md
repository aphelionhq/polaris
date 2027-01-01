<div align="center">

<img src="docs/brand/polaris-mark.svg" alt="Polaris" width="128">

# Polaris

<p>
  <strong>Single-binary Rust AI routing gateway — Rust rewrite of 9Router.</strong><br>
  Axum + PostgreSQL + embedded dashboard with OpenAI, Anthropic, Gemini, and Responses compatibility — zero Node.js.
</p>

[![CI](https://github.com/aphelionhq/polaris/actions/workflows/ci.yml/badge.svg?branch=develop)](https://github.com/aphelionhq/polaris/actions/workflows/ci.yml)
[![Last Commit](https://img.shields.io/github/last-commit/aphelionhq/polaris/develop?style=flat-square&logo=github)](https://github.com/aphelionhq/polaris/commits/develop)
[![Release](https://img.shields.io/github/v/release/aphelionhq/polaris?style=flat-square&logo=github)](https://github.com/aphelionhq/polaris/releases)
[![Rust](https://img.shields.io/badge/backend-Rust%20(Axum%20%2B%20sqlx)-orange?style=flat-square&logo=rust)](Cargo.toml)
[![License](https://img.shields.io/badge/license-Apache%202.0-blue?style=flat-square)](LICENSE)

[Quick start](#quick-start) · [Configuration](#configuration) · [Documentation](#documentation--development) · [Star history](#star-history)

<img src="docs/assets/ui-demo.gif" alt="Polaris dashboard walkthrough: sign in, overview, providers, combos, and usage logs" width="960">

[Watch the UI walkthrough (MP4)](docs/assets/ui-demo.mp4)

</div>

> **Attribution:** Polaris is a single-binary Rust rewrite of [9Router](https://github.com/decolua/9router) /
> [9router-pro](https://github.com/giienew/9router-pro), replacing the Next.js + Node.js runtime with one static
> Rust binary (`axum` + `sqlx` on PostgreSQL) while preserving 9Router's data model, bcrypt dashboard passwords,
> provider registry, and `/v1` + `/api` shapes. 9Router is © decolua and contributors, MIT licensed. Polaris is
> not affiliated with the upstream project.
>
> **Status:** Every `/api` and `/v1` route, 40+ executors, services, and all 25 dashboard pages are ported. Two
> browser/self-update routes are intentionally unsupported: `/api/providers/web-login` (interactive browser) and
> `/api/version/update` (self-replacing binary; reinstall a release instead). Progress is tracked in
> [`docs/PARITY-API.md`](docs/PARITY-API.md), [`docs/PARITY-EXECUTORS.md`](docs/PARITY-EXECUTORS.md),
> [`docs/PARITY-SERVICES.md`](docs/PARITY-SERVICES.md), and [`docs/GAP-REA.md`](docs/GAP-REA.md).

## Features

- Single binary with PostgreSQL storage and an embedded dashboard. No Node, npm, or Next.js at runtime.
- OpenAI-compatible API (`/v1/chat/completions`), plus Anthropic Messages (`/v1/messages`), Responses (`/v1/responses`), and Gemini (`/v1beta/models/*`) routes.
- Provider and account fallback, cooldowns, token saver (RTK / Headroom), and usage tracking.
- **Polaris Crimson (`#DC4E62`)** default theme & compass rose mark (`docs/brand/polaris-mark.svg`) across both embedded and `UI_DIR` dashboards.

<div align="center">

## Screenshots

<table>
  <tr>
    <td align="center"><a href="docs/assets/ui-login.png"><img src="docs/assets/ui-login.png" alt="Polaris sign-in screen" width="440" /></a><br>Sign In (Polaris Crimson)</td>
    <td align="center"><a href="docs/assets/ui-dashboard.png"><img src="docs/assets/ui-dashboard.png" alt="Polaris overview dashboard" width="440" /></a><br>Overview &amp; Status</td>
  </tr>
  <tr>
    <td align="center"><a href="docs/assets/ui-providers.png"><img src="docs/assets/ui-providers.png" alt="Polaris providers list" width="440" /></a><br>Providers</td>
    <td align="center"><a href="docs/assets/ui-endpoint.png"><img src="docs/assets/ui-endpoint.png" alt="Polaris endpoint and API keys" width="440" /></a><br>Endpoint &amp; API Keys</td>
  </tr>
</table>

</div>

## Benchmark

Measured on 2026-11-13: Apple Silicon Mac, release build, empty data directory, load from
[oha](https://github.com/hatoo/oha), 10 s, 32 concurrent connections.

| Metric | Polaris (Rust) |
| --- | --- |
| Binary size | 14.6 MB |
| Startup to first response | 0.65 s |
| Memory at idle (RSS) | 4.2 MB |
| Memory after load (RSS) | 9.8 MB |
| `GET /api/health` | 59,105 req/s, p50 0.17 ms, p99 6.2 ms |
| `GET /v1/models` (auth rejected path) | 25,151 req/s, p50 0.64 ms, p99 11.8 ms |

Every health request answered 200.

## Layout

```
src/api/         /v1 and /api routes (route groups in src/api/routes/)
src/handlers/    chat core, SSE streaming
src/handlers/media/  tts, stt, images, videos, embeddings
src/translator/  OpenAI-pivot format translation (Claude, Gemini, Responses, Kiro, Cursor, ...)
src/executors/   one upstream executor per provider protocol
src/routing/     combo and account fallback, cooldowns, 429 classification
src/services/    token saver (rtk), model catalogs, rate limits, usage helpers
src/services/usage/  per-provider quota fetchers
src/oauth/       OAuth flows and token refresh
src/dashboard/   dependency-free dashboard (HTML/JS/CSS embedded in the binary)
docs/            parity checklists, git process
```

## Quick start

Build from source with Rust and Cargo, then launch with a fresh local data directory:

```sh
cargo build --release
export DATABASE_URL=postgres://polaris:change-me@127.0.0.1:5432/polaris
./target/release/polaris serve --port 20127 --data-dir ./data
./target/release/polaris --version
```

In another terminal, check liveness with `curl -fsS http://127.0.0.1:20127/api/health`.

CLI flags override the matching env vars. Defaults: port `20127`, host `127.0.0.1`.

```text
polaris [serve] [--port N] [--data-dir P] [--host H] [--database-url URL]
polaris --version
polaris --help
```

## CLI demo

<img src="docs/assets/cli-demo.gif" alt="Polaris CLI starts a local server and returns HTTP 200 from GET /api/health" width="800">

## Use with an OpenAI-compatible upstream

1. Create a provider node with a base URL like `https://host/v1` and a prefix like `nr`. The response
   contains the node id (`openai-compatible-chat-...`).
2. Add a connection to that node with the upstream API key.
3. Call `/v1/chat/completions` with model `nr/<model>`, using a router API key (created on the
   dashboard Endpoint page) as the Bearer token.

Steps 1 and 2 use the management API with a dashboard session cookie (log in at `/login` first):

```sh
curl -b cookies.txt -X POST http://127.0.0.1:20127/api/provider-nodes \
  -H "Content-Type: application/json" \
  -d '{"name":"My upstream","prefix":"nr","type":"openai-compatible","apiType":"chat","baseUrl":"https://host/v1"}'

curl -b cookies.txt -X POST http://127.0.0.1:20127/api/providers \
  -H "Content-Type: application/json" \
  -d '{"provider":"<node id from step 1>","name":"main","apiKey":"<upstream key>"}'
```

Then:

```sh
curl http://127.0.0.1:20127/v1/chat/completions \
  -H "Authorization: Bearer sk-..." \
  -H "Content-Type: application/json" \
  -d '{"model": "nr/<model>", "messages": [{"role": "user", "content": "Hello"}]}'
```

## Docker

```sh
docker build -t polaris .
docker run --rm -p 127.0.0.1:20127:20127 \
  -v polaris-data:/data \
  --env-file .env \
  polaris
```

The image runs as a non-root user (uid 10001) and stores state in `/data`. Publish the port on
`127.0.0.1` unless you put the router behind an authenticated proxy.

## Configuration

| Variable | Default | Purpose |
| --- | --- | --- |
| `DATABASE_URL` | required | PostgreSQL connection URL (`POLARIS_DATABASE_URL` takes precedence). Tests use `TEST_DATABASE_URL`. |
| `PORT` | `20127` | Listen port. |
| `HOST` | `127.0.0.1` | Bind address. Use `0.0.0.0` only in containers or behind a firewall. |
| `DATA_DIR` | `~/.9router` | Directory for `jwt-secret`, `auth/thinking-cache.key` (encrypts saved reasoning, created on first use), catalog overrides and supervised process state. |
| `DASHBOARD_PASSWORD` | none | Dashboard login password. If unset, the password stored in the DB `settings` row is used. |
| `JWT_SECRET` | `<DATA_DIR>/jwt-secret` | HMAC secret for dashboard session tokens. Use a long random value. |
| `GEMINI_CLI_OAUTH_CLIENT_ID` / `_SECRET` | none | Google OAuth client for the `gemini-cli` provider. |
| `ANTIGRAVITY_OAUTH_CLIENT_ID` / `_SECRET` | none | Google OAuth client for the `antigravity` provider. |
| `IFLOW_OAUTH_CLIENT_SECRET` | none | iFlow OAuth client secret. |
| `RUST_LOG` | `polaris=info` | Log filter. |

Secrets come only from the environment or the data directory. None are compiled into the binary.
Copy `.env.example` to `.env` and fill in real values. Do not commit `.env`.

## Data safety

All state (providers, accounts, keys, combos, usage, settings) lives in PostgreSQL. Back the
database up with `pg_dump` before upgrades. History pruning is opt-in and permanent (see
`.env.example`), so enable it only after an independent backup.

## API

- `POST /v1/chat/completions`, `POST /v1/messages`, `POST /v1/responses`, `POST /v1beta/models/*`:
  require `Authorization: Bearer <key>` or `x-api-key`.
- `GET /v1/models`: requires an API key.
- `GET /api/usage?days=7`: token and request totals per provider and model.
- `GET|PUT /api/settings`: JSON object settings.
- `GET /api/health`: liveness.

Combo models fall back to the next member when a member sends no first response within 60s,
or when an account is rate limited. `retry-after` and `resets_in_seconds` set the cooldown.

## Documentation & Development

- Contribution guide: [`CONTRIBUTING.md`](CONTRIBUTING.md) · Git & PR rules: [`docs/github/`](docs/github/) · Merge log: [`docs/MERGES.md`](docs/MERGES.md)
- Setup repo hooks after cloning:

```sh
git config core.hooksPath .githooks
scripts/new-branch.sh feat-my-change   # cuts PLS-NNN/feat-my-change from origin/develop
```

- Run checks:

```sh
cargo test --locked
cargo clippy --all-targets
```

## Star history

![Cumulative star dates of current GitHub stargazers](docs/assets/stars.svg)

The [weekly workflow](.github/workflows/update-stars.yml) uses the GitHub API and `GITHUB_TOKEN`, with no paid API or external chart service. Private repos leave the job off unless `ENABLE_WEEKLY_STARS=true` is set after checking the included Actions quota and blocking overages. Direct bot commits also require the default branch rules to allow them. On protected `develop`, refresh locally and submit the SVG through a PR rather than weakening the rules:

```sh
GITHUB_TOKEN="$(gh auth token)" python3 .github/scripts/generate_stars.py
```

## License

Copyright 2026 Aphelion Cordova. Licensed under the [Apache License 2.0](LICENSE). Releases published before this change remain available under the MIT License.

9Router code is MIT licensed, and its notice is kept in [`LICENSE-9ROUTER`](LICENSE-9ROUTER).
