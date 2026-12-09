#!/usr/bin/env bash
# Extracts every localizable string from the app's Swift sources into
# app/Resources/Localizable.xcstrings. New strings land untranslated; strings no longer in the
# code are marked stale. Run it after changing UI text, then translate the new entries.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
# A clean module build, so the compiler sees every file and emits its .stringsdata.
rm -rf "$ROOT/app/.build/strings"
swift build --package-path "$ROOT/app" --build-system native --scratch-path "$ROOT/app/.build/strings" \
  -Xswiftc -emit-localized-strings -Xswiftc -emit-localized-strings-path -Xswiftc "$TMP" >/dev/null
xcrun xcstringstool sync "$ROOT/app/Resources/Localizable.xcstrings" --stringsdata "$TMP"/*.stringsdata
# Xcode versions format the file differently; keep one form (sorted keys, "key": value) so a
# sync only shows real changes.
python3 - "$ROOT/app/Resources/Localizable.xcstrings" <<'PY'
import json, sys
from collections import OrderedDict
p = sys.argv[1]
d = json.load(open(p), object_pairs_hook=OrderedDict)
d["strings"] = OrderedDict(sorted(d["strings"].items()))
open(p, "w").write(json.dumps(d, indent=2, ensure_ascii=False, separators=(",", ": ")) + "\n")
PY
python3 "$ROOT/scripts/check-strings.py"
