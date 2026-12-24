# Packaging

Pushing a version tag builds the packages, installs each in a clean container and publishes them on the [releases page](https://github.com/mohammaddan/el-terminal/releases). Two more workflows then bring the release to people who don't download packages by hand. Both do nothing until you set them up once, and a problem in them can't hold up a release.

**Settings** below means the repository's own, in the row of tabs on its page, not your account's.

## Apt repository (Ubuntu)

`.github/workflows/apt-repo.yml` puts the `.deb` files of the latest five releases in a signed repository on GitHub Pages, then installs from it in a clean Ubuntu.

1. Open [**Settings → Pages**](https://github.com/mohammaddan/el-terminal/settings/pages) and set **Source** to **GitHub Actions**.
2. Make the signing key, outside this folder: `packaging/apt/make-key.sh ~/el-terminal-apt-key.asc`
3. Under [**Settings → Secrets and variables → Actions**](https://github.com/mohammaddan/el-terminal/settings/secrets/actions), add the secret `APT_SIGNING_KEY` with the whole content of that file.
4. Keep a copy of the file somewhere safe and private. If the key is lost, everyone has to add the repository again.
5. Under **Actions → Apt repository**, press **Run workflow**. Later releases update it by themselves.

The install steps for users are on the page it publishes, https://mohammaddan.github.io/el-terminal/.

## AUR (Arch Linux)

`.github/workflows/aur.yml` builds `packaging/aur/PKGBUILD.in` for the latest release in a clean Arch, installs it, and pushes it to the AUR as `el-terminal`.

1. Make an account on https://aur.archlinux.org.
2. Make an SSH key for it alone, with an empty passphrase: `ssh-keygen -t ed25519 -C el-terminal-aur -f ~/.ssh/el-terminal-aur`
3. Paste `~/.ssh/el-terminal-aur.pub` into **My Account → SSH Public Key** on the AUR.
4. Add the [repository secret](https://github.com/mohammaddan/el-terminal/settings/secrets/actions) `AUR_SSH_KEY` with the content of `~/.ssh/el-terminal-aur`, the file without `.pub`.
5. Under **Actions → AUR**, press **Run workflow**. The first push creates the package.

## Fedora

No repository yet: Fedora users download the `.rpm` from the release.
