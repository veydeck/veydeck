#!/usr/bin/env bash

set -euo pipefail

fail() {
  echo "Package failed: $*" >&2
  exit 1
}

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"

EPOCH="${SOURCE_DATE_EPOCH:-$(git log -1 --format=%ct 2>/dev/null || echo 0)}"
BUILD_DATE="@$EPOCH"
PUBLISHED_AT="$(TZ=UTC git log -1 --date=format-local:'%Y-%m-%dT%H:%M:%SZ' --format=%cd 2>/dev/null || echo "1970-01-01T00:00:00Z")"
TARGET="$(uname -m)-unknown-linux-musl"
RUST_TARGET="${VEYDECK_RUST_TARGET:-$TARGET}"
TARGET_TRIPLE="${VEYDECK_TARGET_TRIPLE:-linux-$(uname -m)}"
[[ "$RUST_TARGET" == "$TARGET" && "$TARGET_TRIPLE" == "linux-$(uname -m)" ]] || fail "expected native Linux musl target"
BUILD_PROFILE="${VEYDECK_BUILD_PROFILE:-release}"
BIN_DIR="$ROOT_DIR/target/$RUST_TARGET/$BUILD_PROFILE"
OUT_FILE="$ROOT_DIR/target/veydeck-bundle.tar.gz"

[[ -x "$BIN_DIR/veydeck" ]] || fail "missing binary: $BIN_DIR/veydeck"
[[ -x "$BIN_DIR/veydeck-agent" ]] || fail "missing binary: $BIN_DIR/veydeck-agent"

VEYDECK_VERSION=""
VEYDECK_TOML="$ROOT_DIR/Cargo.toml"
if [[ -f "$VEYDECK_TOML" ]]; then
  VEYDECK_VERSION="$(grep -E '^version[[:space:]]*=' "$VEYDECK_TOML" | head -n 1 | awk -F '\"' '{print $2}')"
fi
if [[ -z "$VEYDECK_VERSION" ]]; then
  fail "failed to read veydeck version"
fi

BUNDLE_DIR_NAME="veydeck-$VEYDECK_VERSION"
[[ -x "$ROOT_DIR/deploy/install.sh" ]] || fail "missing deploy/install.sh"

STAGING_DIR="$(mktemp -d)"
cleanup() {
  rm -rf "$STAGING_DIR"
}
trap cleanup EXIT

mkdir -p "$STAGING_DIR/$BUNDLE_DIR_NAME/templates"

bundle="$STAGING_DIR/$BUNDLE_DIR_NAME"
cp "$ROOT_DIR/deploy/"{install,install-guard}.sh "$bundle/"
public_key="$(sed -n 's/^pub const VEYDECK_RELEASE_PUBLIC_KEY: .* = "\(.*\)";/\1/p' "$ROOT_DIR/crates/veydeck-upgrade/src/signing_key.rs")"
[[ -n "$public_key" ]] || fail "missing release verification key"
sed -i "s|__RELEASE_PUBLIC_KEY__|$public_key|" "$bundle/install.sh"
if [[ "$BUILD_PROFILE" == fast-release && -z "${VEYDECK_SIGNING_PRIVATE_KEY:-}" ]]; then
  sed -i 's/^UNSIGNED_DEVELOPMENT=false$/UNSIGNED_DEVELOPMENT=true/' "$bundle/install.sh"
fi

cp "$BIN_DIR/veydeckctl" "$STAGING_DIR/$BUNDLE_DIR_NAME/veydeckctl"

TEMPLATE_SRC="$ROOT_DIR/deploy/templates"
[[ -d "$TEMPLATE_SRC" ]] || fail "missing templates dir: $TEMPLATE_SRC"
cp -R "$TEMPLATE_SRC/." "$STAGING_DIR/$BUNDLE_DIR_NAME/templates/"

mkdir -p "$(dirname "$OUT_FILE")"

sign_file() {
  local file="$1"
  local sig="$file.sig"

  local key_source="${VEYDECK_SIGNING_PRIVATE_KEY:-}"
  if [[ -z "$key_source" && "$BUILD_PROFILE" == "fast-release" ]]; then
    echo "Skipping signature for $file in fast-release mode (no key provided)"
    return 0
  fi

  command -v minisign &>/dev/null || fail "minisign is required for signing, but it is not installed."
  [[ -n "$key_source" ]] || fail "VEYDECK_SIGNING_PRIVATE_KEY is required"

  # Expand leading tilde ~ to $HOME
  local resolved_source="${key_source/#\~/$HOME}"
  local key_file=""
  local temp_key=""

  if [[ -f "$resolved_source" ]]; then
    key_file="$resolved_source"
  elif [[ "$key_source" =~ ^untrusted[[:space:]]+comment:[[:space:]]+minisign[[:space:]]+(encrypted[[:space:]]+)?secret[[:space:]]+key ]]; then
    temp_key="$(mktemp)"
    printf '%s\n' "$key_source" > "$temp_key"
    key_file="$temp_key"
  else
    fail "VEYDECK_SIGNING_PRIVATE_KEY is neither a valid file path nor a valid private key content."
  fi

  local err_msg
  if ! err_msg=$(printf '%s\n' "${VEYDECK_SIGNING_PRIVATE_KEY_PASSWORD:-}" | \
    minisign -S -s "$key_file" -m "$file" -x "$sig" -q 2>&1); then
    fail "minisign signing failed: $err_msg"
  fi

  if [[ -n "$temp_key" ]]; then
    rm -f "$temp_key"
  fi
}

sha_file() {
  local file="$1"
  local name
  name="$(basename "$file")"
  sha256sum "$file" | awk -v n="$name" '{print $1 "  " n}' > "$file.sha256"
}

COMPONENT_DIR="$STAGING_DIR/$BUNDLE_DIR_NAME/components"
mkdir -p "$COMPONENT_DIR/controller" "$COMPONENT_DIR/agent"
cp "$BIN_DIR/veydeck" "$COMPONENT_DIR/controller/veydeck"
cp "$BIN_DIR/veydeck-agent" "$COMPONENT_DIR/agent/veydeck-agent"

CONTROLLER_PACKAGE="$STAGING_DIR/$BUNDLE_DIR_NAME/veydeck-${TARGET_TRIPLE}.tar.gz"
AGENT_PACKAGE="$STAGING_DIR/$BUNDLE_DIR_NAME/veydeck-agent-${TARGET_TRIPLE}.tar.gz"
tar --sort=name --owner=0 --group=0 --numeric-owner --mtime="$BUILD_DATE" \
  -C "$COMPONENT_DIR/controller" -czf "$CONTROLLER_PACKAGE" veydeck
tar --sort=name --owner=0 --group=0 --numeric-owner --mtime="$BUILD_DATE" \
  -C "$COMPONENT_DIR/agent" -czf "$AGENT_PACKAGE" veydeck-agent
sha_file "$CONTROLLER_PACKAGE"
sha_file "$AGENT_PACKAGE"
sign_file "$CONTROLLER_PACKAGE"
sign_file "$AGENT_PACKAGE"
rm -rf "$COMPONENT_DIR"

# Auto derive release channel
CHANNEL="stable"
if [[ "$VEYDECK_VERSION" == *-* ]]; then
  CHANNEL="prerelease"
fi
RELEASE_CHANNEL="${VEYDECK_RELEASE_CHANNEL:-$CHANNEL}"
COMPATIBILITY_FILE="$ROOT_DIR/release-compatibility.json"
SUPPORTED_SUITE_CONTRACT_VERSIONS="$(sed -n 's/.*"supportedSuiteContractVersions"[[:space:]]*:[[:space:]]*\(\[[^]]*\]\).*/\1/p' "$COMPATIBILITY_FILE")"
if [[ -z "$SUPPORTED_SUITE_CONTRACT_VERSIONS" ]]; then
  echo "invalid release compatibility config: $COMPATIBILITY_FILE" >&2
  exit 1
fi

cat <<EOF > "$STAGING_DIR/$BUNDLE_DIR_NAME/release.json"
{
  "version": "${VEYDECK_VERSION}",
  "channel": "${RELEASE_CHANNEL}",
  "targetTriple": "${TARGET_TRIPLE}",
  "publishedAt": "${PUBLISHED_AT}",
  "compatibility": {
    "supportedSuiteContractVersions": ${SUPPORTED_SUITE_CONTRACT_VERSIONS},
    "suiteEntryHttps": true
  }
}
EOF
sign_file "$STAGING_DIR/$BUNDLE_DIR_NAME/release.json"

# 安装前一次验签覆盖脚本依赖、模板、工具和两个组件，防止混用不同构建。
(
  cd "$bundle"
  sha256sum install-guard.sh templates/{veydeck.service,veydeck-agent.service,veydeck.toml} \
    veydeckctl release.json veydeck{,-agent}-"$TARGET_TRIPLE".tar.gz{,.sha256} >install.sha256
)
sign_file "$bundle/install.sha256"

OUT_FILE="$(dirname "$OUT_FILE")/veydeck-${VEYDECK_VERSION}-${TARGET_TRIPLE}.tar.gz"
tar \
  --sort=name \
  --owner=0 \
  --group=0 \
  --numeric-owner \
  --mtime="$BUILD_DATE" \
  -C "$STAGING_DIR" \
  -czf "$OUT_FILE" \
  "$BUNDLE_DIR_NAME"

sha_file "$OUT_FILE"
rm -f "$OUT_FILE.sig"
sign_file "$OUT_FILE"
if [[ "$BUILD_PROFILE" == release ]]; then
  "$SCRIPT_DIR/verify-release.sh" "$OUT_FILE" "$VEYDECK_VERSION" "$(uname -m)"
fi
echo "package done: $OUT_FILE"
