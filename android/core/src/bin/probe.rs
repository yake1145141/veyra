//! 无头连通性探针：注册到真实 supernode，打印状态快照（不需要 Android/网卡）
fn main() {
    let net = std::env::args().nth(1).unwrap_or_else(|| "yake114514".into());
    let pass = std::env::args().nth(2).unwrap_or_else(|| "yake114514".into());
    let sup = std::env::args().nth(3).unwrap_or_else(|| "150.242.246.20:7777".into());
    println!("== 用网络 {net} 注册到 {sup} ==");
    veyra_core::start_headless(&net, &pass, "VY-PROB-0001", "android-probe", &sup);
    for i in 1..=12 {
        std::thread::sleep(std::time::Duration::from_secs(1));
        let j = veyra_core::snapshot_json();
        println!("[{i:>2}s] {j}");
        if j.contains("\"phase\":\"connected\"") && i >= 6 {
            break;
        }
    }
    veyra_core::stop_headless();
}