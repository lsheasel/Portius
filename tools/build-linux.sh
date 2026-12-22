#!/bin/sh
# Builds Portius for Linux. Result in dist/:
#   portius_<version>_amd64.deb and portius-<version>-linux-x86_64.tar.gz
# The program runs on systems with the glibc of this one or a newer one.
set -eu
cd "$(dirname "$0")/.."

version=$(sed -n 's/^version = "\([^"]*\)".*/\1/p' Cargo.toml | head -1)
case "$(uname -m)" in
    x86_64) deb_arch=amd64 ;;
    aarch64) deb_arch=arm64 ;;
    *) echo "Unknown processor: $(uname -m)" >&2; exit 1 ;;
esac

cargo build --release --locked -p portius

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p dist

# Same files for both packages
root="$work/deb"
doc="$root/usr/share/doc/portius"
install -Dm755 target/release/portius "$root/usr/bin/portius"
install -Dm644 packaging/portius.desktop "$root/usr/share/applications/portius.desktop"
install -Dm644 docs/images/logo.png "$root/usr/share/icons/hicolor/256x256/apps/portius.png"
install -Dm644 LICENSE "$doc/copyright"
install -Dm644 THIRD-PARTY-NOTICES.md "$doc/THIRD-PARTY-NOTICES.md"
for f in crates/app/assets/LICENSE-*.txt; do
    install -m644 "$f" "$doc/"
done

glibc=$(ldd --version | sed -n '1s/.* //p')
mkdir -p "$root/DEBIAN"
cat > "$root/DEBIAN/control" <<END
Package: portius
Version: $version
Architecture: $deb_arch
Maintainer: Portius contributors <portius@localhost>
Homepage: https://github.com/lsheasel/portius
Installed-Size: $(du -sk "$root/usr" | cut -f1)
Depends: libc6 (>= $glibc), curl, libgcc-s1, libgl1, libegl1, libxkbcommon0, libxkbcommon-x11-0, libwayland-client0, libwayland-cursor0, libwayland-egl1, libx11-6, libx11-xcb1, libxcursor1, libxi6, libxrandr2
Recommends: xdg-utils, zenity | kdialog
Section: net
Priority: optional
Description: Local SSH client
 SSH, SFTP, Telnet and serial connections, port forwarding and snippets,
 encrypted on your own computer. No account, no cloud.
END
dpkg-deb --root-owner-group --build "$root" "dist/portius_${version}_$deb_arch.deb"

name="portius-$version-linux-$(uname -m)"
mkdir "$work/$name"
cp "$root/usr/bin/portius" packaging/portius.desktop LICENSE THIRD-PARTY-NOTICES.md "$work/$name/"
cp docs/images/logo.png "$work/$name/portius.png"
cp crates/app/assets/LICENSE-*.txt "$work/$name/"
tar -C "$work" --owner=0 --group=0 -czf "dist/$name.tar.gz" "$name"
ls -l dist
