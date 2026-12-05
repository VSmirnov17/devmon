#!/bin/sh
# Собирает target/devmon.app. С ключом --install ставит его в /Applications.
set -eu
cd "$(dirname "$0")"

cargo build --release
app=target/devmon.app
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp target/release/devmon "$app/Contents/MacOS/devmon"

icons=$(mktemp -d)/devmon.iconset
mkdir "$icons"
for size in 16 32 128 256 512; do
    sips -z $size $size ui/app-icon.png --out "$icons/icon_${size}x${size}.png" >/dev/null
    double=$((size * 2))
    sips -z $double $double ui/app-icon.png --out "$icons/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$icons" -o "$app/Contents/Resources/devmon.icns"
rm -rf "$(dirname "$icons")"

cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleIdentifier</key><string>local.devmon</string>
    <key>CFBundleName</key><string>devmon</string>
    <key>CFBundleExecutable</key><string>devmon</string>
    <key>CFBundleIconFile</key><string>devmon</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>LSUIElement</key><true/>
    <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
plutil -lint -s "$app/Contents/Info.plist"
# Подпись без сертификата: годится для своего Mac, но не для раздачи другим.
codesign --force --sign - "$app"
codesign --verify --strict "$app"
echo "Собрано: $app"

if [ "${1:-}" = "--install" ]; then
    target=/Applications/devmon.app
    # Подменять файл работающей программы нельзя: macOS завершит её из-за подписи.
    pkill -f "^$target/Contents/MacOS/devmon" && sleep 1 || true
    rm -rf "$target"
    ditto "$app" "$target"
    echo "Установлено: $target"
fi
