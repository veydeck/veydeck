#!/usr/bin/env bash
# 覆盖安装保护。由 install.sh 在校验安装文件后载入，调用方持有安装锁。
declare -A was_active=() was_enabled=() unit_exists=()
backup_dir=""
restore_state=false
restore_files=false
units=(veydeck veydeck-agent)
# 只保存本次安装可能改写的路径，不复制套件目录或其他业务卷。
protected_paths=(
  "$VEYDECK_CONFIG_DIR" "$VEYDECK_DB_DIR"
  /usr/local/bin/veydeck /usr/local/bin/veydeck-agent /usr/local/bin/veydeckctl
  /usr/bin/veydeck /usr/bin/veydeck-agent /usr/bin/veydeckctl
  /etc/systemd/system/veydeck.service /etc/systemd/system/veydeck-agent.service
)

# 在等待期间区分进程退出、反复重启和真正的就绪超时。
wait_ready() {
  local unit="$1" port="$2" state restarts deadline=$((SECONDS + 30))
  while ((SECONDS < deadline)); do
    state="$(systemctl show "$unit" -p SubState --value)" || return 1
    restarts="$(systemctl show "$unit" -p NRestarts --value)" || return 1
    case "$state" in failed|dead|auto-restart) break ;; esac
    [[ "$restarts" == 0 ]] || break
    if [[ "$state" == running ]]; then
      if [[ "$unit" == veydeck ]]; then
        if curl --noproxy '*' -ksS --max-time 2 -o /dev/null "https://127.0.0.1:$port/" 2>/dev/null; then return 0; fi
      elif [[ -S "$VEYDECK_AGENT_SOCKET" ]] && curl --noproxy '*' -s --unix-socket "$VEYDECK_AGENT_SOCKET" --max-time 2 -o /dev/null http://localhost/; then
        return 0
      fi
    fi
    sleep 1
  done
  if ((SECONDS >= deadline)); then
    warn "$unit readiness timeout after 30s (HTTPS port $port, Agent socket $VEYDECK_AGENT_SOCKET)" >&2
  else
    warn "$unit exited before readiness (state=$state, restarts=$restarts)" >&2
  fi
  return 1
}

# 仅展示本次启动的已脱敏错误，避免把服务完整日志或凭据复制到安装输出。
service_diagnostics() {
  local unit="$1" since="$2"
  systemctl show "$unit" -p Result -p ExecMainStatus -p SubState >&2 || true
  journalctl --no-pager -o cat -u "$unit" --since "@$since" -n 30 2>/dev/null |
    grep -E 'ERROR +\[|^Invalid (Agent|Master) configuration|^Cannot read (Agent|Master) configuration' | tail -4 >&2 || true
  warn "Inspect: journalctl -u $unit --since '@$since' --no-pager" >&2
}

# 两个服务共享此入口，启动命令本身出错也必须给出诊断。
start_checked() {
  local unit="$1" port="$2" since
  since="$(date +%s)"
  # 清除上一次失败留下的重启计数，后续计数只对应本次启动。
  systemctl reset-failed "$unit" || return 1
  if ! systemctl start "$unit" || ! wait_ready "$unit" "$port"; then
    service_diagnostics "$unit" "$since"
    return 1
  fi
}

# 停服前检查目录、文件和备份空间，拒绝无法完整恢复的目录布局。
check_storage() {
  local path parent need=0 available size
  for path in "$VEYDECK_CONFIG_DIR" "$VEYDECK_DB_DIR"; do
    [[ "$(realpath -m -- "$path")" == "$path" ]] || fail "cannot safely back up redirected directory: $path"
    if mountpoint -q "$path"; then fail "cannot safely replace mounted directory: $path"; fi
  done
  for path in "$VEYDECK_CONFIG_DIR"/* "$VEYDECK_DB_DIR"/*.db{,-wal,-shm} /etc/systemd/system/veydeck{,-agent}.service; do
    [[ ! -L "$path" ]] || fail "cannot safely overwrite symbolic link: $path"
  done
  for path in "${protected_paths[@]}" "$VEYDECK_LOG_DIR" "$VEYDECK_RUN_DIR"; do
    parent="$(dirname "$path")"
    while [[ ! -e "$parent" ]]; do parent="$(dirname "$parent")"; done
    [[ -d "$parent" && -w "$parent" ]] || fail "not writable: $parent"
    if [[ -e "$path" || -L "$path" ]]; then
      if [[ -d "$path" ]]; then
        [[ ! -L "$path" && -w "$path" ]] || fail "unsupported or unwritable directory: $path"
      fi
      size="$(du -sk -- "$path" | cut -f1)"
      need=$((need + size))
    fi
  done
  parent="$VEYDECK_HOME"
  while [[ ! -e "$parent" ]]; do parent="$(dirname "$parent")"; done
  available="$(df -Pk "$parent" | awk 'END {print $4}')"
  (( available > need + 16384 )) || fail "not enough space for backup under $parent (need at least $need KiB)"
  if [[ "$(stat -c %d "$parent")" == "$(stat -c %d /usr/local/bin)" ]]; then
    need=$((need + $(du -sk "$stage" | cut -f1)))
    (( available > need )) || fail "not enough space for both backup and replacement files"
  fi
  available="$(df -Pk /usr/local/bin | awk 'END {print $4}')"
  size="$(du -sk "$stage" | cut -f1)"
  (( available > size )) || fail "not enough space under /usr/local/bin"
}

# 先记录两个单元的状态。停服或备份中途失败时只恢复服务，不用半份备份覆盖原文件。
begin_overwrite() {
  local unit path state
  for unit in "${units[@]}"; do
    state="$(systemctl show "$unit" -p LoadState --value)" || fail "cannot inspect $unit"
    unit_exists[$unit]="$state"
    was_active[$unit]="$(systemctl show "$unit" -p ActiveState --value)" || fail "cannot read state: $unit"
    was_enabled[$unit]="$(systemctl is-enabled "$unit" 2>/dev/null || true)"
    case "${was_enabled[$unit]}" in enabled|disabled|not-found|'') ;; *) fail "unsupported unit state for $unit: ${was_enabled[$unit]}" ;; esac
  done
  backup_dir="$(mktemp -d "$VEYDECK_HOME/.install-backup.XXXXXXXX")"
  log "Overwrite backup: $backup_dir"
  printf '%s\n' "${protected_paths[@]}" >"$backup_dir/paths"
  declare -p was_active was_enabled >"$backup_dir/services"
  restore_state=true
  for unit in veydeck-agent veydeck; do
    if [[ "${unit_exists[$unit]}" != not-found ]]; then
      systemctl stop "$unit" || fail "cannot stop $unit"
    fi
  done
  mkdir "$backup_dir/original"
  for path in "${protected_paths[@]}"; do
    if [[ -e "$path" || -L "$path" ]]; then
      cp -a --parents -- "$path" "$backup_dir/original/"
    fi
  done
  touch "$backup_dir/complete"
  restore_files=true
}

# 恢复冷备中的数据库及其同一时刻的 WAL 文件。任何恢复失败都保留完整备份。
rollback_install() {
  local unit path
  warn "Restoring previous installation..." >&2
  if [[ "$restore_files" == true ]]; then
    [[ -f "$backup_dir/complete" ]] || return 1
    for unit in veydeck-agent veydeck; do
      if [[ "$(systemctl show "$unit" -p LoadState --value)" != not-found ]]; then
        systemctl stop "$unit" || return 1
        if [[ "${was_enabled[$unit]}" != enabled ]]; then
          systemctl disable "$unit" || return 1
        fi
      fi
    done
    for path in "${protected_paths[@]}"; do
      if [[ -e "$path" || -L "$path" ]]; then
        mkdir -p "$backup_dir/failed$(dirname "$path")" || return 1
        mv -- "$path" "$backup_dir/failed$path" || return 1
      fi
      if [[ -e "$backup_dir/original$path" || -L "$backup_dir/original$path" ]]; then
        cp -a -- "$backup_dir/original$path" "$path" || return 1
      fi
    done
    systemctl daemon-reload || return 1
    for unit in "${units[@]}"; do
      if [[ "${was_enabled[$unit]}" == enabled ]]; then systemctl enable "$unit" || return 1; fi
    done
  fi
  for unit in "${units[@]}"; do
    case "${was_active[$unit]}" in
      active|activating|reloading) start_checked "$unit" "$original_port" || return 1 ;;
    esac
  done
  log "Previous installation and service states restored."
}

# EXIT 覆盖显式失败、set -e 和可捕获的终止信号，始终保留原始失败退出码。
finish_install() {
  local result=$?
  trap - EXIT
  trap '' INT TERM HUP
  if [[ "$restore_state" == true ]]; then
    if ! rollback_install; then
      warn "ROLLBACK FAILED. Keep services stopped. Restore original files from $backup_dir/original using paths and services in $backup_dir." >&2
    fi
    warn "Backup retained: $backup_dir" >&2
    result=1
  elif [[ -n "$backup_dir" ]]; then
    rm -r -- "$backup_dir" || warn "Backup retained: $backup_dir"
  elif ((result != 0)) && [[ "$installed" == true ]]; then
    warn "Installation aborted before stopping existing services." >&2
  fi
  rm -r -- "$stage" || true
  exit "$result"
}
