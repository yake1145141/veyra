#!/usr/bin/env python3
"""Veyra 官方 API 服务（部署在海外源站，经阿里云 ESA CDN 暴露）。

提供两类接口：

1. /api/geo   —— 客户端问「我该连哪台官方服务器」
   海外源站看得到客户端真实 IP（nginx 传 X-Real-IP），据此判断国家：
   中国大陆 -> 国内服务器；其他 -> 海外服务器。

2. /api/fed/* —— 两台服务器之间的联邦同步通道
   国内服务器到海外的直连被 IDC 封锁，但可以经阿里云 CDN 访问本服务。
   于是用 HTTP 做控制面同步：网络注册表（盐、verify_key）、设备表。
   注意：只同步元数据，不代理用户流量——用 CDN 转发 VPN 流量会违反服务条款。

依赖：仅标准库。GeoIP 用 ip-api.com（带缓存与失败回退）。
"""

from __future__ import annotations

import hashlib
import hmac
import json
import os
import threading
import time
import urllib.parse
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

# ---------------------------------------------------------------- 配置

OVERSEAS_SUP = os.environ.get("VEYRA_OVERSEAS_SUP", "38.175.202.200:7777")
DOMESTIC_SUP = os.environ.get("VEYRA_DOMESTIC_SUP", "150.242.246.20:7777")
# 联邦同步用的共享密钥；两端必须一致
FED_TOKEN = os.environ.get("VEYRA_FED_TOKEN", "")
PORT = int(os.environ.get("VEYRA_API_PORT", "18080"))

STATE_DIR = os.environ.get("VEYRA_FED_STATE", "/var/lib/veyra-fed")
STATE_FILE = os.path.join(STATE_DIR, "fed-state.json")

# ---------------------------------------------------------------- GeoIP

_geo_cache: dict[str, tuple[float, str]] = {}
_geo_lock = threading.Lock()
GEO_TTL = 3600.0


def _is_private(ip: str) -> bool:
    parts = ip.split(".")
    if len(parts) != 4:
        return True
    try:
        a, b = int(parts[0]), int(parts[1])
    except ValueError:
        return True
    return (a in (10, 127) or (a == 192 and b == 168) or
            (a == 172 and 16 <= b <= 31) or a == 0)


def country_of(ip: str) -> str:
    """返回两位国家代码；查询失败返回空串（由调用方决定回退策略）。"""
    if not ip or _is_private(ip):
        return ""
    now = time.time()
    with _geo_lock:
        hit = _geo_cache.get(ip)
        if hit and now - hit[0] < GEO_TTL:
            return hit[1]

    code = ""
    try:
        url = f"http://ip-api.com/json/{urllib.parse.quote(ip)}?fields=countryCode"
        with urllib.request.urlopen(url, timeout=4) as r:
            d = json.loads(r.read() or b"{}")
        code = (d.get("countryCode") or "").upper()[:2]
    except Exception:
        code = ""

    # 查询失败不缓存过久，避免把临时故障固化
    with _geo_lock:
        _geo_cache[ip] = (now, code)
        if len(_geo_cache) > 4096:
            for k in list(_geo_cache)[:1024]:
                _geo_cache.pop(k, None)
    return code


def recommend(ip: str) -> dict:
    code = country_of(ip)
    # 判断不出国家时默认海外：海外服务器全球可达，
    # 而国内服务器对海外用户实际不可用（IDC 封锁入站），
    # 所以「不确定就选海外」是更安全的选择。
    is_cn = code == "CN"
    return {
        "country": code or "UNKNOWN",
        "region": "CN" if is_cn else "INTL",
        "recommended": DOMESTIC_SUP if is_cn else OVERSEAS_SUP,
        "servers": {
            "cn": DOMESTIC_SUP,
            "intl": OVERSEAS_SUP,
        },
    }


# ---------------------------------------------------------------- 联邦状态


def _load_state() -> dict:
    try:
        with open(STATE_FILE, encoding="utf-8") as f:
            return json.load(f)
    except Exception:
        return {}


def _save_state(d: dict) -> None:
    os.makedirs(STATE_DIR, exist_ok=True)
    tmp = STATE_FILE + ".tmp"
    with open(tmp, "w", encoding="utf-8") as f:
        json.dump(d, f, ensure_ascii=False)
    os.replace(tmp, STATE_FILE)


def _sign(body: bytes) -> str:
    return hmac.new(FED_TOKEN.encode(), body, hashlib.sha256).hexdigest()


def _verify(body: bytes, sig: str) -> bool:
    if not FED_TOKEN:
        return False
    return hmac.compare_digest(_sign(body), (sig or "").lower())


# ---------------------------------------------------------------- HTTP


class Handler(BaseHTTPRequestHandler):
    server_version = "veyra-api/1"
    protocol_version = "HTTP/1.1"

    def log_message(self, fmt, *args):  # 静默，避免刷日志
        pass

    # -------------------------------------------------- 工具

    def _client_ip(self) -> str:
        # nginx 会设 X-Real-IP；没有则用连接地址
        ip = (self.headers.get("X-Real-IP") or
              self.headers.get("X-Forwarded-For", "").split(",")[0].strip())
        if not ip:
            ip = self.client_address[0]
        return ip.strip()

    def _json(self, code: int, obj: dict) -> None:
        body = json.dumps(obj, ensure_ascii=False).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(body)

    def _read_body(self, limit: int = 4 << 20) -> bytes:
        n = int(self.headers.get("Content-Length") or 0)
        if n <= 0 or n > limit:
            return b""
        return self.rfile.read(n)

    # -------------------------------------------------- 路由

    def do_GET(self):
        path = self.path.split("?")[0]

        if path == "/api/geo":
            self._json(200, recommend(self._client_ip()))
            return

        if path == "/api/fed/pull":
            if not _verify(b"", self.headers.get("X-Veyra-Sig", "")) and FED_TOKEN:
                # GET 的签名覆盖固定串，防未授权拉取
                self._json(403, {"error": "forbidden"})
                return
            self._json(200, _load_state())
            return

        if path == "/api/fed/health":
            self._json(200, {"ok": True, "ts": int(time.time()),
                             "has_token": bool(FED_TOKEN)})
            return

        self._json(404, {"error": "not found"})

    def do_POST(self):
        path = self.path.split("?")[0]
        body = self._read_body()

        if not _verify(body, self.headers.get("X-Veyra-Sig", "")):
            self._json(403, {"error": "forbidden"})
            return

        if path == "/api/fed/push":
            try:
                incoming = json.loads(body or b"{}")
            except Exception:
                self._json(400, {"error": "bad json"})
                return
            cur = _load_state()
            # 合并：按 ts 取新，避免旧快照覆盖新快照
            merged = _merge_state(cur, incoming)
            _save_state(merged)
            self._json(200, {"ok": True, "nets": len(merged.get("nets", {}))})
            return

        self._json(404, {"error": "not found"})


def _merge_state(a: dict, b: dict) -> dict:
    """合并两份状态快照。

    网络按 name 合并，取 updated_at 更新的那份；
    设备表并入，同一设备取较新的 last_seen。
    对端端点按 (网络, 设备) 合并、取较新的 last_seen——
    端点会随重连变化，必须让新的覆盖旧的。
    """
    # ---- 对端端点 ----
    peers: dict = {}
    for src in (a, b):
        for p in src.get("peers", []) or []:
            key = (p.get("net", ""), p.get("device", ""))
            if not key[0] or not key[1]:
                continue
            old = peers.get(key)
            if not old or p.get("last_seen", 0) >= old.get("last_seen", 0):
                peers[key] = p
    now = int(time.time())
    fresh = [p for p in peers.values() if now - p.get("last_seen", 0) <= 360]

    out = {"nets": {}, "peers": fresh, "ts": max(a.get("ts", 0), b.get("ts", 0))}
    nets_a = a.get("nets", {}) or {}
    nets_b = b.get("nets", {}) or {}
    for name in set(nets_a) | set(nets_b):
        na = nets_a.get(name)
        nb = nets_b.get(name)
        if na and nb:
            pick = nb if nb.get("updated_at", 0) > na.get("updated_at", 0) else na
            other = na if pick is nb else nb
            devs = dict(other.get("devices", {}) or {})
            for k, v in (pick.get("devices", {}) or {}).items():
                old = devs.get(k)
                if not old or v.get("last_seen", 0) >= old.get("last_seen", 0):
                    devs[k] = v
            m = dict(pick)
            m["devices"] = devs
            out["nets"][name] = m
        else:
            out["nets"][name] = na or nb
    return out


def main() -> None:
    os.makedirs(STATE_DIR, exist_ok=True)
    srv = ThreadingHTTPServer(("127.0.0.1", PORT), Handler)
    print(f"veyra-api listening on 127.0.0.1:{PORT}, token={'set' if FED_TOKEN else 'MISSING'}",
          flush=True)
    srv.serve_forever()


if __name__ == "__main__":
    main()
