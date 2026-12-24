#!/bin/sh
# Print the release notes for a version, from CHANGELOG.md. Fails if the
# version has no section there.
#
#   packaging/release-notes.sh 1.20.0
set -eu

VERSION=${1:?usage: release-notes.sh VERSION}
ROOT=$(cd "$(dirname "$0")/.." && pwd)
REPO=https://github.com/mohammaddan/el-terminal

notes=$(awk -v v="$VERSION" '/^## / { on = ($2 == v); next } on' "$ROOT/CHANGELOG.md")
[ -n "$(printf '%s' "$notes" | tr -d '[:space:]')" ] || {
    echo "CHANGELOG.md has no notes for $VERSION" >&2
    exit 1
}
# The marker tells the Release notes workflow it may update this text.
printf '%s\n' '<!-- from CHANGELOG.md -->' "$notes"

previous=$(awk -v v="$VERSION" '/^## [0-9]/ { if (found) { print $2; exit } found = ($2 == v) }' "$ROOT/CHANGELOG.md")
[ -z "$previous" ] || printf '\n**All changes**: %s/compare/v%s...v%s\n' "$REPO" "$previous" "$VERSION"
