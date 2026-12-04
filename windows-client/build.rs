use std::path::Path;
use std::process::Command;

/// 按目标架构选择 windres（交叉编译时用带前缀的名字）
fn windres_for(target_arch: &str) -> Vec<&'static str> {
    match target_arch {
        "x86" => vec!["i686-w64-mingw32-windres", "windres"],
        "aarch64" => vec!["aarch64-w64-mingw32-windres", "windres"],
        _ => vec!["x86_64-w64-mingw32-windres", "windres"],
    }
}

fn main() {
    let rc = "res/veyra.rc";
    println!("cargo:rerun-if-changed={rc}");
    println!("cargo:rerun-if-changed=assets/veyra.ico");
    if !Path::new(rc).exists() {
        return;
    }
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let out = std::env::var("OUT_DIR").unwrap();
    let obj = format!("{out}/veyra_res.o");

    for tool in windres_for(&arch) {
        // -c 65001：按 UTF-8 解析 .rc，避免中文在资源里变成乱码
        match Command::new(tool)
            .args(["-O", "coff", "-c", "65001", "-I", "res", "-i", rc, "-o", &obj])
            .status()
        {
            Ok(s) if s.success() => {
                println!("cargo:rustc-link-arg={obj}");
                return;
            }
            Ok(_) => continue,
            Err(_) => continue, // 该工具不存在，试下一个
        }
    }
    println!("cargo:warning=windres 不可用，图标/版本信息不会嵌入");
}
