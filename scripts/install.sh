#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Installs Rogue Launcher into the current user's XDG directories.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
prefix="${PREFIX:-$HOME/.local}"

echo "Building Rogue Launcher..."
cargo build --release --manifest-path "$root/Cargo.toml"

install -Dm755 "$root/target/release/rogue-launcher" "$prefix/bin/rogue-launcher"
install -Dm644 "$root/assets/io.github.xBh4ne.RogueLauncher.desktop" \
  "$prefix/share/applications/io.github.xBh4ne.RogueLauncher.desktop"
install -Dm644 "$root/assets/icons/hicolor/scalable/apps/io.github.xBh4ne.RogueLauncher.svg" \
  "$prefix/share/icons/hicolor/scalable/apps/io.github.xBh4ne.RogueLauncher.svg"
install -Dm755 "$root/third_party/winetricks/winetricks" \
  "$prefix/share/rogue-launcher/winetricks"
install -Dm644 "$root/third_party/winetricks/COPYING" \
  "$prefix/share/rogue-launcher/winetricks-COPYING"
install -Dm644 "$root/third_party/newtonsoft-json/LICENSE.md" \
  "$prefix/share/rogue-launcher/newtonsoft-json-LICENSE.md"
for font in "$root"/assets/fonts/GoogleSans-*.ttf; do
  install -Dm644 "$font" \
    "$prefix/share/rogue-launcher/fonts/$(basename "$font")"
done
install -Dm644 "$root/assets/fonts/OFL.txt" \
  "$prefix/share/rogue-launcher/fonts/OFL.txt"
for icon in "$root"/assets/icons/hicolor/symbolic/apps/*.svg; do
  install -Dm644 "$icon" \
    "$prefix/share/icons/hicolor/symbolic/apps/$(basename "$icon")"
done

if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database "$prefix/share/applications" || true
fi

echo "Installed to $prefix/bin/rogue-launcher"
