//! 开机自启。
//!
//! 与旧实现的差异：旧代码写「注册表 Run 键」**和**「计划任务」两处，
//! 且计划任务是 `--elevated`（每次登录都弹 UAC）。这对一个常驻托盘工具
//! 不合适——用户登录后看到的是权限弹窗而不是安静启动。
//!
//! 现在只写 HKCU 的 Run 键（不需要管理员、不弹 UAC）。需要管理员权限的
//! 虚拟网卡创建在用户实际点「连接」时才提权，那时弹一次 UAC 是合理的。

use std::path::PathBuf;

const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "Veyra";

fn exe_path() -> Option<PathBuf> {
    std::env::current_exe().ok()
}

/// 查询当前是否已设置开机自启。
///
/// 直接读注册表，而不是信任配置文件里的值——用户可能用任务管理器
/// 禁用了启动项，此时配置里的 `autostart=true` 就是假的。
pub fn is_enabled() -> bool {
    let out = crate::services::hidden_command("reg")
        .args(["query", RUN_KEY, "/v", VALUE_NAME])
        .output();
    match out {
        Ok(o) if o.status.success() => {
            let text = String::from_utf8_lossy(&o.stdout);
            text.contains(VALUE_NAME)
        }
        _ => false,
    }
}

/// 设置开机自启，返回**实际生效后**的状态。
pub fn set_enabled(enabled: bool) -> bool {
    if enabled {
        let Some(exe) = exe_path() else {
            return false;
        };
        // 加引号，避免路径含空格时注册表值被截断
        let value = format!("\"{}\" --autostart", exe.display());
        let _ = crate::services::hidden_command("reg")
            .args([
                "add", RUN_KEY, "/v", VALUE_NAME, "/t", "REG_SZ", "/d", &value, "/f",
            ])
            .output();
    } else {
        let _ = crate::services::hidden_command("reg")
            .args(["delete", RUN_KEY, "/v", VALUE_NAME, "/f"])
            .output();
    }
    is_enabled()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 开关往返() {
        // 注意：这个测试会真实读写当前用户的注册表 Run 键。
        // 它只操作 Veyra 自己的值，且结束时恢复原状。
        let before = is_enabled();

        let on = set_enabled(true);
        assert!(on, "启用后应读回 true");

        let off = set_enabled(false);
        assert!(!off, "禁用后应读回 false");

        // 恢复
        if before {
            let _ = set_enabled(true);
        } else {
            let _ = set_enabled(false);
        }
    }
}
