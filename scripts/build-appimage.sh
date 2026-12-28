#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Builds the x86_64 AppImage published with GitHub releases.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

if command -v appimagetool >/dev/null 2>&1; then
  appimagetool="$(command -v appimagetool)"
elif [[ -n "${APPIMAGETOOL:-}" && -x "${APPIMAGETOOL}" ]]; then
  appimagetool="$APPIMAGETOOL"
else
  echo "appimagetool not found. Set APPIMAGETOOL or install appimagetool." >&2
  exit 1
fi

echo "Building release binary..."
cargo build --release --workspace

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
appdir="$work/AppDir"
mkdir -p \
  "$appdir/usr/bin" \
  "$appdir/usr/share/applications" \
  "$appdir/usr/share/icons/hicolor/scalable/apps" \
  "$appdir/usr/share/icons/hicolor/symbolic/apps" \
  "$appdir/usr/share/rogue-launcher"

install -Dm755 target/release/rogue-launcher "$appdir/usr/bin/rogue-launcher"
install -Dm755 third_party/winetricks/winetricks \
  "$appdir/usr/share/rogue-launcher/winetricks"
install -Dm644 third_party/winetricks/COPYING \
  "$appdir/usr/share/rogue-launcher/winetricks-COPYING"
install -Dm644 third_party/newtonsoft-json/LICENSE.md \
  "$appdir/usr/share/rogue-launcher/newtonsoft-json-LICENSE.md"
for font in assets/fonts/GoogleSans-*.ttf; do
  install -Dm644 "$font" \
    "$appdir/usr/share/rogue-launcher/fonts/$(basename "$font")"
done
install -Dm644 assets/fonts/OFL.txt \
  "$appdir/usr/share/rogue-launcher/fonts/OFL.txt"
install -Dm644 assets/io.github.xBh4ne.RogueLauncher.desktop \
  "$appdir/io.github.xBh4ne.RogueLauncher.desktop"
install -Dm644 assets/icons/hicolor/scalable/apps/io.github.xBh4ne.RogueLauncher.svg \
  "$appdir/io.github.xBh4ne.RogueLauncher.svg"
install -Dm644 assets/io.github.xBh4ne.RogueLauncher.desktop \
  "$appdir/usr/share/applications/io.github.xBh4ne.RogueLauncher.desktop"
install -Dm644 assets/icons/hicolor/scalable/apps/io.github.xBh4ne.RogueLauncher.svg \
  "$appdir/usr/share/icons/hicolor/scalable/apps/io.github.xBh4ne.RogueLauncher.svg"
for icon in assets/icons/hicolor/symbolic/apps/*.svg; do
  install -Dm644 "$icon" \
    "$appdir/usr/share/icons/hicolor/symbolic/apps/$(basename "$icon")"
done

cat > "$appdir/AppRun" <<'EOF'
#!/bin/sh
# GTK 4 and Libadwaita are not bundled: they must come from the system. This
# wrapper still runs when they are missing, so report the exact packages
# instead of letting the dynamic loader print a bare "error while loading
# shared libraries" line.
HERE="$(dirname "$(readlink -f "$0")")"
export APPDIR="$HERE"
bin="$HERE/usr/bin/rogue-launcher"

missing="$(ldd "$bin" 2>/dev/null | sed -n 's/^[[:space:]]*\([^ ]*\) => not found$/\1/p')"
if [ -n "$missing" ]; then
  echo "Rogue Launcher cannot start: required system libraries are missing." >&2
  echo "  $missing" >&2
  echo "" >&2
  echo "Install the runtime dependencies, then run the AppImage again:" >&2
  echo "  Arch/CachyOS: sudo pacman -S --needed gtk4 libadwaita umu-launcher cabextract curl xdg-utils" >&2
  echo "  Debian/Ubuntu: sudo apt install libgtk-4-1 libadwaita-1-0 umu-launcher cabextract curl xdg-utils" >&2
  echo "  Fedora: sudo dnf install gtk4 libadwaita umu-launcher cabextract curl xdg-utils" >&2
  exit 1
fi

exec "$bin" "$@"
EOF
chmod +x "$appdir/AppRun"

version="$(awk -F'"' '/^version = / {print $2; exit}' "$root/Cargo.toml")"
output="$root/target/RogueLauncher-$version-x86_64.AppImage"
rm -f "$output"
echo "Creating $output..."
ARCH=x86_64 "$appimagetool" "$appdir" "$output"
chmod +x "$output"

# The font is loaded from the squashfs at runtime. Verify that compression did
# not alter it, so a corrupt glyph cannot be blamed on packaging later.
verify="$work/verify"
mkdir -p "$verify"
(
  cd "$verify"
  "$output" --appimage-extract >/dev/null 2>&1
)
for font in "$root"/assets/fonts/GoogleSans-*.ttf; do
  cmp "$verify/squashfs-root/usr/share/rogue-launcher/fonts/$(basename "$font")" \
    "$font"
done
echo "Verified the bundled font after squashfs extraction."
echo "Built $output"
