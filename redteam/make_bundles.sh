#!/bin/bash
# Baut die Test-Plugins als CLAP-Bundles: make_bundles.sh <Zielordner> <MODE> <Name>
set -euo pipefail
DEST="$1"; MODE="$2"; NAME="$3"
B="$DEST/$NAME.clap/Contents"
mkdir -p "$B/MacOS"
clang -arch arm64 -arch x86_64 -dynamiclib -D"MODE_$MODE" -o "$B/MacOS/$NAME" "$(dirname "$0")/evil_plugin.c"
cat > "$B/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>$NAME</string>
<key>CFBundleIdentifier</key><string>test.redteam.$NAME</string>
<key>CFBundlePackageType</key><string>BNDL</string>
</dict></plist>
PLIST
# Nicht signiert: VolMix erlaubt fremde Bibliotheken (disable-library-validation).
