#!/bin/sh
# Builds dist/hconsole_<version>_<arch>.deb and dist/HConsole-<version>-<arch>.AppImage.
# Run it on the oldest Linux to support: the binaries need its glibc or newer.
#
# APPIMAGETOOL: the appimagetool to use; without it only the .deb is made.
set -eu
cd "$(dirname "$0")/.."
root=$PWD
version=$(sed -n 's/^version = "\(.*\)"/\1/p' crates/app/Cargo.toml | head -1)
arch=$(uname -m)
deb_arch=$(dpkg --print-architecture)
stage=$(mktemp -d); trap 'rm -rf "$stage"' EXIT
tree=$stage/deb
lib=$tree/usr/lib/hconsole

cargo build --release -p app -p remote
built=${CARGO_TARGET_DIR:-target}/release

mkdir -p dist "$lib/bin" "$tree/usr/bin" "$tree/usr/share/applications" \
  "$tree/usr/share/icons/hicolor/512x512/apps" "$tree/usr/share/doc/hconsole" "$tree/DEBIAN"
install -m 755 "$built/orinoco-term" "$lib/bin/hconsole"
install -m 755 "$built/orinoco-remote" "$lib/bin/"
strip "$lib/bin/hconsole" "$lib/bin/orinoco-remote"
ln -s ../lib/hconsole/bin/hconsole "$tree/usr/bin/hconsole"
tools/bundle-adapters.sh "$lib/Resources/adapters"
install -m 644 assets/hconsole.png "$tree/usr/share/icons/hicolor/512x512/apps/"
install -m 644 assets/fonts/LICENSE-DejaVu.txt "$tree/usr/share/doc/hconsole/"
cat > "$tree/usr/share/applications/hconsole.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=HConsole
Comment=A terminal with Claude, Codex and Grok inside
Comment[es]=Una terminal con Claude, Codex y Grok dentro
Exec=hconsole
Icon=hconsole
Terminal=false
Categories=System;TerminalEmulator;Development;
StartupWMClass=hconsole
DESKTOP

glibc=$(ldd --version | sed -n '1s/.* //p')
cat > "$tree/DEBIAN/control" <<CONTROL
Package: hconsole
Version: $version
Architecture: $deb_arch
Maintainer: Orinoco Studios <noreply@orinocostudios.org>
Installed-Size: $(du -sk "$tree/usr" | cut -f1)
Section: devel
Priority: optional
Homepage: https://hconsole.orinocostudios.org
Depends: libc6 (>= $glibc), libgcc-s1, libx11-6, libx11-xcb1, libxcb1, libxcursor1, libxi6, libxkbcommon0, libxkbcommon-x11-0
Recommends: libegl1, libvulkan1, libwayland-client0, openssh-client, xdg-utils
Description: terminal with Claude, Codex and Grok inside
 Uses the claude, codex and grok programs you installed and signed in to,
 and moves the conversation from one to another.
CONTROL
dpkg-deb --root-owner-group -Zxz --build "$tree" "dist/hconsole_${version}_$deb_arch.deb"

if [ -n "${APPIMAGETOOL:-}" ]; then
  dir=$stage/HConsole.AppDir
  mkdir "$dir"
  cp -a "$tree/usr" "$dir/"
  cp "$tree/usr/share/applications/hconsole.desktop" assets/hconsole.png "$dir/"
  ln -s usr/bin/hconsole "$dir/AppRun"
  ARCH=$arch "$APPIMAGETOOL" --appimage-extract-and-run --no-appstream \
    "$dir" "dist/HConsole-$version-$arch.AppImage"
fi
ls -lh dist
