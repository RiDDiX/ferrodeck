#!/usr/bin/env bash
set +x
set -euo pipefail

test_key=false
if [[ ${1:-} == --test ]]; then
    test_key=true
    shift
fi
if [[ $# != 1 || $1 != *.apk || ($test_key == true && $1 != *-test.apk) ]]; then
    echo "Usage: $0 output.apk | $0 --test output-test.apk" >&2
    exit 2
fi

apk="$(dirname "$0")/../apps/android/app/build/outputs/apk/release/app-release-unsigned.apk"
tools="${ANDROID_HOME:?Android SDK path is required}/build-tools/35.0.0"
test -s "$apk" || { echo 'Run :app:assembleRelease first.' >&2; exit 1; }
umask 077
work=$(mktemp -d "${RUNNER_TEMP:-/tmp}/ferrodeck.XXXXXXXX")
trap 'rm -rf "$work"' EXIT

if [[ $test_key == true ]]; then
    if [[ -n ${ANDROID_KEYSTORE_PATH:-}${ANDROID_KEYSTORE_BASE64:-}${ANDROID_KEYSTORE_PASSWORD:-}${ANDROID_KEY_ALIAS:-}${ANDROID_KEY_PASSWORD:-} ]]; then
        echo 'Test signing cannot be combined with configured signing credentials.' >&2
        exit 1
    fi
    echo 'Using a temporary test key. Updating with a different key requires reinstalling the app.' >&2
    ANDROID_KEYSTORE_PATH="$work/test.p12"
    ANDROID_KEY_ALIAS=ferrodeck-test
    ANDROID_KEYSTORE_PASSWORD=$(openssl rand -hex 32)
    export ANDROID_KEYSTORE_PASSWORD
    keytool -genkeypair -storetype PKCS12 -keystore "$ANDROID_KEYSTORE_PATH" \
        -alias "$ANDROID_KEY_ALIAS" -storepass:env ANDROID_KEYSTORE_PASSWORD \
        -keyalg RSA -keysize 3072 -dname 'CN=FerroDeck Test' -validity 365
elif [[ -n ${ANDROID_KEYSTORE_BASE64:-} ]]; then
    if [[ -n ${ANDROID_KEYSTORE_PATH:-} ]]; then
        echo 'Specify only one keystore source.' >&2
        exit 1
    fi
    ANDROID_KEYSTORE_PATH="$work/release.keystore"
    printf '%s' "$ANDROID_KEYSTORE_BASE64" | base64 --decode > "$ANDROID_KEYSTORE_PATH"
    unset ANDROID_KEYSTORE_BASE64
fi

: "${ANDROID_KEYSTORE_PASSWORD:?Keystore password is required}"
export ANDROID_KEY_PASSWORD="${ANDROID_KEY_PASSWORD:-$ANDROID_KEYSTORE_PASSWORD}"
"$tools/apksigner" sign --debuggable-apk-permitted false --v4-signing-enabled false \
    --ks "${ANDROID_KEYSTORE_PATH:?Keystore path is required}" --ks-key-alias "${ANDROID_KEY_ALIAS:?Key alias is required}" \
    --ks-pass env:ANDROID_KEYSTORE_PASSWORD --key-pass env:ANDROID_KEY_PASSWORD \
    --out "$work/signed.apk" "$apk"
unset ANDROID_KEYSTORE_PASSWORD ANDROID_KEY_PASSWORD
"$tools/apksigner" verify --verbose "$work/signed.apk"
"$tools/zipalign" -c -P 16 4 "$work/signed.apk"
"$tools/aapt" dump badging "$work/signed.apk" > "$work/manifest"
grep -F "package: name='app.ferrodeck'" "$work/manifest"
grep -F "launchable-activity: name='app.ferrodeck.MainActivity'" "$work/manifest"
grep -Fx "native-code: 'arm64-v8a'" "$work/manifest"
install -m 644 "$work/signed.apk" "$1"
