#!/usr/bin/env bash
# Prüft die Signatur eines Updates so, wie VolMix sie beim Aktualisieren prüft
# (tauri-plugin-updater mit requireSignedVersion), bevor es veröffentlicht wird:
# - signiert mit dem Schlüssel, dessen öffentlicher Teil in tauri.conf.json steht,
# - die Signatur gehört genau zu dieser Datei,
# - sie trägt die Versionsnummer, die latest.json ankündigt.
# Nur mit openssl: Die Signatur ist im Format von minisign (Ed25519 über den
# BLAKE2b-512-Hash der Datei, dazu eine Signatur über den „trusted comment“).
#
# Aufruf: verify-update.sh <tauri.conf.json> <Update-Datei> <Signatur-Datei> <Version>
set -euo pipefail

conf=$1 file=$2 sig=$3 version=$4
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

fail() {
  echo "::error::Update-Signatur: $*"
  exit 1
}

# Öffentlicher Schlüssel: Base64 eines minisign-Textes. Seine zweite Zeile ist
# „Ed“ + Schlüsselnummer (8 Byte) + Schlüssel (32 Byte), wieder in Base64.
jq -r .plugins.updater.pubkey "$conf" | base64 -d | sed -n 2p | base64 -d > "$tmp/pub.bin"
[[ $(head -c 2 "$tmp/pub.bin") == "Ed" && $(wc -c < "$tmp/pub.bin") -eq 42 ]] ||
  fail "öffentlicher Schlüssel in $conf nicht lesbar"

# Signatur-Datei: Base64 eines minisign-Textes mit vier Zeilen. Zeile 2 ist
# „ED“ + Schlüsselnummer + Signatur (64 Byte), Zeile 3 der „trusted comment“,
# Zeile 4 die Signatur über Signatur und „trusted comment“.
base64 -d "$sig" > "$tmp/sig.txt"
sed -n 2p "$tmp/sig.txt" | base64 -d > "$tmp/sig.bin"
comment=$(sed -n 3p "$tmp/sig.txt")
sed -n 4p "$tmp/sig.txt" | base64 -d > "$tmp/global.bin"
[[ $(head -c 2 "$tmp/sig.bin") == "ED" && $(wc -c < "$tmp/sig.bin") -eq 74 ]] ||
  fail "Signatur in $sig nicht lesbar"
[[ $comment == "trusted comment: "* ]] || fail "Signatur ohne trusted comment"
comment=${comment#trusted comment: }
cmp -s <(head -c 10 "$tmp/pub.bin" | tail -c 8) <(head -c 10 "$tmp/sig.bin" | tail -c 8) ||
  fail "mit einem anderen Schlüssel signiert als dem aus $conf"

# Ed25519-Schlüssel für openssl (DER-Kopf + 32 Byte Schlüssel)
{
  printf '\x30\x2a\x30\x05\x06\x03\x2b\x65\x70\x03\x21\x00'
  tail -c 32 "$tmp/pub.bin"
} > "$tmp/pub.der"
check() { # <Nachricht> <Signatur>
  openssl pkeyutl -verify -pubin -inkey "$tmp/pub.der" -keyform DER -rawin -in "$1" -sigfile "$2" > /dev/null 2>&1
}

tail -c 64 "$tmp/sig.bin" > "$tmp/sig64"
openssl dgst -blake2b512 -binary "$file" > "$tmp/hash"
check "$tmp/hash" "$tmp/sig64" || fail "Signatur passt nicht zu $file"

{
  cat "$tmp/sig64"
  printf '%s' "$comment"
} > "$tmp/global.msg"
check "$tmp/global.msg" "$tmp/global.bin" || fail "trusted comment wurde verändert"

tr '\t' '\n' <<< "$comment" | grep -qxF "version:$version" ||
  fail "Signatur trägt nicht die Version $version (sondern: $comment)"

# Schlüsselnummer so, wie minisign sie zeigt (Bytes in umgekehrter Reihenfolge)
keyid=$(head -c 10 "$tmp/pub.bin" | tail -c 8 | od -An -tx1 | tr -s ' ' '\n' | grep . | tac | tr -d '\n' | tr a-f A-F)
echo "Update-Signatur in Ordnung: Version $version, Schlüssel $keyid"
