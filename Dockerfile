# ---------- 构建阶段 ----------
FROM rust:1.82-slim AS build
WORKDIR /src
COPY Cargo.toml ./
COPY src ./src
# 只构建服务端二进制（同一个 crate 里也包含客户端）
RUN cargo build --release --bin veyra &&     cp target/release/veyra /src/veyra-server

# ---------- 运行阶段 ----------
FROM debian:12-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates &&     rm -rf /var/lib/apt/lists/* &&     useradd -r -u 10001 -s /usr/sbin/nologin veyra &&     mkdir -p /etc/veyra /var/lib/veyra &&     chown -R veyra:veyra /var/lib/veyra
COPY --from=build /src/veyra-server /usr/local/bin/veyra-server
COPY veyra-server.example.toml /etc/veyra/server.toml.example
USER veyra
EXPOSE 7777/udp 7777/tcp
# 指标接口默认只在本机，需要远程采集时改配置
VOLUME ["/var/lib/veyra"]
ENTRYPOINT ["/usr/local/bin/veyra-server"]
CMD ["--config", "/etc/veyra/server.toml"]
