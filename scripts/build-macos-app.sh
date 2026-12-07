#!/usr/bin/env bash
#
# Build a double-clickable macOS app bundle (and a plain CLI binary) in the
# repository root.
#
#   ./scripts/build-macos-app.sh
#
set -euo pipefail

cd "$(dirname "$0")/.."

APP_NAME="SDT Player"
BIN_NAME="sdt-player"
APP_DIR="${APP_NAME}.app"

# Keep the bundle's version in sync with Cargo.toml.
VERSION="$(sed -n 's/^version *= *"\(.*\)"/\1/p' Cargo.toml | head -n 1)"
if [ -z "${VERSION}" ]; then
    echo "error: could not read the version from Cargo.toml" >&2
    exit 1
fi

echo "==> Building release binary"
cargo build --release

echo "==> Assembling ${APP_DIR} (version ${VERSION})"
rm -rf "${APP_DIR}"
mkdir -p "${APP_DIR}/Contents/MacOS" "${APP_DIR}/Contents/Resources"
cp "target/release/${BIN_NAME}" "${APP_DIR}/Contents/MacOS/${BIN_NAME}"

cat > "${APP_DIR}/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key>
    <string>${APP_NAME}</string>
    <key>CFBundleDisplayName</key>
    <string>${APP_NAME}</string>
    <key>CFBundleIdentifier</key>
    <string>com.leseman.sdt-player</string>
    <key>CFBundleExecutable</key>
    <string>${BIN_NAME}</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleVersion</key>
    <string>${VERSION}</string>
    <key>CFBundleShortVersionString</key>
    <string>${VERSION}</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleSupportedPlatforms</key>
    <array>
        <string>MacOSX</string>
    </array>
    <key>LSMinimumSystemVersion</key>
    <string>10.15</string>
    <key>NSHighResolutionCapable</key>
    <true/>
</dict>
</plist>
PLIST

# Ad-hoc signature: enough for local use, no Apple Developer account required.
if command -v codesign >/dev/null 2>&1; then
    codesign --force --deep --sign - "${APP_DIR}" >/dev/null 2>&1 || true
fi

# Also leave a plain binary for terminal / CLI use.
cp "target/release/${BIN_NAME}" "./${BIN_NAME}"

echo "==> Done"
echo "    ${PWD}/${APP_DIR}   (double-click)"
echo "    ${PWD}/${BIN_NAME}  (terminal / CLI)"
