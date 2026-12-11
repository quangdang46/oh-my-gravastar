#!/usr/bin/env python3
"""Docs consistency check (stdlib only, offline).

Fails (exit 1) when:
  1. an internal Markdown link (relative path, anchors ignored) in
     README.md / AGENTS.md / CONTRIBUTING.md / docs/**/*.md does not
     resolve to an existing file or directory. External URLs, mailto:,
     pure anchors and links inside fenced code blocks are ignored.
     Vendor provenance trees docs/research/khub-webapp/,
     docs/research/he-webapp/ and docs/archive/vendor/ are not scanned
     (the provenance README is linked from docs/README.md).
  2. a docs/*.md, docs/specs/*.md, docs/research/*.md or
     docs/archive/*.md file is not listed in docs/README.md
     (the normative index), or the index links a missing file.
  3. a known stale claim reappears outside docs/archive/ and
     docs/research/ (historical/research text may quote them).
  4. docs/CAPABILITY-MATRIX.md stops mentioning a current CLI family
     (guards against the matrix silently falling behind the CLI).

Keep the stale-phrase list short and specific: each entry is a claim
that was once true and is now false, with the reason in the message.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path
from urllib.parse import unquote, urlsplit

ROOT = Path(__file__).resolve().parent.parent
SKIP_DIRS = {"khub-webapp", "he-webapp", "vendor", "node_modules", "target", ".git"}

STALE = [
    (r"export-only", "khub916 profile import shipped (section-wise); not export-only"),
    (r"no web diagnostics", "Web Diagnostics page exists (web/src/diagnostics.ts)"),
    (r"no web UI (yet|at all)", "Web UI pages exist; name the specific missing page instead"),
    (r"Nothing exists yet", "agent layer exists (web/src/agent/ + Assistant page)"),
    (r"no `web/src/agent/`", "web/src/agent/ exists"),
    (r"MCP tool manifest still pending", "omg mcp-manifest shipped"),
    (r"library-only\.\s+`web/src/agent", "agent layer is wired to the Assistant page"),
    (r"web port in progress", "web Music page shipped (web/src/music.ts)"),
    (r"bead `8r8`, in progress", "bead 8r8 closed; web Music page shipped"),
]

CLI_FAMILIES = [
    "diagnose", "probe", "kb916", "config", "plan", "cli-schema",
    "completions", "mcp-manifest", "foreground", "effect", "script",
    "profile import",
]

LINK_RE = re.compile(r"!?\[[^\]]*\]\(\s*<?([^)\s>]+)>?(?:\s+\"[^\"]*\")?\s*\)")


def md_files() -> list[Path]:
    files = [ROOT / n for n in ("README.md", "AGENTS.md", "CONTRIBUTING.md")]
    for p in sorted((ROOT / "docs").rglob("*.md")):
        if any(part in SKIP_DIRS for part in p.parts):
            continue
        files.append(p)
    return [p for p in files if p.exists()]


def strip_fences(text: str) -> str:
    out, fenced = [], False
    for line in text.splitlines():
        if line.lstrip().startswith("```"):
            fenced = not fenced
            out.append("")
        elif fenced:
            out.append("")
        else:
            out.append(line)
    return "\n".join(out)


def check_links(errors: list[str]) -> None:
    for p in md_files():
        text = strip_fences(p.read_text(encoding="utf-8", errors="replace"))
        for m in LINK_RE.finditer(text):
            target = m.group(1).strip()
            if not target or target.startswith(("#", "mailto:", "tel:")):
                continue
            parts = urlsplit(target)
            if parts.scheme in ("http", "https", "ftp"):
                continue
            rel = unquote(parts.path)
            if not rel:
                continue
            resolved = (p.parent / rel).resolve()
            if not resolved.exists():
                errors.append(
                    f"{p.relative_to(ROOT)}: broken link -> {target}"
                )


def check_index(errors: list[str]) -> None:
    index = ROOT / "docs" / "README.md"
    if not index.exists():
        errors.append("docs/README.md (normative index) is missing")
        return
    text = index.read_text(encoding="utf-8")
    listed = set()
    for m in LINK_RE.finditer(text):
        rel = unquote(urlsplit(m.group(1)).path)
        if rel:
            listed.add((index.parent / rel).resolve())
    for pattern in ("docs/*.md", "docs/specs/*.md",
                    "docs/research/*.md", "docs/archive/*.md"):
        for p in sorted(ROOT.glob(pattern)):
            if p.resolve() not in listed:
                errors.append(
                    f"{p.relative_to(ROOT)}: not listed in docs/README.md index"
                )


def check_stale(errors: list[str]) -> None:
    for p in md_files():
        rel = p.relative_to(ROOT)
        if rel.parts[:2] in (("docs", "archive"), ("docs", "research")):
            continue
        text = p.read_text(encoding="utf-8", errors="replace")
        for pattern, why in STALE:
            for m in re.finditer(pattern, text, re.IGNORECASE):
                line = text.count("\n", 0, m.start()) + 1
                errors.append(f"{rel}:{line}: stale claim {m.group(0)!r} — {why}")


def check_matrix(errors: list[str]) -> None:
    matrix = ROOT / "docs" / "CAPABILITY-MATRIX.md"
    text = matrix.read_text(encoding="utf-8").lower()
    for family in CLI_FAMILIES:
        if family not in text:
            errors.append(
                f"docs/CAPABILITY-MATRIX.md: CLI family {family!r} not mentioned"
            )


def main() -> int:
    errors: list[str] = []
    check_links(errors)
    check_index(errors)
    check_stale(errors)
    check_matrix(errors)
    if errors:
        print("docs-check: FAILED")
        for e in errors:
            print(f"  {e}")
        return 1
    print(f"docs-check: OK ({len(md_files())} markdown files)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
