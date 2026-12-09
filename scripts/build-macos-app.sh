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

# --- App icon (optional) ---------------------------------------------------
# Look for src/icon.* / src/app-icon.* / src/logo.* (.icns, .png, .jpg, ...).
ICON_SRC=""
for cand in     src/icon.icns src/AppIcon.icns src/app-icon.icns src/appicon.icns     src/icon.png src/app-icon.png src/appicon.png src/logo.png src/icon.jpg src/icon.ico     src/icon.icns icon.png AppIcon.icns app-icon.png logo.png ; do
    if [ -f "${cand}" ]; then ICON_SRC="${cand}"; break; fi
done

ICON_KEY=""
if [ -n "${ICON_SRC}" ]; then
    RES_ICON="${APP_DIR}/Contents/Resources/AppIcon.icns"
    case "${ICON_SRC##*.}" in
        icns|ICNS)
            cp "${ICON_SRC}" "${RES_ICON}" ;;
        png|PNG|jpg|JPG|jpeg|JPEG|ico|ICO|bmp|BMP|tiff|TIFF|webp|WEBP|gif|GIF)
            if command -v sips >/dev/null 2>&1 && command -v iconutil >/dev/null 2>&1; then
                ICONSET_TMP="$(mktemp -d)"
                ICONSET="${ICONSET_TMP}/AppIcon.iconset"
                mkdir -p "${ICONSET}"
                for size in 16 32 128 256 512; do
                    sips -z "${size}" "${size}" "${ICON_SRC}" \
                        --out "${ICONSET}/icon_${size}x${size}.png" >/dev/null 2>&1 || true
                    sips -z "$((size * 2))" "$((size * 2))" "${ICON_SRC}" \
                        --out "${ICONSET}/icon_${size}x${size}@2x.png" >/dev/null 2>&1 || true
                done
                iconutil -c icns "${ICONSET}" -o "${RES_ICON}" >/dev/null 2>&1 || true
                rm -rf "${ICONSET_TMP}"
            fi ;;
    esac
    if [ -f "${RES_ICON}" ]; then
        ICON_KEY=$'    <key>CFBundleIconFile</key>\n    <string>AppIcon</string>'
        echo "==> Icon: ${ICON_SRC} -> ${RES_ICON}"
    else
        echo "==> Icon found (${ICON_SRC}) but could not convert; skipping app icon"
    fi
fi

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
${ICON_KEY}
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

# On macOS arm64 an unsigned (or `cp`-invalidated) binary is killed at
# exec; apply ad-hoc signing to the CLI copy as well.
if command -v codesign >/dev/null 2>&1; then
    codesign --force --sign - "./${BIN_NAME}" >/dev/null 2>&1 || true
fi

echo "==> Done"
echo "    ${PWD}/${APP_DIR}   (double-click)"
echo "    ${PWD}/${BIN_NAME}  (terminal / CLI)"
