#!/usr/bin/env python3
import json, re, subprocess

raw = subprocess.check_output(
    ["gh", "api", "repos/mindluge/mindluge/releases?per_page=100"],
    text=True
)
releases = json.loads(raw)

latest_by_tag = {}
for rel in releases:
    tag = rel["tag_name"]
    ts = rel.get("published_at") or rel.get("created_at") or ""
    for asset in rel.get("assets", []):
        u = asset.get("updated_at") or ""
        if u > ts:
            ts = u
    latest_by_tag[tag] = ts

p = "/home/deck/Projects/mindluge/index.html"
s = open(p).read()

card_re = re.compile(r'(?m)^    <div class="card">.*?^    </div>', re.DOTALL)
matches = list(card_re.finditer(s))

cards = []
for idx, m in enumerate(matches):
    block = m.group(0)
    tag_m = re.search(r'/releases/download/([^/]+)/', block)
    tag = tag_m.group(1) if tag_m else ""
    ts = latest_by_tag.get(tag, "")
    title_m = re.search(r'<h2>(.*?)</h2>', block)
    title = title_m.group(1) if title_m else tag
    cards.append((ts, -idx, title, block))

cards.sort(key=lambda item: (item[0], item[1]), reverse=True)

for rank, (ts, _, title, _) in enumerate(cards, 1):
    print(f"  {rank:2d}. {title:<42} ({ts})")

prefix = s[:matches[0].start()]
suffix = s[matches[-1].end():]
open(p, "w").write(prefix + "\n".join(c[3] for c in cards) + suffix)
