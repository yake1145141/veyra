#!/usr/bin/env bash
# Veyra 服务端安装 / 升级 / 回滚 / 卸载
# 用法：
#   bash install-server.sh                 安装或覆盖安装（幂等，可重复执行）
#   bash install-server.sh --upgrade FILE  用指定二进制升级（自动备份旧版本）
#   bash install-server.sh --rollback      回滚到上一个版本
#   bash install-server.sh --uninstall     卸载（保留 /var/lib/veyra 数据）
set -euo pipefail

BIN=/usr/local/bin/veyra-server
CONF_DIR=/etc/veyra
CONF=$CONF_DIR/server.toml
DATA=/var/lib/veyra
SVC=/etc/systemd/system/veyra-server.service
BACKUP_DIR=/var/lib/veyra/.backup
LOCAL_SRC="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BASE="${VEYRA_BASE:-}"
MODE="${1:-install}"
ARG="${2:-}"

[ "$(id -u)" = "0" ] || { echo "请用 root 运行：sudo bash $0 $*"; exit 1; }
command -v systemctl >/dev/null || { echo "此脚本需要 systemd"; exit 1; }

need_cmd() { command -v "$1" >/dev/null || { echo "缺少命令: $1"; exit 1; }; }

arch_bin() {
  case "$(uname -m)" in
    x86_64|amd64) echo "veyra-server-linux-amd64" ;;
    aarch64|arm64) echo "veyra-server-linux-arm64" ;;
    *) echo "" ;;
  esac
}

fetch_bin() {           # fetch_bin <url> <out>
  if command -v curl >/dev/null; then curl -fsSL --max-time 180 -o "$2" "$1"
  elif command -v wget >/dev/null; then wget -q -O "$2" "$1"
  else echo "需要 curl 或 wget"; exit 1; fi
}

uninstall() {
  systemctl disable --now veyra-server 2>/dev/null || true
  rm -f "$SVC" "$BIN"
  systemctl daemon-reload
  echo "已卸载。配置保留在 $CONF，数据保留在 $DATA（如需彻底删除请手动 rm -rf）。"
  exit 0
}

rollback() {
  [ -d "$BACKUP_DIR" ] || { echo "没有可回滚的备份"; exit 1; }
  last=$(ls -1t "$BACKUP_DIR"/veyra-server.* 2>/dev/null | head -1 || true)
  [ -n "$last" ] || { echo "没有可回滚的备份"; exit 1; }
  systemctl stop veyra-server || true
  cp -f "$last" "$BIN" && chmod 755 "$BIN"
  systemctl start veyra-server
  echo "已回滚到 $(basename "$last")"
  systemctl --no-pager status veyra-server | head -5 || true
  exit 0
}

[ "$MODE" = "--uninstall" ] && uninstall
[ "$MODE" = "--rollback" ] && rollback

# ---------- 1) 用户与目录 ----------
if ! id veyra >/dev/null 2>&1; then
  useradd -r -s /usr/sbin/nologin -d "$DATA" veyra
  echo "已创建系统用户 veyra"
fi
mkdir -p "$CONF_DIR" "$DATA" "$BACKUP_DIR"
chown -R veyra:veyra "$DATA"
chmod 750 "$DATA" "$BACKUP_DIR"

# ---------- 2) 配置文件（已存在则保留）----------
if [ ! -f "$CONF" ]; then
  if [ -f "$LOCAL_SRC/veyra-server.example.toml" ]; then
    cp "$LOCAL_SRC/veyra-server.example.toml" "$CONF"
  else
    cat > "$CONF" <<'TOML'
bind = "0.0.0.0:7777"
relay_mbps = 20.0
state_dir = "/var/lib/veyra"
metrics_bind = "127.0.0.1:9177"
admin_socket = "/run/veyra-admin.sock"
peer_idle_s = 15
tcp_fallback = true
log_level = "info"
TOML
  fi
  chmod 640 "$CONF"; chown root:veyra "$CONF"
  echo "已生成配置 $CONF"
else
  echo "保留现有配置 $CONF"
fi

# ---------- 3) 二进制 ----------
SRC=""
if [ "$MODE" = "--upgrade" ] && [ -n "$ARG" ]; then
  SRC="$ARG"
elif [ -x "$LOCAL_SRC/target/release/veyra" ]; then
  SRC="$LOCAL_SRC/target/release/veyra"     # 源码目录里直接编译好的
else
  name=$(arch_bin)
  [ -n "$name" ] || { echo "不支持的架构：$(uname -m)"; exit 1; }
  [ -n "$BASE" ] || {
    echo "错误：没有本地二进制，且未设置下载地址。" >&2
    echo "请二选一：" >&2
    echo "  1) 先在本仓库构建：cargo build --release -p veyra" >&2
    echo "  2) 指定下载地址：sudo VEYRA_BASE=https://你的域名/download bash $0" >&2
    exit 1
  }
  tmp=$(mktemp)
  echo "下载 $BASE/$name ..."
  fetch_bin "$BASE/$name" "$tmp"
  SRC="$tmp"
fi

if [ -f "$BIN" ]; then
  cp -f "$BIN" "$BACKUP_DIR/veyra-server.$(date +%Y%m%d-%H%M%S)"
  echo "已备份旧版本到 $BACKUP_DIR"
fi
install -m 755 "$SRC" "$BIN"
echo "已安装 $BIN"

# ---------- 4) systemd ----------
if [ -f "$LOCAL_SRC/deploy/veyra-server.service" ]; then
  cp "$LOCAL_SRC/deploy/veyra-server.service" "$SVC"
else
  cat > "$SVC" <<'UNIT'
[Unit]
Description=Veyra 服务端（会合 + 中继）
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=veyra
Group=veyra
ExecStart=/usr/local/bin/veyra-server --config /etc/veyra/server.toml
Restart=always
RestartSec=3
NoNewPrivileges=true
PrivateTmp=true
ProtectSystem=strict
ProtectHome=true
ReadWritePaths=/var/lib/veyra /run

[Install]
WantedBy=multi-user.target
UNIT
fi
systemctl daemon-reload
systemctl enable veyra-server >/dev/null 2>&1 || true
systemctl restart veyra-server

sleep 1
if systemctl is-active --quiet veyra-server; then
  echo "✅ 服务已启动"
else
  echo "❌ 启动失败，最近日志："
  journalctl -u veyra-server -n 30 --no-pager
  exit 1
fi

cat <<EOF

服务状态：  systemctl status veyra-server
实时日志：  journalctl -u veyra-server -f
配置文件：  $CONF
运行指标：  curl -s 127.0.0.1:9177/metrics
开放端口：  UDP/TCP 7777（请确认防火墙已放行）
升级：      bash $0 --upgrade /path/to/new/veyra
回滚：      bash $0 --rollback
卸载：      bash $0 --uninstall
EOF
