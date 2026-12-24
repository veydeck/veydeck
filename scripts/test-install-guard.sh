#!/usr/bin/env bash
# 无需 root。隔离目录配合模拟 systemd 验证停服、冷备和各个失败阶段。
set -euo pipefail
repo="$(cd "$(dirname "$0")/.." && pwd)"
root="$(mktemp -d)"
trap 'rm -r -- "$root"' EXIT

# 模拟已启用的主控和原本处于停用状态的 Agent。
systemctl() {
  echo "$*" >>"$root/events"
  case "$1" in
    show)
      case "$4" in
        LoadState) echo loaded ;;
        ActiveState) if [[ "$2" == veydeck ]]; then echo active; else echo inactive; fi ;;
        SubState) echo auto-restart ;;
        NRestarts) echo 1 ;;
      esac ;;
    is-enabled) if [[ "$2" == veydeck ]]; then echo enabled; else echo disabled; fi ;;
    stop) if [[ "$scenario" == stop && "$2" == veydeck ]]; then return 1; fi ;;
    daemon-reload) if [[ "$scenario" == rollback ]]; then return 1; fi ;;
  esac
}
warn() { echo "$*" >&2; }
log() { echo "$*"; }
fail() { warn "$*"; exit 1; }

# 使用子进程验证实际 EXIT 处理，避免测试框架的条件语句关闭 errexit。
exercise() {
  trap - EXIT
  VEYDECK_HOME="$root/$scenario"
  VEYDECK_CONFIG_DIR="$VEYDECK_HOME/config"
  VEYDECK_DB_DIR="$VEYDECK_HOME/data/db"
  original_port=7310
  stage="$VEYDECK_HOME/stage"
  installed=true
  mkdir -p "$stage" "$VEYDECK_DB_DIR" "$VEYDECK_CONFIG_DIR"
  echo old >"$VEYDECK_DB_DIR/master.db"
  echo old >"$VEYDECK_DB_DIR/master.db-wal"
  echo old >"$VEYDECK_CONFIG_DIR/veydeck.toml"
  ln -s previous "$VEYDECK_HOME/link"
  # shellcheck source=../deploy/install-guard.sh
  source "$repo/deploy/install-guard.sh"
  protected_paths=("$VEYDECK_CONFIG_DIR" "$VEYDECK_DB_DIR" "$VEYDECK_HOME/link" "$VEYDECK_HOME/new")
  # 只模拟恢复后的就绪响应，记录服务启动顺序。
  start_checked() { echo "restart $*" >>"$root/events"; }
  trap finish_install EXIT
  if [[ "$scenario" == preflight ]]; then fail "preflight failed"; fi
  begin_overwrite
  echo new >"$VEYDECK_DB_DIR/master.db"
  echo new >"$VEYDECK_DB_DIR/master.db-wal"
  echo new >"$VEYDECK_CONFIG_DIR/veydeck.toml"
  ln -sfn changed "$VEYDECK_HOME/link"
  touch "$VEYDECK_HOME/new"
  if [[ "$scenario" == success ]]; then restore_state=false; exit 0; fi
  wait_ready veydeck 7310
}

for scenario in preflight stop startup rollback success; do
  : >"$root/events"
  set +e
  (set -e; exercise) >"$root/log" 2>&1
  status=$?
  set -e
  home="$root/$scenario"
  case "$scenario" in
    success)
      [[ $status == 0 && "$(cat "$home/data/db/master.db")" == new ]]
      ! compgen -G "$home/.install-backup.*" >/dev/null || exit 1 ;;
    rollback)
      [[ $status != 0 ]]
      grep -q 'ROLLBACK FAILED' "$root/log"
      grep -qx old "$home"/.install-backup.*/original"$home"/data/db/master.db ;;
    preflight)
      [[ $status != 0 && ! -s "$root/events" ]] ;;
    *)
      [[ $status != 0 && ! -e "$home/new" && "$(readlink "$home/link")" == previous ]]
      grep -qx old "$home/data/db/master.db"
      grep -qx old "$home/data/db/master.db-wal"
      grep -qx old "$home/config/veydeck.toml"
      grep -qx 'restart veydeck 7310' "$root/events"
      ! grep -q '^restart veydeck-agent' "$root/events" || exit 1 ;;
  esac
  echo "PASS: $scenario"
done
