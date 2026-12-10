#!/usr/bin/env python3
"""Veyra 双机联邦同步代理。

背景：海外服务器与国内服务器之间被 IDC 双向封锁，无法直连。
但两台都能访问阿里云 ESA CDN 上的官网，所以用 HTTP 经 CDN 交换状态。

每轮做两件事：
  1. 从本机 veyra 的 admin socket 导出网络状态，签名后 POST 到官网
  2. 从官网拉取合并后的状态，通过 admin socket 导入本机

合并是幂等的「只增不减」，所以两端最终会收敛到同一份网络表。
只同步元数据（盐、设备公钥、VIP 绑定、封禁表），不转发用户流量——
用 CDN 转发 VPN 流量既慢又违反服务条款。

配置：/etc/veyra/fed.conf（JSON）
  {
    "api":          "https://veyra.axzt.top",
    "token":        "<与官网 veyra-api 一致的共享密钥>",
    "admin_socket": "/run/veyra/admin.sock",
    "interval":     5
  }
"""

from __future__ import annotations

import hashlib
import hmac
import json
import os
import socket
import sys
import time
import urllib.error
import urllib.request

CONF = os.environ.get("VEYRA_FED_CONF", "/etc/veyra/fed.conf")


def log(msg: str) -> None:
    print(time.strftime("[%Y-%m-%d %H:%M:%S] ") + msg, flush=True)


def load_conf() -> dict:
    with open(CONF, encoding="utf-8") as f:
        return json.load(f)


def admin_call(sock_path: str, req: dict, timeout: float = 10.0) -> dict:
    """通过 Unix socket 调本机 veyra 管理接口。"""
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.settimeout(timeout)
    try:
        s.connect(sock_path)
        s.sendall((json.dumps(req, ensure_ascii=False) + "\n").encode())
        buf = b""
        while True:
            chunk = s.recv(65536)
            if not chunk:
                break
            buf += chunk
            if buf.endswith(b"\n"):
                break
        return json.loads(buf.decode("utf-8", "replace") or "{}")
    finally:
        s.close()


def sign(token: str, body: bytes) -> str:
    return hmac.new(token.encode(), body, hashlib.sha256).hexdigest()


def http(method: str, url: str, token: str, body: bytes | None = None,
         timeout: float = 30.0) -> tuple[int, dict]:
    data = body if body is not None else b""
    sig = sign(token, data)
    req = urllib.request.Request(
        url, data=(data if method == "POST" else None), method=method,
        headers={
            "Content-Type": "application/json",
            "X-Veyra-Sig": sig,
            "User-Agent": "veyra-fed-sync/1",
        },
    )
    try:
        with urllib.request.urlopen(req, timeout=timeout) as r:
            return r.status, json.loads(r.read() or b"{}")
    except urllib.error.HTTPError as e:
        try:
            return e.code, json.loads(e.read() or b"{}")
        except Exception:
            return e.code, {}
    except Exception as e:
        return 0, {"error": f"{type(e).__name__}: {e}"}


def main() -> None:
    conf = load_conf()
    api = conf["api"].rstrip("/")
    token = conf["token"]
    admin = conf.get("admin_socket", "/run/veyra/admin.sock")
    interval = float(conf.get("interval", 5))

    log(f"启动：api={api} admin={admin} interval={interval}s")

    last_push_ok = None
    last_pull_ok = None
    fail_streak = 0

    while True:
        ts = int(time.time())

        # ---------------- 1) 推送本机状态 ----------------
        try:
            exp = admin_call(admin, {"cmd": "fed_export"})
            if "nets" in exp:
                body = json.dumps({
                    "ts": ts,
                    "nets": exp["nets"],
                    # 端点也必须一起推，否则对方拿不到地址，跨服连不上
                    "peers": exp.get("peers") or [],
                }, ensure_ascii=False).encode()
                code, resp = http("POST", f"{api}/api/fed/push", token, body)
                if code == 200:
                    if last_push_ok is not True:
                        log(f"推送成功：本机 {exp.get('count', 0)} 个网络")
                    last_push_ok = True
                else:
                    if last_push_ok is not False:
                        log(f"推送失败 HTTP {code} {resp}")
                    last_push_ok = False
            else:
                if last_push_ok is not False:
                    log(f"导出失败：{exp}")
                last_push_ok = False
        except FileNotFoundError:
            if last_push_ok is not False:
                log(f"admin socket 不存在：{admin}（veyra 未运行？）")
            last_push_ok = False
        except Exception as e:
            if last_push_ok is not False:
                log(f"推送异常：{type(e).__name__}: {e}")
            last_push_ok = False

        # ---------------- 2) 拉取并合并 ----------------
        try:
            code, state = http("GET", f"{api}/api/fed/pull", token)
            if code == 200 and isinstance(state.get("nets"), dict):
                res = admin_call(admin, {
                    "cmd": "fed_import",
                    "nets": state["nets"],
                    "peers": state.get("peers") or [],
                })
                if res.get("ok"):
                    added = res.get("added_nets", 0)
                    added_dev = res.get("added_devices", 0)
                    # 只在真的有新增时打印，避免每 5 秒刷屏
                    added_peer = res.get("added_peers", 0)
                    if added or added_dev or added_peer:
                        log(f"合并：新增 {added} 个网络 / {added_dev} 个设备 / {added_peer} 个端点，"
                            f"本机共 {res.get('total_nets', '?')} 个网络")
                    if last_pull_ok is not True:
                        log(f"拉取恢复正常（远端 {len(state['nets'])} 个网络）")
                    last_pull_ok = True
                else:
                    if last_pull_ok is not False:
                        log(f"导入失败：{res}")
                    last_pull_ok = False
            else:
                if last_pull_ok is not False:
                    log(f"拉取失败 HTTP {code} {state if code else ''}")
                last_pull_ok = False
        except Exception as e:
            if last_pull_ok is not False:
                log(f"拉取异常：{type(e).__name__}: {e}")
            last_pull_ok = False

        if last_push_ok and last_pull_ok:
            fail_streak = 0
        else:
            fail_streak += 1
            if fail_streak == 12:
                log("连续 12 轮失败，请检查 token 与网络")

        time.sleep(interval)


if __name__ == "__main__":
    try:
        main()
    except KeyboardInterrupt:
        sys.exit(0)
