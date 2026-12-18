#!/bin/bash
# Builds the files of one release into dist/: the Windows installer, the macOS app
# (Apple silicon) and latest.json, which the app's update button reads.
#   ./release.sh            then: gh release create v<version> dist/* 
# Needs cargo-xwin, llvm and nsis, and the key updates are signed with. Whoever loses
# that key cannot update the installed apps any more: keep a copy of it.
# Extra arguments go to both builds (for example --config '{"version":"0.1.0"}').
set -euo pipefail
cd "$(dirname "$0")/src-tauri"
export TAURI_SIGNING_PRIVATE_KEY="${TAURI_SIGNING_PRIVATE_KEY:-$HOME/.tauri/ccgw-panel.key}" TAURI_SIGNING_PRIVATE_KEY_PASSWORD="${TAURI_SIGNING_PRIVATE_KEY_PASSWORD-}"
# Keep this machine's folder names out of the binaries.
export RUSTFLAGS="--remap-path-prefix=$HOME/.cargo=cargo --remap-path-prefix=$HOME/.rustup=rustup --remap-path-prefix=$PWD=ccgw-panel"
export PATH="/opt/homebrew/opt/llvm/bin:$PATH"
version=$(node -p "JSON.parse(require('fs').readFileSync('tauri.conf.json')).version")
win=target/x86_64-pc-windows-msvc/release/bundle/nsis
rm -rf ../dist "$win"; mkdir ../dist
cargo tauri build --bundles app "$@"
cargo tauri build --runner cargo-xwin --target x86_64-pc-windows-msvc --bundles nsis "$@"
for bin in target/release/ccgw-panel target/x86_64-pc-windows-msvc/release/ccgw-panel.exe; do
  if grep -qa "$HOME" "$bin"; then echo "$bin names $HOME" >&2; exit 1; fi
done
mac="CCGW-Panel-$version-macos-arm64.app.tar.gz" exe="CCGW-Panel-$version-windows-x64-setup.exe"
cp "target/release/bundle/macos/CCGW Panel.app.tar.gz" "../dist/$mac"
cp "$win"/*-setup.exe "../dist/$exe"
VERSION=$version MAC=$mac EXE=$exe MAC_SIG=$(cat "target/release/bundle/macos/CCGW Panel.app.tar.gz.sig") EXE_SIG=$(cat "$win"/*-setup.exe.sig) node -e '
const { VERSION: version, MAC, EXE, MAC_SIG, EXE_SIG } = process.env, url = (f) => `https://github.com/haonguyenstech/ccgw-panel/releases/download/v${version}/${f}`;
require("fs").writeFileSync("../dist/latest.json", JSON.stringify({ version, pub_date: new Date().toISOString(), platforms: {
  "darwin-aarch64": { signature: MAC_SIG, url: url(MAC) }, "windows-x86_64": { signature: EXE_SIG, url: url(EXE) } } }, null, 2) + "\n");'
ls -l ../dist
