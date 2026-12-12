#!/usr/bin/env bash
# Veyra 卸载脚本：停止服务、删除程序与 systemd 单元。
# 默认保留 /etc/veyra 与 /var/lib/veyra（含网络数据），加 --purge 一并删除。
set -euo pipefail

PURGE=0
[ "${1:-}" = "--purge" ] && PURGE=1

say() { printf '\033[1;36m[veyra]\033[0m %s\n' "$*"; }
die() { printf '\033[1;31m[veyra] 错误: %s\033[0m\n' "$*" >&2; exit 1; }

[ "$(id -u)" = "0" ] || die "请用 root 或 sudo 运行"

BIN=/usr/local/bin/veyra
say "停止服务"
for unit in veyra-supernode veyra-server; do
  if systemctl list-unit-files "$unit.service" >/dev/null 2>&1; then
    systemctl disable --now "$unit" 2>/dev/null || true
  fi
done
# 后台槽位（veyra join 起的）
pkill -f "veyra .*join" 2>/dev/null || true

say "删除 systemd 单元"
rm -f /etc/systemd/system/veyra-server.service /etc/systemd/system/veyra-supernode.service
systemctl daemon-reload 2>/dev/null || true

say "删除程序"
rm -f "$BIN"

if [ "$PURGE" = "1" ]; then
  say "删除配置与网络数据"
  rm -rf /etc/veyra /var/lib/veyra /var/log/veyra-*.log
  say "已完全清除"
else
  say "已卸载。配置与数据保留在 /etc/veyra 与 /var/lib/veyra（加 --purge 可一并删除）"
fi

say "完成"
