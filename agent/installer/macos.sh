#!/bin/bash
# Builds PrintBridge.app from the given Rust targets and packs it into a disk
# image with a shortcut to /Applications.
#
#   agent/installer/macos.sh out/PrintBridge-Setup.dmg aarch64-apple-darwin x86_64-apple-darwin
set -euo pipefail

out=$1
shift
agent=$(cd "$(dirname "$0")/.." && pwd)
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$agent/Cargo.toml" | head -n 1)

binaries=()
for target in "$@"; do
  cargo build --manifest-path "$agent/Cargo.toml" --release --locked --target "$target"
  binaries+=("$agent/target/$target/release/printbridge-agent")
done

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
app="$stage/PrintBridge.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
lipo -create -output "$app/Contents/MacOS/printbridge-agent" "${binaries[@]}"
sed "s/@VERSION@/$version/g" "$agent/installer/Info.plist" > "$app/Contents/Info.plist"
cp "$agent/icons/icon.icns" "$app/Contents/Resources/"
# Ad-hoc signature: without any, macOS calls a downloaded app damaged.
codesign --force --sign - "$app"

ln -s /Applications "$stage/Applications"
mkdir -p "$(dirname "$out")"
hdiutil create -volname PrintBridge -srcfolder "$stage" -ov -format UDZO "$out"
