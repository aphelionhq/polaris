# Dashboard upstream triage

Scope: 100 latest combined upstream issues/PRs (`state=all`), title filter, then selected source/PR review. Not the entire repository history.

- #5789: verified applicable to Rust. Local healthy Headroom detected before `/api/headroom/start` spawns; unmanaged proxy returns `alreadyRunning: true`, `pid: null`. Loopback mock regression passed. Restart semantics unchanged.
- #5794 / #5798: open feature request/unmerged PR. Ported search, level/tag filters, counts to native Console Log; clear reports write failure, stale refresh cannot overwrite successful clear. Node fixture passed (structured and legacy entries). No live capture or streaming redesign.
- #5711: unmerged; inspected native `app.js`, no automatic upgrade banner found there. Not ported.
- #5744: unmerged streaming fix. Not verified in Rust; excluded from this dashboard patch. #5717 requests new usage UI; not ported.

## Batch 2: Usage dashboard

- Screened 100 more upstream entries. Reviewed diffs for #5689, #5610 and #5634; read #5717. #5689's compact chart defect not reproduced in native UI: it uses full locale-formatted numbers, not the upstream chart formatter. #5610 targets a custom-model dialog not found in native provider detail. #5634 reasoning pricing remains unverified in this batch.
- While reviewing #5717, found and fixed a separate native Request Details bug: UI consumed `items`/`requests` instead of `details`, sent `limit` instead of `pageSize`, and defaulted missing HTTP status to 200. API supplies historical timestamp/status from SQLite when missing; new entries store total tokens. Older entries without token counts display `—`. Stale responses are ignored when changing tabs or periods. Combo name, API key and live request tracking from #5717 are not implemented here.
- 506 Rust tests and `node 9router/scripts/check-usage-details.mjs` passed. No browser or production run.
