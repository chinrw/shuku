"""Check relative Markdown links, heading anchors, and bilingual doc pairs."""
import os
import re
import sys
import unicodedata
from pathlib import Path
from urllib.parse import unquote

ROOT = Path(__file__).resolve().parents[2]

EXCLUDED_DIR_NAMES = {
    ".git",
    ".gradle",
    ".svelte-kit",
    "__pycache__",
    "node_modules",
    "target",
}

EXCLUDED_REL_DIRS = {
    "web/build",
    "app/src-tauri/gen/android/build",
    "app/src-tauri/gen/android/app/build",
}

REQUIRED_BILINGUAL_PAIRS = (
    ("README.md", "README.zh-CN.md"),
    ("docs/server.md", "docs/zh-CN/server.md"),
    ("docs/api.md", "docs/zh-CN/api.md"),
    ("docs/nixos.md", "docs/zh-CN/nixos.md"),
    ("docs/clients.md", "docs/zh-CN/clients.md"),
)

FENCE_RE = re.compile(r"^\s{0,3}(?:>\s*)*(`{3,}|~{3,})")
ATX_HEADING_RE = re.compile(r"^\s{0,3}(#{1,6})(?:[ \t]+|$)(.*)$")
HTML_ANCHOR_RE = re.compile(
    r"""<(?:a|h[1-6])\b[^>]*\b(?:id|name)\s*=\s*(?:"([^"]+)"|'([^']+)'|([^\s>]+))""",
    re.IGNORECASE,
)
REF_DEF_RE = re.compile(r"^\s{0,3}\[[^\]]+\]:\s*(<[^>]+>|\S+)")
SCHEME_RE = re.compile(r"^[A-Za-z][A-Za-z0-9+.-]*:")
ESCAPED_PUNCT_RE = re.compile(r"\\([!\"#$%&'()*+,\-./:;<=>?@\[\\\]^_`{|}~])")


def find_markdown_files(root: Path) -> list[Path]:
    found: list[Path] = []
    for dirpath, dirnames, filenames in os.walk(root):
        rel_dir = Path(dirpath).relative_to(root)
        kept = []
        for name in sorted(dirnames):
            if name in EXCLUDED_DIR_NAMES:
                continue
            rel_child = (rel_dir / name).as_posix() if rel_dir != Path(".") else name
            if rel_child in EXCLUDED_REL_DIRS:
                continue
            kept.append(name)
        dirnames[:] = kept
        for filename in sorted(filenames):
            if filename.endswith(".md"):
                found.append(Path(dirpath) / filename)
    return found


def strip_inline_code(line: str) -> str:
    """Replace inline code spans with spaces so code examples are not parsed as links."""
    out: list[str] = []
    i = 0
    n = len(line)
    while i < n:
        if line[i] == "\\":
            out.append(line[i : i + 2])
            i += 2
            continue
        if line[i] == "`":
            ticks = 1
            while i + ticks < n and line[i + ticks] == "`":
                ticks += 1
            delim = "`" * ticks
            close = line.find(delim, i + ticks)
            while close != -1:
                after = close + ticks
                if after < n and line[after] == "`":
                    close = line.find(delim, after)
                    continue
                if close > i + ticks and line[close - 1] == "`":
                    close = line.find(delim, close + 1)
                    continue
                break
            if close != -1:
                out.append(" " * (close + ticks - i))
                i = close + ticks
                continue
            out.append(delim)
            i += ticks
            continue
        out.append(line[i])
        i += 1
    return "".join(out)


def iter_non_code_lines(text: str):
    """Yield (1-based line number, raw line) outside fenced code blocks."""
    fence_char: str | None = None
    fence_len = 0
    for lineno, line in enumerate(text.splitlines(), 1):
        match = FENCE_RE.match(line)
        if fence_char is None:
            if match:
                token = match.group(1)
                # Backtick fences cannot have backticks in the info string.
                if token[0] == "`" and "`" in line[match.end() :]:
                    yield lineno, line
                    continue
                fence_char = token[0]
                fence_len = len(token)
                continue
            yield lineno, line
        else:
            if match:
                token = match.group(1)
                if (
                    token[0] == fence_char
                    and len(token) >= fence_len
                    and line[match.end() :].strip() == ""
                ):
                    fence_char = None
                    fence_len = 0


def strip_heading_markdown(raw: str) -> str:
    """Convert inline Markdown inside a heading to plain text before GFM slugging."""
    text = re.sub(r"[ \t]+#+[ \t]*$", "", raw).strip()
    # Unwrap inline code spans while preserving their text.
    out: list[str] = []
    i = 0
    n = len(text)
    while i < n:
        if text[i] == "`":
            ticks = 1
            while i + ticks < n and text[i + ticks] == "`":
                ticks += 1
            delim = "`" * ticks
            close = text.find(delim, i + ticks)
            if close != -1:
                inner = text[i + ticks : close]
                if len(inner) >= 2 and inner.startswith(" ") and inner.endswith(" ") and inner.strip():
                    inner = inner[1:-1]
                out.append(inner)
                i = close + ticks
                continue
        out.append(text[i])
        i += 1
    text = "".join(out)
    # Replace Markdown images and links with their visible label.
    text = re.sub(r"!\[([^\]]*)\]\([^)]*\)", r"\1", text)
    text = re.sub(r"\[([^\]]+)\]\([^)]*\)", r"\1", text)
    # Remove HTML tags.
    text = re.sub(r"<[^>]+>", "", text)
    # Unwrap emphasis markers without stripping underscores inside identifiers.
    text = re.sub(r"\*\*([^*]+)\*\*", r"\1", text)
    text = re.sub(r"\*([^*]+)\*", r"\1", text)
    text = re.sub(r"(?<!\w)__([^_]+)__(?!\w)", r"\1", text)
    text = re.sub(r"(?<!\w)_([^_]+)_(?!\w)", r"\1", text)
    text = ESCAPED_PUNCT_RE.sub(r"\1", text)
    return text.strip()


def gfm_slug(heading_text: str) -> str:
    """Generate a GitHub Flavored Markdown anchor slug."""
    plain = strip_heading_markdown(heading_text).lower()
    kept: list[str] = []
    for ch in plain:
        if ch in (" ", "-", "_"):
            kept.append(ch)
            continue
        cat = unicodedata.category(ch)
        if cat[0] in ("L", "N", "M"):
            kept.append(ch)
    return "".join(kept).strip().replace(" ", "-")


def extract_anchors(text: str) -> set[str]:
    """Collect all GFM heading slugs and explicit HTML anchors in a Markdown file."""
    anchors: set[str] = set()
    counts: dict[str, int] = {}
    for _, line in iter_non_code_lines(text):
        for match in HTML_ANCHOR_RE.finditer(strip_inline_code(line)):
            anchor = match.group(1) or match.group(2) or match.group(3)
            if anchor:
                anchors.add(anchor)
        heading = ATX_HEADING_RE.match(line)
        if not heading:
            continue
        base = gfm_slug(heading.group(2))
        if not base:
            continue
        count = counts.get(base, 0)
        candidate = base if count == 0 else f"{base}-{count}"
        while candidate in anchors:
            count += 1
            candidate = f"{base}-{count}"
        counts[base] = count + 1
        anchors.add(candidate)
    return anchors


def extract_line_links(line: str) -> list[str]:
    """Extract inline Markdown link/image targets and reference definitions from one line."""
    clean = strip_inline_code(line)
    targets: list[str] = []

    ref = REF_DEF_RE.match(clean)
    if ref:
        raw = ref.group(1)
        if raw.startswith("<") and raw.endswith(">"):
            raw = raw[1:-1]
        targets.append(raw)
        return targets

    i = 0
    n = len(clean)
    while i < n:
        ch = clean[i]
        if ch == "\\":
            i += 2
            continue
        if ch != "[":
            i += 1
            continue
        # Match balanced brackets for the link label.
        depth = 1
        j = i + 1
        while j < n and depth > 0:
            if clean[j] == "\\":
                j += 2
                continue
            if clean[j] == "[":
                depth += 1
            elif clean[j] == "]":
                depth -= 1
            j += 1
        if depth != 0 or j >= n or clean[j] != "(":
            i += 1
            continue
        # Parse destination inside (...).
        k = j + 1
        while k < n and clean[k] in " \t":
            k += 1
        if k >= n:
            i = j + 1
            continue
        if clean[k] == "<":
            end = k + 1
            while end < n and clean[end] != ">":
                if clean[end] == "\\":
                    end += 2
                    continue
                end += 1
            if end < n and clean[end] == ">":
                dest = clean[k + 1 : end].strip()
                close = clean.find(")", end + 1)
                if close != -1:
                    if dest:
                        targets.append(dest)
                    i = close + 1
                    continue
            i = j + 1
            continue
        end = k
        paren_depth = 0
        while end < n:
            c = clean[end]
            if c == "\\":
                end += 2
                continue
            if c == "(":
                paren_depth += 1
            elif c == ")":
                if paren_depth == 0:
                    break
                paren_depth -= 1
            elif c in " \t" and paren_depth == 0:
                break
            end += 1
        dest = clean[k:end].strip()
        # Advance past optional link title to closing ')'.
        close = end
        while close < n and clean[close] != ")":
            if clean[close] == "\\":
                close += 2
                continue
            close += 1
        if close < n and clean[close] == ")":
            if dest:
                targets.append(dest)
            i = close + 1
        else:
            i = j + 1
    return targets


def check_bilingual_pairs(root: Path) -> list[str]:
    errors: list[str] = []
    for en_rel, zh_rel in REQUIRED_BILINGUAL_PAIRS:
        if not (root / en_rel).is_file():
            errors.append(f"missing required English doc: {en_rel}")
        if not (root / zh_rel).is_file():
            errors.append(f"missing required Simplified Chinese doc: {zh_rel}")
    zh_dir = root / "docs/zh-CN"
    if zh_dir.is_dir():
        for zh_file in sorted(zh_dir.glob("*.md")):
            en_file = root / "docs" / zh_file.name
            if not en_file.is_file():
                errors.append(
                    f"docs/zh-CN/{zh_file.name}: missing English counterpart docs/{zh_file.name}"
                )
    return errors


def check_repo(root: Path = ROOT) -> tuple[int, int, list[str]]:
    md_files = find_markdown_files(root)
    anchor_cache: dict[Path, set[str]] = {}
    contents: dict[Path, str] = {}
    for path in md_files:
        text = path.read_text(encoding="utf-8")
        contents[path] = text
        anchor_cache[path.resolve()] = extract_anchors(text)

    errors = check_bilingual_pairs(root)
    link_count = 0
    resolved_root = root.resolve()

    for path in md_files:
        rel_src = path.relative_to(root).as_posix()
        for lineno, line in iter_non_code_lines(contents[path]):
            for raw_target in extract_line_links(line):
                if not raw_target or SCHEME_RE.match(raw_target) or raw_target.startswith("//"):
                    continue
                link_count += 1
                path_part, has_hash, raw_anchor = raw_target.partition("#")
                path_part = path_part.split("?", 1)[0]
                if path_part == "":
                    target_path = path.resolve()
                else:
                    decoded = unquote(path_part)
                    if decoded.startswith("/"):
                        target_path = (root / decoded.lstrip("/")).resolve()
                    else:
                        target_path = (path.parent / decoded).resolve()
                if not target_path.is_relative_to(resolved_root):
                    errors.append(f"{rel_src}:{lineno}: link escapes repository: {raw_target}")
                    continue
                if not target_path.exists():
                    errors.append(f"{rel_src}:{lineno}: broken link target: {raw_target}")
                    continue
                if has_hash and raw_anchor and target_path.suffix.lower() == ".md":
                    if not target_path.is_file():
                        errors.append(f"{rel_src}:{lineno}: link target is not a file: {raw_target}")
                        continue
                    anchors = anchor_cache.get(target_path)
                    if anchors is None:
                        anchors = extract_anchors(target_path.read_text(encoding="utf-8"))
                        anchor_cache[target_path] = anchors
                    decoded_anchor = unquote(raw_anchor)
                    if decoded_anchor not in anchors:
                        rel_target = target_path.relative_to(resolved_root).as_posix()
                        errors.append(
                            f"{rel_src}:{lineno}: missing anchor #{decoded_anchor} in {rel_target}"
                        )

    return len(md_files), link_count, errors


def main() -> int:
    file_count, link_count, errors = check_repo(ROOT)
    if errors:
        for error in errors:
            print(error, file=sys.stderr)
        print(
            f"Documentation check failed: {len(errors)} error(s) across {file_count} Markdown files.",
            file=sys.stderr,
        )
        return 1
    print(f"Checked {file_count} Markdown files ({link_count} relative links): OK")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
