#!/usr/bin/env bash
# The beta's signing keychain on a GitHub runner, as the Electron release does
# it. "cleanup" removes it; the workflow runs that also after a failure.
#
# Needs MAC_CERTS (base64 .p12), MAC_CERTS_PASSWORD, APPLE_ID,
# APPLE_APP_SPECIFIC_PASSWORD and APPLE_TEAM_ID. Exports the identity, the
# keychain and a notarytool profile to the following steps, so that only this
# step ever sees the Apple credentials and the certificate.
set -euo pipefail

directory="${RUNNER_TEMP:?}"
keychain="$directory/cate-signing.keychain-db"
certificate="$directory/cate-signing.p12"

if [ "${1:-}" = cleanup ]; then
  rm -f "$certificate"
  security delete-keychain "$keychain" 2>/dev/null || true
  rm -f "$keychain"
  exit 0
fi

for name in MAC_CERTS MAC_CERTS_PASSWORD APPLE_ID APPLE_APP_SPECIFIC_PASSWORD APPLE_TEAM_ID; do
  [ -n "${!name:-}" ] || { echo "The secret $name is not set." >&2; exit 1; }
done

password="$(uuidgen)"
security create-keychain -p "$password" "$keychain"
security set-keychain-settings -lut 21600 "$keychain"
security unlock-keychain -p "$password" "$keychain"

trap 'rm -f "$certificate"' EXIT
(umask 077 && printf '%s' "$MAC_CERTS" | base64 --decode > "$certificate")
security import "$certificate" -k "$keychain" -P "$MAC_CERTS_PASSWORD" -T /usr/bin/codesign >/dev/null
rm -f "$certificate"
security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$password" "$keychain" >/dev/null
# codesign finds identities only in keychains on the search list.
security list-keychains -d user -s "$keychain" $(security list-keychains -d user | sed 's/"//g')

identity="$(security find-identity -v -p codesigning "$keychain" \
  | awk '/Developer ID Application/ {print $2; exit}')"
[ -n "$identity" ] || { echo "MAC_CERTS holds no Developer ID Application identity." >&2; exit 1; }

xcrun notarytool store-credentials cate-notary --keychain "$keychain" \
  --apple-id "$APPLE_ID" --team-id "$APPLE_TEAM_ID" --password "$APPLE_APP_SPECIFIC_PASSWORD" >/dev/null

{
  echo "CATE_MAC_SIGN_IDENTITY=$identity"
  echo "CATE_MAC_KEYCHAIN=$keychain"
  echo "CATE_NOTARY_PROFILE=cate-notary"
} >> "${GITHUB_ENV:?}"
