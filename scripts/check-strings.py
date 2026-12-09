#!/usr/bin/env python3
"""Checks every string catalog in app/Resources (Localizable.xcstrings, extracted from the Swift
code, and Core.xcstrings, the built-in mod's bucket and plan text, written by hand): every
language translates every live string, and every translation keeps the source's placeholders
(%@, %lld, ...), so nothing crashes or drops a value at runtime. Core.xcstrings must also hold
exactly the bucket and plan names and descriptions of rules/core/*.toml as keys, so changed
wording can't silently fall back to English. Exits 1 on a problem."""
import json, re, sys, pathlib

ROOT = pathlib.Path(__file__).resolve().parent.parent
RESOURCES = ROOT / "app/Resources"
LANGS = ["de", "es", "fr", "it", "ja", "ko", "pt-BR", "ru", "zh-Hans", "zh-Hant"]
# %, an optional position (1$), flags, width and precision, then a length and conversion, or a
# plural substitution (%#@name@).
SPEC = re.compile(r"%(?:(\d+)\$)?(?:#@\w+@|[-+ 0']*\d*(?:\.\d+)?(l{0,2}[duixXfFeEgGsc@]|%))")

def specs(s):
    """Argument position -> conversion, so a translation that reorders arguments must say so
    with positions (%2$@), and one that swaps types or drops a value fails."""
    out, seq = {}, 0
    for m in SPEC.finditer(s):
        tok = m.group(0)
        if tok.endswith("%") and m.group(2) == "%":
            continue
        if m.group(1):
            idx = int(m.group(1))
        else:
            seq += 1
            idx = seq
        conv = m.group(2) if m.group(2) else re.sub(r"^%(\d+\$)?", "%", tok)
        out[idx] = conv
    return out

def values(loc):
    if "stringUnit" in loc:
        yield loc["stringUnit"]["value"]
    for var in loc.get("variations", {}).values():
        for v in var.values():
            yield from values(v)

def core_texts():
    """Names and descriptions of [[bucket]] and [[plan]] in the built-in mod. They are one-line
    basic strings, so this reads them without a TOML parser (python3 on macOS is 3.9)."""
    texts, table = set(), None
    lines = [l for f in sorted((ROOT / "rules/core").glob("*.toml")) for l in f.read_text().splitlines()]
    for line in lines:
        line = line.strip()
        if line.startswith("["):
            table = line
        elif table in ("[[bucket]]", "[[plan]]"):
            m = re.match(r'(name|description)\s*=\s*("(?:[^"\\]|\\.)*")\s*$', line)
            if m:
                texts.add(json.loads(m.group(2)))
    return texts

def check(catalog):
    strings = json.loads(catalog.read_text())["strings"]
    problems = []
    for key, entry in strings.items():
        # Only extraction marks a string stale. Hand-written entries (Core's are "manual") are live.
        if entry.get("extractionState") == "stale" or entry.get("shouldTranslate") is False:
            continue
        want = specs(key)
        locs = entry.get("localizations", {})
        for lang in LANGS:
            if lang not in locs:
                problems.append(f"{catalog.name}: {lang}: missing {key!r}")
                continue
            for v in values(locs[lang]):
                if specs(v) != want:
                    problems.append(f"{catalog.name}: {lang}: placeholders differ in {key!r} -> {v!r}")
    return len(strings), problems

def main():
    catalogs = sorted(RESOURCES.glob("*.xcstrings"))
    problems = []
    for catalog in catalogs:
        n, found = check(catalog)
        problems += found
        print(f"{catalog.name}: {n} strings")
    core = RESOURCES / "Core.xcstrings"
    if core.exists():
        have, want = set(json.loads(core.read_text())["strings"]), core_texts()
        problems += [f"Core.xcstrings: missing {k!r} from rules/core" for k in sorted(want - have)]
        problems += [f"Core.xcstrings: {k!r} is no longer in rules/core" for k in sorted(have - want)]
    for p in problems:
        print(p)
    print(f"{len(catalogs)} catalogs, {len(LANGS)} languages, {len(problems)} problems")
    return 1 if problems else 0

if __name__ == "__main__":
    sys.exit(main())
