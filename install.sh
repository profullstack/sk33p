#!/bin/sh
# sk33p installer: downloads the latest release binary for this machine.
#   curl -fsSL https://raw.githubusercontent.com/profullstack/sk33p/main/install.sh | sh
# Installs to $SK33P_INSTALL_DIR, else ~/.local/bin.
set -eu
repo=profullstack/sk33p
os=$(uname -s); arch=$(uname -m)
case "$os-$arch" in
  Linux-x86_64|Linux-amd64) asset=sk33p-linux-x86_64 ;;
  Linux-aarch64|Linux-arm64) asset=sk33p-linux-aarch64 ;;
  Darwin-arm64) asset=sk33p-macos-arm64 ;;
  *) echo "sk33p: no prebuilt binary for $os $arch; build from source: cargo install --git https://github.com/$repo" >&2; exit 1 ;;
esac
dir=${SK33P_INSTALL_DIR:-$HOME/.local/bin}
mkdir -p "$dir"
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
url="https://github.com/$repo/releases/latest/download/$asset.tar.gz"
echo "sk33p: downloading $url"
curl -fsSL "$url" | tar -xz -C "$tmp"
install -m 755 "$tmp/sk33p" "$dir/sk33p"
echo "sk33p: installed $dir/sk33p"
case ":$PATH:" in *":$dir:"*) ;; *) echo "sk33p: add $dir to your PATH" ;; esac
"$dir/sk33p" --version
