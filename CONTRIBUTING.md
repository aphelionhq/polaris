# Contributing

9Router is a Rust gateway with an upstream-derived dashboard. Keep fixes small,
include a reproducer, and preserve API behavior unless the change explicitly fixes it.

## Development

1. Branch from `develop`: `NRR-NNN/<type>-<description>`.
2. Use Conventional Commit PR titles and fill the PR template.
3. Run `cargo build --locked`, `cargo test --locked`, and `cargo clippy --all-targets`.
4. Link upstream issues using full URLs. Explain the Rust behavior and include a regression test.
5. Add the PR entry to `docs/MERGES.md`. Resolve review conversations before merging.
6. Squash into `develop` with subject exactly `improved: #N`. Keep feature branches.

Do not push to `master`, bypass protections, deploy from a PR, or commit credentials.
See [branch rules](docs/github/02.GIT-BRANCH.md) and
[PR flow](docs/github/03.GIT-PR-FLOW.md).

## Review, security first

Following upstream's documented review priorities, check authentication and authorization,
credential encryption and accidental leaks, forwarding-header trust, SSRF, and token refresh
before functional logic. Then check provider routing, request/response translation, streaming,
error handling, regression coverage, and compatibility with existing clients.

PRs must state security impact, test commands and observed results. Never paste production
payloads, tokens, cookies, or database files into public issues. Use synthetic fixtures.
Live provider checks are opt-in and may consume account quota. Never rotate production tokens
or change production data as part of tests.

AI assistance is welcome. Contributors remain responsible for reviewing generated changes
and reporting real test results. Do not add AI co-author lines.

## Automation and upstream differences

Public GitHub Actions runners provide build, tests, health checks, and PR metadata validation.
No paid review bot or external AI service is required. Upstream currently publishes Docker,
GitBook, and macOS Node tray artifacts. Those workflows are not copied blindly into the Rust
repo: they require artifacts and infrastructure this project does not currently publish.
Upstream's public configuration exposes no AI review workflow or active rulesets. Private
repository settings and installed GitHub Apps cannot be inferred from public files.

Our branch names, retained feature branches, squash-only merges, `improved: #N` subjects,
`develop` PR requirement, and locked `master` remain authoritative.
