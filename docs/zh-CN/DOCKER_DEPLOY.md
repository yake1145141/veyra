# 使用 Docker 部署 Veyra 服务端

本文说明如何用 Docker / Docker Compose 部署 Veyra 服务端。

## 1. 为什么用 Docker

* 隔离：服务端只碰 `/var/lib/veyra`，不污染宿主机
* 可复现：镜像固定了基础环境
* 易升级：换镜像 tag 即可

## 2. 前置条件

```bash
docker --version          # >= 20.10
docker compose version    # >= 2.0
```

## 3. 快速开始

```bash
# 1. 准备配置
mkdir -p config data
cp veyra-server.example.toml config/server.toml

# 2. 编辑关键项
$EDITOR config/server.toml
# 至少要改 relay_mbps（见下方说明）

# 3. 启动
docker compose up -d

# 4. 查看日志
docker compose logs -f
```

## 4. 配置要点

```toml
bind = "0.0.0.0:7777"       # 容器内监听，保持默认
state_dir = "/var/lib/veyra" # 与 compose 的 volume 对应
relay_mbps = 20.0            # 按你的带宽配额改
metrics_bind = "127.0.0.1:9177"  # 只绑容器内，通过端口映射暴露到宿主机本机
```

⚠️ **`state_dir` 必须是 `/var/lib/veyra`**，否则不会持久化到 volume，
重启后所有设备都要重新授权。

## 5. 端口与网络

| 端口 | 协议 | 是否必须 | 说明 |
|------|------|---------|------|
| 7777 | UDP | ✅ 必须 | 信令 + 数据 |
| 7777 | TCP | 可选 | UDP 被封锁时的回退 |
| 9177 | TCP | 否 | 指标，默认只映射到宿主机 `127.0.0.1` |

**UDP 是最容易漏配的一项。** 云厂商安全组要单独放通 `7777/udp`，只放 TCP
会导致客户端能注册但打洞全部失败。

### 验证 UDP 可达性

```bash
# 在宿主机上确认容器在监听
docker compose exec veyra-server ss -ulnp | grep 7777

# 从外部测试
nc -u -z -v <服务器IP> 7777
```

## 6. 查看运行状态

```bash
# 容器状态
docker compose ps

# 日志
docker compose logs -f --tail 100

# 指标（宿主机本机）
curl -s http://127.0.0.1:9177/metrics | python3 -m json.tool
```

指标示例：

```json
{"networks":3,"peers":12,"relayed":1048576,"dropped_rate":42,
 "regs":8801,"rejected":3,"uptime_s":86400}
```

## 7. 管理操作

管理接口是容器内的 Unix socket，需要进入容器：

```bash
docker compose exec veyra-server sh -c \
  'echo "{\"cmd\":\"nets\"}" | nc -U /run/veyra/admin.sock'

# 吊销设备
docker compose exec veyra-server sh -c \
  'echo "{\"cmd\":\"revoke\",\"net\":\"my-net\",\"device\":\"VY-XXXX-XXXX\"}" | nc -U /run/veyra/admin.sock'
```

⚠️ 镜像基于 `debian:bookworm-slim`，包含 `nc`（netcat-openbsd 未预装时请用
`socat` 或安装 netcat）。若容器内无 `nc`，可以挂载 socket 到宿主机：

```yaml
volumes:
  - /run/veyra/admin.sock:/run/veyra/admin.sock
```

然后在宿主机上直接 `echo '{"cmd":"nets"}' | nc -U /run/veyra/admin.sock`。

## 8. 备份与恢复

```bash
# 备份
docker compose stop
docker run --rm -v veyra_data:/data -v $PWD:/backup alpine \
  tar czf /backup/veyra-state-$(date +%F).tar.gz -C /data .

# 恢复
docker run --rm -v veyra_data:/data -v $PWD:/backup alpine \
  sh -c 'rm -rf /data/* && tar xzf /backup/veyra-state-YYYY-MM-DD.tar.gz -C /data'
docker compose start
```

⚠️ 备份文件含各网络的 `verify_key`，请加密保存。

## 9. 升级

```bash
docker compose pull        # 若使用远程镜像
# 或重新构建
docker compose build --no-cache

docker compose up -d
docker compose logs -f
```

状态目录格式向前兼容，升级不需要迁移。

⚠️ 协议版本从 v1 升到 v2。老客户端会收到 `upgrade_required` 并停止重试，
需要一并升级。

## 10. 镜像安全设计

`Dockerfile` 做了这些加固：

| 措施 | 目的 |
|------|------|
| 多阶段构建 | 运行镜像不含编译器与源码 |
| 非 root 用户（uid 10001） | 容器逃逸后拿不到 root |
| `read_only: true` | 根文件系统只读 |
| `cap_drop: ALL` | 不保留任何 Linux capability |
| `no-new-privileges` | 阻止提权 |
| `tmpfs /tmp`（16 MB） | 有界临时空间 |
| 日志轮转（20 MB × 5） | 防止写满磁盘 |
| 资源限制（2 CPU / 512 MB） | 防止异常流量拖垮宿主 |
| `tini` 作为 PID 1 | 正确转发信号 |

## 11. 常见问题

### 容器启动后立即退出

```bash
docker compose logs veyra-server
```

常见原因：

* 配置语法错误（错误信息会指出字段）
* `state_dir` 指向不存在的目录
* 端口被占用：`docker compose down` 后重试

### 客户端连不上

1. 确认 `docker compose ps` 显示 `running`
2. 确认宿主机 `ss -ulnp | grep 7777` 有监听
3. **确认云安全组放通了 UDP**
4. 检查客户端配置的服务器地址是否为宿主机公网 IP

### 指标接口访问不到

默认只映射到宿主机 `127.0.0.1:9177`，从外部访问不到是**预期行为**。
需要远程采集时：

```yaml
ports:
  - "9177:9177"     # 改成监听所有接口
```

同时在 `config/server.toml` 里改 `metrics_bind = "0.0.0.0:9177"`，
并用防火墙限制来源 IP。

⚠️ 不要不加限制地暴露指标接口——它会泄露网络数量与在线设备数。

## 12. 不使用 Compose 的纯 Docker 方式

```bash
docker build -t veyra/server:1.0.0 .

docker run -d \
  --name veyra-server \
  --restart unless-stopped \
  -p 7777:7777/udp \
  -p 7777:7777/tcp \
  -p 127.0.0.1:9177:9177 \
  -v "$PWD/config:/etc/veyra:ro" \
  -v "$PWD/data:/var/lib/veyra" \
  --read-only \
  --tmpfs /tmp:size=16m \
  --cap-drop ALL \
  --security-opt no-new-privileges:true \
  --memory 512m \
  --cpus 2 \
  veyra/server:1.0.0
```
