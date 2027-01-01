#!/usr/bin/env python3
"""Changelogithub-style release notes from `improved: #N` commits between two refs.

Usage: scripts/release_notes.py <from-ref> <to-tag>   (prints markdown)
Bump rule (docs/github/03.GIT-PR-FLOW.md): breaking `!` -> major, any feat -> minor, else patch.
"""
import json, re, subprocess, sys

REPO = "aphelionhq/polaris"
GROUPS = [("feat", "🚀 Features"), ("fix", "🐞 Bug Fixes"), ("perf", "🏎 Performance")]


def sh(*a):
    return subprocess.run(a, check=True, capture_output=True, text=True).stdout


def main(frm, to):
    rows = []
    for line in sh("git", "log", "--format=%H %s", f"{frm}..{to}").splitlines():
        sha, subj = line.split(" ", 1)
        m = re.fullmatch(r"improved: #(\d+)", subj)
        if not m:
            continue
        pr = json.loads(sh("gh", "pr", "view", m[1], "-R", REPO, "--json", "title,author"))
        t = re.match(r"(\w+)(?:\(([^)]+)\))?(!)?:\s*(.+)", pr["title"])
        if not t:
            continue
        kind, scope, bang, desc = t.groups()
        rows.append((kind, scope, bool(bang), desc[0].upper() + desc[1:], pr["author"]["login"], sha))
    out = []
    for kind, head in GROUPS:
        items = [r for r in rows if r[0] == kind]
        if not items:
            continue
        out.append(f"### &nbsp;&nbsp;&nbsp;{head}\n")
        line = lambda r: f"{r[3]} &nbsp;-&nbsp; by @{r[4]} [<samp>({r[5][:5]})</samp>](https://github.com/{REPO}/commit/{r[5][:7]})"
        out += [f"- {line(r)}" for r in items if not r[1]]
        for scope in sorted({r[1] for r in items if r[1]}):
            out.append(f"- **{scope}**:")
            out += [f"  - {line(r)}" for r in items if r[1] == scope]
        out.append("")
    out.append(f"##### &nbsp;&nbsp;&nbsp;&nbsp;[View changes on GitHub](https://github.com/{REPO}/compare/{frm}...{to})")
    bump = "major" if any(r[2] for r in rows) else "minor" if any(r[0] == "feat" for r in rows) else "patch"
    print("\n".join(out))
    print(f"suggested bump: {bump}", file=sys.stderr)


if __name__ == "__main__":
    main(*sys.argv[1:3])
