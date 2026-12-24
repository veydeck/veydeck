#!/usr/bin/env bash
# 验证最终发布物，确保打包内容与签名、平台及仓库契约一致。
set -euo pipefail
export LC_ALL=C
root="$(cd "$(dirname "$0")/.." && pwd)"
package="$(realpath "$1")"
version="$2"
arch="$3"
case "$arch" in
  x86_64) machine='Advanced Micro Devices X86-64' ;;
  aarch64) machine='AArch64' ;;
  *) exit 1 ;;
esac
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
sed -n 's/^pub const VEYDECK_RELEASE_PUBLIC_KEY: .* = "\(.*\)";/\1/p' "$root/crates/veydeck-upgrade/src/signing_key.rs" | base64 -d > "$work/key.pub"

# 只接受与制品同名的单条摘要以及内置发布公钥对应的签名。
verify_archive() {
  [[ "$(sha256sum "$1")" == "$(cat "$1.sha256")" ]]
  minisign -Vq -p "$work/key.pub" -m "$1" -x "$1.sig"
}

cd "$(dirname "$package")"
[[ "$(basename "$package")" == "veydeck-$version-linux-$arch.tar.gz" ]]
verify_archive "$(basename "$package")"
tar -xzf "$package" -C "$work"
cd "$work/veydeck-$version"
minisign -Vq -p "$work/key.pub" -m install.sha256 -x install.sha256.sig
sha256sum --check --strict --quiet install.sha256
grep -qx 'UNSIGNED_DEVELOPMENT=false' install.sh
grep -Fxq "MINISIGN_SHA256=\"$(sha256sum tools/minisign | cut -d' ' -f1)\"" install.sh
grep -Fxq "$(sha256sum tools/minisign)" install.sha256
minisign -Vq -p "$work/key.pub" -m release.json -x release.json.sig
channel=stable
if [[ "${version%%+*}" == *-* ]]; then channel=prerelease; fi
jq -e --arg version "$version" --arg platform "linux-$arch" --arg channel "$channel" \
  --slurpfile contract "$root/release-compatibility.json" \
  '.version == $version and .targetTriple == $platform and .channel == $channel and
   .compatibility.suiteEntryHttps == true and
   .compatibility.supportedSuiteContractVersions == $contract[0].supportedSuiteContractVersions' release.json >/dev/null
for component in veydeck veydeck-agent; do
  archive="$component-linux-$arch.tar.gz"
  verify_archive "$archive"
  tar -xzf "$archive" "$component"
done
for binary in veydeck veydeck-agent veydeckctl tools/minisign; do
  [[ -x "$binary" ]]
  headers="$(readelf -Whld "$binary")"
  grep -Eq "Machine: +$machine$" <<<"$headers"
  if grep -Eq 'INTERP|\(NEEDED\)' <<<"$headers"; then
    echo "Unexpected dynamic linkage: $binary" >&2
    exit 1
  fi
done

# 汇总发布时会跨架构检查文件，只有原生构建机才执行随包工具。
if [[ "$arch" == "$(uname -m)" ]]; then
  "$root/scripts/test-install-minisign.sh" "$PWD"
fi
