#!/usr/bin/env bash
# Veyra 一键安装脚本（Linux）
# 用法：curl -fsSL https://veyra.axzt.top/install.sh | bash
set -euo pipefail

BASE="${VEYRA_BASE:-https://veyra.axzt.top/download}"
BASE_FALLBACK="${VEYRA_BASE_FALLBACK:-http://150.242.246.20}"
SITE="${VEYRA_SITE:-https://veyra.axzt.top}"
BIN_DIR="/usr/local/bin"
ETC_DIR="/etc/veyra"

say() { printf '\033[1;36m[veyra]\033[0m %s\n' "$*"; }
die() { printf '\033[1;31m[veyra] 错误:\033[0m %s\n' "$*" >&2; exit 1; }

[ "$(id -u)" = "0" ] || die "请用 root 运行（sudo bash）"

# ---- 架构 ----
case "$(uname -m)" in
  x86_64|amd64) ARCH=amd64 ;;
  i386|i486|i586|i686|x86) ARCH=i386 ;;
aarch64|arm64) ARCH=arm64 ;;
armv7l|armv7|armv6l|armhf|arm) ARCH=armv7 ;;
  *) die "不支持的架构：$(uname -m)" ;;
esac
say "架构：$ARCH，系统：$(. /etc/os-release 2>/dev/null && echo "$PRETTY_NAME" || uname -s)"

# ---- 下载工具 ----
if command -v curl >/dev/null 2>&1; then
  DL() { curl -fsSL "$1" -o "$2"; }
elif command -v wget >/dev/null 2>&1; then
  DL() { wget -qO "$2" "$1"; }
else
  say "未找到 curl/wget，先安装"
  if command -v apt-get >/dev/null 2>&1; then apt-get update -qq && apt-get install -y -qq curl
  elif command -v dnf >/dev/null 2>&1; then dnf install -y curl
  elif command -v yum >/dev/null 2>&1; then yum install -y curl
  elif command -v pacman >/dev/null 2>&1; then pacman -Sy --noconfirm curl
  else die "请先手动安装 curl"; fi
  DL() { curl -fsSL "$1" -o "$2"; }
fi

# ---- 依赖：iproute2 / tun ----
say "检查依赖（iproute2、tun）"
if command -v apt-get >/dev/null 2>&1; then
  apt-get update -qq >/dev/null 2>&1 || true
  apt-get install -y -qq iproute2 kmod >/dev/null 2>&1 || true
elif command -v dnf >/dev/null 2>&1; then
  dnf install -y -q iproute kmod >/dev/null 2>&1 || true
elif command -v yum >/dev/null 2>&1; then
  yum install -y -q iproute kmod >/dev/null 2>&1 || true
elif command -v pacman >/dev/null 2>&1; then
  pacman -S --noconfirm --needed iproute2 >/dev/null 2>&1 || true
fi
[ -e /dev/net/tun ] || modprobe tun 2>/dev/null || true

# ---- 下载二进制 ----
# 优先官网，失败自动回退到备用源
FETCH() {
  local f="$1" out="$2"
  DL "$BASE/$f" "$out" && return 0
  say "主源不可用，改用备用源"
  DL "$BASE_FALLBACK/$f" "$out"
}

say "下载 Veyra 主程序"
TMP="$(mktemp)"
FETCH "veyra-linux-$ARCH" "$TMP" || die "下载失败：$BASE/veyra-linux-$ARCH"
install -m 0755 "$TMP" "$BIN_DIR/veyra"
rm -f "$TMP"
mkdir -p "$ETC_DIR"
chmod 755 "$ETC_DIR"

# ---- 首次生成设备码 ----
"$BIN_DIR/veyra" device >/dev/null 2>&1 || true
DEV="$("$BIN_DIR/veyra" device 2>/dev/null || echo '-')"
say "本机设备码：$DEV"

# ---- systemd 单元（可选，用 /etc/veyra/node.conf 里的网络自动连） ----
cat > /etc/systemd/system/veyra-node.service <<'UNIT'
[Unit]
Description=Veyra node
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
EnvironmentFile=-/etc/veyra/node.conf
ExecStart=/usr/local/bin/veyra join ${VEYRA_NET} --password ${VEYRA_PASS} --foreground ${VEYRA_EXTRA}
Restart=always
RestartSec=3
LimitNOFILE=65535

[Install]
WantedBy=multi-user.target
UNIT
systemctl daemon-reload || true

cat <<EOF

✅ 安装完成

命令一览：
  veyra                      查看帮助
  veyra join <网络名> --password <密码>   创建/加入网络
  veyra status               查看状态与对端
  veyra peers                只列对端
  veyra ping <虚拟IP>        测延迟
  veyra kick <设备码>        房主踢人
  veyra rename <名字>        改自己的名字
  veyra device               查看本机设备码

后台常驻（可选）：
  printf 'VEYRA_NET=你的网络名\nVEYRA_PASS=你的密码\nVEYRA_EXTRA=--name 我的机器\n' > /etc/veyra/node.conf
  systemctl enable --now veyra-node

卸载：curl -fsSL $SITE/uninstall.sh | bash
EOF
