#!/bin/sh
# Builds Portius for macOS (Apple silicon and Intel in one app). Result:
#   dist/Portius-<version>-macos.dmg
# The app is only signed ad hoc, not notarized by Apple.
set -eu
cd "$(dirname "$0")/.."

version=$(sed -n 's/^version = "\([^"]*\)".*/\1/p' Cargo.toml | head -1)
export MACOSX_DEPLOYMENT_TARGET=11.0

rustup target add aarch64-apple-darwin x86_64-apple-darwin
cargo build --release --locked -p portius --target aarch64-apple-darwin --target x86_64-apple-darwin

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p dist

app="$work/dmg/Portius.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
lipo -create -output "$app/Contents/MacOS/portius" \
    target/aarch64-apple-darwin/release/portius \
    target/x86_64-apple-darwin/release/portius
cp LICENSE THIRD-PARTY-NOTICES.md crates/app/assets/LICENSE-*.txt "$app/Contents/Resources/"

icons="$work/portius.iconset"
mkdir "$icons"
for size in 16 32 128 256 512; do
    sips -z $size $size packaging/icon.png --out "$icons/icon_${size}x$size.png" > /dev/null
    double=$((size * 2))
    sips -z $double $double packaging/icon.png --out "$icons/icon_${size}x$size@2x.png" > /dev/null
done
iconutil -c icns "$icons" -o "$app/Contents/Resources/portius.icns"

cat > "$app/Contents/Info.plist" <<END
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>Portius</string>
    <key>CFBundleDisplayName</key><string>Portius</string>
    <key>CFBundleIdentifier</key><string>de.Shease.Portius</string>
    <key>CFBundleExecutable</key><string>portius</string>
    <key>CFBundleIconFile</key><string>portius</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>LSMinimumSystemVersion</key><string>$MACOSX_DEPLOYMENT_TARGET</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
    <key>NSHighResolutionCapable</key><true/>
    <key>NSLocalNetworkUsageDescription</key><string>Portius connects to the servers you choose, also in your local network.</string>
</dict>
</plist>
END
plutil -lint "$app/Contents/Info.plist"
codesign --force --sign - "$app"
codesign --verify --strict "$app"

ln -s /Applications "$work/dmg/Applications"
dmg="dist/Portius-$version-macos.dmg"
# hdiutil sometimes finds the volume busy
for try in 1 2 3; do
    hdiutil create -volname Portius -srcfolder "$work/dmg" -fs HFS+ -format UDZO -ov "$dmg" && break
    [ "$try" = 3 ] && exit 1
    sleep 5
done
ls -l dist
