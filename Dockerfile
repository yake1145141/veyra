# Veyra 服务端镜像（多阶段构建）
#
# 设计要点：
#   * 运行阶段用最小镜像，不带编译器和包管理器，减少公网攻击面。
#   * 以非 root 用户运行。服务端只需要 UDP 7777（>1024，不需要特权）。
#   * 只暴露 UDP 与可选 TCP 回退端口；指标与管理接口不对外暴露。

# ---------------------------------------------------------------- 构建阶段
FROM rust:1.83-bookworm AS builder

WORKDIR /build

# 先只拷贝清单，让依赖编译层可以被缓存
COPY Cargo.toml Cargo.lock ./
COPY core/Cargo.toml core/
COPY windows-client/Cargo.toml windows-client/
# 占位源码，仅为让 cargo 解析工作区（下一层会被真实代码覆盖）
RUN mkdir -p src core/src windows-client/src \
 && echo 'fn main(){}' > src/main.rs \
 && echo '' > core/src/lib.rs \
 && echo 'fn main(){}' > windows-client/src/main.rs \
 && cargo build --release --target x86_64-unknown-linux-gnu -p veyra || true

# 拷贝真实源码并构建
COPY . .
RUN cargo build --release --target x86_64-unknown-linux-gnu -p veyra \
 && strip target/x86_64-unknown-linux-gnu/release/veyra

# ---------------------------------------------------------------- 运行阶段
FROM debian:bookworm-slim

# ca-certificates 供更新检查使用；tini 负责正确转发信号（避免 PID 1 僵尸问题）
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates tini \
 && rm -rf /var/lib/apt/lists/* \
 && groupadd --system --gid 10001 veyra \
 && useradd --system --uid 10001 --gid veyra --home /var/lib/veyra --shell /usr/sbin/nologin veyra \
 && mkdir -p /var/lib/veyra /etc/veyra \
 && chown -R veyra:veyra /var/lib/veyra /etc/veyra

COPY --from=builder /build/target/x86_64-unknown-linux-gnu/release/veyra /usr/local/bin/veyra
# 服务端与客户端是同一个二进制，用符号链接区分调用方式
RUN ln -sf /usr/local/bin/veyra /usr/local/bin/veyra-server
COPY veyra-server.example.toml /etc/veyra/server.toml.example

USER veyra
WORKDIR /var/lib/veyra

# 7777/udp 是主监听；7777/tcp 是回退。指标与管理口不对外。
EXPOSE 7777/udp
EXPOSE 7777/tcp

VOLUME ["/var/lib/veyra"]

# tini 作为 PID 1，保证 SIGTERM 能正确送达 Rust 进程
ENTRYPOINT ["/usr/bin/tini", "--"]
CMD ["/usr/local/bin/veyra-server", "supernode", "--config", "/etc/veyra/server.toml"]

# 健康检查：二进制能正常执行即说明镜像完整
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
  CMD ["/usr/local/bin/veyra", "--version"]
