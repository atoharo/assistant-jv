#!/usr/bin/env bash
# Makes the certificate that signs the macOS app, free and without an Apple account.
#
#   bash make-signing-key.sh            # on a Mac: copies it, ready to paste into GitHub
#   bash make-signing-key.sh --print    # writes it to the output (for tests)
#
# It belongs in ONE place: the repository secret MAC_SIGNING_KEY on GitHub. Never put it into a file of
# this repository, a chat or a message. macOS ties permissions to this certificate, so while it stays
# the same, an update keeps them. If it is lost, make a new one: people allow the app once more.
set -euo pipefail
umask 077
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
cat > "$dir/conf" <<'CONF'
[req]
distinguished_name = name
x509_extensions = ext
prompt = no
[name]
CN = Assistant JV
[ext]
basicConstraints = critical,CA:false
keyUsage = critical,digitalSignature
extendedKeyUsage = critical,codeSigning
CONF
/usr/bin/openssl req -x509 -newkey rsa:3072 -nodes -sha256 -days 7300 \
  -config "$dir/conf" -keyout "$dir/key" -out "$dir/cert" 2> /dev/null
key() { cat "$dir/key" "$dir/cert" | base64 | tr -d '\n'; }
if [ "${1:-}" = "--print" ]; then key; exit 0; fi
key | pbcopy
open "https://github.com/atoharo/assistant-jv/settings/secrets/actions/new"
echo "The key is copied. On the GitHub page that has just opened:"
echo "  Name:    MAC_SIGNING_KEY"
echo "  Secret:  paste with Command+V, then click Add secret"
