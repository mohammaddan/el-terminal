#!/bin/sh
# Print the AUR PKGBUILD for a released version, with its source checksum.
#
#   packaging/aur/pkgbuild.sh 1.20.0 > PKGBUILD
set -eu

VERSION=${1:?usage: pkgbuild.sh VERSION}
HERE=$(cd "$(dirname "$0")" && pwd)
URL=https://github.com/mohammaddan/el-terminal/archive/refs/tags/v$VERSION.tar.gz

file=$(mktemp)
trap 'rm -f "$file"' EXIT
curl -fsSL --retry 3 -o "$file" "$URL"
sum=$(sha256sum "$file" | cut -d' ' -f1)
sed -e "s/@VERSION@/$VERSION/" -e "s/@SHA256@/$sum/" "$HERE/PKGBUILD.in"
