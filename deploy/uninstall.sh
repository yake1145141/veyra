#!/usr/bin/env bash
# Veyra 卸载脚本
#
# 用法：
#   sudo bash uninstall.sh                  # 卸载客户端与服务端，保留数据
#   sudo VEYRA_PURGE=1 bash uninstall.sh    # 连数据与配置一起删除
#   sudo VEYRA_KEEP_CONFIG=1 bash uninstall.sh
#
# 默认**保留** /etc/veyra 与 /var/lib/veyra：前者含设备身份（删了要重新授权），
# 后者含各网络的 verify_key（删了所有设备都要重新加入）。
set -euo pipefail

say() { printf '\033[1;36m[veyra]\033[0m %s\n' "$*"; }
warn() { printf '\033[1;33m[veyra]\033[0m %s\n' "$*"; }

[ "$(id -u)" = "0" ] || { echo "请用 root 运行（sudo bash）" >&2; exit 1; }

# ---------------------------------------------------------------- 停止服务
for svc in veyra-client veyra-server veyra-supernode veyra-node; do
  if systemctl list-unit-files "$svc.service" >/dev/null 2>&1 \
     && systemctl cat "$svc.service" >/dev/null 2>&1; then
    say "停止并禁用 $svc"
    systemctl stop "$svc" 2>/dev/null || true
    systemctl disable "$svc" 2>/dev/null || true
    rm -f "/etc/systemd/system/$svc.service"
  fi
done
systemctl daemon-reload 2>/dev/null || true

# ---------------------------------------------------------------- 结束进程
if pkill -x veyra 2>/dev/null; then
  say "已结束残留的 veyra 进程"
  sleep 1
  pkill -9 -x veyra 2>/dev/null || true
fi

# ---------------------------------------------------------------- 删除网卡
for ifc in veyra0 veyra1; do
  if ip link show "$ifc" >/dev/null 2>&1; then
    say "删除虚拟网卡 $ifc"
    ip link del "$ifc" 2>/dev/null || true
  fi
done

# ---------------------------------------------------------------- 删除二进制
say "删除 /usr/local/bin/veyra 与 veyra-server"
rm -f /usr/local/bin/veyra /usr/local/bin/veyra-server
rm -f /run/veyra-admin.sock /run/veyra.sock /tmp/veyra.sock

# ---------------------------------------------------------------- 数据与配置
if [ "${VEYRA_PURGE:-0}" = "1" ]; then
  warn "VEYRA_PURGE=1：将删除配置与全部状态（不可恢复）"
  rm -rf /etc/veyra /var/lib/veyra
  say "已删除 /etc/veyra 与 /var/lib/veyra"
elif [ "${VEYRA_KEEP_CONFIG:-0}" = "1" ]; then
  say "保留 /etc/veyra 与 /var/lib/veyra（VEYRA_KEEP_CONFIG=1）"
else
  say "保留 /etc/veyra（设备身份）与 /var/lib/veyra（网络状态）"
  say "如需彻底清除：sudo VEYRA_PURGE=1 bash uninstall.sh"
fi

# ---------------------------------------------------------------- 用户
if id veyra >/dev/null 2>&1; then
  if [ "${VEYRA_PURGE:-0}" = "1" ]; then
    userdel veyra 2>/dev/null || true
    say "已删除系统用户 veyra"
  else
    say "保留系统用户 veyra（如需删除：userdel veyra）"
  fi
fi

say "✅ 卸载完成"
