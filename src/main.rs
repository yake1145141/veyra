//! Veyra —— 自建虚拟局域网（服务端可自托管）
//!
//! 常用：
//!   veyra join <网络名> --password <密码>     # 创建或加入网络并开始组网
//!   veyra status                              # 查看本机状态与对端
//!   veyra peers                               # 只列对端
//!   veyra ping <虚拟IP>                       # 测对端延迟
//!   veyra kick <设备码>                       # 房主踢人
//!   veyra rename <新名字>                     # 改自己的名字
//!   veyra device                              # 查看本机设备码
//!   veyra supernode                           # 启动中继服务器

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;

#[cfg(unix)]
mod client;
mod config;
mod msgs;
mod server;
mod server_cfg;
#[cfg(unix)]
mod tap;
mod update;
mod wire;

/// 内置默认服务器地址。
///
/// 这是**默认值，不是唯一选项**：用户可以用 `--supernode` / `--server` /
/// `VEYRA_SERVER` / 配置文件覆盖它；自托管部署方也可以直接改这一行。
/// 客户端不会把地址写死到无法修改。
mod geo;
#[cfg(unix)]
mod lan;

/// 内置服务器地址：随编译版本变化。
///
/// 海外版与国内版是两个独立产品，各连自己的服务器，互不互通。
/// 用 `VEYRA_EDITION=cn` 编译出国内版，其余情况为海外版。
fn default_sup() -> &'static str {
    if matches!(option_env!("VEYRA_EDITION"), Some("cn")) {
        "150.242.246.20:7777"
    } else {
        "38.175.202.200:7777"
    }
}

/// 示例地址，仅用于错误提示与文档。
const SUP_EXAMPLE: &str = "38.175.202.200:7777";

#[derive(Parser, Debug)]
#[command(name = "veyra", version, about = "Veyra —— 自建虚拟局域网（服务端可自托管）", arg_required_else_help = true)]
struct Cli {
    /// 默认服务器地址（host:port）。优先级：本参数 > VEYRA_SERVER 环境变量 > 配置文件 > 内置默认
    #[arg(long, global = true, env = "VEYRA_SERVER", value_name = "HOST:PORT")]
    server: Option<String>,

    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand, Debug)]
enum AdminCmd {
    /// 列出所有网络
    Nets,
    /// 查看某网络的封禁名单
    Bans { net: String },
    /// 解封
    Unban { net: String, device: String },
    /// 封禁
    Ban { net: String, device: String },
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// 创建或加入网络并开始组网
    Join {
        /// 网络名
        network: String,
        /// 网络密码
        #[arg(long)]
        password: String,
        /// 本机显示名（默认用主机名）
        #[arg(long)]
        name: Option<String>,
        /// 中继/会合服务器（不填则用 --server / VEYRA_SERVER / 内置默认）
        #[arg(long)]
        supernode: Option<String>,
        /// 虚拟网卡名
        #[arg(long, default_value = "veyra0")]
        tap: String,
        /// 本地 UDP 端口
        #[arg(long, default_value_t = 7778)]
        port: u16,
        /// 二层（TAP）模式；默认三层
        #[arg(long)]
        l2: bool,
        /// 强制走 TCP（UDP 回包被防火墙拦时用；默认自动回退）
        #[arg(long)]
        tcp: bool,
        /// 前台运行（调试用；默认自动转入后台）
        #[arg(long)]
        foreground: bool,
        /// 客户端配置文件（TOML）。可提供 supernode.addr 与已固定的服务端指纹；
        /// 命令行显式给出的参数优先级更高。
        #[arg(long)]
        config: Option<String>,
        /// 内部使用：指定槽位
        #[arg(long, hide = true)]
        slot: Option<usize>,
    },
    /// 退出某个网络（不指定则退出全部）
    Leave {
        /// 网络名
        net: Option<String>,
    },
    /// 清理残留：退出所有网络并删除遗留网卡/socket
    Cleanup,
    /// 检查并升级到最新版本
    Upgrade {
        /// 只检查，不安装
        #[arg(long)]
        check: bool,
    },
    /// 启动中继/会合服务器
    /// 单网卡多网络汇聚（大局域网）：所有网络共用这一张网卡
    #[cfg(unix)]
    Lan {
        /// 汇聚套接字路径，成员进程用它接入
        #[arg(long, default_value = "/run/veyra/lan.sock")]
        socket: String,
        /// 网卡名
        #[arg(long, default_value = "lan0")]
        tap: String,
        /// 共享网卡用的虚拟 IP（各成员上报的全局地址）
        #[arg(long)]
        addr: Option<String>,
    },
    Supernode {
        /// 配置文件（TOML）；不填则用默认值 + 命令行参数
        #[arg(long)]
        config: Option<String>,
        /// UDP 监听地址
        #[arg(long)]
        bind: Option<String>,
        /// 中继限速（Mbps），0 表示只做信令
        #[arg(long)]
        relay_mbps: Option<f64>,
        /// 状态目录（保存网络与 VIP 绑定）
        #[arg(long)]
        state_dir: Option<String>,
        /// 指标接口监听地址（默认 127.0.0.1:9177；留空字符串关闭）
        #[arg(long)]
        metrics_bind: Option<String>,
        /// 对端空闲超时（秒）
        #[arg(long)]
        peer_idle_s: Option<u64>,
        /// 关闭 TCP 回退监听
        #[arg(long)]
        no_tcp_fallback: bool,
        /// 只打印服务端公钥指纹后退出（供管理员分发给用户）
        #[arg(long)]
        fingerprint: bool,
    },
    /// 查看状态
    Status,
    /// 只列对端
    Peers {
        #[arg(long)]
        net: Option<String>,
    },
    /// 测某台设备的延迟（按虚拟 IP）
    Ping {
        /// 虚拟 IP，例如 100.64.0.2
        vip: String,
        #[arg(long, default_value_t = 4)]
        count: u32,
        #[arg(long)]
        net: Option<String>,
    },
    /// 房主踢人（按设备码）
    Kick {
        device: String,
        #[arg(long)]
        net: Option<String>,
    },
    /// 房主解封（按设备码）
    Unban {
        device: String,
        #[arg(long)]
        net: Option<String>,
    },
    /// 服务器本机管理（需 root）：nets / bans / unban / ban
    Admin {
        #[command(subcommand)]
        action: AdminCmd,
    },
    /// 修改本机显示名
    Rename {
        name: String,
        #[arg(long)]
        net: Option<String>,
    },
    /// 查看本机设备码
    Device,
    /// 协议自检
    Selftest,
}

/// 找一个空闲槽位（0..15），每个网络一个：tap veyraN / 端口 7778+N / socket /run/veyra-N.sock
fn free_slot() -> usize {
    for i in 0..16 {
        let p = format!("/run/veyra-{i}.sock");
        if !std::path::Path::new(&p).exists() {
            return i;
        }
        // socket 存在但没人应答 → 复用
        if let Ok(mut c) = UnixStream::connect(&p) {
            let _ = c.write_all(b"{\"cmd\":\"status\"}\n");
            let mut l = String::new();
            if BufReader::new(c).read_line(&mut l).is_err() || l.trim().is_empty() {
                let _ = std::fs::remove_file(&p);
                return i;
            }
        } else {
            let _ = std::fs::remove_file(&p);
            return i;
        }
    }
    0
}

fn sock_of(slot: usize) -> String {
    format!("/run/veyra-{slot}.sock")
}

/// 设备身份文件路径（与 client 侧保持一致）
fn device_file_path() -> String {
    if let Ok(p) = std::env::var("VEYRA_DEVICE_FILE") {
        return p;
    }
    if std::path::Path::new("/etc/veyra").exists() {
        "/etc/veyra/device.json".to_string()
    } else {
        format!(
            "{}/.config/veyra/device.json",
            std::env::var("HOME").unwrap_or_else(|_| "/tmp".into())
        )
    }
}

/// 探测某个控制口是否真的在服务（连不上就把死文件删掉）
fn sock_alive(p: &str) -> bool {
    if !std::path::Path::new(p).exists() {
        return false;
    }
    if let Ok(mut c) = UnixStream::connect(p) {
        if c.write_all(b"{\"cmd\":\"status\"}\n").is_ok() {
            let mut l = String::new();
            if BufReader::new(c).read_line(&mut l).is_ok() && !l.trim().is_empty() {
                return true;
            }
        }
    }
    let _ = std::fs::remove_file(p);
    false
}

/// 找到正在运行的客户端控制口：环境变量 > 老的固定路径 > 按槽位扫描
fn pick_sock(net: Option<&str>) -> anyhow::Result<String> {
    if let Ok(p) = std::env::var("VEYRA_SOCK") {
        if sock_alive(&p) {
            return Ok(p);
        }
        anyhow::bail!("VEYRA_SOCK={p} 没有响应");
    }
    for legacy in ["/run/veyra.sock", "/tmp/veyra.sock"] {
        if sock_alive(legacy) {
            return Ok(legacy.to_string());
        }
    }

    let mut found: Vec<(String, String)> = Vec::new();
    for i in 0..16 {
        let p = sock_of(i);
        if !sock_alive(&p) {
            continue;
        }
        std::env::set_var("VEYRA_SOCK", &p);
        if let Ok(out) = ctl(serde_json::json!({"cmd":"status"})) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&out) {
                if let Some(n) = v["net"].as_str() {
                    if !n.is_empty() {
                        found.push((p.clone(), n.to_string()));
                    }
                }
            }
        }
        std::env::remove_var("VEYRA_SOCK");
    }

    if let Some(want) = net {
        if let Some((p, _)) = found.iter().find(|(_, n)| n == want) {
            return Ok(p.clone());
        }
        anyhow::bail!("没有正在运行的网络 {want}（用 veyra status 查看）");
    }
    match found.len() {
        0 => anyhow::bail!("还没有加入任何网络，先运行 veyra join <网络名> --password <密码>"),
        1 => Ok(found[0].0.clone()),
        _ => {
            let names: Vec<String> = found.iter().map(|(_, n)| n.clone()).collect();
            anyhow::bail!(
                "当前有多个网络在运行（{}），请加 --net 指定，例如：--net {}",
                names.join(", "),
                names[0]
            )
        }
    }
}

fn ctl_sock() -> String {
    pick_sock(None).unwrap_or_else(|_| "/tmp/veyra.sock".to_string())
}

fn ctl(req: serde_json::Value) -> Result<String> {
    let p = ctl_sock();
    let mut s = UnixStream::connect(&p).with_context(|| format!("连不上本地服务（{p}），先运行 veyra join"))?;
    s.write_all(req.to_string().as_bytes())?;
    s.write_all(b"\n")?;
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line)?;
    Ok(line.trim().to_string())
}

/// 以 `veyra-server` 名字启动时，等价于 `veyra supernode`
///
/// 幂等：如果调用方已经显式写了 `supernode`，就不再重复插入。
/// 否则 `veyra-server supernode --config x` 会变成
/// `veyra-server supernode supernode --config x`，被 clap 判为多余参数
/// 而直接退出——systemd 单元与 Dockerfile 里用的都是显式形式，
/// 不做幂等处理会导致服务起不来。
fn server_mode_args() -> Option<Vec<String>> {
    let mut it = std::env::args();
    let a0 = it.next().unwrap_or_default();
    let name = std::path::Path::new(&a0)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    if name != "veyra-server" {
        return None;
    }

    let rest: Vec<String> = it.collect();
    let already = rest
        .first()
        .map(|s| s == "supernode")
        .unwrap_or(false);

    let mut v: Vec<String> = vec![a0];
    if !already {
        v.push("supernode".into());
    }
    v.extend(rest);
    Some(v)
}

fn main() -> Result<()> {
    let cli = match server_mode_args() {
        Some(args) => Cli::parse_from(args),
        None => Cli::parse(),
    };
    // 全局服务器地址：命令行 > 环境变量（clap env 已处理）> 内置默认
    let global_server = cli.server.clone();

    match cli.cmd {
        #[cfg(unix)]
        Cmd::Lan { socket, tap, addr } => {
            crate::lan::run(&crate::lan::LanCfg { socket, tap, addr })?;
        }
        Cmd::Supernode {
            config,
            bind,
            relay_mbps,
            state_dir,
            metrics_bind,
            peer_idle_s,
            no_tcp_fallback,
            fingerprint,
        } => {
            let path = config
                .as_deref()
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| std::path::PathBuf::from("/etc/veyra/server.toml"));
            let file = server_cfg::ServerFile::load_or_default(&path)?;
            // 优先级：命令行参数 > 配置文件 > 内置默认
            let bind = bind.unwrap_or(file.bind.clone());
            let relay = relay_mbps.unwrap_or(file.relay_mbps);
            let state_dir = state_dir.unwrap_or(file.state_dir.clone());

            // 只打印指纹：供管理员把指纹发给用户，客户端据此固定服务端身份
            if fingerprint {
                let id = server::peek_server_identity(&state_dir)?;
                println!("{}", id.fingerprint());
                if !file.server_name.is_empty() {
                    eprintln!("服务端名称: {}", file.server_name);
                }
                return Ok(());
            }
            let metrics_addr = match metrics_bind {
                Some(a) => a,
                None => file.metrics_bind.clone(),
            };
            let idle = peer_idle_s.unwrap_or(file.peer_idle_s);
            let tcp_fallback = file.tcp_fallback && !no_tcp_fallback;
            // 再校验一次（命令行覆盖后可能非法）
            let check = server_cfg::ServerFile {
                bind: bind.clone(),
                relay_mbps: relay,
                state_dir: state_dir.clone(),
                metrics_bind: metrics_addr.clone(),
                admin_socket: file.admin_socket.clone(),
                min_client_version: file.min_client_version.clone(),
                peer_idle_s: idle,
                tcp_fallback,
                log_level: file.log_level.clone(),
                max_peers: file.max_peers,
                max_devices_per_net: file.max_devices_per_net,
                max_networks: file.max_networks,
                max_packet_bytes: file.max_packet_bytes,
                reg_per_min: file.reg_per_min,
                max_conns_per_ip: file.max_conns_per_ip,
                relay_mbps_per_peer: file.relay_mbps_per_peer,
                relay_burst_s: file.relay_burst_s,
                server_name: file.server_name.clone(),
            };
            check.validate()?;
            server::run(server::Cfg {
                bind,
                metrics_port: check.metrics_port(),
                relay_mbps: relay,
                state_dir,
                metrics_bind: if metrics_addr.is_empty() { None } else { Some(metrics_addr) },
                peer_idle_s: idle,
                tcp_fallback,
                max_peers: check.max_peers,
                max_devices_per_net: check.max_devices_per_net,
                max_networks: check.max_networks,
                max_packet_bytes: check.max_packet_bytes,
                reg_per_min: check.reg_per_min,
                max_conns_per_ip: check.max_conns_per_ip,
                relay_mbps_per_peer: check.relay_mbps_per_peer,
                relay_burst_s: check.relay_burst_s,
                server_name: check.server_name.clone(),
                admin_socket: check.admin_socket.clone(),
                min_client_version: check.min_client_version.clone(),
            })?;
        }

        #[cfg(unix)]
        Cmd::Join { network, password, name, supernode, tap, port, l2, tcp, foreground, slot, config } => {
            // 命令行/环境变量给出的地址（可能为空：此时要靠 --config 提供）
            let cli_supernode = supernode.or(global_server);
            // 没有显式指定服务器时，按出口 IP 选国内/海外官方节点。
            // 只有「命令行、环境变量、配置文件都没给」才自动选——
            // 自建服务端一律以用户配置为准，绝不偷偷改地址。
            let supernode = cli_supernode.clone().unwrap_or_else(|| {
                // edition_geo_disabled：版本已决定服务器，不再按 IP 切换
                if false && config.is_none() {
                    if let Some(auto) = geo::recommend() {
                        println!("[sup] 已按出口位置自动选择服务器：{auto}");
                        return auto;
                    }
                }
                default_sup().to_string()
            });
            // 只有既没命令行、也没配置文件时才报错
            if supernode.trim().is_empty() && config.is_none() {
                anyhow::bail!(
                    "没有指定服务器地址。\n\
                     请用以下任一方式指定：\n\
                       veyra join {} --password <密码> --supernode {}\n\
                     或设置环境变量 VEYRA_SERVER={}\n\
                     或使用 --config 指定含 supernode.addr 的配置文件\n\
                     （1.0.0 起客户端不内置任何服务器，避免把用户数据发到未知的服务端）",
                    network,
                    SUP_EXAMPLE,
                    SUP_EXAMPLE
                );
            }
            let mut dev = client::load_device();
            if let Some(n) = name.clone() {
                dev.name = n;
                client::save_device(&dev);
            }

            // 已在运行同一网络？
            for i in 0..16 {
                let p = sock_of(i);
                if !std::path::Path::new(&p).exists() {
                    continue;
                }
                std::env::set_var("VEYRA_SOCK", &p);
                if let Ok(out) = ctl(serde_json::json!({"cmd":"status"})) {
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&out) {
                        if v["net"].as_str() == Some(network.as_str()) {
                            let vip = v["my_vip"].as_str().unwrap_or("");
                            let err = v["err"].as_str().unwrap_or("");
                            if vip.is_empty() && !err.is_empty() {
                                // 残留的失败实例：清掉，按未运行处理
                                let _ = ctl(serde_json::json!({"cmd":"leave"}));
                                std::thread::sleep(std::time::Duration::from_millis(300));
                                let _ = std::fs::remove_file(&p);
                                continue;
                            }
                            println!(
                                "网络 {} 已经在运行（槽位 {}，虚拟 IP {}）",
                                network, i, vip
                            );
                            return Ok(());
                        }
                    }
                }
            }

            let slot = slot.unwrap_or_else(free_slot);
            let sock = sock_of(slot);
            std::env::set_var("VEYRA_SOCK", &sock);

            if tcp {
                std::env::set_var("VEYRA_TCP", "1");
            }
            if foreground {
                let tap_name = if tap == "veyra0" { format!("veyra{slot}") } else { tap.clone() };
                let port = if port == 7778 { 7778 + slot as u16 } else { port };
                println!("[veyra] 网络 {network} → 槽位 {slot}（网卡 {tap_name}，端口 {port}）");
                // 有 --config 就按它来（含已固定的服务端指纹），否则用命令行拼一份最小配置
                let cfg = match config.as_deref() {
                    Some(p) => {
                        let mut c = config::Config::load(p)
                            .with_context(|| format!("加载客户端配置 {p} 失败"))?;
                        // 命令行显式给出的参数优先级更高（空串表示没给）
                        if let Some(s) = &cli_supernode {
                            if !s.trim().is_empty() {
                                c.supernode.addr = s.clone();
                            }
                        }
                        c.node.tap = tap_name.clone();
                        c.node.port = port;
                        if l2 {
                            c.node.mode = "l2".into();
                        }
                        c.validate()?;
                        c
                    }
                    None => {
                        config::Config::simple(
                            &supernode,
                            &tap_name,
                            port,
                            if l2 { "l2" } else { "l3" },
                        )
                    }
                };
                client::run(&cfg, &network, &password, true)?;
                return Ok(());
            }

            // 后台化：重新拉起自己（--foreground --slot N），输出重定向到日志
            use std::os::unix::process::CommandExt;
            let exe = std::env::current_exe().map_err(|e| anyhow::anyhow!("取自身路径失败: {e}"))?;
            let log_path = format!("/var/log/veyra-{slot}.log");
            let log = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&log_path)
                .map_err(|e| anyhow::anyhow!("写日志 {log_path} 失败: {e}"))?;
            let mut cmd = std::process::Command::new(exe);
            cmd.arg("join")
                .arg(&network)
                .arg("--password")
                .arg(&password)
                .arg("--foreground")
                .arg("--slot")
                .arg(slot.to_string())
                .arg("--supernode")
                .arg(&supernode)
                .env("VEYRA_SOCK", &sock)
                .env("VEYRA_DEVICE_FILE", device_file_path())
                .stdin(std::process::Stdio::null())
                .stdout(log.try_clone().map_err(|e| anyhow::anyhow!("{e}"))?)
                .stderr(log);
            if let Some(n) = name {
                cmd.arg("--name").arg(n);
            }
            if l2 {
                cmd.arg("--l2");
            }
            unsafe {
                cmd.pre_exec(|| {
                    libc::setsid();
                    Ok(())
                });
            }
            let mut child = cmd.spawn().map_err(|e| anyhow::anyhow!("后台启动失败: {e}"))?;

            // 等它拿到虚拟 IP 再返回
            let mut vip = String::new();
            for _ in 0..60 {
                std::thread::sleep(std::time::Duration::from_millis(100));
                std::env::set_var("VEYRA_SOCK", &sock);
                if let Ok(out) = ctl(serde_json::json!({"cmd":"status"})) {
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&out) {
                        if let Some(e) = v["err"].as_str() {
                            if !e.is_empty() {
                                let _ = ctl(serde_json::json!({"cmd":"leave"}));
                                anyhow::bail!("加入失败：{e}");
                            }
                        }
                        let s = v["my_vip"].as_str().unwrap_or("").to_string();
                        if !s.is_empty() {
                            vip = s;
                            break;
                        }
                    }
                }
                if let Ok(Some(_)) = child.try_wait() {
                    anyhow::bail!("后台进程启动失败，查看 {log_path}");
                }
            }
            if vip.is_empty() {
                println!("已转入后台（槽位 {slot}），但还没拿到 IP；用 veyra status 查看，日志 {log_path}");
            } else {
                println!("✅ 已加入网络 {network}");
                println!("   虚拟 IP : {vip}");
                println!("   设备码  : {}", dev.device);
                println!("   槽位    : {slot}（后台运行，日志 {log_path}）");
                println!("   退出网络: veyra leave {network}");
            }
        }
        Cmd::Upgrade { check } => {
            update::upgrade(check)?;
        }
        Cmd::Cleanup => {
            for i in 0..16 {
                let p = sock_of(i);
                if std::path::Path::new(&p).exists() {
                    std::env::set_var("VEYRA_SOCK", &p);
                    let _ = ctl(serde_json::json!({"cmd":"leave"}));
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(800));
            for legacy in ["/run/veyra.sock", "/tmp/veyra.sock"] {
                let _ = std::fs::remove_file(legacy);
            }
            let mut removed = 0;
            for i in 0..16 {
                let p = sock_of(i);
                if std::path::Path::new(&p).exists() {
                    let _ = std::fs::remove_file(&p);
                }
                let dev = format!("veyra{i}");
                if std::path::Path::new(&format!("/sys/class/net/{dev}")).exists() {
                    let _ = std::process::Command::new("ip").args(["link", "del", &dev]).status();
                    println!("已删除网卡 {dev}");
                    removed += 1;
                }
            }
            println!("清理完成（删除 {removed} 个残留网卡）");
        }
        Cmd::Leave { net } => {
            let mut done = 0;
            for i in 0..16 {
                let p = sock_of(i);
                if !std::path::Path::new(&p).exists() {
                    continue;
                }
                std::env::set_var("VEYRA_SOCK", &p);
                let cur = ctl(serde_json::json!({"cmd":"status"}))
                    .ok()
                    .and_then(|o| serde_json::from_str::<serde_json::Value>(&o).ok())
                    .and_then(|v| v["net"].as_str().map(|s| s.to_string()))
                    .unwrap_or_default();
                if let Some(want) = &net {
                    if &cur != want {
                        continue;
                    }
                }
                let _ = ctl(serde_json::json!({"cmd":"leave"}));
                println!("已退出网络 {cur}");
                done += 1;
            }
            if done == 0 {
                println!("没有匹配的网络在运行");
            }
        }
        #[cfg(not(unix))]
        Cmd::Join { .. } => anyhow::bail!("此构建不含本平台客户端"),

        Cmd::Status => {
            let mut shown = 0;
            for i in 0..16 {
                let p = sock_of(i);
                if !std::path::Path::new(&p).exists() {
                    continue;
                }
                std::env::set_var("VEYRA_SOCK", &p);
                let Ok(s) = ctl(serde_json::json!({"cmd":"status"})) else { continue };
                let Ok(v) = serde_json::from_str::<serde_json::Value>(&s) else { continue };
                if shown > 0 {
                    println!();
                }
                shown += 1;
                print_snap(&v);
            }
            if shown == 0 {
                println!("当前没有加入任何网络，用 veyra join <网络名> --password <密码> 加入");
            }
            return Ok(());
        }
        Cmd::Peers { net } => {
            std::env::set_var("VEYRA_SOCK", pick_sock(net.as_deref())?);
            let s = ctl(serde_json::json!({"cmd":"status"}))?;
            let v: serde_json::Value = serde_json::from_str(&s)?;
            print_peers(&v);
        }
        Cmd::Ping { vip, count, net } => {
            std::env::set_var("VEYRA_SOCK", pick_sock(net.as_deref())?);
            let s = ctl(serde_json::json!({"cmd":"status"}))?;
            let v: serde_json::Value = serde_json::from_str(&s)?;
            let peers = v["peers"].as_array().cloned().unwrap_or_default();
            let p = peers
                .iter()
                .find(|p| p["vip"].as_str() == Some(vip.as_str()))
                .with_context(|| format!("网络里没有 {vip}"))?;
            let name = p["name"].as_str().unwrap_or("?");
            let mut total = 0.0;
            let mut n = 0;
            for _ in 0..count {
                std::thread::sleep(std::time::Duration::from_millis(600));
                let s = ctl(serde_json::json!({"cmd":"status"}))?;
                let v: serde_json::Value = serde_json::from_str(&s)?;
                if let Some(q) = v["peers"].as_array().and_then(|a| a.iter().find(|x| x["vip"].as_str() == Some(vip.as_str()))) {
                    let r = q["rtt_ms"].as_f64().unwrap_or(-1.0);
                    if r >= 0.0 {
                        println!("来自 {vip} ({name}) 延迟 {r:.1} ms");
                        total += r;
                        n += 1;
                    } else {
                        println!("{vip} 暂无延迟数据");
                    }
                }
            }
            if n > 0 {
                println!("平均 {:.1} ms", total / n as f64);
            }
        }
        Cmd::Kick { device, net } => {
            std::env::set_var("VEYRA_SOCK", pick_sock(net.as_deref())?);
            let r = ctl(serde_json::json!({"cmd":"kick","device":device}))?;
            println!("{r}");
            println!("已请求把 {device} 移出网络（房主权限）");
        }
        Cmd::Unban { device, net } => {
            std::env::set_var("VEYRA_SOCK", pick_sock(net.as_deref())?);
            let r = ctl(serde_json::json!({"cmd":"unban","device":device}))?;
            println!("{r}");
            println!("已请求解封 {device}（房主权限）");
        }
        Cmd::Admin { action } => {
            let req = match action {
                AdminCmd::Nets => serde_json::json!({"cmd":"nets"}),
                AdminCmd::Bans { net } => serde_json::json!({"cmd":"bans","net":net}),
                AdminCmd::Unban { net, device } => {
                    serde_json::json!({"cmd":"unban","net":net,"device":device})
                }
                AdminCmd::Ban { net, device } => {
                    serde_json::json!({"cmd":"ban","net":net,"device":device})
                }
            };
            let p = "/run/veyra-admin.sock";
            use std::io::{BufRead, BufReader};
            use std::os::unix::net::UnixStream;
            let mut st = UnixStream::connect(p)
                .map_err(|e| anyhow::anyhow!("连不上管理接口 {p}: {e}（需要在服务器本机以 root 运行）"))?;
            st.write_all(req.to_string().as_bytes())?;
            st.write_all(b"\n")?;
            let mut line = String::new();
            BufReader::new(st).read_line(&mut line)?;
            let v: serde_json::Value = serde_json::from_str(line.trim()).unwrap_or_default();
            println!("{}", serde_json::to_string_pretty(&v).unwrap_or(line));
        }
        Cmd::Rename { name, net } => {
            std::env::set_var("VEYRA_SOCK", pick_sock(net.as_deref())?);
            let r = ctl(serde_json::json!({"cmd":"rename","name":name}))?;
            println!("{r}  名字已改为 {name}");
        }
        Cmd::Device => {
            let d = client_device();
            println!("{}", d);
        }
        Cmd::Selftest => {
            println!("[veyra] selftest: 见 README");
        }
    }
    Ok(())
}

/// 读取本机设备码。
///
/// 1.0.0 起设备码由 Ed25519 公钥派生，真正的身份在 `identity.key` 里。
/// 这里直接复用客户端模块的加载逻辑，避免出现「命令行显示的设备码
/// 和实际注册用的设备码不一致」这种坑。
fn client_device() -> String {
    #[cfg(unix)]
    {
        crate::client::load_device().device
    }
    #[cfg(not(unix))]
    {
        String::new()
    }
}

fn print_snap(v: &serde_json::Value) {
    println!("网络      : {}", v["net"].as_str().unwrap_or("-"));
    println!("我的名字  : {}", v["my_name"].as_str().unwrap_or("-"));
    println!("我的虚拟IP: {}", v["my_vip"].as_str().unwrap_or("-"));
    println!("我是房主  : {}", if v["owner"].as_bool().unwrap_or(false) { "是" } else { "否" });
    if let Some(e) = v["err"].as_str() {
        println!("错误      : {e}");
    }
    if let Some(n) = v["note"].as_str() {
        if !n.is_empty() {
            println!("提示      : {n}");
        }
    }
    print_peers(v);
}

fn print_peers(v: &serde_json::Value) {
    let peers = v["peers"].as_array().cloned().unwrap_or_default();
    if peers.is_empty() {
        println!("（网络里还没有其他设备）");
        return;
    }
    println!("{:<16} {:<14} {:<10} {:>8}  {}", "虚拟IP", "名字", "设备码", "延迟", "链路");
    for p in peers {
        let rtt = p["rtt_ms"].as_f64().unwrap_or(-1.0);
        let rtt_s = if rtt >= 0.0 { format!("{rtt:.0} ms") } else { "-".to_string() };
        let link = if p["direct"].as_bool().unwrap_or(false) { "直连" } else { "中继" };
        println!(
            "{:<16} {:<14} {:<10} {:>8}  {}{}",
            p["vip"].as_str().unwrap_or("-"),
            p["name"].as_str().unwrap_or("-"),
            p["device"].as_str().unwrap_or("-"),
            rtt_s,
            link,
            if p["owner"].as_bool().unwrap_or(false) { " (房主)" } else { "" }
        );
    }
}