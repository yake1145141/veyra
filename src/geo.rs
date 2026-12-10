//! 按出口 IP 选择官方服务器（仅作用于「内置默认」这一层）。
//!
//! 设计约束：
//! * **自建服务端永远优先**。只有当用户既没给 `--server`/`--supernode`，
//!   也没设 `VEYRA_SERVER`、没用 `--config` 指定地址时，才会走到这里。
//! * 不引入 TLS 依赖。客户端要保持能静态编译到 musl / Android，
//!   为了一个选址查询去拉 rustls 不划算，所以借用系统自带的 curl / wget。
//! * 查询失败一律回落到内置默认，不能因为网络问题连不上服务器。

/// 官方选址接口。
///
/// 国内服务器到海外只能走 CDN，这个接口部署在海外源站、经阿里云 ESA 暴露，
/// 由服务端根据真实来源 IP 判断该返回国内还是海外节点。
const GEO_ENDPOINT: &str = "https://veyra.axzt.top/api/geo";

/// 从 JSON 里抠出 `"recommended": "host:port"`。
///
/// 只做最小解析：响应是自家服务端生成的固定结构，
/// 为它引入完整 JSON 依赖不值得。
fn parse_recommended(body: &str) -> Option<String> {
    let key = "\"recommended\"";
    let i = body.find(key)?;
    let rest = &body[i + key.len()..];
    let colon = rest.find(':')?;
    let rest = &rest[colon + 1..];
    let start = rest.find('"')?;
    let rest = &rest[start + 1..];
    let end = rest.find('"')?;
    let val = rest[..end].trim();
    if val.is_empty() {
        return None;
    }
    // 必须形如 host:port，且端口是数字，避免把错误响应当地址用
    let (host, port) = val.rsplit_once(':')?;
    if host.is_empty() || port.parse::<u16>().ok()? == 0 {
        return None;
    }
    Some(val.to_string())
}

fn try_cmd(prog: &str, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new(prog)
        .args(args)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).to_string())
}

/// 询问官方接口，返回推荐的服务器地址。
///
/// 返回 `None` 表示无法判断（无 curl/wget、超时、响应异常），
/// 调用方应回落到内置默认。
pub fn recommend() -> Option<String> {
    let body = try_cmd(
        "curl",
        &["-sS", "--max-time", "4", "-H", "User-Agent: veyra-client", GEO_ENDPOINT],
    )
    .or_else(|| {
        try_cmd(
            "wget",
            &["-qO-", "--timeout=4", "--header=User-Agent: veyra-client", GEO_ENDPOINT],
        )
    })?;
    parse_recommended(&body)
}

#[cfg(test)]
mod tests {
    use super::parse_recommended;

    #[test]
    fn 能从响应里取出推荐地址() {
        let body = r#"{"country": "CN", "region": "CN", "recommended": "150.242.246.20:7777", "servers": {"cn": "150.242.246.20:7777", "intl": "38.175.202.200:7777"}}"#;
        assert_eq!(
            parse_recommended(body).as_deref(),
            Some("150.242.246.20:7777")
        );
    }

    #[test]
    fn 畸形响应返回空() {
        // 没有该字段
        assert!(parse_recommended(r#"{"error":"x"}"#).is_none());
        // 空串
        assert!(parse_recommended(r#"{"recommended":""}"#).is_none());
        // 没有端口
        assert!(parse_recommended(r#"{"recommended":"1.2.3.4"}"#).is_none());
        // 端口非数字
        assert!(parse_recommended(r#"{"recommended":"1.2.3.4:abc"}"#).is_none());
        // 端口为 0
        assert!(parse_recommended(r#"{"recommended":"1.2.3.4:0"}"#).is_none());
        // 空响应
        assert!(parse_recommended("").is_none());
    }
}
