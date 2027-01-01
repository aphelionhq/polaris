"""Render the cumulative star dates of current stargazers, without dependencies."""

from collections import Counter
from datetime import date, timedelta
import json
import os
from pathlib import Path
from urllib.request import Request, urlopen


def fetch_days(repo, token):
    url = f"https://api.github.com/repos/{repo}/stargazers"
    headers = {
        "Accept": "application/vnd.github.star+json",
        "Authorization": f"Bearer {token}",
    }
    page = 1
    while True:
        with urlopen(Request(f"{url}?per_page=100&page={page}", headers=headers), timeout=30) as response:
            rows = json.load(response)
        for row in rows:
            yield date.fromisoformat(row["starred_at"][:10])
        if len(rows) < 100:
            return
        page += 1


def render(days):
    counts = Counter(days)
    total = sum(counts.values())
    if counts:
        first = min(counts) - timedelta(days=1)
        last = max(counts)
        running = 0
        path = "M48 236"
        for day, count in sorted(counts.items()):
            running += count
            x = 48 + 664 * (day - first).days / (last - first).days
            y = 236 - 152 * running / total
            path += f" H{x:.2f} V{y:.2f}"
        footer = f'<text x="48" y="268">{first}</text><text x="712" y="268" text-anchor="end">{last}</text>'
    else:
        path = "M48 236 H712"
        footer = '<text x="380" y="164" text-anchor="middle">No stars yet</text>'
    return f'''<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 760 288" role="img" aria-labelledby="title desc">
  <title id="title">GitHub star history</title>
  <desc id="desc">Cumulative dates of current stargazers. {total} stars.</desc>
  <rect width="760" height="288" rx="16" fill="#141213"/>
  <path d="M48 84 H712 M48 160 H712 M48 236 H712" stroke="#342C30" fill="none"/>
  <path d="{path}" stroke="#DC4E62" stroke-width="3" fill="none"/>
  <g font-family="system-ui,sans-serif" fill="#F5EFE4" font-size="14">
    <text x="48" y="48" font-size="24" font-weight="bold">Polaris — GitHub star history</text>
    <text x="712" y="48" text-anchor="end">Stars: {total}</text>
    {footer}
  </g>
</svg>
'''


if __name__ == "__main__":
    days = fetch_days(os.environ.get("GITHUB_REPOSITORY", "aphelionhq/polaris"), os.environ["GITHUB_TOKEN"])
    svg = render(days)
    output = Path(__file__).resolve().parents[2] / "docs/assets/stars.svg"
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(svg, encoding="utf-8")
