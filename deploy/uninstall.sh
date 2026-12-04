#!/usr/bin/env bash
# Veyra 卸载脚本：curl -fsSL http://150.242.246.20/uninstall.sh | bash
set -euo pipefail

say() { printf '\033[1;36m[veyra]\033[0m %s\n' "$*"; }
[ "$(id -u)" = "0" ] || { echo "请用 root 运行（sudo bash）" >&2; exit 1; }

say "停止服务"
systemctl stop veyra-node 2>/dev/null || true
systemctl disable veyra-node 2>/dev/null || true
rm -f /etc/systemd/system/veyra-node.service
systemctl daemon-reload 2>/dev/null || true

say "结束残留进程"
pkill -x veyra 2>/dev/null || true
sleep 1

say "删除虚拟网卡"
ip link del veyra0 2>/dev/null || true

if [ "${VEYRA_KEEP_CONFIG:-0}" = "1" ]; then
  say "保留配置目录 /etc/veyra（VEYRA_KEEP_CONFIG=1）"
else
  rm -rf /etc/veyra
  say "已删除 /etc/veyra（含设备码）"
fi

rm -f /usr/local/bin/veyra
rm -f /run/veyra.sock /tmp/veyra.sock

say "✅ 卸载完成"
