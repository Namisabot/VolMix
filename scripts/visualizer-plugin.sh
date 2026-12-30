#!/bin/bash
# Baut das CLAP-Plugin „VolMix Visualizer“ (volmix-visualizer-clap) und legt es als Bundle
# nach target/clap/. Von dort kommt es in VolMix.app/Contents/Resources/CLAP (siehe
# „files“ in src-tauri/tauri.conf.json). Läuft von selbst vor dem Bündeln
# (beforeBundleCommand), für dieselbe Architektur wie die App.
set -euo pipefail
cd "$(dirname "$0")/.."

NAME="VolMix Visualizer"
OUT="target/clap/$NAME.clap"
LIB="libvolmix_visualizer_clap.dylib"
TRIPLE="${TAURI_ENV_TARGET_TRIPLE:-}"

rm -rf "$OUT"
mkdir -p "$OUT/Contents/MacOS"
case "$TRIPLE" in
  universal-apple-darwin)
    cargo build --release -p volmix-visualizer-clap --target aarch64-apple-darwin
    cargo build --release -p volmix-visualizer-clap --target x86_64-apple-darwin
    lipo -create -output "$OUT/Contents/MacOS/$NAME" "target/aarch64-apple-darwin/release/$LIB" "target/x86_64-apple-darwin/release/$LIB"
    ;;
  "")
    cargo build --release -p volmix-visualizer-clap
    cp "target/release/$LIB" "$OUT/Contents/MacOS/$NAME"
    ;;
  *)
    cargo build --release -p volmix-visualizer-clap --target "$TRIPLE"
    cp "target/$TRIPLE/release/$LIB" "$OUT/Contents/MacOS/$NAME"
    ;;
esac

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' volmix-visualizer-clap/Cargo.toml | head -n 1)
cat > "$OUT/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key><string>en</string>
  <key>CFBundleExecutable</key><string>$NAME</string>
  <key>CFBundleIdentifier</key><string>com.namisabot.volmix.visualizer</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleName</key><string>$NAME</string>
  <key>CFBundlePackageType</key><string>BNDL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
</dict>
</plist>
PLIST
printf 'BNDL????' > "$OUT/Contents/PkgInfo"
# Ad hoc signiert, wie die App selbst.
codesign --force -s - "$OUT"
echo "Plugin gebaut: $OUT"
