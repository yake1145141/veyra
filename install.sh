#!/usr/bin/env bash
# Veyra 1.0.0 安装脚本（Linux）
#
# 用法：
#   curl -fsSL https://veyra.axzt.top/install.sh | sudo bash
#   或下载后：sudo ./install.sh [--server|--client]
#
# 自建镜像：用 VEYRA_BASE 指定二进制所在目录，例如
#   curl -fsSL https://你的域名/install.sh | sudo VEYRA_BASE=https://你的域名/download bash
#
# 设计原则：
#   * 默认安装服务端，可用 --client 安装客户端。
#   * 下载后**校验 SHA256**，不信任裸下载。
#   * 所有步骤幂等，重复运行不会破坏已有配置。
#   * 不覆盖已有配置文件，只在新装时生成。
#   * 失败时明确报错退出，不假装成功。

set -euo pipefail

BASE="${VEYRA_BASE:-https://veyra.axzt.top/download}"
BIN_DIR="/usr/local/bin"
ETC_DIR="/etc/veyra"
STATE_DIR="/var/lib/veyra"
MODE="server"

say() { printf '\033[1;36m[veyra]\033[0m %s\n' "$*"; }
warn() { printf '\033[1;33m[veyra]\033[0m %s\n' "$*" >&2; }
die() { printf '\033[1;31m[veyra] 错误:\033[0m %s\n' "$*" >&2; exit 1; }

for arg in "$@"; do
  case "$arg" in
    --server) MODE="server" ;;
    --client) MODE="client" ;;
    -h|--help)
      sed -n '2,16p' "$0" | sed 's/^# \{0,1\}//'
      exit 0
      ;;
    *) die "未知参数：$arg（可用：--server / --client / --help）" ;;
  esac
done

[ "$(id -u)" = "0" ] || die "请用 root 运行：sudo bash $0"

# ---------------------------------------------------------------- 架构识别
case "$(uname -m)" in
  x86_64|amd64)  ARCH=amd64 ;;
  aarch64|arm64) ARCH=arm64 ;;
  armv7l|armv7|armv6l|armhf)
    die "暂不提供 32 位 ARM 预编译包。请参考 docs/zh-CN/BUILD.md 从源码编译。"
    ;;
  *)
    die "不支持的架构：$(uname -m)。请参考 docs/zh-CN/BUILD.md 从源码编译。"
    ;;
esac

if [ -r /etc/os-release ]; then
  # shellcheck disable=SC1091
  . /etc/os-release
  say "系统：${PRETTY_NAME:-unknown}　架构：$ARCH"
else
  say "系统：$(uname -s)　架构：$ARCH"
fi

# ---------------------------------------------------------------- 下载工具
if command -v curl >/dev/null 2>&1; then
  DL() { curl -fsSL --retry 3 --connect-timeout 15 "$1" -o "$2"; }
elif command -v wget >/dev/null 2>&1; then
  DL() { wget -q -T 15 -t 3 -O "$2" "$1"; }
else
  say "未找到 curl/wget，尝试安装"
  if command -v apt-get >/dev/null 2>&1; then apt-get update -qq && apt-get install -y -qq curl
  elif command -v dnf >/dev/null 2>&1; then dnf install -y -q curl
  elif command -v yum >/dev/null 2>&1; then yum install -y -q curl
  elif command -v pacman >/dev/null 2>&1; then pacman -Sy --noconfirm curl
  elif command -v apk >/dev/null 2>&1; then apk add --no-cache curl
  else die "请先手动安装 curl 或 wget"; fi
  command -v curl >/dev/null 2>&1 || die "curl 安装失败"
  DL() { curl -fsSL --retry 3 --connect-timeout 15 "$1" -o "$2"; }
fi

# ---------------------------------------------------------------- 依赖
say "检查依赖（iproute2、kmod）"
if command -v apt-get >/dev/null 2>&1; then
  apt-get update -qq >/dev/null 2>&1 || true
  apt-get install -y -qq iproute2 kmod ca-certificates >/dev/null 2>&1 || true
elif command -v dnf >/dev/null 2>&1; then
  dnf install -y -q iproute kmod ca-certificates >/dev/null 2>&1 || true
elif command -v yum >/dev/null 2>&1; then
  yum install -y -q iproute kmod ca-certificates >/dev/null 2>&1 || true
elif command -v pacman >/dev/null 2>&1; then
  pacman -S --noconfirm --needed iproute2 >/dev/null 2>&1 || true
elif command -v apk >/dev/null 2>&1; then
  apk add --no-cache iproute2 >/dev/null 2>&1 || true
fi

# 客户端需要 TUN 设备
if [ "$MODE" = "client" ]; then
  if [ ! -e /dev/net/tun ]; then
    modprobe tun 2>/dev/null || true
    [ -e /dev/net/tun ] || die "/dev/net/tun 不存在：当前环境（如 OpenVZ/LXC 容器）可能不支持 TUN"
  fi
fi

# ---------------------------------------------------------------- 下载并校验
# 国内版与海外版是两套独立产品（连不同服务器、互不互通），二进制不能混用。
# 默认海外版；国内用户请显式指定：
#   curl -fsSL https://veyra.axzt.top/install.sh | sudo VEYRA_EDITION=cn bash
EDITION="${VEYRA_EDITION:-intl}"
case "$EDITION" in
  cn|intl) ;;
  *) die "VEYRA_EDITION 只能是 cn 或 intl（当前：$EDITION）" ;;
esac
ASSET="veyra-linux-$EDITION-$ARCH"
# 兼容：早期产物没有版本后缀
FALLBACK="veyra-linux-$ARCH"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

say "下载 $ASSET"
DL "$BASE/$ASSET" "$TMP/$ASSET" || die "下载失败：$BASE/$ASSET"

# 校验和必须成功，否则拒绝安装
say "校验 SHA256"
if DL "$BASE/SHA256SUMS" "$TMP/SHA256SUMS" 2>/dev/null; then
  EXPECT="$(awk -v f="$ASSET" '$2==f || $2=="*"f {print $1; exit}' "$TMP/SHA256SUMS")"
  if [ -z "$EXPECT" ] && [ "$FALLBACK" != "$ASSET" ]; then
    EXPECT="$(awk -v f="$FALLBACK" '$2==f || $2=="*"f {print $1; exit}' "$TMP/SHA256SUMS")"
    [ -n "$EXPECT" ] && ASSET="$FALLBACK"
  fi
  if [ -z "$EXPECT" ]; then
    die "SHA256SUMS 里找不到 $ASSET，拒绝安装未校验的二进制"
  fi
  ACTUAL="$(sha256sum "$TMP/$ASSET" | awk '{print $1}')"
  if [ "$EXPECT" != "$ACTUAL" ]; then
    die "校验失败！期望 $EXPECT 实际 $ACTUAL —— 下载可能被篡改，已中止"
  fi
  say "校验通过"
else
  die "无法获取 SHA256SUMS，拒绝安装未校验的二进制（可用 VEYRA_BASE 指定镜像）"
fi

install -m 0755 "$TMP/$ASSET" "$BIN_DIR/veyra"
# 服务端用独立名字调用（程序按 argv[0] 识别服务端模式）
ln -sf "$BIN_DIR/veyra" "$BIN_DIR/veyra-server"
say "已安装到 $BIN_DIR/veyra"

# ---------------------------------------------------------------- 用户与目录
if ! id veyra >/dev/null 2>&1; then
  useradd --system --uid 10001 --home "$STATE_DIR" \
          --shell /usr/sbin/nologin veyra 2>/dev/null \
    || adduser -S -u 10001 -h "$STATE_DIR" -s /sbin/nologin veyra 2>/dev/null \
    || warn "创建 veyra 用户失败，将使用现有用户"
fi

mkdir -p "$ETC_DIR" "$STATE_DIR"
chmod 755 "$ETC_DIR"
chmod 750 "$STATE_DIR"

if [ "$MODE" = "server" ]; then
  chown -R veyra:veyra "$STATE_DIR" 2>/dev/null || true
  # 只在没有配置时生成，绝不覆盖用户已改过的配置
  if [ ! -f "$ETC_DIR/server.toml" ]; then
    say "生成默认配置 $ETC_DIR/server.toml"
    cat > "$ETC_DIR/server.toml" <<'CFG'
# Veyra 服务端配置。完整说明见 docs/zh-CN/SERVER_DEPLOYMENT.md
bind = "0.0.0.0:7777"
tcp_fallback = true
state_dir = "/var/lib/veyra"
metrics_bind = "127.0.0.1:9177"
admin_socket = "/run/veyra-admin.sock"
relay_mbps = 20.0
relay_mbps_per_peer = 0.0
relay_burst_s = 0.1
peer_idle_s = 15
max_peers = 10000
max_devices_per_net = 253
max_networks = 65536
max_packet_bytes = 2048
reg_per_min = 120
max_conns_per_ip = 64
log_level = "info"
CFG
    chmod 640 "$ETC_DIR/server.toml"
    chown root:veyra "$ETC_DIR/server.toml" 2>/dev/null || true
  else
    say "保留已有配置 $ETC_DIR/server.toml"
  fi

  UNIT_SRC="$TMP/veyra-server.service"
  if DL "$BASE/veyra-server.service" "$UNIT_SRC" 2>/dev/null; then
    install -m 0644 "$UNIT_SRC" /etc/systemd/system/veyra-server.service
  else
    warn "未能下载 systemd 单元，跳过服务注册（可手动复制 deploy/veyra-server.service）"
  fi
else
  # 客户端：生成环境变量文件模板
  if [ ! -f "$ETC_DIR/client.env" ]; then
    say "生成客户端配置模板 $ETC_DIR/client.env"
    cat > "$ETC_DIR/client.env" <<'ENV'
# 客户端配置。改完后：systemctl enable --now veyra-client
VEYRA_NETWORK=my-net
VEYRA_PASSWORD=change-me
# 服务器地址：可改成你自己的自建服务器
VEYRA_SERVER=127.0.0.1:7777
ENV
    chmod 600 "$ETC_DIR/client.env"
    warn "请编辑 $ETC_DIR/client.env 填入网络名、密码与服务器地址"
  fi

  UNIT_SRC="$TMP/veyra-client.service"
  if DL "$BASE/veyra-client.service" "$UNIT_SRC" 2>/dev/null; then
    install -m 0644 "$UNIT_SRC" /etc/systemd/system/veyra-client.service
  else
    warn "未能下载 systemd 单元，跳过服务注册"
  fi
fi

if command -v systemctl >/dev/null 2>&1; then
  systemctl daemon-reload || true
fi

# ---------------------------------------------------------------- 完成提示
DEV="$("$BIN_DIR/veyra" device 2>/dev/null | head -n1 || echo '-')"

cat <<EOF

✅ Veyra 1.0.0 安装完成（模式：$MODE）

二进制：$BIN_DIR/veyra
配置：  $ETC_DIR/
状态：  $STATE_DIR/
本机设备码：$DEV

常用命令：
  veyra join <网络名> --password <密码> --supernode <服务器地址>
  veyra status            查看状态与对端
  veyra peers             只列对端
  veyra ping <虚拟IP>     测延迟
  veyra device            查看本机设备码

EOF

if [ "$MODE" = "server" ]; then
  cat <<EOF
启动服务端：
  systemctl enable --now veyra-server
  systemctl status veyra-server
  journalctl -u veyra-server -f

⚠ 别忘了在防火墙/安全组放通 7777/udp（只放 TCP 会导致打洞全部失败）
EOF
else
  cat <<EOF
启动客户端：
  编辑 $ETC_DIR/client.env
  systemctl enable --now veyra-client
EOF
fi

echo
say "卸载：sudo $BIN_DIR/../share/veyra/uninstall.sh 或参考 docs/zh-CN/UNINSTALL.md"
