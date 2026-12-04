//! 虚拟网卡：TAP(二层以太网) 与 TUN(三层 IP) 双模式

use anyhow::{bail, Context, Result};
use libc::{c_char, c_int, c_short, c_ulong, ifreq, IFF_NO_PI, IFF_TAP, IFF_TUN, TUNSETIFF};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::io::AsRawFd;
use std::process::Command;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// 二层以太网（广播/组播/ARP 全保留）
    L2,
    /// 三层 IP（与 Windows Wintun 互通）
    L3,
}

pub struct TapDevice {
    file: File,
    pub name: String,
    pub mode: Mode,
}

impl TapDevice {
    /// 打开网卡；若名字被占用会自动换一个（veyra0 -> veyra1 ...）
    pub fn open(want_name: &str, mode: Mode) -> Result<Self> {
        // 先看名字是否已被占用
        let base = want_name.trim_end_matches(|c: char| c.is_ascii_digit()).to_string();
        let start: u32 = want_name[base.len()..].parse().unwrap_or(0);
        let mut last_err = None;
        for i in start..start + 10 {
            let name = format!("{base}{i}");
            if std::path::Path::new(&format!("/sys/class/net/{name}")).exists() {
                last_err = Some(format!("网卡 {name} 已存在（可能已有实例在运行）"));
                continue;
            }
            match Self::open_exact(&name, mode) {
                Ok(d) => return Ok(d),
                Err(e) => last_err = Some(format!("{e}")),
            }
        }
        anyhow::bail!(
            "创建虚拟网卡失败：{}。先运行 `veyra leave` 退出旧实例，或 `ip link del {}`",
            last_err.unwrap_or_default(),
            want_name
        )
    }

    fn open_exact(want_name: &str, mode: Mode) -> Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/net/tun")
            .context("打开 /dev/net/tun 失败（试 modprobe tun）")?;
        let fd = file.as_raw_fd();
        let mut req: ifreq = unsafe { std::mem::zeroed() };
        let bytes = want_name.as_bytes();
        if bytes.len() >= libc::IFNAMSIZ {
            bail!("接口名过长");
        }
        for (i, b) in bytes.iter().enumerate() {
            req.ifr_name[i] = *b as c_char;
        }
        let flags = match mode {
            Mode::L2 => IFF_TAP,
            Mode::L3 => IFF_TUN,
        };
        req.ifr_ifru.ifru_flags = (flags | IFF_NO_PI) as c_short;
        // glibc: request 是 c_ulong；musl: 是 c_int —— 按目标平台选类型
        #[cfg(target_env = "musl")]
        let tunsetiff: libc::c_int = TUNSETIFF as libc::c_int;
        #[cfg(not(target_env = "musl"))]
        let tunsetiff: libc::c_ulong = TUNSETIFF as libc::c_ulong;
        let r = unsafe { libc::ioctl(fd, tunsetiff, &mut req) };
        if r < 0 {
            return Err(std::io::Error::last_os_error()).context("TUNSETIFF 失败");
        }
        let mut name = String::new();
        for i in 0..libc::IFNAMSIZ {
            let c = req.ifr_name[i];
            if c == 0 {
                break;
            }
            name.push(c as u8 as char);
        }
        Ok(Self { file, name, mode })
    }

    pub fn recv_frame(&mut self, buf: &mut [u8]) -> Result<usize> {
        Ok(self.file.read(buf)?)
    }
    pub fn send_frame(&mut self, frame: &[u8]) -> Result<()> {
        self.file.write_all(frame)?;
        Ok(())
    }
    pub fn fd(&self) -> c_int {
        self.file.as_raw_fd()
    }
    pub fn set_nonblocking(&self, on: bool) -> Result<()> {
        let fd = self.file.as_raw_fd();
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if flags < 0 {
            bail!("fcntl F_GETFL 失败");
        }
        let nf = if on { flags | libc::O_NONBLOCK } else { flags & !libc::O_NONBLOCK };
        if unsafe { libc::fcntl(fd, libc::F_SETFL, nf) } < 0 {
            bail!("fcntl F_SETFL 失败");
        }
        Ok(())
    }
}

pub fn up(ifname: &str, mtu: u16) -> Result<()> {
    let _ = Command::new("ip").args(["link", "set", "dev", ifname, "mtu", &mtu.to_string()]).status();
    let st = Command::new("ip").args(["link", "set", "dev", ifname, "up"]).status()
        .context("ip link set up 失败")?;
    if !st.success() {
        bail!("ip link set up 返回非零");
    }
    Ok(())
}

pub fn add_addr(ifname: &str, cidr: &str) -> Result<()> {
    let _ = Command::new("ip").args(["addr", "add", cidr, "dev", ifname]).status();
    Ok(())
}

pub fn configure(ifname: &str, addr: &str, prefix: u8, mtu: u16) -> Result<()> {
    let _ = Command::new("ip").args(["link", "set", "dev", ifname, "mtu", &mtu.to_string()]).status();
    let _ = Command::new("ip").args(["addr", "add", &format!("{addr}/{prefix}"), "dev", ifname]).status();
    let st = Command::new("ip").args(["link", "set", "dev", ifname, "up"]).status()
        .context("ip link set up 失败")?;
    if !st.success() {
        bail!("ip link set up 返回非零");
    }
    Ok(())
}