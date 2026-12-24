#!/bin/sh
# Make the key that signs the apt repository. Run it once, by hand:
#
#   packaging/apt/make-key.sh ~/el-terminal-apt-key.asc
#
# The file it writes is secret. Put its content in the repository secret
# APT_SIGNING_KEY and keep a copy somewhere safe: people who added the
# repository trust this key only, so a new one stops their updates until they
# add the repository again.
set -eu

OUT=${1:?usage: make-key.sh FILE}
[ ! -e "$OUT" ] || { echo "$OUT already exists" >&2; exit 1; }
if git -C "$(dirname "$OUT")" rev-parse --is-inside-work-tree >/dev/null 2>&1; then
    echo "keep the key out of git: choose a folder that isn't in a repository" >&2
    exit 1
fi

GNUPGHOME=$(mktemp -d)
export GNUPGHOME
trap 'gpgconf --kill all 2>/dev/null; rm -rf "${GNUPGHOME:?}"' EXIT
# No expiry date: an expired key would stop updates for everyone.
gpg --batch --quiet --passphrase '' \
    --quick-generate-key 'El-Terminal packages' rsa4096 sign never
umask 077
gpg --batch --quiet --armor --export-secret-keys > "$OUT"
echo "Key written to $OUT"
