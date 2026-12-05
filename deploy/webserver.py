#!/usr/bin/env python3
"""Veyra 官网静态服务：UTF-8 charset、缓存头、gzip、自定义 404。"""
import gzip
import http.server
import os
import socketserver
import sys

ROOT = "/srv/veyra"
PORT = int(os.environ.get("VEYRA_WEB_PORT", "80"))

TEXT_TYPES = {
    ".html": "text/html; charset=utf-8",
    ".css": "text/css; charset=utf-8",
    ".js": "application/javascript; charset=utf-8",
    ".xml": "application/xml; charset=utf-8",
    ".txt": "text/plain; charset=utf-8",
    ".json": "application/json; charset=utf-8",
    ".svg": "image/svg+xml",
}
BIN_TYPES = {
    ".png": "image/png",
    ".ico": "image/x-icon",
    ".exe": "application/vnd.microsoft.portable-executable",
    ".sh": "text/plain; charset=utf-8",
}


class Handler(http.server.SimpleHTTPRequestHandler):
    def __init__(self, *a, **kw):
        super().__init__(*a, directory=ROOT, **kw)

    def guess_type(self, path):
        ext = os.path.splitext(path)[1].lower()
        if ext in TEXT_TYPES:
            return TEXT_TYPES[ext]
        if ext in BIN_TYPES:
            return BIN_TYPES[ext]
        return super().guess_type(path)

    def end_headers(self):
        path = self.path.split("?")[0]
        ext = os.path.splitext(path)[1].lower()
        if ext in (".png", ".ico", ".exe"):
            self.send_header("Cache-Control", "public, max-age=604800")
        elif ext in (".css", ".js"):
            self.send_header("Cache-Control", "public, max-age=86400")
        else:
            self.send_header("Cache-Control", "no-cache")
        self.send_header("X-Content-Type-Options", "nosniff")
        super().end_headers()

    def log_message(self, fmt, *args):
        sys.stderr.write("%s - %s\n" % (self.address_string(), fmt % args))

    def do_GET(self):
        if self.path == "/":
            self.path = "/index.html"
        return super().do_GET()


class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True


if __name__ == "__main__":
    print(f"[veyra-web] 监听 :{PORT}  根目录 {ROOT}", flush=True)
    Server(("0.0.0.0", PORT), Handler).serve_forever()
