#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
APP_BUNDLE="${1:-$REPO_ROOT/src-tauri/target/release/bundle/macos/ProviderDock.app}"

if ! xcodebuild -version >/dev/null 2>&1; then
  if [ -d /Applications/Xcode.app ]; then
    export DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer
  fi
fi
if ! xcodebuild -version >/dev/null 2>&1; then
  echo "Error: xcodebuild requires full Xcode, not just Command Line Tools." >&2
  echo "Install Xcode, then run: sudo xcode-select -s /Applications/Xcode.app/Contents/Developer" >&2
  exit 1
fi

SIGN_IDENTITY="${APPLE_SIGNING_IDENTITY:--}"
ARCH_ARGS=()
if [ -n "${ARCHS:-}" ]; then
  ARCH_ARGS+=("ARCHS=$ARCHS")
fi

echo "Building QuotaWidgetExtension..."
xcodebuild \
  -quiet \
  -project "$SCRIPT_DIR/QuotaWidget.xcodeproj" \
  -target QuotaWidgetExtension \
  -configuration Release \
  ${ARCH_ARGS[@]+"${ARCH_ARGS[@]}"} \
  CODE_SIGN_IDENTITY="$SIGN_IDENTITY" \
  CODE_SIGNING_REQUIRED=NO \
  CODE_SIGNING_ALLOWED=NO \
  DEBUG_INFORMATION_FORMAT=dwarf \
  build \
  SYMROOT="$SCRIPT_DIR/build"

APPEX_SRC="$SCRIPT_DIR/build/Release/QuotaWidgetExtension.appex"
if [ ! -d "$APPEX_SRC" ]; then
  echo "Error: $APPEX_SRC not found" >&2
  exit 1
fi

if [ -d "$APP_BUNDLE" ]; then
  PLUGINS_DIR="$APP_BUNDLE/Contents/PlugIns"
  mkdir -p "$PLUGINS_DIR"
  rm -rf "$PLUGINS_DIR/QuotaWidgetExtension.appex"
  ditto "$APPEX_SRC" "$PLUGINS_DIR/QuotaWidgetExtension.appex"
  SIGN_FLAGS=()
  if [ "$SIGN_IDENTITY" != "-" ]; then
    SIGN_FLAGS+=(--options runtime --timestamp)
  fi
  codesign --force --sign "$SIGN_IDENTITY" ${SIGN_FLAGS[@]+"${SIGN_FLAGS[@]}"} --entitlements "$SCRIPT_DIR/QuotaWidgetExtension/QuotaWidgetExtension.entitlements" "$PLUGINS_DIR/QuotaWidgetExtension.appex"
  codesign --force --sign "$SIGN_IDENTITY" ${SIGN_FLAGS[@]+"${SIGN_FLAGS[@]}"} --preserve-metadata=entitlements "$APP_BUNDLE"
  if [ "${REGISTER_PLUGIN:-0}" = "1" ]; then
    pluginkit -a "$PLUGINS_DIR/QuotaWidgetExtension.appex" || true
  fi
  echo "Embedded QuotaWidgetExtension.appex into $APP_BUNDLE"
else
  echo "Built $APPEX_SRC (app bundle not found at $APP_BUNDLE, skipping embed)"
fi
