//! 诊断模块：一次性把「断电后组网异常」需要的证据全部抓下来
//!
//! 两种用法：
//!   1) `veyra-win.exe --diag`：程序未运行时抓冷启动状态（网卡/IP/路由/注册表/事件日志）
//!   2) 托盘菜单「导出诊断信息」：程序正在运行时抓实时状态（含引擎快照与日志）
#![allow(dead_code)]

use std::os::windows::process::CommandExt;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::engine::Snapshot;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn w(s: &str) -> Vec<u16> {
    std::ffi::OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// 按系统代码页解码子进程输出（cmd/netsh/reg 在中文系统上是 GBK）
fn decode(bytes: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    use windows_sys::Win32::Globalization::MultiByteToWideChar;
    for cp in [936u32, 0u32, 1u32] {
        let need = unsafe {
            MultiByteToWideChar(cp, 0, bytes.as_ptr(), bytes.len() as i32, std::ptr::null_mut(), 0)
        };
        if need <= 0 {
            continue;
        }
        let mut buf = vec![0u16; need as usize];
        let got = unsafe {
            MultiByteToWideChar(cp, 0, bytes.as_ptr(), bytes.len() as i32, buf.as_mut_ptr(), need)
        };
        if got > 0 {
            return String::from_utf16_lossy(&buf[..got as usize]);
        }
    }
    String::from_utf8_lossy(bytes).to_string()
}

/// 本地时间（不依赖系统 locale，避免中文星期乱码）
fn now_str() -> String {
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    unsafe {
        let mut st: windows_sys::Win32::Foundation::SYSTEMTIME = std::mem::zeroed();
        GetLocalTime(&mut st);
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
        )
    }
}

fn stamp_str() -> String {
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    unsafe {
        let mut st: windows_sys::Win32::Foundation::SYSTEMTIME = std::mem::zeroed();
        GetLocalTime(&mut st);
        format!(
            "{:04}{:02}{:02}-{:02}{:02}{:02}",
            st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
        )
    }
}

/// 无窗口执行并返回 "exit=N | stdout | stderr"
fn run_out(program: &str, args: &[&str]) -> String {
    let mut c = std::process::Command::new(program);
    c.args(args);
    c.creation_flags(CREATE_NO_WINDOW);
    match c.output() {
        Ok(o) => {
            let out = decode(&o.stdout).trim().to_string();
            let err = decode(&o.stderr).trim().to_string();
            let mut s = format!("退出码={}\n{}", o.status.code().unwrap_or(-1), out);
            if !err.is_empty() {
                s.push_str(&format!("\n[stderr] {err}"));
            }
            s
        }
        Err(e) => format!("执行失败: {e}"),
    }
}

fn section(title: &str) -> String {
    let bar = "=".repeat(72);
    format!("\n{bar}\n== {title}\n{bar}\n")
}

fn app_dir() -> PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join("Veyra")
}

/// 读日志尾部
fn tail(path: &PathBuf, n: usize) -> String {
    match std::fs::read_to_string(path) {
        Ok(s) => {
            let lines: Vec<&str> = s.lines().collect();
            let start = lines.len().saturating_sub(n);
            lines[start..].join("\n")
        }
        Err(e) => format!("(读取失败: {e})"),
    }
}

/// 系统信息
fn collect_system() -> String {
    let mut out = String::new();

    // 版本 / 提权 / 参数
    out.push_str(&format!(
        "程序版本    : {} ({}-bit)\n",
        env!("CARGO_PKG_VERSION"),
        if cfg!(target_pointer_width = "32") { 32 } else { 64 }
    ));
    out.push_str(&format!("管理员权限  : {}\n", unsafe {
        crate::is_elevated()
    }));
    out.push_str(&format!("命令行参数  : {:?}\n", std::env::args().collect::<Vec<_>>()));
    if let Ok(p) = std::env::current_exe() {
        out.push_str(&format!("程序路径    : {}\n", p.display()));
    }

    // 系统版本与开机时间
    out.push_str("\n--- 系统 ---\n");
    out.push_str(&format!(
        "ver: {}",
        run_out("cmd", &["/c", "ver"])
    ));
    out.push('\n');
    out.push_str(&format!(
        "开机时间/运行时长: {}",
        run_out(
            "powershell",
            &[
                "-NoProfile",
            "-Command",
            "$OutputEncoding=[Text.Encoding]::UTF8; [Console]::OutputEncoding=[Text.Encoding]::UTF8; $b=(Get-CimInstance Win32_OperatingSystem).LastBootUpTime; \
                 '{0:yyyy-MM-dd HH:mm:ss}  (已运行 {1:N1} 小时)' -f $b, ((Get-Date)-$b).TotalHours"
            ]
        )
    ));
    out.push('\n');

    // 最近关机事件：41=非正常断电 6008=意外关机 1074=正常关机
    out.push_str("\n--- 最近系统关机事件（41=断电/崩溃 6008=非正常关机 1074=正常关机）---\n");
    let q = "*[System[(EventID=41) or (EventID=6008) or (EventID=1074)]]";
    out.push_str(&run_out(
        "wevtutil",
        &["qe", "System", &format!("/q:{q}"), "/c:4", "/rd:true", "/f:text"],
    ));
    out.push('\n');
    out
}

/// 进程与单实例
fn collect_process() -> String {
    let mut out = String::new();
    out.push_str("veya-win.exe 进程（含命令行）:\n");
    out.push_str(&run_out(
        "powershell",
        &[
            "-NoProfile",
            "-Command",
            "$OutputEncoding=[Text.Encoding]::UTF8; [Console]::OutputEncoding=[Text.Encoding]::UTF8; Get-CimInstance Win32_Process -Filter \"Name='veyra-win.exe'\" | Select-Object ProcessId,ParentProcessId,CreationDate,CommandLine | Format-List | Out-String -Width 300",
        ],
    ));
    out.push('\n');
    out.push_str("Veyra 相关进程（含 wintun 服务）:\n");
    out.push_str(&run_out(
        "powershell",
        &[
            "-NoProfile",
            "-Command",
            "$OutputEncoding=[Text.Encoding]::UTF8; [Console]::OutputEncoding=[Text.Encoding]::UTF8; Get-Process | Where-Object {$_.ProcessName -match 'veyra|wintun'} | \
             Select-Object Id,ProcessName,StartTime | Format-Table -AutoSize | Out-String -Width 200",
        ],
    ));
    out
}

/// 虚拟网卡与 IP 配置
fn collect_adapter() -> String {
    let mut out = String::new();

    out.push_str("--- 所有网卡（netsh interface show interface）---\n");
    out.push_str(&run_out("netsh", &["interface", "show", "interface"]));
    out.push_str("\n\n--- Veyra*/Wintun 网卡详情（Get-NetAdapter）---\n");
    out.push_str(&run_out(
        "powershell",
        &[
            "-NoProfile",
            "-Command",
            "$OutputEncoding=[Text.Encoding]::UTF8; [Console]::OutputEncoding=[Text.Encoding]::UTF8; $a = Get-NetAdapter -IncludeHidden | Where-Object {$_.Name -like 'Veyra*' -or $_.InterfaceDescription -like '*Wintun*' -or $_.InterfaceDescription -like '*Veyra*'}; \
             if (-not $a) { '（没有找到 Veyra 网卡！）' } else { $a | Format-List Name,InterfaceDescription,InterfaceIndex,Status,ifIndex,MacAddress,LinkSpeed,DriverVersion,DriverDate,MediaConnectionState,AdminStatus | Out-String -Width 200 }",
        ],
    ));
    out.push('\n');

    // 逐个 Veyra 网卡看 IPv4 配置
    out.push_str("--- Veyra 网卡的 IPv4 配置（netsh interface ipv4 show config）---\n");
    let names = veyra_adapter_names();
    if names.is_empty() {
        out.push_str("（没有以 Veyra 开头的网卡名）\n");
    }
    for n in &names {
        out.push_str(&format!(">>> {n}\n"));
        out.push_str(&run_out(
            "netsh",
            &["interface", "ipv4", "show", "config", &format!("name={n}")],
        ));
        out.push('\n');
    }

    out.push_str("\n--- 子接口 MTU ---\n");
    out.push_str(&run_out(
        "netsh",
        &["interface", "ipv4", "show", "subinterfaces"],
    ));
    out.push_str("\n\n--- 所有 IPv4 地址（Get-NetIPAddress，过滤 100.64.x）---\n");
    out.push_str(&run_out(
        "powershell",
        &[
            "-NoProfile",
            "-Command",
            "$OutputEncoding=[Text.Encoding]::UTF8; [Console]::OutputEncoding=[Text.Encoding]::UTF8; Get-NetIPAddress -AddressFamily IPv4 | Where-Object {$_.IPAddress -like '100.64.*' -or $_.InterfaceAlias -like 'Veyra*'} | \
             Format-Table InterfaceAlias,InterfaceIndex,IPAddress,PrefixLength,AddressState,SkipAsSource -AutoSize | Out-String -Width 200",
        ],
    ));
    out.push_str("\n--- 路由（100.64.x 相关）---\n");
    out.push_str(&run_out(
        "powershell",
        &[
            "-NoProfile",
            "-Command",
            "$OutputEncoding=[Text.Encoding]::UTF8; [Console]::OutputEncoding=[Text.Encoding]::UTF8; Get-NetRoute -AddressFamily IPv4 | Where-Object {$_.DestinationPrefix -like '100.64.*' -or $_.InterfaceAlias -like 'Veyra*'} | \
             Format-Table InterfaceAlias,DestinationPrefix,NextHop,RouteMetric,InterfaceMetric -AutoSize | Out-String -Width 200",
        ],
    ));
    out
}

/// 从 netsh 输出里解析以 Veyra 开头的网卡名
pub fn veyra_adapter_names() -> Vec<String> {
    let raw = {
        let mut c = std::process::Command::new("netsh");
        c.args(["interface", "show", "interface"]);
        c.creation_flags(CREATE_NO_WINDOW);
        match c.output() {
            Ok(o) => String::from_utf8_lossy(&o.stdout).to_string(),
            Err(_) => return Vec::new(),
        }
    };
    let mut names = Vec::new();
    for line in raw.lines().skip(3) {
        // 形如: "已启用  已连接  Veyra0  以太网"
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() >= 4 {
            let name = cols[3];
            if name.starts_with("Veyra") && !names.iter().any(|n| n == name) {
                names.push(name.to_string());
            }
        }
    }
    names
}

/// 注册表里的适配器残留
fn collect_registry() -> String {
    let mut out = String::new();
    out.push_str("--- 网卡类注册表项（含 Veyra/Wintun）---\n");
    out.push_str(&run_out(
        "reg",
        &[
            "query",
            r"HKLM\SYSTEM\CurrentControlSet\Control\Class\{4d36e972-e325-11ce-bfc1-08002be10318}",
            "/s",
            "/f",
            "Wintun",
        ],
    ));
    out.push_str("\n--- Wintun 服务键 ---\n");
    out.push_str(&run_out("reg", &["query", r"HKLM\SYSTEM\CurrentControlSet\Services\Wintun", "/s"]));
    out.push('\n');
    out.push_str("\n--- 网络连接列表（NetworkList，看是否有残留）---\n");
    out.push_str(&run_out(
        "reg",
        &[
            "query",
            r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\NetworkList\Profiles",
            "/s",
            "/f",
            "Veyra",
        ],
    ));
    out
}

/// wintun.dll 情况
fn collect_wintun_dll() -> String {
    let mut out = String::new();
    out.push_str("--- wintun.dll ---\n");
    let mut path = None;
    for cand in [
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("wintun.dll"))),
        Some(PathBuf::from(r"C:\Windows\System32\wintun.dll")),
    ]
    .into_iter()
    .flatten()
    {
        if cand.exists() {
            path = Some(cand);
            break;
        }
    }
    match path {
        Some(p) => {
            out.push_str(&format!("路径: {}\n", p.display()));
            match std::fs::metadata(&p) {
                Ok(m) => out.push_str(&format!("大小: {} 字节\n", m.len())),
                Err(e) => out.push_str(&format!("读取失败: {e}\n")),
            }
            out.push_str(&run_out(
                "powershell",
                &[
                    "-NoProfile",
            "-Command",
                    &format!(
                        "$OutputEncoding=[Text.Encoding]::UTF8; [Console]::OutputEncoding=[Text.Encoding]::UTF8; (Get-Item '{}').VersionInfo | Format-List FileVersion,ProductVersion,FileDescription | Out-String",
                        p.display()
                    ),
                ],
            ));
        }
        None => out.push_str("未找到 wintun.dll（程序目录和 System32 都没有）\n"),
    }
    out.push('\n');
    out.push_str(&run_out("sc", &["query", "wintun"]));
    out
}

/// 采集 Veyra 网卡的 (名称, 状态, IP)
fn veyra_adapter_info() -> Vec<(String, String, String)> {
    let out = {
        let mut c = std::process::Command::new("powershell");
        c.args([
            "-NoProfile",
            "-Command",
            "$OutputEncoding=[Text.Encoding]::UTF8; Get-NetAdapter -IncludeHidden | Where-Object {$_.Name -like 'Veyra*'} | ForEach-Object { $ip = (Get-NetIPAddress -InterfaceIndex $_.ifIndex -AddressFamily IPv4 -ErrorAction SilentlyContinue).IPAddress -join ','; \"$($_.Name)|$($_.Status)|$ip\" }",
        ]);
        c.creation_flags(CREATE_NO_WINDOW);
        match c.output() {
            Ok(o) => decode(&o.stdout),
            Err(_) => String::new(),
        }
    };
    let mut v = Vec::new();
    for line in out.lines() {
        let line = line.trim();
        if line.is_empty() || !line.contains('|') {
            continue;
        }
        let parts: Vec<&str> = line.split('|').collect();
        if parts.len() >= 2 {
            v.push((
                parts[0].trim().to_string(),
                parts[1].trim().to_string(),
                parts.get(2).unwrap_or(&"").trim().to_string(),
            ));
        }
    }
    v
}

/// 自动结论：把最可疑的几条摆在报告最前面
fn verdict(adapters: &[(String, String, String)], env: &str) -> String {
    let mut v = String::new();
    let bar = "=".repeat(72);
    v.push_str(&format!("\n{bar}\n== 自动结论（先看这里）\n{bar}\n"));

    if adapters.is_empty() {
        v.push_str("[!] 当前系统里没有找到任何 Veyra 虚拟网卡。\n");
        v.push_str("    → 若界面上显示「已在网络内」，说明程序记录与实际网卡不一致（典型残留）。\n");
    } else {
        for (name, status, ip) in adapters {
            if ip.is_empty() {
                v.push_str(&format!(
                    "[!] 网卡 {name} 没有 IPv4 地址（状态={status}）← 断电后常见故障\n"
                ));
            } else if !ip.starts_with("100.64.") {
                v.push_str(&format!("[?] 网卡 {name} 的 IP 异常: {ip}\n"));
            } else {
                v.push_str(&format!("[ok] 网卡 {name} 状态={status} IP={ip}\n"));
            }
            if status != "Up" && status != "已启用" {
                v.push_str(&format!("[!] 网卡 {name} 状态不是 Up（{status}）\n"));
            }
        }
        if adapters.len() > 1 {
            v.push_str(&format!(
                "[?] 存在 {} 个 Veyra 网卡（{}）。若只加入了 1 个网络，多出来的就是残留。\n",
                adapters.len(),
                adapters
                    .iter()
                    .map(|(n, _, _)| n.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }

    if env.contains("Event ID: 41") {
        v.push_str("[i] 系统日志里存在事件 41（断电/崩溃关机）。\n");
    }
    if env.contains("Event ID: 6008") {
        v.push_str("[i] 系统日志里存在事件 6008（非正常关机）。\n");
    }
    v.push_str("\n（以上为自动判断，完整证据见下方各节）\n");
    v
}

/// 冷启动完整报告（程序未运行时用）
pub fn collect_env() -> String {
    let mut s = String::new();
    s.push_str("================ Veyra 诊断报告（冷启动快照）================\n");
    s.push_str(&format!("生成时间: {}\n", now_str()));

    let adapters = veyra_adapter_info();
    let mut body = String::new();
    body.push_str(&collect_system());
    s.push_str(&verdict(&adapters, &body));
    s.push_str(&body);
    s.push_str(&section("进程与实例"));
    s.push_str(&collect_process());
    s.push_str(&section("虚拟网卡状态"));
    s.push_str(&collect_adapter());
    s.push_str(&section("注册表残留"));
    s.push_str(&collect_registry());
    s.push_str(&section("Wintun 驱动"));
    s.push_str(&collect_wintun_dll());
    s.push_str(&section("配置文件"));
    s.push_str(&format!(
        "config.json:\n{}\n\nconfig.bak:\n{}\n",
        tail(&app_dir().join("config.json"), 200),
        tail(&app_dir().join("config.bak"), 50)
    ));
    s.push_str(&section("日志（engine.log 最后 200 行）"));
    s.push_str(&tail(&app_dir().join("engine.log"), 200));
    s.push_str("\n\n");
    s.push_str(&format!("（报告结束，目录: {}）\n", app_dir().display()));
    s
}

/// 运行中导出：环境 + 引擎实时快照
pub fn collect_runtime(nets: &[(String, bool)], snaps: &[(String, Snapshot)]) -> String {
    let mut s = collect_env();
    s.push_str(&section("运行中的网络状态"));
    s.push_str(&format!("已保存网络数: {}\n", nets.len()));
    for (net, has_pass) in nets {
        s.push_str(&format!("  - {net}  有密码={has_pass}\n"));
    }
    s.push('\n');
    for (net, snap) in snaps {
        s.push_str(&format!("\n>>> 网络: {net}\n"));
        s.push_str(&format!("  running   = {}\n", snap.running));
        s.push_str(&format!("  my_vip    = {}\n", if snap.my_vip.is_empty() { "(空！)" } else { &snap.my_vip }));
        s.push_str(&format!("  my_device = {}\n", snap.my_device));
        s.push_str(&format!(
            "  adapter   = {}\n",
            if snap.adapter_name.is_empty() { "(未分配)" } else { &snap.adapter_name }
        ));
        s.push_str(&format!("  my_name   = {}\n", snap.my_name));
        s.push_str(&format!("  owner     = {}\n", snap.owner));
        s.push_str(&format!("  note      = {}\n", snap.note));
        s.push_str(&format!(
            "  err       = {}\n",
            snap.err.clone().unwrap_or_else(|| "(无)".into())
        ));
        s.push_str(&format!("  peers({}) :\n", snap.peers.len()));
        for p in &snap.peers {
            s.push_str(&format!(
                "    id={} vip={} name={} device={} rtt={:.1}ms direct={} owner={}\n",
                p.id, p.vip, p.name, p.device, p.rtt_ms, p.direct, p.owner
            ));
        }
    }
    s.push_str(&section("日志（engine.log 最后 200 行）"));
    s.push_str(&tail(&app_dir().join("engine.log"), 200));
    s.push_str("\n\n（报告结束）\n");
    s
}

/// 写出报告并提示用户；返回文件路径
pub fn save_and_show(body: &str, hwnd: HWND) -> PathBuf {
    let dir = app_dir();
    let _ = std::fs::create_dir_all(&dir);
    let ts = stamp_str();
    let path = dir.join(format!("diag-{ts}.txt"));
    let _ = std::fs::write(&path, body);

    // 同时放一份到桌面，方便发送
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let desk = PathBuf::from(profile).join("Desktop");
        if desk.is_dir() {
            let _ = std::fs::write(desk.join(format!("Veyra诊断-{ts}.txt")), body);
        }
    }

    let msg = format!(
        "诊断信息已生成：\n\n{}\n\n同时复制到了桌面（Veyra诊断-*.txt）。\n请把这个文件发回。\n\n现在要打开所在文件夹吗？",
        path.display()
    );
    unsafe {
        let r = MessageBoxW(
            hwnd,
            w(&msg).as_ptr(),
            w("Veyra 诊断").as_ptr(),
            MB_YESNO | MB_ICONINFORMATION,
        );
        if r == IDYES {
            let _ = std::process::Command::new("explorer.exe")
                .arg(format!("/select,{}", path.display()))
                .spawn();
        }
    }
    path
}
