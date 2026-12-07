#!/usr/bin/env bash
# Package one release build into every format of its OS.
#
#   packaging/package.sh <rust-target> <version> <path-to-binary> <out-dir>
#
# Windows: .zip and a per-user .msi (needs `wix` 5.x on PATH).
# Linux:   .tar.gz, .tar.xz, .deb, .rpm (needs rpmbuild) and .AppImage (downloads appimagetool).
# macOS:   .tar.gz and a .dmg holding ResinCore Browser.app (ad-hoc signed, not notarized).
#
# Package names start with "ResinCore-Browser" / "resincore-browser" + version so they never
# look like the raw "resincore-<target>" binaries the signed update manifest lists.
set -euo pipefail

target=$1
version=$2
bin=$3
out=$4

root=$(cd "$(dirname "$0")/.." && pwd)
pkg="$root/packaging"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$out"
out=$(cd "$out" && pwd)

case "$target" in
  x86_64-*) arch=x86_64; deb_arch=amd64; short=x64 ;;
  aarch64-*) arch=aarch64; deb_arch=arm64; short=arm64 ;;
  *) echo "unsupported target $target" >&2; exit 1 ;;
esac
# Package managers order "1.2.0~beta.1" before "1.2.0"; MSI versions are numeric only.
tilde_version=${version/-/\~}
numeric_version=${version%%-*}
base="resincore-browser-$version"

docs() {
  cp "$root/LICENSE" "$root/README.md" "$1/"
}

package_windows() {
  local dir="$work/$base-windows-$short"
  mkdir -p "$dir"
  cp "$bin" "$dir/resincore.exe"
  docs "$dir"
  pwsh -NoProfile -Command "Compress-Archive -Path '$(cygpath -w "$dir")' -DestinationPath '$(cygpath -w "$out/$base-windows-$short.zip")'"
  wix build "$(cygpath -w "$pkg/windows/resincore.wxs" 2>/dev/null || echo "$pkg/windows/resincore.wxs")" \
    -arch "$short" \
    -d "Version=$numeric_version" \
    -d "BinPath=$(cygpath -w "$dir/resincore.exe" 2>/dev/null || echo "$dir/resincore.exe")" \
    -d "IconPath=$(cygpath -w "$pkg/icon/resincore.ico" 2>/dev/null || echo "$pkg/icon/resincore.ico")" \
    -o "$(cygpath -w "$out/$base-windows-$short.msi" 2>/dev/null || echo "$out/$base-windows-$short.msi")"
  # WiX writes its debug database next to the MSI; it is not a download.
  rm -f "$out"/*.wixpdb
}

linux_tree() {
  # $1 = prefix root (gets usr/bin, usr/share/...)
  install -Dm755 "$bin" "$1/usr/bin/resincore"
  install -Dm644 "$pkg/linux/resincore.desktop" "$1/usr/share/applications/resincore.desktop"
  install -Dm644 "$pkg/icon/resincore-256.png" "$1/usr/share/icons/hicolor/256x256/apps/resincore.png"
  install -Dm644 "$pkg/icon/resincore-512.png" "$1/usr/share/icons/hicolor/512x512/apps/resincore.png"
  install -Dm644 "$root/LICENSE" "$1/usr/share/doc/resincore-browser/LICENSE"
  install -Dm644 "$root/README.md" "$1/usr/share/doc/resincore-browser/README.md"
}

package_linux() {
  # Plain archives: binary, desktop entry and icon side by side.
  local dir="$work/$base-linux-$arch"
  mkdir -p "$dir"
  install -m755 "$bin" "$dir/resincore"
  cp "$pkg/linux/resincore.desktop" "$dir/"
  cp "$pkg/icon/resincore-256.png" "$dir/resincore.png"
  docs "$dir"
  tar -C "$work" -czf "$out/$base-linux-$arch.tar.gz" "$(basename "$dir")"
  tar -C "$work" -cJf "$out/$base-linux-$arch.tar.xz" "$(basename "$dir")"

  # .deb
  local deb="$work/deb"
  linux_tree "$deb"
  mkdir -p "$deb/DEBIAN"
  cat > "$deb/DEBIAN/control" <<EOF
Package: resincore-browser
Version: $tilde_version
Architecture: $deb_arch
Maintainer: Mrgunshi Studio <noreply@resincore.invalid>
Depends: libc6 (>= 2.35), libgcc-s1
Recommends: libxkbcommon-x11-0, libxkbcommon0, libx11-6, libx11-xcb1, libxcursor1, libxrandr2, libxi6, libwayland-client0, libwayland-cursor0
Section: web
Priority: optional
Homepage: https://github.com/ResinCoreAI/ResinCore-Browser
Description: ResinCore Browser
 A from-scratch web browser written in Rust, with its own HTML, CSS,
 layout, paint and text engine.
EOF
  # File names keep the "-beta.1" form: GitHub turns "~" in asset names into ".".
  dpkg-deb --root-owner-group --build "$deb" "$out/resincore-browser_${version}_${deb_arch}.deb"

  # .rpm (binary built elsewhere; rpmbuild only packs files)
  local top="$work/rpm"
  mkdir -p "$top"/{BUILD,RPMS,SPECS,SOURCES,BUILDROOT}
  linux_tree "$top/tree"
  cat > "$top/SPECS/resincore-browser.spec" <<EOF
%global debug_package %{nil}
%global __os_install_post %{nil}
Name: resincore-browser
Version: $tilde_version
Release: 1
Summary: ResinCore Browser
License: AGPL-3.0-only
URL: https://github.com/ResinCoreAI/ResinCore-Browser
Recommends: libxkbcommon-x11
%description
A from-scratch web browser written in Rust, with its own HTML, CSS, layout, paint and
text engine.
%install
cp -a $top/tree/. %{buildroot}/
%files
/usr/bin/resincore
/usr/share/applications/resincore.desktop
/usr/share/icons/hicolor/256x256/apps/resincore.png
/usr/share/icons/hicolor/512x512/apps/resincore.png
%doc /usr/share/doc/resincore-browser/README.md
%license /usr/share/doc/resincore-browser/LICENSE
EOF
  rpmbuild -bb --target "$arch" --define "_topdir $top" "$top/SPECS/resincore-browser.spec"
  find "$top/RPMS" -name '*.rpm' -exec cp {} "$out/resincore-browser-$version-1.$arch.rpm" \;

  # .AppImage
  local app="$work/ResinCore.AppDir"
  linux_tree "$app"
  cp "$pkg/linux/resincore.desktop" "$app/resincore.desktop"
  cp "$pkg/icon/resincore-256.png" "$app/resincore.png"
  cat > "$app/AppRun" <<'EOF'
#!/bin/sh
HERE=$(dirname "$(readlink -f "$0")")
exec "$HERE/usr/bin/resincore" open "$@"
EOF
  chmod +x "$app/AppRun"
  # The desktop entry inside the AppImage starts the AppRun, which adds `open`.
  sed -i 's/^Exec=.*/Exec=resincore %u/' "$app/resincore.desktop"
  local tool="$work/appimagetool"
  curl -fsSL -o "$tool" "https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-$arch.AppImage"
  chmod +x "$tool"
  ARCH=$arch APPIMAGE_EXTRACT_AND_RUN=1 "$tool" --no-appstream "$app" "$out/ResinCore-Browser-$version-$arch.AppImage"
}

package_macos() {
  local dir="$work/$base-macos-$arch"
  mkdir -p "$dir"
  install -m755 "$bin" "$dir/resincore"
  docs "$dir"
  tar -C "$work" -czf "$out/$base-macos-$arch.tar.gz" "$(basename "$dir")"

  local stage="$work/dmg"
  local app="$stage/ResinCore Browser.app"
  mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
  sed "s/@VERSION@/$numeric_version/" "$pkg/macos/Info.plist" > "$app/Contents/Info.plist"
  install -m755 "$bin" "$app/Contents/MacOS/resincore"
  cat > "$app/Contents/MacOS/ResinCore" <<'EOF'
#!/bin/sh
exec "$(dirname "$0")/resincore" open "$@"
EOF
  chmod +x "$app/Contents/MacOS/ResinCore"
  local set="$work/resincore.iconset"
  mkdir -p "$set"
  for s in 16 32 128 256; do
    sips -z $s $s "$pkg/icon/resincore-512.png" --out "$set/icon_${s}x${s}.png" >/dev/null
    sips -z $((s * 2)) $((s * 2)) "$pkg/icon/resincore-512.png" --out "$set/icon_${s}x${s}@2x.png" >/dev/null
  done
  cp "$pkg/icon/resincore-512.png" "$set/icon_512x512.png"
  iconutil -c icns "$set" -o "$app/Contents/Resources/resincore.icns"
  codesign --force --deep --sign - "$app"
  ln -s /Applications "$stage/Applications"
  hdiutil create -volname "ResinCore Browser" -srcfolder "$stage" -ov -format UDZO \
    "$out/$base-macos-$arch.dmg" >/dev/null
}

case "$target" in
  *-windows-*) package_windows ;;
  *-linux-*) package_linux ;;
  *-apple-darwin) package_macos ;;
esac
ls -la "$out"
