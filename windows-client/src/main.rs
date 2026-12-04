#![windows_subsystem = "windows"]
//! Veyra Windows 客户端 —— 原生 Win32 界面（ListView / Button / Edit 均为系统控件）

mod diag;
mod engine;
mod identity_store;
mod protocol;
mod update;
mod wintun;

use engine::{Engine, Snapshot};
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::DataExchange::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::*;
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// LONG_PTR：64 位是 isize，32 位是 i32
#[cfg(target_pointer_width = "64")]
type LongPtr = isize;
#[cfg(target_pointer_width = "32")]
type LongPtr = i32;

/// 内置默认服务器地址。
///
/// 1.0.0 起**故意留空**：客户端不硬编码任何运营方的服务器。首次启动时
/// 「服务器设置」输入框为空，用户必须填写自己的地址（可自托管）。
/// 保存后写入 `%APPDATA%\Veyra\config.json`，无需重新编译。
///
/// 想给自己的用户一个默认值，改这一行即可。
const SUPERNODE: &str = "";

/// 示例地址，仅用于输入框提示与错误文案。
const SUPERNODE_EXAMPLE: &str = "vpn.example.com:7777";

// 控件 ID
const ID_NAME: usize = 1001;
const ID_RENAME: usize = 1002;
const ID_NET: usize = 1003;
const ID_PASS: usize = 1004;
const ID_JOIN: usize = 1005;
const ID_LEAVE: usize = 1006;
const ID_LIST: usize = 1007;
const ID_STATUS: usize = 1008;
const ID_LBL_DEV: usize = 1009;
// 右键菜单
const IDM_COPY: usize = 2001;
const IDM_PING: usize = 2002;
const IDM_KICK: usize = 2003;
const IDM_UNBAN: usize = 2004;

// ---- ListView 分组（需要 v6 清单）----
const LVM_INSERTGROUP_MSG: u32 = 0x1000 + 145;
const LVM_REMOVEALLGROUPS_MSG: u32 = 0x1000 + 160;
const LVM_ENABLEGROUPVIEW_MSG: u32 = 0x1000 + 157;
const LVGF_HEADER_C: u32 = 0x0000_0001;
const LVGF_GROUPID_C: u32 = 0x0000_0010;
const LVGF_ALIGN_C: u32 = 0x0000_0008;
const LVGA_HEADER_LEFT_C: u32 = 0x0000_0001;
const LVIF_GROUPID_C: u32 = 0x0000_0100;

const TIMER_ID: usize = 1;
const WM_TRAY: u32 = WM_APP + 1;
const IDM_SHOW: usize = 3001;
const IDM_AUTOSTART: usize = 3002;
const IDM_QUIT: usize = 3003;
const IDM_UPDATE: usize = 3004;
const IDM_DIAG: usize = 3005;
const IDM_SERVER: usize = 3006;
const TRAY_ID: u32 = 1;

unsafe fn tray_add(hwnd: HWND) {
    use windows_sys::Win32::UI::Shell::*;
    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ID;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_TRAY;
    let hinst = GetModuleHandleW(std::ptr::null());
    let mut ic = LoadIconW(hinst, 1 as usize as *const u16);
    if ic.is_null() {
        ic = LoadIconW(std::ptr::null_mut(), IDI_APPLICATION);
    }
    nid.hIcon = ic;
    let tip = w("Veyra 组网");
    for (i, c) in tip.iter().take(127).enumerate() {
        nid.szTip[i] = *c;
    }
    Shell_NotifyIconW(NIM_ADD, &nid);
}

unsafe fn tray_del(hwnd: HWND) {
    use windows_sys::Win32::UI::Shell::*;
    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ID;
    Shell_NotifyIconW(NIM_DELETE, &nid);
}

const RUN_KEY: &str = "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const TASK_NAME: &str = "Veyra";

/// 创建单实例互斥量（已存在时 GetLastError() == 183）
unsafe fn singleton_mutex() -> HANDLE {
    windows_sys::Win32::System::Threading::CreateMutexW(
        std::ptr::null_mut(),
        0,
        w("Local\\VeyraSingleton").as_ptr(),
    )
}

/// 当前进程是否已提权
pub unsafe fn is_elevated() -> bool {
    use windows_sys::Win32::Security::{
        GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    let mut token: HANDLE = std::ptr::null_mut();
    if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
        return false;
    }
    let mut elev: TOKEN_ELEVATION = std::mem::zeroed();
    let mut ret: u32 = 0;
    let ok = GetTokenInformation(
        token,
        TokenElevation,
        &mut elev as *mut _ as *mut core::ffi::c_void,
        std::mem::size_of::<TOKEN_ELEVATION>() as u32,
        &mut ret,
    );
    CloseHandle(token);
    ok != 0 && elev.TokenIsElevated != 0
}

/// 以管理员身份重新启动自己；返回 true 表示提权实例已启动（当前实例应退出）
unsafe fn relaunch_elevated(extra: &[String]) -> bool {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;

    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(_) => return false,
    };
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if !args.iter().any(|a| a == "--elevated") {
        args.push("--elevated".into());
    }
    for e in extra {
        if !args.iter().any(|a| a == e) {
            args.push(e.clone());
        }
    }
    let params = args
        .iter()
        .map(|a| {
            if a.contains(' ') {
                format!("\"{a}\"")
            } else {
                a.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ");

    let file = w(&exe.to_string_lossy());
    let params_w = w(&params);
    let r = ShellExecuteW(
        std::ptr::null_mut(),
        w("runas").as_ptr(),
        file.as_ptr(),
        params_w.as_ptr(),
        std::ptr::null(),
        SW_SHOWNORMAL,
    );
    (r as isize) > 32
}

/// 提权失败/被拒绝时的提示
unsafe fn warn_no_admin(hwnd: HWND, reason: &str) {
    let msg = format!(
        "{reason}\n\nVeyra 需要管理员权限才能创建虚拟网卡。\n\n         解决办法：\n         1. 关闭 Veyra 后，右键程序图标 → 「以管理员身份运行」\n         2. 或在弹窗提示时选择「是」\n\n         当前已以普通权限运行，界面可用但无法组网。"
    );
    MessageBoxW(
        hwnd,
        w(&msg).as_ptr(),
        w("Veyra 需要管理员权限").as_ptr(),
        MB_OK | MB_ICONWARNING,
    );
}

/// 无窗口执行命令，返回是否成功
fn run_silent(program: &str, args: &[&str]) -> bool {
    use std::os::windows::process::CommandExt;
    let mut c = std::process::Command::new(program);
    c.args(args);
    c.creation_flags(0x0800_0000);
    matches!(c.output(), Ok(o) if o.status.success())
}

fn exe_path_string() -> Option<String> {
    std::env::current_exe()
        .ok()
        .map(|p| p.to_string_lossy().to_string())
}

/// 注册/取消开机自启。
/// 优先用「计划任务 + 最高权限」——登录时静默以管理员身份启动，不会弹 UAC；
/// 若创建计划任务失败（例如当前不是管理员），退回注册表 Run 项（启动时会申请提权）。
fn sync_autostart(enabled: bool) {
    let exe = match exe_path_string() {
        Some(e) => e,
        None => return,
    };

    // 先清掉旧的两处注册，避免重复启动
    run_silent("reg", &["delete", RUN_KEY, "/v", "Veyra", "/f"]);
    run_silent("schtasks", &["/Delete", "/TN", TASK_NAME, "/F"]);

    if !enabled {
        return;
    }

    // 计划任务：登录时运行、最高权限
    let tr = format!("\"{exe}\" --autostart --elevated");
    let ok = run_silent(
        "schtasks",
        &[
            "/Create", "/TN", TASK_NAME, "/TR", &tr, "/SC", "ONLOGON", "/RL", "HIGHEST", "/F",
        ],
    );

    if !ok && !unsafe { is_elevated() } {
        // 兜底：注册表自启（登录时以普通权限启动，随后自己申请提权）
        let cmdline = format!("\"{exe}\" --autostart");
        run_silent(
            "reg",
            &["add", RUN_KEY, "/v", "Veyra", "/t", "REG_SZ", "/d", &cmdline, "/f"],
        );
    }
}

fn w(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

#[derive(Serialize, Deserialize, Clone)]
struct SavedNet {
    net: String,
    pass: String,
    /// 该网络固定的虚拟网卡名（避免断电后重排导致错位）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    adapter: Option<String>,
    /// 该网络固定的 UDP 端口
    #[serde(default, skip_serializing_if = "Option::is_none")]
    port: Option<u16>,
}

fn default_true() -> bool {
    true
}

/// 默认服务器（可在设置里改，改完写回配置文件）。
/// 1.0.0 起为空字符串，界面会要求用户先填写。
fn default_server() -> String {
    SUPERNODE.to_string()
}

#[derive(Serialize, Deserialize)]
struct Saved {
    device: String,
    name: String,
    /// 上次加入的网络（启动时自动重连）
    #[serde(default)]
    nets: Vec<SavedNet>,
    /// 开机自启
    #[serde(default = "default_true")]
    autostart: bool,
    /// 服务器地址（host:port），可在「服务器设置」里修改
    #[serde(default = "default_server")]
    server: String,
}

impl Default for Saved {
    fn default() -> Self {
        Self {
            device: String::new(),
            name: String::new(),
            nets: Vec::new(),
            autostart: true,
            server: default_server(),
        }
    }
}

fn cfg_path() -> PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".into());
    let dir = PathBuf::from(base).join("Veyra");
    let _ = std::fs::create_dir_all(&dir);
    dir.join("config.json")
}

fn load_saved() -> Saved {
    let mut s: Saved = std::fs::read_to_string(cfg_path())
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    // 设备码现在由 Ed25519 公钥派生，不再是随机字符串。
    // `Saved.device` 保留只为兼容旧配置文件与界面展示。
    let code = identity_store::load_or_create().device_code();
    if s.device != code {
        s.device = code;
    }
    if s.name.is_empty() {
        s.name = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "PC".into());
    }
    save(&s);
    s
}

fn save(s: &Saved) {
    if let Ok(t) = serde_json::to_string_pretty(s) {
        let _ = std::fs::write(cfg_path(), t);
    }
}

#[derive(Clone)]
struct Row {
    net: String,
    id: u32,
    device: String,
    vip: String,
    owner: bool,
    /// 是否黑名单条目
    banned: bool,
}

struct Ctx {
    saved: Saved,
    engines: Vec<(String, Engine)>,
    list: HWND,
    rows: Vec<Row>,
    last_render: String,
    /// 是否已提示过权限问题，避免反复弹窗
    warned_admin: bool,
}

impl Ctx {
    fn snapshot_all(&self) -> Vec<(String, Snapshot)> {
        self.engines
            .iter()
            .filter_map(|(n, e)| e.snap.lock().ok().map(|g| (n.clone(), g.clone())))
            .collect()
    }
}

/// 为某个网络分配固定网卡名与端口（首次分配后写回配置，之后永远复用）
fn alloc_slot(saved: &mut Saved, net: &str) -> (String, u16) {
    if let Some(sn) = saved.nets.iter().find(|n| n.net == net) {
        if let (Some(a), Some(p)) = (sn.adapter.clone(), sn.port) {
            return (a, p);
        }
    }
    let mut idx: u16 = 0;
    loop {
        let cand = format!("Veyra{idx}");
        let taken = saved
            .nets
            .iter()
            .any(|n| n.net != net && n.adapter.as_deref() == Some(cand.as_str()));
        if !taken || idx >= 15 {
            break;
        }
        idx += 1;
    }
    let adapter = format!("Veyra{idx}");
    let port = 7790 + idx;
    if let Some(sn) = saved.nets.iter_mut().find(|n| n.net == net) {
        sn.adapter = Some(adapter.clone());
        sn.port = Some(port);
    }
    save(saved);
    (adapter, port)
}

/// 唤起已在运行的实例窗口（第二次启动时不要静默退出）
unsafe fn activate_existing() -> bool {
    #[link(name = "user32")]
    extern "system" {
        fn FindWindowW(class: *const u16, title: *const u16) -> HWND;
    }
    let h = FindWindowW(w("VeyraMainWnd").as_ptr(), std::ptr::null());
    if h.is_null() {
        return false;
    }
    ShowWindow(h, SW_RESTORE);
    ShowWindow(h, SW_SHOW);
    SetForegroundWindow(h);
    true
}

fn get_text(h: HWND) -> String {
    unsafe {
        let mut buf = vec![0u16; 512];
        let n = GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32);
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }
}

fn set_text(h: HWND, s: &str) {
    unsafe {
        SetWindowTextW(h, w(s).as_ptr());
    }
}

unsafe fn make_font() -> HFONT {
    CreateFontW(
        -15,
        0,
        0,
        0,
        FW_NORMAL as i32,
        0,
        0,
        0,
        DEFAULT_CHARSET as u32,
        OUT_DEFAULT_PRECIS as u32,
        CLIP_DEFAULT_PRECIS as u32,
        CLEARTYPE_QUALITY as u32,
        DEFAULT_PITCH as u32,
        w("Microsoft YaHei").as_ptr(),
    )
}

unsafe fn set_font(h: HWND, f: HFONT) {
    SendMessageW(h, WM_SETFONT, f as usize, 1);
}

fn set_clipboard(s: &str) {
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return;
        }
        EmptyClipboard();
        let u: Vec<u16> = OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect();
        let bytes = u.len() * 2;
        let h = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if !h.is_null() {
            let p = GlobalLock(h) as *mut u16;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(u.as_ptr(), p, u.len());
                GlobalUnlock(h);
                SetClipboardData(13, h); // CF_UNICODETEXT
            }
        }
        CloseClipboard();
    }
}

unsafe fn add_column(lv: HWND, idx: i32, text: &str, width: i32) {
    let mut col: LVCOLUMNW = std::mem::zeroed();
    col.mask = LVCF_FMT | LVCF_WIDTH | LVCF_TEXT | LVCF_SUBITEM;
    col.fmt = LVCFMT_LEFT;
    col.cx = width;
    let mut t = w(text);
    col.pszText = t.as_mut_ptr();
    col.iSubItem = idx;
    SendMessageW(lv, LVM_INSERTCOLUMNW, idx as usize, &col as *const _ as isize);
}

/// 插入一个分组（每个网络一个）
unsafe fn insert_group(lv: HWND, gid: i32, text: &str) {
    let mut g: LVGROUP = std::mem::zeroed();
    g.cbSize = std::mem::size_of::<LVGROUP>() as u32;
    g.mask = LVGF_HEADER_C | LVGF_GROUPID_C | LVGF_ALIGN_C;
    let mut t = w(text);
    g.pszHeader = t.as_mut_ptr();
    g.cchHeader = (t.len() - 1) as i32;
    g.iGroupId = gid;
    g.uAlign = LVGA_HEADER_LEFT_C;
    SendMessageW(lv, LVM_INSERTGROUP_MSG, 0, &g as *const _ as isize);
}

unsafe fn add_row_g(lv: HWND, idx: i32, cells: &[&str], gid: i32) {
    let mut item: LVITEMW = std::mem::zeroed();
    item.mask = if gid > 0 { LVIF_TEXT | LVIF_GROUPID_C } else { LVIF_TEXT };
    item.iGroupId = gid;
    item.iItem = idx;
    item.iSubItem = 0;
    let mut t0 = w(cells.get(0).copied().unwrap_or(""));
    item.pszText = t0.as_mut_ptr();
    SendMessageW(lv, LVM_INSERTITEMW, 0, &item as *const _ as isize);
    for (i, c) in cells.iter().enumerate().skip(1) {
        let mut t = w(c);
        let mut sub: LVITEMW = std::mem::zeroed();
        sub.iSubItem = i as i32;
        sub.pszText = t.as_mut_ptr();
        SendMessageW(lv, LVM_SETITEMTEXTW, idx as usize, &sub as *const _ as isize);
    }
}

fn refresh(ctx: &mut Ctx) {
    let snaps = ctx.snapshot_all();

    let mut status = String::new();
    let mut new_rows: Vec<Row> = Vec::new();
    let mut render = String::new();
    // (分组标题, [(各列文本, 行数据)])
    let mut groups: Vec<(String, Vec<(Vec<String>, Row)>)> = Vec::new();

    if snaps.is_empty() {
        status.push_str("未加入网络 — 填写网络名和密码，点「创建 / 加入网络」");
    } else {
        for (net, s) in &snaps {
            let myip = if s.my_vip.is_empty() {
                "分配中…".to_string()
            } else {
                s.my_vip.clone()
            };
            status.push_str(&format!(
                "{} · 我的 IP {} {}{}    ",
                net,
                myip,
                if s.owner { "· 房主" } else { "" },
                s.err
                    .as_ref()
                    .map(|e| format!("· 错误：{e}"))
                    .unwrap_or_default()
            ));

            // 分组标题
            let mut head = format!("{}   ·   我的 IP {}   ·   {} 人在线", net, myip, s.peers.len());
            if s.owner {
                head.push_str("   ·   房主");
            }
            if !s.banned.is_empty() {
                head.push_str(&format!("   ·   黑名单 {} 个", s.banned.len()));
            }
            if let Some(e) = s.err.as_ref() {
                let short: String = e.chars().take(40).collect();
                head.push_str(&format!("   ·   ⚠ {short}"));
            }

            let mut items: Vec<(Vec<String>, Row)> = Vec::new();

            // 成员：按 IP 末位排序，自己标注「（我）」
            let mut plist: Vec<&engine::PeerView> = s.peers.iter().collect();
            plist.sort_by_key(|p| {
                p.vip
                    .rsplit('.')
                    .next()
                    .and_then(|x| x.parse::<u16>().ok())
                    .unwrap_or(999)
            });
            for p in plist {
                let rtt = if p.rtt_ms >= 0.0 {
                    format!("{:.0} ms", p.rtt_ms)
                } else {
                    "-".to_string()
                };
                let link = if p.direct { "直连" } else { "中继" };
                let role = if p.owner { "房主" } else { "成员" };
                let name = if p.device == s.my_device {
                    format!("{}（我）", p.name)
                } else {
                    p.name.clone()
                };
                render.push_str(&format!(
                    "{}|{}|{}|{}|{}|{}\n",
                    net, p.vip, p.name, p.device, p.owner, p.direct
                ));
                items.push((
                    vec![
                        name,
                        p.vip.clone(),
                        rtt,
                        link.to_string(),
                        p.device.clone(),
                        role.to_string(),
                    ],
                    Row {
                        net: net.clone(),
                        id: p.id,
                        device: p.device.clone(),
                        vip: p.vip.clone(),
                        owner: s.owner && !p.owner,
                        banned: false,
                    },
                ));
            }

            // 黑名单：排在组成员之后，右键可解除
            for dev in &s.banned {
                render.push_str(&format!("{}|banned|{}|||\n", net, dev));
                items.push((
                    vec![
                        "（已拉黑）".to_string(),
                        "-".to_string(),
                        "-".to_string(),
                        "-".to_string(),
                        dev.clone(),
                        "黑名单".to_string(),
                    ],
                    Row {
                        net: net.clone(),
                        id: 0,
                        device: dev.clone(),
                        vip: String::new(),
                        owner: false,
                        banned: true,
                    },
                ));
            }

            new_rows.extend(items.iter().map(|(_, r)| r.clone()));
            groups.push((head, items));
        }
    }

    unsafe {
        let st = GetDlgItem(get_main(), ID_STATUS as i32);
        if !st.is_null() {
            set_text(st, &status);
        }
    }

    // 引擎报了权限问题 → 提示一次
    if !ctx.warned_admin {
        if let Some((_, snap)) = snaps.iter().find(|(_, s)| {
            s.err
                .as_ref()
                .map(|e| e.contains("权限") || e.contains("管理员"))
                .unwrap_or(false)
        }) {
            let e = snap.err.clone().unwrap_or_default();
            ctx.warned_admin = true;
            set_text(
                unsafe { GetDlgItem(get_main(), ID_STATUS as i32) },
                &format!("{e}（请以管理员身份运行 Veyra）"),
            );
        }
    }

    if render == ctx.last_render {
        return;
    }
    ctx.last_render = render;
    ctx.rows = new_rows;

    let lv = ctx.list;
    unsafe {
        SendMessageW(lv, LVM_DELETEALLITEMS, 0, 0);
        SendMessageW(lv, LVM_REMOVEALLGROUPS_MSG, 0, 0);
        let mut gid: i32 = 1;
        for (head, items) in groups.iter() {
            insert_group(lv, gid, head);
            for (cells, _) in items.iter() {
                let refs: Vec<&str> = cells.iter().map(|c| c.as_str()).collect();
                let idx = SendMessageW(lv, LVM_GETITEMCOUNT, 0, 0) as i32;
                add_row_g(lv, idx, &refs, gid);
            }
            gid += 1;
        }
    }
}


// 主窗口句柄（单窗口程序，简单起见放全局）
static mut MAIN: HWND = std::ptr::null_mut();

// ===================== 服务器设置对话框 =====================
const ID_SET_EDIT: usize = 4001;
const ID_SET_SAVE: usize = 4002;
const ID_SET_RESET: usize = 4003;
const ID_SET_CANCEL: usize = 4004;

/// 校验 host:port
fn valid_server(s: &str) -> bool {
    let s = s.trim();
    let (host, port) = match s.rsplit_once(':') {
        Some(v) => v,
        None => return false,
    };
    if host.trim().is_empty() {
        return false;
    }
    matches!(port.parse::<u16>(), Ok(p) if p > 0)
}

unsafe extern "system" fn settings_wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_CREATE => {
            let font = make_font();
            let hinst = GetModuleHandleW(std::ptr::null());
            let lbl = CreateWindowExW(
                0, w("STATIC").as_ptr(), w("服务器地址（host:port）").as_ptr(),
                WS_CHILD | WS_VISIBLE, 16, 16, 300, 20, h, 0 as HMENU, hinst, std::ptr::null(),
            );
            set_font(lbl, font);
            let edit = CreateWindowExW(
                WS_EX_CLIENTEDGE, w("EDIT").as_ptr(), w("").as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL as u32,
                16, 40, 380, 26, h, ID_SET_EDIT as HMENU, hinst, std::ptr::null(),
            );
            set_font(edit, font);
            // 打开时把当前服务器地址填进输入框
            {
                let ctx = GetWindowLongPtrW(h, GWLP_USERDATA) as LongPtr as *mut Ctx;
                if !ctx.is_null() {
                    set_text(edit, &(*ctx).saved.server);
                }
            }
            let hint = CreateWindowExW(
                0, w("STATIC").as_ptr(),
                w("例：vpn.example.com:7777 或 192.0.2.10:7777；保存后断开重连生效").as_ptr(),
                WS_CHILD | WS_VISIBLE, 16, 70, 380, 34, h, 0 as HMENU, hinst, std::ptr::null(),
            );
            set_font(hint, font);
            // 没有内置默认值时，「恢复默认」无意义，不创建该按钮
            let items: Vec<(usize, &str, i32, i32)> = if SUPERNODE.is_empty() {
                vec![
                    (ID_SET_SAVE, "保存", 16, 90),
                    (ID_SET_CANCEL, "取消", 126, 90),
                ]
            } else {
                vec![
                    (ID_SET_SAVE, "保存", 16, 90),
                    (ID_SET_RESET, "恢复默认", 116, 100),
                    (ID_SET_CANCEL, "取消", 226, 90),
                ]
            };
            for (id, text, x, wide) in items {
                let b = CreateWindowExW(
                    0, w("BUTTON").as_ptr(), w(text).as_ptr(),
                    WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_PUSHBUTTON as u32,
                    x, 112, wide, 30, h, id as HMENU, hinst, std::ptr::null(),
                );
                set_font(b, font);
            }
            0
        }
        WM_COMMAND => {
            let id = wp & 0xffff;
            let ctx = GetWindowLongPtrW(h, GWLP_USERDATA) as LongPtr as *mut Ctx;
            let edit = GetDlgItem(h, ID_SET_EDIT as i32);
            match id {
                ID_SET_SAVE => {
                    let val = get_text(edit).trim().to_string();
                    if !valid_server(&val) {
                        MessageBoxW(
                            h,
                            w("地址格式不正确，应为 host:port，例如 1.2.3.4:7777").as_ptr(),
                            w("服务器设置").as_ptr(),
                            MB_OK | MB_ICONWARNING,
                        );
                        return 0;
                    }
                    if !ctx.is_null() {
                        (*ctx).saved.server = val.clone();
                        save(&(*ctx).saved);
                    }
                    MessageBoxW(
                        h,
                        w(&format!("已保存为 {}\n\n请断开连接后重新连接，新服务器才会生效。", val)).as_ptr(),
                        w("服务器设置").as_ptr(),
                        MB_OK | MB_ICONINFORMATION,
                    );
                    DestroyWindow(h);
                }
                ID_SET_RESET => set_text(edit, SUPERNODE),
                ID_SET_CANCEL => {
                    DestroyWindow(h);
                }
                _ => {}
            }
            0
        }
        WM_CLOSE => {
            DestroyWindow(h);
            0
        }
        _ => DefWindowProcW(h, msg, wp, lp),
    }
}

unsafe fn open_server_dialog(parent: HWND, ctx: *mut Ctx) {
    let hinst = GetModuleHandleW(std::ptr::null());
    let cls = w("VeyraSettingsWnd");
    let mut wc: WNDCLASSW = std::mem::zeroed();
    wc.lpfnWndProc = Some(settings_wndproc);
    wc.hInstance = hinst;
    wc.lpszClassName = cls.as_ptr();
    wc.hbrBackground = (COLOR_WINDOW + 1) as HBRUSH;
    wc.hCursor = LoadCursorW(0 as HINSTANCE, IDC_ARROW);
    RegisterClassW(&wc);
    let mut rc: RECT = std::mem::zeroed();
    GetWindowRect(parent, &mut rc);
    let (wd, ht) = (420i32, 170i32);
    let x = rc.left + ((rc.right - rc.left) - wd) / 2;
    let y = rc.top + ((rc.bottom - rc.top) - ht) / 2;
    let h = CreateWindowExW(
        WS_EX_DLGMODALFRAME,
        cls.as_ptr(),
        w("服务器设置").as_ptr(),
        WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_VISIBLE,
        x, y, wd, ht,
        parent,
        0 as HMENU,
        hinst,
        std::ptr::null(),
    );
    if h.is_null() {
        return;
    }
    SetWindowLongPtrW(h, GWLP_USERDATA, ctx as LongPtr);
    if !ctx.is_null() {
        let edit = GetDlgItem(h, ID_SET_EDIT as i32);
        if !edit.is_null() {
            set_text(edit, &(*ctx).saved.server);
        }
    }
    SetForegroundWindow(h);
}

unsafe fn get_main() -> HWND {
    MAIN
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_CREATE => {
                MAIN = hwnd;
                let hinst = GetModuleHandleW(std::ptr::null());
                let mut icc: INITCOMMONCONTROLSEX = std::mem::zeroed();
                icc.dwSize = std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32;
                icc.dwICC = ICC_LISTVIEW_CLASSES;
                InitCommonControlsEx(&icc);

                let font = make_font();

                // 设备码 / 名字
                let lbl = CreateWindowExW(
                    0,
                    w("STATIC").as_ptr(),
                    w("设备码：").as_ptr(),
                    WS_CHILD | WS_VISIBLE,
                    12,
                    12,
                    420,
                    20,
                    hwnd,
                    ID_LBL_DEV as HMENU,
                    hinst,
                    std::ptr::null(),
                );
                set_font(lbl, font);

                let name_edit = CreateWindowExW(
                    WS_EX_CLIENTEDGE,
                    w("EDIT").as_ptr(),
                    w("").as_ptr(),
                    WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL as u32,
                    520,
                    8,
                    150,
                    24,
                    hwnd,
                    ID_NAME as HMENU,
                    hinst,
                    std::ptr::null(),
                );
                set_font(name_edit, font);
                let rn = CreateWindowExW(
                    0,
                    w("BUTTON").as_ptr(),
                    w("改名").as_ptr(),
                    WS_CHILD | WS_VISIBLE | BS_PUSHBUTTON as u32,
                    676,
                    8,
                    60,
                    24,
                    hwnd,
                    ID_RENAME as HMENU,
                    hinst,
                    std::ptr::null(),
                );
                set_font(rn, font);

                // 加入区
                let lnet = CreateWindowExW(
                    0, w("STATIC").as_ptr(), w("网络名").as_ptr(),
                    WS_CHILD | WS_VISIBLE, 12, 48, 50, 20, hwnd, 0 as HMENU, hinst, std::ptr::null(),
                );
                set_font(lnet, font);
                let net = CreateWindowExW(
                    WS_EX_CLIENTEDGE, w("EDIT").as_ptr(), w("").as_ptr(),
                    WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL as u32,
                    66, 44, 150, 24, hwnd, ID_NET as HMENU, hinst, std::ptr::null(),
                );
                set_font(net, font);
                let lpw = CreateWindowExW(
                    0, w("STATIC").as_ptr(), w("密码").as_ptr(),
                    WS_CHILD | WS_VISIBLE, 228, 48, 40, 20, hwnd, 0 as HMENU, hinst, std::ptr::null(),
                );
                set_font(lpw, font);
                let pass = CreateWindowExW(
                    WS_EX_CLIENTEDGE, w("EDIT").as_ptr(), w("").as_ptr(),
                    WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL as u32 | ES_PASSWORD as u32,
                    270, 44, 150, 24, hwnd, ID_PASS as HMENU, hinst, std::ptr::null(),
                );
                set_font(pass, font);
                let join = CreateWindowExW(
                    0, w("BUTTON").as_ptr(), w("创建 / 加入网络").as_ptr(),
                    WS_CHILD | WS_VISIBLE | BS_PUSHBUTTON as u32,
                    430, 43, 140, 26, hwnd, ID_JOIN as HMENU, hinst, std::ptr::null(),
                );
                set_font(join, font);
                let leave = CreateWindowExW(
                    0, w("BUTTON").as_ptr(), w("全部断开").as_ptr(),
                    WS_CHILD | WS_VISIBLE | BS_PUSHBUTTON as u32,
                    578, 43, 90, 26, hwnd, ID_LEAVE as HMENU, hinst, std::ptr::null(),
                );
                set_font(leave, font);

                // 列表
                let lv = CreateWindowExW(
                    WS_EX_CLIENTEDGE,
                    w("SysListView32").as_ptr(),
                    w("").as_ptr(),
                    WS_CHILD | WS_VISIBLE | LVS_REPORT as u32 | LVS_SINGLESEL as u32 | LVS_SHOWSELALWAYS as u32,
                    12, 80, 724, 320, hwnd, ID_LIST as HMENU, hinst, std::ptr::null(),
                );
                set_font(lv, font);
                SendMessageW(lv, LVM_SETEXTENDEDLISTVIEWSTYLE, 0, LVS_EX_FULLROWSELECT as isize | LVS_EX_GRIDLINES as isize);
                add_column(lv, 0, "名字", 170);
                add_column(lv, 1, "虚拟 IP", 110);
                add_column(lv, 2, "延迟", 80);
                add_column(lv, 3, "链路", 60);
                add_column(lv, 4, "设备码", 140);
                add_column(lv, 5, "身份", 70);
                // 开启分组视图：每个网络一个可折叠区块
                SendMessageW(lv, LVM_ENABLEGROUPVIEW_MSG, 1, 0);
                let ctx = Box::into_raw(Box::new(Ctx {
                    saved: load_saved(),
                    engines: Vec::new(),
                    list: lv,
                    rows: Vec::new(),
                    last_render: String::new(),
                    warned_admin: false,
                }));
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, ctx as LongPtr);
                sync_identity(&*ctx);
                SetTimer(hwnd, TIMER_ID, 400, None);
                0
            }
            WM_TIMER if wp == TIMER_ID => {
                let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as LongPtr as *mut Ctx;
                if !p.is_null() {
                    refresh(&mut *p);
                }
                0
            }
            WM_SIZE => {
                let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as LongPtr as *mut Ctx;
                if wp == SIZE_MINIMIZED as usize {
                    // 最小化 = 收进托盘
                    tray_add(hwnd);
                    ShowWindow(hwnd, SW_HIDE);
                    return 0;
                }
                if !p.is_null() {
                    let mut r: RECT = std::mem::zeroed();
                    GetClientRect(hwnd, &mut r);
                    let cw = r.right - r.left;
                    let ch = r.bottom - r.top;
                    MoveWindow((*p).list, 12, 80, cw - 24, ch - 80 - 34, 1);
                }
                0
            }
            WM_COMMAND => {
                let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as LongPtr as *mut Ctx;
                if p.is_null() {
                    return DefWindowProcW(hwnd, msg, wp, lp);
                }
                let ctx = &mut *p;
                let id = wp & 0xFFFF;
                match id {
                    ID_JOIN => {
                        let net = get_text(GetDlgItem(hwnd, ID_NET as i32));
                        let pass = get_text(GetDlgItem(hwnd, ID_PASS as i32));
                        // 未提权：先记住这个网络，再申请管理员权限重启
                        if !is_elevated() && !net.trim().is_empty() && !pass.is_empty() {
                            let n = net.trim().to_string();
                            if !ctx.saved.nets.iter().any(|x| x.net == n) {
                                ctx.saved.nets.push(SavedNet { net: n, pass: pass.clone(), adapter: None, port: None });
                                save(&ctx.saved);
                            }
                            if relaunch_elevated(&[]) {
                                SendMessageW(hwnd, WM_CLOSE, 0, 0);
                                return 0;
                            }
                            warn_no_admin(
                                hwnd,
                                "需要管理员权限才能创建虚拟网卡，但提权被拒绝或失败。",
                            );
                            return 0;
                        }
                        if net.trim().is_empty() || pass.is_empty() {
                            MessageBoxW(hwnd, w("请填写网络名和密码").as_ptr(), w("Veyra").as_ptr(), MB_OK | MB_ICONINFORMATION);
                        } else if ctx.saved.server.trim().is_empty() {
                            // 没有内置服务器，必须先配置，否则会连到空地址
                            MessageBoxW(
                                hwnd,
                                w(&format!(
                                    "还没有设置服务器地址。\n\n请点「服务器设置」填写你自己的服务器（例如 {}）。\nVeyra 1.0.0 不内置任何官方服务器，服务端完全可自托管。",
                                    SUPERNODE_EXAMPLE
                                ))
                                .as_ptr(),
                                w("请先设置服务器").as_ptr(),
                                MB_OK | MB_ICONINFORMATION,
                            );
                        } else if !valid_server(&ctx.saved.server) {
                            MessageBoxW(
                                hwnd,
                                w("已保存的服务器地址格式不正确，请重新设置。").as_ptr(),
                                w("请先设置服务器").as_ptr(),
                                MB_OK | MB_ICONWARNING,
                            );
                        } else if ctx.engines.iter().any(|(n, _)| n == net.trim()) {
                            MessageBoxW(hwnd, w("这个网络已经在列了").as_ptr(), w("Veyra").as_ptr(), MB_OK | MB_ICONINFORMATION);
                        } else {
                            let ctx_last_pass = pass.clone();
                            let mut idx = 0usize;
                            while ctx.engines.iter().any(|(_, e)| e.snap.lock().map(|s| s.net == format!("__{idx}")).unwrap_or(false)) {
                                idx += 1;
                            }
                            let (adapter, port) = alloc_slot(&mut ctx.saved, net.trim());
                            let e = Engine::start(engine::Start {
                                net: net.trim().to_string(),
                                password: pass,
                                supernode: ctx.saved.server.clone(),
                                device: ctx.saved.device.clone(),
                                name: ctx.saved.name.clone(),
                                adapter,
                                port,
                            });
                            ctx.engines.push((net.trim().to_string(), e));
                            // 记住这个网络，下次启动自动连
                            let n = net.trim().to_string();
                            if !ctx.saved.nets.iter().any(|x| x.net == n) {
                                ctx.saved.nets.push(SavedNet { net: n, pass: ctx_last_pass.clone(), adapter: None, port: None });
                                save(&ctx.saved);
                            }
                            set_text(GetDlgItem(hwnd, ID_PASS as i32), "");
                            ctx.last_render.clear();
                        }
                    }
                    ID_LEAVE => {
                        for (_, e) in ctx.engines.iter() {
                            e.stop();
                        }
                        ctx.engines.clear();
                        ctx.last_render.clear();
                    }
                    ID_RENAME => {
                        let n = get_text(GetDlgItem(hwnd, ID_NAME as i32));
                        if !n.trim().is_empty() {
                            ctx.saved.name = n.trim().to_string();
                            save(&ctx.saved);
                            for (_, e) in ctx.engines.iter() {
                                e.rename(ctx.saved.name.clone());
                            }
                            sync_identity(ctx);
                        }
                    }
                    _ => {}
                }
                0
            }
            WM_NOTIFY => {
                let hdr = lp as *const NMHDR;
                if !hdr.is_null() && (*hdr).code == NM_RCLICK && (*hdr).idFrom == ID_LIST {
                    let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as LongPtr as *mut Ctx;
                    if p.is_null() {
                        return 0;
                    }
                    let ctx = &mut *p;
                    let mut it: LVHITTESTINFO = std::mem::zeroed();
                    GetCursorPos(&mut it.pt);
                    ScreenToClient(ctx.list, &mut it.pt);
                    let idx = SendMessageW(ctx.list, LVM_HITTEST, 0, &mut it as *mut _ as isize) as i32;
                    if idx >= 0 && (idx as usize) < ctx.rows.len() {
                        let menu = CreatePopupMenu();
                        let row = ctx.rows[idx as usize].clone();
                        if row.banned {
                            AppendMenuW(menu, MF_STRING, IDM_UNBAN, w("解除黑名单").as_ptr());
                        } else {
                            AppendMenuW(menu, MF_STRING, IDM_COPY, w("复制虚拟 IP").as_ptr());
                            AppendMenuW(menu, MF_STRING, IDM_PING, w("测延迟（Veyra 内网）").as_ptr());
                            if row.owner {
                                AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
                                AppendMenuW(menu, MF_STRING, IDM_KICK, w("踢出网络 + 加入黑名单").as_ptr());
                            }
                        }
                        let mut pt: POINT = std::mem::zeroed();
                        GetCursorPos(&mut pt);
                        let cmd = TrackPopupMenu(
                            menu,
                            TPM_RETURNCMD | TPM_LEFTALIGN | TPM_TOPALIGN,
                            pt.x, pt.y, 0, hwnd, std::ptr::null(),
                        ) as usize;
                        DestroyMenu(menu);
                        match cmd {
                            IDM_COPY => set_clipboard(&row.vip),
                            IDM_PING => {
                                for (n, e) in ctx.engines.iter() {
                                    if n == &row.net {
                                        e.ping(row.id);
                                    }
                                }
                                let st = GetDlgItem(get_main(), ID_STATUS as i32);
                                set_text(
                                    st,
                                    &format!(
                                        "正在测试到 {} 的延迟…（Veyra 内网协议测延迟，不调用系统 ping；结果显示在「延迟」列）",
                                        row.vip
                                    ),
                                );
                            }
                            IDM_KICK => {
                                for (n, e) in ctx.engines.iter() {
                                    if n == &row.net {
                                        e.kick(row.device.clone());
                                    }
                                }
                            }
                            IDM_UNBAN => {
                                for (n, e) in ctx.engines.iter() {
                                    if n == &row.net {
                                        e.unban(row.device.clone());
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                0
            }
            WM_CLOSE => {
                // 保存状态（网络列表在加入时已保存，这里再落一次盘）
                let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as LongPtr as *mut Ctx;
                if !p.is_null() {
                    save(&(*p).saved);
                }
                tray_del(hwnd);
                DestroyWindow(hwnd);
                0
            }
            WM_TRAY => {
                let ev = lp as u32;
                if ev == WM_LBUTTONDBLCLK || ev == WM_LBUTTONUP {
                    ShowWindow(hwnd, SW_SHOW);
                    ShowWindow(hwnd, SW_RESTORE);
                    SetForegroundWindow(hwnd);
                } else if ev == WM_RBUTTONUP {
                    let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as LongPtr as *mut Ctx;
                    let menu = CreatePopupMenu();
                    AppendMenuW(menu, MF_STRING, IDM_SHOW, w("显示主界面").as_ptr());
                    AppendMenuW(menu, MF_STRING, IDM_UPDATE, w("检查更新").as_ptr());
                    AppendMenuW(menu, MF_STRING, IDM_SERVER, w("服务器设置…").as_ptr());
                    AppendMenuW(menu, MF_STRING, IDM_DIAG, w("导出诊断信息").as_ptr());
                    let flag = if !p.is_null() && (*p).saved.autostart { MF_CHECKED } else { MF_UNCHECKED };
                    AppendMenuW(menu, MF_STRING | flag, IDM_AUTOSTART, w("开机自启").as_ptr());
                    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
                    AppendMenuW(menu, MF_STRING, IDM_QUIT, w("退出").as_ptr());
                    let mut pt: POINT = std::mem::zeroed();
                    GetCursorPos(&mut pt);
                    SetForegroundWindow(hwnd);
                    let cmd = TrackPopupMenu(
                        menu,
                        TPM_RETURNCMD | TPM_LEFTALIGN | TPM_TOPALIGN,
                        pt.x, pt.y, 0, hwnd, std::ptr::null(),
                    ) as usize;
                    DestroyMenu(menu);
                    match cmd {
                        IDM_SHOW => {
                            ShowWindow(hwnd, SW_SHOW);
                            ShowWindow(hwnd, SW_RESTORE);
                            SetForegroundWindow(hwnd);
                        }
                        IDM_AUTOSTART => {
                            if !p.is_null() {
                                let on = !(*p).saved.autostart;
                                (*p).saved.autostart = on;
                                save(&(*p).saved);
                                sync_autostart(on);
                            }
                        }
                        IDM_UPDATE => {
                            std::thread::spawn(|| update::check_and_update(true));
                        }
                        IDM_SERVER => {
                            open_server_dialog(hwnd, p);
                        }
                        IDM_DIAG => {
                            // 导出实时状态（含引擎快照与日志）
                            let (nets, snaps) = if p.is_null() {
                                (Vec::new(), Vec::new())
                            } else {
                                let c = &*p;
                                let nets = c
                                    .saved
                                    .nets
                                    .iter()
                                    .map(|n| (n.net.clone(), !n.pass.is_empty()))
                                    .collect::<Vec<_>>();
                                (nets, c.snapshot_all())
                            };
                            let hwnd2 = hwnd as isize;
                            std::thread::spawn(move || {
                                let body = diag::collect_runtime(&nets, &snaps);
                                diag::save_and_show(&body, hwnd2 as HWND);
                            });
                        }
                        IDM_QUIT => {
                            SendMessageW(hwnd, WM_CLOSE, 0, 0);
                        }
                        _ => {}
                    }
                }
                0
            }
            WM_DESTROY => {
                KillTimer(hwnd, TIMER_ID);
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

unsafe fn sync_identity(ctx: &Ctx) {
    let hwnd = get_main();
    if hwnd.is_null() {
        return;
    }
    let l = GetDlgItem(hwnd, ID_LBL_DEV as i32);
    set_text(l, &format!("设备码：{}", ctx.saved.device));
    let e = GetDlgItem(hwnd, ID_NAME as i32);
    if get_text(e).is_empty() {
        set_text(e, &ctx.saved.name);
    }
}

fn parse_joins() -> Vec<(String, String)> {
    let a: Vec<String> = std::env::args().collect();
    let mut out = Vec::new();
    let mut i = 1;
    while i < a.len() {
        if a[i] == "--join" && i + 1 < a.len() {
            if let Some((n, p)) = a[i + 1].split_once(':') {
                out.push((n.to_string(), p.to_string()));
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    out
}

/// 启动后自动加入（自动化测试用）
unsafe fn auto_join(hwnd: HWND) {
    let mut joins = parse_joins();
    let p0 = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as LongPtr as *mut Ctx;
    if !p0.is_null() {
        for n in &(*p0).saved.nets {
            if !joins.iter().any(|(a, _)| a == &n.net) {
                joins.push((n.net.clone(), n.pass.clone()));
            }
        }
    }
    if joins.is_empty() {
        return;
    }
    let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as LongPtr as *mut Ctx;
    if p.is_null() {
        return;
    }
    let ctx = &mut *p;
    for (net, pass) in joins {
        let (adapter, port) = alloc_slot(&mut ctx.saved, &net);
        let e = Engine::start(engine::Start {
            net: net.clone(),
            password: pass,
            supernode: ctx.saved.server.clone(),
            device: ctx.saved.device.clone(),
            name: ctx.saved.name.clone(),
            adapter,
            port,
        });
        ctx.engines.push((net, e));
    }
    ctx.last_render.clear();
}

fn main() {
    unsafe {
        let hinst = GetModuleHandleW(std::ptr::null());
        let mut icc: INITCOMMONCONTROLSEX = std::mem::zeroed();
        icc.dwSize = std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32;
        icc.dwICC = ICC_LISTVIEW_CLASSES;
        InitCommonControlsEx(&icc);

        let cname = w("VeyraMainWnd");
        let mut wc: WNDCLASSW = std::mem::zeroed();
        wc.lpfnWndProc = Some(wndproc);
        wc.hInstance = hinst;
        wc.lpszClassName = cname.as_ptr();
        wc.hCursor = LoadCursorW(std::ptr::null_mut(), IDC_ARROW);
        let app_icon = LoadIconW(hinst, 1 as usize as *const u16);
        if !app_icon.is_null() {
            wc.hIcon = app_icon;
        }
        wc.hbrBackground = (COLOR_WINDOW + 1) as HBRUSH;
        RegisterClassW(&wc);

        let args: Vec<String> = std::env::args().collect();

        // 诊断模式：抓一份完整快照后退出（不建网卡、不改任何状态）
        if args.iter().any(|a| a == "--diag") {
            let body = diag::collect_env();
            diag::save_and_show(&body, std::ptr::null_mut());
            return;
        }

        // 单实例：避免开机自启与手动启动同时拉起两份
        let mutex = singleton_mutex();
        if mutex.is_null() || GetLastError() == 183 {
            // ERROR_ALREADY_EXISTS：已有实例在运行 —— 把它唤到前台，而不是静默退出
            if !activate_existing() {
                std::thread::sleep(std::time::Duration::from_millis(1200));
                activate_existing();
            }
            return;
        }

        // 跨版本防护：旧版本实例没有互斥量。
        // 这里用 FindWindowW 探测已存在的主窗口（不枚举进程，避免被杀软沙箱判为"枚举进程"）。
        if activate_existing() {
            MessageBoxW(
                std::ptr::null_mut(),
                w("Veyra 已经在运行，已把它的窗口切到前台。\n\n如果看不到窗口，请在任务管理器结束 veyra-win.exe 后再打开（两个实例会抢占同一张虚拟网卡）。").as_ptr(),
                w("Veyra 已在运行").as_ptr(),
                MB_OK | MB_ICONINFORMATION,
            );
            return;
        }

        let autostart = args.iter().any(|a| a == "--autostart");
        let tried_elevate = args.iter().any(|a| a == "--elevated");
        let has_join_arg = args.iter().any(|a| a == "--join");

        // 需要管理员权限的场景：自动重连已保存的网络 / 命令行指定加入
        let saved_pre = load_saved();
        let need_admin = has_join_arg || !saved_pre.nets.is_empty();

        if need_admin && !tried_elevate && !is_elevated() {
            // 申请管理员权限重启；成功则本实例退出
            if relaunch_elevated(&[]) {
                return;
            }
            // 申请不到 → 弹警告，继续以普通权限运行（界面可用，但不能组网）
            let msg = "Veyra 需要管理员权限才能创建虚拟网卡，但提权请求被拒绝或失败。\n\n                       请关闭后右键程序 →「以管理员身份运行」。\n                       如果是从开机自启启动的，请在托盘菜单里关闭再重新打开「开机自启」以重新登记权限。";
            MessageBoxW(
                std::ptr::null_mut(),
                w(msg).as_ptr(),
                w("Veyra 无法组网").as_ptr(),
                MB_OK | MB_ICONWARNING,
            );
        }

        let style = if autostart { WS_OVERLAPPEDWINDOW } else { WS_OVERLAPPEDWINDOW | WS_VISIBLE };
        let hwnd = CreateWindowExW(
            0,
            cname.as_ptr(),
            w("Veyra").as_ptr(),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            770,
            500,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return;
        }
        if autostart {
            // 开机自启：不显示窗口，直接进托盘
            tray_add(hwnd);
        } else {
            ShowWindow(hwnd, SW_SHOW);
            UpdateWindow(hwnd);
        }
        // 按配置同步开机自启项
        {
            let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as LongPtr as *mut Ctx;
            if !p.is_null() {
                let on = (*p).saved.autostart;
                sync_autostart(on);
            }
        }
        auto_join(hwnd);
        // 开机 10 秒后检查一次新版本（有则询问是否更新）
        update::spawn_background_check(10);

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}