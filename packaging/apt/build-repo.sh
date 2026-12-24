#!/bin/sh
# Build a signed apt repository, ready to be served as a website.
#
#   packaging/apt/build-repo.sh DEB_DIR OUT_DIR URL
#
# DEB_DIR holds the .deb files to offer (use the ones from GitHub releases) and
# URL is where OUT_DIR will be served. Signs with the only secret key in the
# current GnuPG home. Needs apt-utils and gnupg.
set -eu

DEBS=${1:?usage: build-repo.sh DEB_DIR OUT_DIR URL}
OUT=${2:?usage: build-repo.sh DEB_DIR OUT_DIR URL}
URL=${3:?usage: build-repo.sh DEB_DIR OUT_DIR URL}
URL=${URL%/}

KEY=$(gpg --batch --list-secret-keys --with-colons | awk -F: '$1 == "fpr" { print $10; exit }')
[ -n "$KEY" ] || { echo "no signing key" >&2; exit 1; }

BIN=dists/stable/main/binary-amd64
mkdir -p "$OUT/pool" "$OUT/$BIN"
cp "$DEBS"/*.deb "$OUT/pool/"
cd "$OUT"

# apt-ftparchive takes a missing dependency list as it is, so catch packages
# built on a developer's machine, which have none.
for deb in pool/el-terminal_*.deb; do
    dpkg-deb -f "$deb" Depends | grep -q vte || {
        echo "$deb doesn't depend on VTE; use the package from the release" >&2
        exit 1
    }
done

apt-ftparchive packages pool > "$BIN/Packages"
gzip -9nk "$BIN/Packages"
apt-ftparchive \
    -o APT::FTPArchive::Release::Origin=El-Terminal \
    -o APT::FTPArchive::Release::Label=El-Terminal \
    -o APT::FTPArchive::Release::Suite=stable \
    -o APT::FTPArchive::Release::Codename=stable \
    -o APT::FTPArchive::Release::Architectures=amd64 \
    -o APT::FTPArchive::Release::Components=main \
    release dists/stable > Release.tmp
mv Release.tmp dists/stable/Release
gpg --batch --yes --local-user "$KEY" --clearsign -o dists/stable/InRelease dists/stable/Release
gpg --batch --yes --local-user "$KEY" --armor --detach-sign -o dists/stable/Release.gpg dists/stable/Release
gpg --batch --armor --export "$KEY" > el-terminal.asc

cat > el-terminal.sources <<END
Types: deb
URIs: $URL
Suites: stable
Components: main
Architectures: amd64
Signed-By: /etc/apt/keyrings/el-terminal.asc
END

cat > index.html <<END
<!doctype html>
<html lang="en">
<meta charset="utf-8">
<meta name="viewport" content="width=device-width">
<title>El-Terminal packages</title>
<style>body{font:16px/1.5 system-ui;max-width:46rem;margin:3rem auto;padding:0 1rem}pre{overflow:auto;padding:1rem;background:#8882;border-radius:8px}:root{color-scheme:light dark}</style>
<h1>El-Terminal for Ubuntu</h1>
<p>For Ubuntu 24.04 and later. Add the repository once; new versions then arrive with your other updates.</p>
<pre>sudo wget -qO /etc/apt/keyrings/el-terminal.asc $URL/el-terminal.asc
sudo wget -qO /etc/apt/sources.list.d/el-terminal.sources $URL/el-terminal.sources
sudo apt update
sudo apt install el-terminal</pre>
<p><a href="https://github.com/mohammaddan/el-terminal">Project page</a></p>
</html>
END
