#!/usr/bin/env python3
"""Turns a simple Markdown file into RTF for the installer's licence page.

    terms-rtf.py <in.md> <out.rtf>

Knows headings, paragraphs, "- " bullets, **bold**, `code` and [text](link): what the files in
legal/ use. No dependencies.
"""
import re
import sys
from pathlib import Path


def escape(text: str) -> str:
    out = []
    for ch in text:
        if ch in "\\{}":
            out.append("\\" + ch)
        elif ord(ch) < 128:
            out.append(ch)
        else:  # RTF wants signed 16-bit UTF-16 units
            data = ch.encode("utf-16-le")
            for i in range(0, len(data), 2):
                n = int.from_bytes(data[i : i + 2], "little")
                out.append(f"\\u{n - 65536 if n > 32767 else n}?")
    return "".join(out)


def inline(text: str) -> str:
    # A link to another file of the repository is only its name here; web links keep the address.
    text = re.sub(
        r"\[([^\]]+)\]\(([^)]+)\)",
        lambda m: f"{m[1]} ({m[2]})" if m[2].startswith("http") and m[2] != m[1] else m[1],
        text,
    )
    text = re.sub(r"<(https?://[^>]+)>", r"\1", text).replace("`", "")
    parts = text.split("**")
    return "".join(f"{{\\b {escape(p)}}}" if i % 2 else escape(p) for i, p in enumerate(parts))


def convert(md: str) -> str:
    blocks, line = [], ""

    def flush() -> None:
        nonlocal line
        if line:
            blocks.append(line)
        line = ""

    for raw in md.splitlines():
        s = raw.strip()
        if not s:
            flush()
        elif s.startswith(("#", "- ")):
            flush()
            line = s
            if s.startswith("#"):
                flush()
        else:
            line = f"{line} {s}" if line else s
    flush()

    body = []
    for b in blocks:
        if b.startswith("#"):
            level = len(b) - len(b.lstrip("#"))
            size = 28 if level == 1 else 22
            body.append(f"\\pard\\sb160\\sa80\\b\\fs{size} {inline(b.lstrip('# '))}\\b0\\fs18\\par")
        elif b.startswith("- "):
            body.append(f"\\pard\\li280\\fi-180\\sa50 \\bullet  {inline(b[2:])}\\par")
        else:
            body.append(f"\\pard\\sa100 {inline(b)}\\par")
    head = "{\\rtf1\\ansi\\ansicpg1252\\deff0{\\fonttbl{\\f0\\fswiss Segoe UI;}}\\f0\\fs18\n"
    return head + "\n".join(body) + "\n}\n"


if __name__ == "__main__":
    source, target = sys.argv[1:3]
    Path(target).write_text(convert(Path(source).read_text(encoding="utf-8")), encoding="ascii")
