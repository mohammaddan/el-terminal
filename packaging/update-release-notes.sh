#!/bin/sh
# Bring the notes of published releases in line with CHANGELOG.md. Only
# touches notes that came from here or that GitHub filled in by itself (just a
# "Full Changelog" link); notes written by hand are left alone.
#
# Needs the gh CLI, signed in. DRY_RUN=1 only says what would change.
set -eu

DIR=$(cd "$(dirname "$0")" && pwd)
NEW=$(mktemp)
trap 'rm -f "$NEW"' EXIT

for tag in $(gh release list --limit 200 --json tagName --jq '.[].tagName'); do
    if ! "$DIR/release-notes.sh" "${tag#v}" >"$NEW" 2>/dev/null; then
        echo "$tag: not in the changelog"
        continue
    fi
    old=$(gh release view "$tag" --json body --jq .body | tr -d '\r')
    case $old in
    '' | '**Full Changelog**'* | '<!-- from CHANGELOG.md -->'*) ;;
    *)
        echo "$tag: written by hand, left alone"
        continue
        ;;
    esac
    if [ "$old" = "$(cat "$NEW")" ]; then
        echo "$tag: up to date"
    elif [ -n "${DRY_RUN:-}" ]; then
        echo "$tag: would update"
    else
        gh release edit "$tag" --notes-file "$NEW" >/dev/null
        echo "$tag: updated"
    fi
done
