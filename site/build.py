#!/usr/bin/env python3
"""组装官网发布目录。

从 site/ 与 dist/ 生成一个可直接上传的 www/ 目录，并校验：
  * 页面里引用的每个 /download/xxx 都真实存在
  * SHA256SUMS 与实际文件一致

用法：

    python site/build.py                # 输出到 build/site/www
    python site/build.py -o /tmp/www    # 自定义输出目录

上传（任选其一）：

    rsync -av --delete build/site/www/ root@服务器:/srv/veyra/www/
    # 或按 deploy/publish-site.sh 的说明操作

设计原则：
  * 只打包 dist/ 里真实存在的产物，不列出未构建的文件（避免 404）
  * 页面、清单与二进制的一致性在这个脚本里一次校验完
  * 失败时以非零码退出，不产出「看起来成功」的目录
"""

from __future__ import annotations

import argparse
import hashlib
import io
import os
import re
import shutil
import sys

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SITE = os.path.join(REPO, "site")
DIST = os.path.join(REPO, "dist")

# www 根下的页面与静态资源
ROOT_FILES = [
    "index.html",
    "download.html",
    "docs.html",
    "style.css",
    "veyra.png",
    "veyra.ico",
    "robots.txt",
    "sitemap.xml",
    "version.json",
]

# download/ 下的产物（全部应在 dist/ 中存在）
DL_FILES = [
    "Veyra_1.2.0_x64-cn-setup.exe",
    "Veyra_1.2.0_x64-intl-setup.exe",
    "veyra-win-x64-intl.exe",
    "wintun.dll",
    "WebView2Loader.dll",
    "veyra-linux-intl-amd64",
    "veyra-linux-arm64",
    "veyra-android-1.2.0.apk",
    "SHA256SUMS",
    "veyra-server.service",
    "veyra-client.service",
    "veyra-server.example.toml",
    "veyra-linux-cn-amd64",
    "veyra-win-x64-cn.exe",
    "veyra-linux-amd64",
    "veyra-win-x64.exe",
    "Veyra_1.2.0_x64-setup.exe",
]

# 站点根额外文件（install.sh 由文档中的 curl 地址直接拉取）
EXTRA_ROOT = [os.path.join(REPO, "install.sh")]


def sha256_file(path: str) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("-o", "--out", default=os.path.join(REPO, "build", "site", "www"))
    args = ap.parse_args()

    www = os.path.abspath(args.out)
    dl = os.path.join(www, "download")

    if os.path.isdir(www):
        shutil.rmtree(www)
    os.makedirs(dl, exist_ok=True)

    missing: list[str] = []

    for name in ROOT_FILES:
        src = os.path.join(SITE, name)
        if not os.path.exists(src):
            missing.append(f"site/{name}")
            continue
        shutil.copy2(src, os.path.join(www, name))

    for src in EXTRA_ROOT:
        if not os.path.exists(src):
            missing.append(os.path.basename(src))
            continue
        shutil.copy2(src, os.path.join(www, os.path.basename(src)))

    for name in DL_FILES:
        src = os.path.join(DIST, name)
        if not os.path.exists(src):
            missing.append(f"dist/{name}")
            continue
        shutil.copy2(src, os.path.join(dl, name))

    # dist/SHA256SUMS 里还列了 README / LICENSE / SBOM 等文档。
    # 一并复制过去，这样下载目录里的 SHA256SUMS 与文件是**逐一对应**的，
    # 不会出现「清单里有、目录里没有」的情况。install.sh 也从这里取校验和。
    sums_src = os.path.join(DIST, "SHA256SUMS")
    if os.path.exists(sums_src):
        with io.open(sums_src, encoding="utf-8") as f:
            for line in f:
                line = line.strip()
                if not line:
                    continue
                _h, fname = line.split(None, 1)
                fname = fname.strip()
                if fname in ("SHA256SUMS",):
                    continue
                if os.path.exists(os.path.join(dl, fname)):
                    continue
                src = os.path.join(DIST, fname)
                if os.path.exists(src):
                    shutil.copy2(src, os.path.join(dl, fname))
                else:
                    missing.append(f"dist/{fname}（SHA256SUMS 中列出但不存在）")

    # ------------------------------------------------------------ 缓存穿透
    # CDN（阿里云 ESA）会按自己的规则改写 Cache-Control，把下载目录缓存 7 天，
    # 覆盖源站设的 5 分钟。结果是发新版后用户仍下到旧包——这个坑已经踩过一次。
    #
    # 解法：给页面里的下载链接加内容哈希查询串（?v=<sha256 前 8 位>）。
    # 文件内容一变 URL 就变，CDN 自然回源取新的，不依赖任何缓存配置。
    print("\n注入下载链接的内容哈希：")
    sums_map: dict[str, str] = {}
    if os.path.exists(os.path.join(dl, "SHA256SUMS")):
        with io.open(os.path.join(dl, "SHA256SUMS"), encoding="utf-8") as f:
            for line in f:
                if line.strip():
                    h, n = line.split(None, 1)
                    sums_map[n.strip()] = h

    ver_re = re.compile(r'(/download/[A-Za-z0-9._\-]+)(?![?A-Za-z0-9._\-])')
    injected = 0
    for name in ("index.html", "download.html", "docs.html"):
        p = os.path.join(www, name)
        if not os.path.exists(p):
            continue
        with io.open(p, encoding="utf-8") as f:
            html = f.read()

        def add_ver(m: re.Match) -> str:
            nonlocal injected
            url = m.group(1)
            fname = url[len("/download/"):]
            h = sums_map.get(fname)
            if not h:
                return url
            injected += 1
            return f"{url}?v={h[:8]}"

        new_html = ver_re.sub(add_ver, html)
        if new_html != html:
            with io.open(p, "w", encoding="utf-8", newline="\n") as f:
                f.write(new_html)
    print(f"  已给 {injected} 处链接加版本串")

    # ------------------------------------------------------------ 链接校验
    refs: set[str] = set()
    pat = re.compile(r"/download/[A-Za-z0-9._\-]+")
    for name in ("index.html", "download.html", "docs.html"):
        p = os.path.join(www, name)
        if not os.path.exists(p):
            continue
        with io.open(p, encoding="utf-8") as f:
            refs.update(pat.findall(f.read()))

    print("页面引用的下载文件：")
    dangling: list[str] = []
    for ref in sorted(refs):
        rel = ref[len("/download/"):]
        p = os.path.join(dl, rel)
        ok = os.path.exists(p)
        size = os.path.getsize(p) if ok else 0
        print(f"  {'OK  ' if ok else 'MISS'} {rel:34} {size:>12,} B")
        if not ok:
            dangling.append(rel)

    # ------------------------------------------------------------ 校验和复核
    sums = os.path.join(dl, "SHA256SUMS")
    sums_bad: list[str] = []
    if os.path.exists(sums):
        with io.open(sums, encoding="utf-8") as f:
            for line in f:
                line = line.strip()
                if not line:
                    continue
                expect, fname = line.split(None, 1)
                fname = fname.strip()
                p = os.path.join(dl, fname)
                if not os.path.exists(p):
                    sums_bad.append(f"{fname}: 不存在")
                    continue
                if sha256_file(p) != expect:
                    sums_bad.append(f"{fname}: SHA256 不匹配")
        print(f"\nSHA256SUMS 校验：{'全部通过' if not sums_bad else '有问题'}")
        for b in sums_bad:
            print("  " + b)
    else:
        missing.append("dist/SHA256SUMS")

    total = 0
    count = 0
    for dirpath, _dn, names in os.walk(www):
        for n in names:
            total += os.path.getsize(os.path.join(dirpath, n))
            count += 1
    print(f"\n发布目录：{count} 个文件，{total:,} 字节（{total / 1024 / 1024:.1f} MB）")
    print(f"输出：{www}")

    if missing:
        print("\n缺少源文件：")
        for m in missing:
            print("  " + m)
    if dangling:
        print("\n页面引用了但不存在的文件：", dangling)

    if missing or dangling or sums_bad:
        print("\n构建失败：请先补齐上述文件")
        return 1

    print("\n构建成功")
    return 0


if __name__ == "__main__":
    sys.exit(main())
