#!/bin/bash
# Build the Tauri app and verify a staged copy before replacing the public bundle.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
desktop="$root/xihe-app"
target="$root/target"
output="$target/Xihe.app"
archive="$target/Xihe-macOS.zip"
bundle_identifier() {
    /usr/bin/plutil -extract CFBundleIdentifier raw -o - "$1/Contents/Info.plist"
}
mkdir -p "$target"
if [[ -L "$output" || -L "$archive" || -d "$archive" ]]; then
    echo "Refusing a linked or unexpected bundle destination" >&2
    exit 1
fi
if [[ -e "$output" ]]; then
    case "$(bundle_identifier "$output")" in
        com.app.xihe-app|local.xihe.desk) ;;
        *) echo "Unrelated destination $output" >&2; exit 1 ;;
    esac
fi
(
    cd "$desktop"
    CARGO_TARGET_DIR="$desktop/target" cargo tauri build --ci --bundles app "$@" -- --locked
)
unset TAURI_SIGNING_PRIVATE_KEY TAURI_SIGNING_PRIVATE_KEY_PASSWORD
built="$desktop/target/release/bundle/macos/Xihe.app"
[[ "$(bundle_identifier "$built")" == com.app.xihe-app ]]
stage="$(mktemp -d "$target/.xihe-stage.XXXXXXXX")"
app="$stage/Xihe.app"
zip="$stage/Xihe-macOS.zip"
committed=false
cleanup_bundle() {
    if [[ "$committed" == false ]]; then
        if [[ ! -e "$app" && -e "$output" && -e "$stage/installing" ]]; then
            mv "$output" "$app" || return
        fi
        if [[ -e "$stage/previous.app" ]]; then
            mv "$stage/previous.app" "$output" || return
        fi
    fi
    rm -rf "$stage"
}
trap cleanup_bundle EXIT
/usr/bin/ditto "$built" "$app"
/usr/bin/codesign --verify --deep --strict "$app"
binary="$app/Contents/MacOS/xihe-app"
"$binary" --smoke > "$stage/smoke.log" &
smoke=$!
deadline=$((SECONDS + 45))
while kill -0 "$smoke" 2>/dev/null; do
    if (( SECONDS >= deadline )); then
        kill -KILL "$smoke" 2>/dev/null || true
        echo "Desktop smoke test timed out" >&2
        exit 1
    fi
    sleep 0.2
done
wait "$smoke"
grep -q XIHE_SMOKE_OK "$stage/smoke.log"
/usr/bin/ditto -c -k --keepParent "$app" "$zip"
/usr/bin/unzip -tq "$zip"
/usr/bin/unzip -p "$zip" Xihe.app/Contents/MacOS/xihe-app | cmp - "$binary"
if [[ -e "$output" ]]; then mv "$output" "$stage/previous.app"; fi
touch "$stage/installing"
mv "$app" "$output"
mv -f "$zip" "$archive"
committed=true
printf '%s\n' "$output" "$archive"
