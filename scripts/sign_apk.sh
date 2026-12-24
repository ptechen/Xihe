#!/bin/bash
# Sign only the release APK. A throwaway key allows installation without repository secrets.
set -euo pipefail
umask 077
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
store="$tmp/xihe.p12"
signer="$ANDROID_HOME/build-tools/37.0.0/apksigner"
apk=xihe-app/src-tauri/gen/android/app/build/outputs/apk/universal/release/app-universal-release-unsigned.apk

if [[ -z "${ANDROID_KEYSTORE_BASE64:-}${ANDROID_KEYSTORE_PASSWORD:-}${ANDROID_KEY_ALIAS:-}${ANDROID_KEY_PASSWORD:-}" ]]; then
    export ANDROID_KEY_ALIAS=xihe-test
    ANDROID_KEYSTORE_PASSWORD="$(openssl rand -hex 24)"
    export ANDROID_KEYSTORE_PASSWORD
    keytool -genkeypair -keystore "$store" -storetype PKCS12 -alias "$ANDROID_KEY_ALIAS" \
        -storepass:env ANDROID_KEYSTORE_PASSWORD -keyalg RSA -keysize 3072 \
        -validity 3650 -dname "CN=Xihe Test"
    output=target/release-assets/Xihe-Android-arm64-test.apk
else
    : "${ANDROID_KEYSTORE_BASE64:?}" "${ANDROID_KEYSTORE_PASSWORD:?}" "${ANDROID_KEY_ALIAS:?}"
    printf '%s' "$ANDROID_KEYSTORE_BASE64" | base64 --decode > "$store"
    output=target/release-assets/Xihe-Android-arm64.apk
fi
export ANDROID_KEY_PASSWORD="${ANDROID_KEY_PASSWORD:-$ANDROID_KEYSTORE_PASSWORD}"
"$signer" sign --ks "$store" --ks-key-alias "$ANDROID_KEY_ALIAS" \
    --ks-pass env:ANDROID_KEYSTORE_PASSWORD --key-pass env:ANDROID_KEY_PASSWORD \
    --v4-signing-enabled false --out "$output" "$apk"
"$signer" verify --verbose "$output"
