//! Windows 系统集成：提权判定、无窗口子进程、系统信息。
//!
//! 这里只保留**底层系统能力**（判定权限、创建进程、读系统信息），
//! 不包含任何窗口、控件或对话框绘制。所有用户可见的界面都在 Vue 侧。

pub mod autostart;

use std::process::Command;

/// 创建子进程并隐藏其窗口（避免闪黑框）。
///
/// 这是让 `ipconfig`/`reg`/`netsh` 这类命令安静运行所必需的，
/// 与 UI 无关。
pub fn hidden_command(program: &str) -> Command {
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// 执行命令并返回 (退出码, 合并输出)。
///
/// 目前只被单测使用；`diag.rs` 有自己的 `run()`（需要处理编码），
/// 二者不合并以免引入不必要的耦合。
#[cfg(test)]
pub fn run_capture(program: &str, args: &[&str]) -> (i32, String) {
    let out = hidden_command(program).args(args).output();
    match out {
        Ok(o) => {
            let mut s = String::from_utf8_lossy(&o.stdout).to_string();
            s.push_str(&String::from_utf8_lossy(&o.stderr));
            (o.status.code().unwrap_or(-1), s)
        }
        Err(e) => (-1, format!("执行失败: {e}")),
    }
}

/// 当前进程是否以管理员权限运行。
#[cfg(windows)]
pub fn is_elevated() -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut ret_len: u32 = 0;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            &mut elevation as *mut _ as *mut std::ffi::c_void,
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        );
        let _ = CloseHandle(token);
        ok != 0 && elevation.TokenIsElevated != 0
    }
}

#[cfg(not(windows))]
pub fn is_elevated() -> bool {
    false
}

/// 以管理员身份重新启动自己。
///
/// 用于「用户点了连接，但当前没有管理员权限」这条路径：创建 Wintun 网卡
/// 必须有管理员权限。这里用 `ShellExecuteW` + `runas`，语义等同于用户
/// 右键「以管理员身份运行」——会弹一次 UAC，这是系统行为，不是自绘窗口。
#[cfg(windows)]
pub fn relaunch_elevated(args: &[String]) -> bool {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;

    fn wide(s: &str) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        std::ffi::OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let verb = wide("runas");
    let file = wide(&exe.to_string_lossy());
    // --elevated 让新进程知道自己是提权重启的，避免无限递归
    let mut all: Vec<String> = vec!["--elevated".into()];
    all.extend(args.iter().cloned());
    let params = wide(&all.join(" "));

    let rc = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            params.as_ptr(),
            std::ptr::null(),
            1,
        )
    } as isize;

    rc > 32
}

#[cfg(not(windows))]
pub fn relaunch_elevated(_args: &[String]) -> bool {
    false
}

/// 把字符串放进剪贴板。
#[cfg(windows)]
pub fn set_clipboard(text: &str) -> bool {
    use windows_sys::Win32::System::DataExchange::{CloseClipboard, OpenClipboard, SetClipboardData};
    use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};

    const CF_UNICODETEXT: u32 = 13;

    let text = text.to_string();
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return false;
        }
        let _ = windows_sys::Win32::System::DataExchange::EmptyClipboard();

        let utf16: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = utf16.len() * 2;
        let h = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if h.is_null() {
            let _ = CloseClipboard();
            return false;
        }
        let p = GlobalLock(h);
        if p.is_null() {
            let _ = CloseClipboard();
            return false;
        }
        std::ptr::copy_nonoverlapping(utf16.as_ptr() as *const u8, p as *mut u8, bytes);
        let _ = GlobalUnlock(h);

        let ok = SetClipboardData(CF_UNICODETEXT, h).is_null() == false;
        let _ = CloseClipboard();
        // 失败时 h 仍归我们所有，但这里不追加以避免 double free 风险
        ok
    }
}

#[cfg(not(windows))]
pub fn set_clipboard(_text: &str) -> bool {
    false
}

/// 系统是否要求「减少动态效果」（无障碍设置）。
///
/// 前端会读 `prefers-reduced-motion`，但 WebView 里这个媒体查询不总是
/// 反映 Windows 的「动画效果」开关，所以额外从后端读一次。
#[cfg(windows)]
pub fn system_reduced_motion() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION,
    };
    unsafe {
        let mut enabled: i32 = 1;
        let ok = SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            &mut enabled as *mut _ as *mut std::ffi::c_void,
            0,
        );
        // 查询失败时保守地认为「没有要求减少动画」
        ok != 0 && enabled == 0
    }
}

#[cfg(not(windows))]
pub fn system_reduced_motion() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 隐藏命令可执行() {
        let (code, out) = run_capture("cmd.exe", &["/c", "echo veyra"]);
        assert_eq!(code, 0);
        assert!(out.contains("veyra"));
    }

    #[test]
    fn 提权判定不会崩溃() {
        // 只是保证调用安全，具体返回值取决于当前进程
        let _ = is_elevated();
    }

    #[test]
    fn 减少动画查询不崩溃() {
        let _ = system_reduced_motion();
    }
}
