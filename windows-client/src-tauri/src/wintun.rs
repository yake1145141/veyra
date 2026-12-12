//! Wintun 动态绑定（L3/TUN）。把 wintun.dll 放到 exe 同目录。
//!
//! 只用 kernel32 的动态加载，避免引入额外 crate。

use std::ffi::c_void;
use crate::engine::log_line;

macro_rules! api {
    ($lib:expr, $name:literal, $ty:ty) => {{
        let p = unsafe { GetProcAddress($lib, concat!($name, "\0").as_ptr()) };
        if p.is_null() {
            return Err(anyhow::anyhow!("wintun.dll 缺少导出 {}", $name));
        }
        unsafe { std::mem::transmute::<*mut c_void, $ty>(p) }
    }};
}

/// 可选导出：存在就取，不存在返回 None。
///
/// WintunDeleteAdapter 是较新版本才有的导出。旧版（或第三方随包带的）
/// wintun.dll 没有它，硬性要求会导致「缺少导出 WintunDeleteAdapter」直接失败，
/// 而它只用于「适配器被占用时删掉重建」这一条降级路径。
macro_rules! opt_api {
    ($lib:expr, $name:literal, $ty:ty) => {{
        let p = unsafe { GetProcAddress($lib, concat!($name, "\0").as_ptr()) };
        if p.is_null() {
            None
        } else {
            Some(unsafe { std::mem::transmute::<*mut c_void, $ty>(p) })
        }
    }};
}

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryW(name: *const u16) -> *mut c_void;
    fn GetProcAddress(m: *mut c_void, name: *const u8) -> *mut c_void;
    fn WaitForSingleObject(h: *mut c_void, ms: u32) -> u32;
    fn ResetEvent(h: *mut c_void) -> i32;
    fn GetLastError() -> u32;
}

const WAIT_OBJECT_0: u32 = 0;
const WAIT_FAILED: u32 = 0xFFFF_FFFF;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

type FnOpen = unsafe extern "C" fn(*const u16) -> *mut c_void;
type FnCreate = unsafe extern "C" fn(*const u16, *const u16, *const c_void) -> *mut c_void;
type FnClose = unsafe extern "C" fn(*mut c_void);
type FnDelete = unsafe extern "C" fn(*mut c_void) -> i32;
type FnStart = unsafe extern "C" fn(*mut c_void, u32) -> *mut c_void;
type FnEnd = unsafe extern "C" fn(*mut c_void);
type FnEvent = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
type FnRecv = unsafe extern "C" fn(*mut c_void, *mut u32) -> *mut u8;
type FnRelease = unsafe extern "C" fn(*mut c_void, *const u8);
type FnAlloc = unsafe extern "C" fn(*mut c_void, u32) -> *mut u8;
type FnSend = unsafe extern "C" fn(*mut c_void, *const u8);

pub struct Wintun {
    adapter: *mut c_void,
    session: *mut c_void,
    event: *mut c_void,
    f_recv: FnRecv,
    f_release: FnRelease,
    f_alloc: FnAlloc,
    f_send: FnSend,
    f_close: FnClose,
    f_end: FnEnd,
}

unsafe impl Send for Wintun {}
unsafe impl Sync for Wintun {}

/// Win32 错误码 → 人话
fn winerr(code: u32) -> &'static str {
match code {
    2 => "文件未找到",
    5 => "拒绝访问（需要管理员权限）",
    87 => "参数不正确",
    183 => "已存在（网卡可能被另一个进程占用）",
    1060 => "指定的服务不存在（Wintun 驱动未安装）",
    1058 => "服务已被禁用",
    1077 => "Wintun 驱动服务本次开机从未启动（断电后常见）",
    1168 => "元素不存在（网卡可能已被系统删除）",
    31 => "设备未就绪（驱动未加载完成）",
    1450 => "系统资源不足",
    _ => "",
}
}

/// 确保 Wintun 内核驱动服务处于运行状态（断电后经常是 STOPPED）
fn ensure_driver() -> String {
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
use std::os::windows::process::CommandExt;
let mut out = String::new();
for step in [vec!["start", "wintun"], vec!["query", "wintun"]] {
    let mut c = std::process::Command::new("sc");
    c.args(&step);
    c.creation_flags(CREATE_NO_WINDOW);
    if let Ok(o) = c.output() {
        let t = String::from_utf8_lossy(&o.stdout).replace(['\r', '\n'], " ");
        let t = t.trim().to_string();
        if !t.is_empty() {
            out.push_str(&format!("[sc {}] {} ", step[0], t));
        }
    }
    std::thread::sleep(std::time::Duration::from_millis(300));
}
out
}

/// 加载 wintun.dll：先找 exe 同目录，再找系统目录
fn load_dll() -> anyhow::Result<windows_sys::Win32::Foundation::HMODULE> {
let mut tried: Vec<String> = Vec::new();
if let Ok(exe) = std::env::current_exe() {
    if let Some(dir) = exe.parent() {
        let p = dir.join("wintun.dll");
        tried.push(p.display().to_string());
        let wide_p = wide(&p.to_string_lossy());
        let lib = unsafe { LoadLibraryW(wide_p.as_ptr()) };
        if !lib.is_null() {
            // 校验核心导出，避免加载到同名的旧版/第三方 wintun.dll
            let ok = !unsafe { GetProcAddress(lib, b"WintunCreateAdapter\0".as_ptr()) }
                .is_null()
                && !unsafe { GetProcAddress(lib, b"WintunStartSession\0".as_ptr()) }.is_null();
            if ok {
                log_line(&format!("[wintun] 已加载 {}", p.display()));
                return Ok(lib);
            }
            tried.push(format!("{}（缺少核心导出，已跳过）", p.display()));
        }
    }
}
let lib = unsafe { LoadLibraryW(wide("wintun.dll").as_ptr()) };
if !lib.is_null() {
    return Ok(lib);
}
anyhow::bail!(
    "加载 wintun.dll 失败（错误码 {}）。已尝试：{}；系统目录也没有。请重新安装 Veyra，或把 wintun.dll 放到 exe 同目录。",
    unsafe { GetLastError() },
    tried.join("、")
)
}

impl Wintun {
    pub fn create(name: &str) -> anyhow::Result<Self> {
        let lib = load_dll()?;
        let f_create: FnCreate = api!(lib, "WintunCreateAdapter", FnCreate);
        let f_open: FnOpen = api!(lib, "WintunOpenAdapter", FnOpen);
        let f_close: FnClose = api!(lib, "WintunCloseAdapter", FnClose);
        let f_start: FnStart = api!(lib, "WintunStartSession", FnStart);
        let f_end: FnEnd = api!(lib, "WintunEndSession", FnEnd);
        let f_event: FnEvent = api!(lib, "WintunGetReadWaitEvent", FnEvent);
        let f_recv: FnRecv = api!(lib, "WintunReceivePacket", FnRecv);
        let f_release: FnRelease = api!(lib, "WintunReleaseReceivePacket", FnRelease);
        let f_alloc: FnAlloc = api!(lib, "WintunAllocateSendPacket", FnAlloc);
        let f_send: FnSend = api!(lib, "WintunSendPacket", FnSend);

        let n = wide(name);
        let t = wide("veyra");

        // ---- 步骤 1：优先复用已存在的同名网卡（断电残留场景），再退化为新建 ----
        let mut adapter = unsafe { f_open(n.as_ptr()) };
        if !adapter.is_null() {
            log_line(&format!("网卡 {name} 已存在，直接复用"));
        } else {
            adapter = unsafe { f_create(n.as_ptr(), t.as_ptr(), std::ptr::null()) };
        }

        // ---- 步骤 2：失败则拉起驱动服务并重试（断电后驱动常为 STOPPED/1077）----
        if adapter.is_null() {
            let code = unsafe { GetLastError() };
            log_line(&format!("首次创建网卡 {name} 失败：错误码 {code} {}", winerr(code)));
            for attempt in 1..=3u32 {
                let dlog = ensure_driver();
                log_line(&format!("第 {attempt} 次尝试：启动 Wintun 驱动 {dlog}"));
                std::thread::sleep(std::time::Duration::from_millis(400 * attempt as u64));
                adapter = unsafe { f_create(n.as_ptr(), t.as_ptr(), std::ptr::null()) };
                if !adapter.is_null() {
                    log_line(&format!("第 {attempt} 次重试成功创建网卡 {name}"));
                    break;
                }
                let c2 = unsafe { GetLastError() };
                log_line(&format!("第 {attempt} 次重试失败：错误码 {c2} {}", winerr(c2)));
            }
        }
        if adapter.is_null() {
            let code = unsafe { GetLastError() };
            anyhow::bail!(
                "创建虚拟网卡 {name} 失败：错误码 {code} {}。建议：1) 以管理员身份运行；2) 重启电脑后重试；3) 设备管理器里卸载「Wintun Userspace Tunnel」后重新打开 Veyra。",
                winerr(code)
            );
        }

        // ---- 步骤 3：开会话（断电后偶发失败，重试 3 次）----
        let mut session = unsafe { f_start(adapter, 0x40_0000) };
        let mut last = unsafe { GetLastError() };
        for attempt in 1..=3 {
            if !session.is_null() {
                break;
            }
            log_line(&format!(
                "开启网卡会话失败（第 {attempt} 次）：错误码 {last} {}",
                winerr(last)
            ));
            std::thread::sleep(std::time::Duration::from_millis(300 * attempt));
            session = unsafe { f_start(adapter, 0x40_0000) };
            last = unsafe { GetLastError() };
        }
        // 1247 = 初始化已完成，即该网卡已有活动会话（多半是另一个 Veyra 实例在占用）
        if session.is_null() && (last == 1247 || last == 183) {
            log_line("检测到网卡会话被占用，尝试自愈：删除并重建网卡");
            // 没有该导出就不删，直接关闭后重建；不影响主流程
            match opt_api!(lib, "WintunDeleteAdapter", FnDelete) {
                Some(f_delete) => {
                    unsafe { f_delete(adapter) };
                }
                None => log_line("wintun.dll 无 WintunDeleteAdapter 导出，跳过删除重建"),
            };
            unsafe { f_close(adapter) };
            std::thread::sleep(std::time::Duration::from_millis(900));
            adapter = unsafe { f_create(n.as_ptr(), t.as_ptr(), std::ptr::null()) };
            if !adapter.is_null() {
                std::thread::sleep(std::time::Duration::from_millis(600));
                session = unsafe { f_start(adapter, 0x40_0000) };
                last = unsafe { GetLastError() };
                if !session.is_null() {
                    log_line("自愈成功：网卡已重建，会话就绪");
                }
            }
        }
        if session.is_null() {
            unsafe { f_close(adapter) };
            if last == 1247 || last == 183 {
                anyhow::bail!(
                    "虚拟网卡 {name} 正被另一个 Veyra 实例占用（错误码 {last}）。请先完全退出正在运行的 Veyra（任务管理器结束 veyra-win.exe）再打开。"
                );
            }
            anyhow::bail!(
                "开启虚拟网卡会话失败：错误码 {last} {}（可尝试重启电脑，或卸载重装 Veyra）",
                winerr(last)
            );
        }
        let event = unsafe { f_event(session) };
        log_line(&format!("网卡 {name} 会话已就绪"));
        Ok(Self {
            adapter,
            session,
            event,
            f_recv,
            f_release,
            f_alloc,
            f_send,
            f_close,
            f_end,
        })
    }


    /// 等待一次，然后把环形缓冲区里的包全部取出来（批量，提升吞吐）
    pub fn recv_batch(&self, wait_ms: u32) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        unsafe {
            // 先把队列里已有的包全部取走
            for _ in 0..256 {
                let mut size: u32 = 0;
                let p = (self.f_recv)(self.session, &mut size);
                if p.is_null() {
                    break;
                }
                out.push(std::slice::from_raw_parts(p, size as usize).to_vec());
                (self.f_release)(self.session, p);
            }
            // 没取到才等待；等待前先清掉残留信号，避免事件一直置位导致 CPU 空转
            if out.is_empty() {
                if self.event.is_null() {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    return out;
                }
                let _ = ResetEvent(self.event);
                let r = WaitForSingleObject(self.event, wait_ms);
                if r == WAIT_FAILED {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    return out;
                }
                if r != WAIT_OBJECT_0 {
                    // 超时也回一次，让上层有机会处理定时任务
                    return out;
                }
                for _ in 0..256 {
                    let mut size: u32 = 0;
                    let p = (self.f_recv)(self.session, &mut size);
                    if p.is_null() {
                        break;
                    }
                    out.push(std::slice::from_raw_parts(p, size as usize).to_vec());
                    (self.f_release)(self.session, p);
                }
            }
        }
        out
    }

    /// 发送一个包；环满时短暂自旋重试，避免静默丢包引发 TCP 拥塞崩溃
    pub fn send(&self, pkt: &[u8]) -> bool {
        unsafe {
            for _ in 0..200 {
                let p = (self.f_alloc)(self.session, pkt.len() as u32);
                if !p.is_null() {
                    std::ptr::copy_nonoverlapping(pkt.as_ptr(), p, pkt.len());
                    (self.f_send)(self.session, p);
                    return true;
                }
                std::thread::sleep(std::time::Duration::from_micros(200));
            }
            false
        }
    }
}

impl Drop for Wintun {
    fn drop(&mut self) {
        unsafe {
            (self.f_end)(self.session);
            (self.f_close)(self.adapter);
        }
    }
}