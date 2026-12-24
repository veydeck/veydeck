#!/usr/bin/env bash
# 在本机架构的已验签发布包上测试安装前的信任检查，不提权、不启动服务。
set -euo pipefail
bundle="$(realpath "$1")"
work="$(mktemp -d)"
trap 'rm -r -- "$work"' EXIT
mkdir "$work/bin" "$work/tools"
for cmd in base64 date dirname install mkdir sha256sum; do
  ln -s "$(command -v "$cmd")" "$work/bin/$cmd"
done
cp "$bundle/tools/minisign" "$work/tools/"
cp "$bundle/install.sha256.sig" "$work/"

# 只向子进程提供基础命令，确保系统 minisign 无法参与验签。
verify() {
  local stage
  stage="$(mktemp -d "$work/stage.XXXXXX")"
  cp "$bundle/install.sha256" "$stage/"
  PATH="$work/bin" /bin/bash -c 'source "$1/install.sh"; verify_install_manifest "$2" "$3"' \
    bash "$bundle" "$work" "$stage"
}

# 每个失败用例必须命中预期诊断，不能将缺失命令等意外失败算作通过。
expect_failure() {
  if verify >"$work/log" 2>&1; then
    echo "Unexpected verification success: $1" >&2
    exit 1
  fi
  grep -Fq "$1" "$work/log" || { cat "$work/log" >&2; exit 1; }
}

verify
printf 'invalid\n' >"$work/install.sha256.sig"
expect_failure "installation manifest signature verification failed"
rm "$work/install.sha256.sig"
expect_failure "missing installation manifest signature"
cp "$bundle/install.sha256.sig" "$work/"
printf '#!/bin/sh\n: > "%s/executed"\n' "$work" >"$work/tools/minisign"
expect_failure "bundled minisign checksum mismatch"
[[ ! -e "$work/executed" ]]
rm "$work/tools/minisign"
expect_failure "missing bundled tools/minisign"
echo "Offline installation signature checks passed"
