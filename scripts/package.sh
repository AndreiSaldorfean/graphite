#!/bin/sh
# Builds a release package: dist/graphite-<version>-<arch>-linux.tar.gz (and a
# .sha256) with the binary, desktop entry, icons, docs and an installer.
# Run from the repository root.
set -eu
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
arch=$(uname -m)
name="graphite-$version-$arch-linux"
stage="dist/$name"

cargo build --release --locked
rm -rf "$stage" "dist/$name.tar.gz" "dist/$name.tar.gz.sha256"
mkdir -p "$stage/bin" "$stage/share/applications" \
    "$stage/share/icons/hicolor/256x256/apps" "$stage/share/icons/hicolor/512x512/apps"
cp target/release/graphite "$stage/bin/"
cp packaging/graphite.desktop "$stage/share/applications/"
cp assets/icon-256.png "$stage/share/icons/hicolor/256x256/apps/graphite.png"
cp assets/icon.png "$stage/share/icons/hicolor/512x512/apps/graphite.png"
cp README.md CHANGELOG.md LICENSE "$stage/"
cp assets/seti/LICENSE.txt "$stage/LICENSE-seti.txt"
cp assets/inter/LICENSE.txt "$stage/LICENSE-inter.txt"
cp packaging/install.sh "$stage/"
chmod +x "$stage/install.sh" "$stage/bin/graphite"

tar -C dist -czf "dist/$name.tar.gz" "$name"
(cd dist && sha256sum "$name.tar.gz" > "$name.tar.gz.sha256")
echo "dist/$name.tar.gz"
