#!/bin/bash
# A release must be installable over earlier production builds.
set -euo pipefail
umask 077
: "${ANDROID_KEYSTORE_BASE64:?}" "${ANDROID_KEYSTORE_PASSWORD:?}" "${ANDROID_KEY_ALIAS:?}"
: "${RELEASE_VERSION:?}"
tools="$ANDROID_HOME/build-tools/37.0.0"
apk=xihe-app/src-tauri/gen/android/app/build/outputs/apk/universal/release/app-universal-release-unsigned.apk
output=target/release-assets/Xihe-Android-arm64.apk
certificate=76f05f54819f075871beeaaea5cda17ac3a6acb7cd2216c07c157fd8acb652dc

fail() {
    echo "Android release rejected: $1" >&2
    exit 1
}

# Match Tauri's versionCode mapping without overlapping adjacent minor/major versions.
[[ "$RELEASE_VERSION" =~ ^(0|[1-9][0-9]{0,3})\.(0|[1-9][0-9]{0,2})\.(0|[1-9][0-9]{0,2})$ ]] ||
    fail "expected X.Y.Z with minor and patch below 1000"
code=$((BASH_REMATCH[1] * 1000000 + BASH_REMATCH[2] * 1000 + BASH_REMATCH[3]))
((code >= 1 && code <= 2100000000)) || fail "versionCode out of range"
badging="$("$tools/aapt2" dump badging "$apk")"
[[ "$badging" == "package: name='com.app.xihe_app' versionCode='$code' versionName='$RELEASE_VERSION' "* ]] ||
    fail "unexpected application ID, versionCode or versionName"
[[ "$badging" != *"application-debuggable"* ]] || fail "debuggable build"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
printf '%s' "$ANDROID_KEYSTORE_BASE64" | base64 --decode > "$tmp/xihe.p12"
unset ANDROID_KEYSTORE_BASE64
export ANDROID_KEY_PASSWORD="${ANDROID_KEY_PASSWORD:-$ANDROID_KEYSTORE_PASSWORD}"
"$tools/apksigner" sign --ks "$tmp/xihe.p12" --ks-key-alias "$ANDROID_KEY_ALIAS" \
    --ks-pass env:ANDROID_KEYSTORE_PASSWORD --key-pass env:ANDROID_KEY_PASSWORD \
    --v4-signing-enabled false --out "$tmp/signed.apk" "$apk"
unset ANDROID_KEYSTORE_PASSWORD ANDROID_KEY_PASSWORD

report="$("$tools/apksigner" verify --verbose --print-certs "$tmp/signed.apk")"
grep -Fxq 'Number of signers: 1' <<< "$report" || fail "expected exactly one signer"
digest="$(awk '/certificate SHA-256 digest:/ {print $NF}' <<< "$report")"
[[ "$digest" == "$certificate" ]] || fail "signing certificate changed"
mv "$tmp/signed.apk" "$output"
echo "Verified com.app.xihe_app $RELEASE_VERSION ($code), certificate SHA-256 $digest"
