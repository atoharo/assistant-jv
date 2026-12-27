#!/usr/bin/env bash
# For the release workflow: puts MAC_SIGNING_KEY (see make-signing-key.sh) into a keychain of its own
# and prints the identity to sign with. Nothing of the key is printed.
set -euo pipefail
umask 077
: "${MAC_SIGNING_KEY:?}"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
keychain="${RUNNER_TEMP:-/tmp}/signing.keychain"
pass=$(uuidgen)
printf '%s' "$MAC_SIGNING_KEY" | tr -d '[:space:]' | base64 --decode > "$work/both.pem"
/usr/bin/openssl pkcs12 -export -in "$work/both.pem" -name "Assistant JV" -passout "pass:$pass" -out "$work/both.p12" 2> /dev/null
/usr/bin/openssl x509 -in "$work/both.pem" -out "$work/cert.pem"
{
  security create-keychain -p "$pass" "$keychain"
  security set-keychain-settings -lut 21600 "$keychain"
  security unlock-keychain -p "$pass" "$keychain"
  security import "$work/both.p12" -P "$pass" -T /usr/bin/codesign -f pkcs12 -k "$keychain"
  security set-key-partition-list -S apple-tool:,apple: -k "$pass" "$keychain"
  security list-keychains -d user -s "$keychain" login.keychain
} > /dev/null
/usr/bin/openssl x509 -in "$work/cert.pem" -noout -fingerprint -sha1 | sed 's/.*=//; s/://g'
