#!/usr/bin/env bash
# Writes legal/THIRD_PARTY.md: the hand-written head (scripts/third-party-head.md) followed by the
# licence of every Rust crate that jv-app ships on macOS and Windows.
#
# Needs cargo-about 0.9 (https://github.com/EmbarkStudios/cargo-about); set CARGO_ABOUT to use a
# binary that is not on the PATH. Takes a few minutes. Run it after dependencies change; the
# release workflow runs it too, so the installers always carry a fresh one.
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
ABOUT=${CARGO_ABOUT:-cargo-about}
OUT="$ROOT/legal/THIRD_PARTY.md"
TMP=$(mktemp)
trap 'rm -f "$TMP"' EXIT

cd "$ROOT"
cargo fetch
"$ABOUT" generate --offline --fail --manifest-path crates/jv-app/Cargo.toml \
  --config about.toml --output-file "$TMP" scripts/about.hbs
grep -q '^### ' "$TMP" || { echo "cargo-about listed no licences" >&2; exit 1; }
{ cat scripts/third-party-head.md; tr -d '\r' < "$TMP"; } > "$OUT"
echo "$OUT: $(grep -c . "$OUT") lines"
