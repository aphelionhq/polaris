<div align="center">

# 9router

**A local AI routing gateway in one Rust binary.**

[![CI](https://github.com/aphelion31/9router/actions/workflows/ci.yml/badge.svg?branch=develop)](https://github.com/aphelion31/9router/actions/workflows/ci.yml)
[![MIT license](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

[Quick start](#quick-start) · [Configuration](#configuration) · [Star history](#star-history)

<img src="docs/assets/ui-demo.gif" alt="9router dashboard walkthrough: sign in, overview, providers, combos, and usage logs" width="960">

[Watch the UI walkthrough (MP4)](docs/assets/ui-demo.mp4)

</div>

> **Note:** this is a Rust rewrite of [9Router](https://github.com/giienew/9router-pro), the local AI routing
> gateway. 9Router's Next.js + Node server is replaced by one small Rust binary (axum + rusqlite) that serves the
> same OpenAI-compatible `/v1` API, the management `/api` and the dashboard. It keeps 9Router's SQLite schema,
> bcrypt dashboard passwords, provider registry and API shapes.
> 9Router is © decolua and contributors, MIT licensed. This rewrite is not affiliated with the upstream project.
>
> **Status: Feature parity with 9router-pro: every /api and /v1 route, all 44 executors, all services and all 25 dashboard pages are ported. Two routes are intentionally unsupported: /api/providers/web-login (needs an interactive browser) and /api/version/update (a binary can't replace itself; reinstall a release instead). Verified end to end against a live OpenAI-compatible upstream.** Progress is tracked per file in `docs/PARITY-API.md`,
> `docs/PARITY-EXECUTORS.md`, `docs/PARITY-SERVICES.md`, and the REA gap report `docs/GAP-REA.md`.
> Don't run it against a production `~/.9router` yet (see *Data safety*).

## Features

- Single binary with SQLite and an embedded dashboard. No Node, npm or Next.js at runtime.
- OpenAI-compatible API, plus Anthropic Messages, Responses and Gemini routes.
- Provider and account fallback, cooldowns and usage tracking.

## Benchmark

Measured on 2026-11-13: Apple Silicon Mac, release build, empty data directory, load from
[oha](https://github.com/hatoo/oha), 10 s, 32 concurrent connections.

| Metric | 9router (Rust) |
| --- | --- |
| Binary size | 14.6 MB |
| Startup to first response | 0.65 s |
| Memory at idle (RSS) | 4.2 MB |
| Memory after load (RSS) | 9.8 MB |
| `GET /api/health` | 59,105 req/s, p50 0.17 ms, p99 6.2 ms |
| `GET /v1/models` (auth rejected path) | 25,151 req/s, p50 0.64 ms, p99 11.8 ms |

Every health request answered 200. No side-by-side numbers for the Node server yet: measure both on your
machine before comparing.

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
./target/release/ninerouter serve --port 20127 --data-dir ./data
./target/release/ninerouter --version
```

In another terminal, check liveness with `curl -fsS http://127.0.0.1:20127/api/health`.

CLI flags override the matching env vars. Defaults: port `20127`, host `127.0.0.1`.

```text
ninerouter [serve] [--port N] [--data-dir P] [--host H]
ninerouter --version
ninerouter --help
```

## CLI demo

<img src="docs/assets/cli-demo.gif" alt="9router CLI starts a local server and returns HTTP 200 from GET /api/health" width="800">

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
docker build -t ninerouter .
docker run --rm -p 127.0.0.1:20127:20127 \
  -v ninerouter-data:/data \
  --env-file .env \
  ninerouter
```

The image runs as a non-root user (uid 10001) and stores state in `/data`. Publish the port on
`127.0.0.1` unless you put the router behind an authenticated proxy.

## Configuration

| Variable | Default | Purpose |
| --- | --- | --- |
| `PORT` | `20127` | Listen port. |
| `HOST` | `127.0.0.1` | Bind address. Use `0.0.0.0` only in containers or behind a firewall. |
| `DATA_DIR` | `~/.9router` | Directory holding `db/data.sqlite` and `jwt-secret`. |
| `DASHBOARD_PASSWORD` | none | Dashboard login password. If unset, the password stored in the DB `settings` row is used. |
| `JWT_SECRET` | `<DATA_DIR>/jwt-secret` | HMAC secret for dashboard session tokens. Use a long random value. |
| `GEMINI_CLI_OAUTH_CLIENT_ID` / `_SECRET` | none | Google OAuth client for the `gemini-cli` provider. |
| `ANTIGRAVITY_OAUTH_CLIENT_ID` / `_SECRET` | none | Google OAuth client for the `antigravity` provider. |
| `IFLOW_OAUTH_CLIENT_SECRET` | none | iFlow OAuth client secret. |
| `RUST_LOG` | `ninerouter=info` | Log filter. |

Secrets come only from the environment or the data directory. None are compiled into the binary.
Copy `.env.example` to `.env` and fill in real values. Do not commit `.env`.

## Data safety

On startup the router inspects an existing `data.sqlite` read-only. A database with an
unknown or legacy schema version is refused with an error. The file is never modified, so a
Node 9router database can't be damaged by accident. To run on such data, back it up and
point `DATA_DIR` at an empty directory, or migrate it with the upstream tool first.

## API

- `POST /v1/chat/completions`, `POST /v1/messages`, `POST /v1/responses`, `POST /v1beta/models/*`:
  require `Authorization: Bearer <key>` or `x-api-key`.
- `GET /v1/models`: requires an API key.
- `GET /api/usage?days=7`: token and request totals per provider and model.
- `GET|PUT /api/settings`: JSON object settings.
- `GET /api/health`: liveness.

Combo models fall back to the next member when a member sends no first response within 60s,
or when an account is rate limited. `retry-after` and `resets_in_seconds` set the cooldown.

## Tests

```sh
cargo test
```

## Merge log

Every feature branch lands on `develop` as a squash commit titled `improved: #<PR>`; the list is in [docs/MERGES.md](docs/MERGES.md).

## Star history

![Cumulative star dates of current GitHub stargazers](docs/assets/stars.svg)

The [weekly workflow](.github/workflows/update-stars.yml) uses the GitHub API and `GITHUB_TOKEN`, with no paid API or external chart service. Private repos leave the job off unless `ENABLE_WEEKLY_STARS=true` is set after checking the included Actions quota and blocking overages. Direct bot commits also require the default branch rules to allow them. On protected `develop`, refresh locally and submit the SVG through a PR rather than weakening the rules:

```sh
GITHUB_TOKEN="$(gh auth token)" python3 .github/scripts/generate_stars.py
```

## License

[MIT](LICENSE).
