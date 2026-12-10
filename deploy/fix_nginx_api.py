"""修复 nginx 配置中被 PowerShell 插值破坏的 proxy_set_header。

PowerShell 的 @"..."@ here-string 会展开 $host 之类的变量，
导致 nginx 配置里出现 System.Management.Automation... 和空参数。
这里用纯 Python 写回正确的字面量。
"""

import io

CORRECT = (
    "        proxy_set_header Host $host;\n"
    "        proxy_set_header X-Real-IP $remote_addr;\n"
    "        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;\n"
    "        proxy_set_header X-Forwarded-Proto $scheme;\n"
)

BROKEN_MARKERS = (
    "System.Management.Automation",
    "proxy_set_header X-Real-IP ;",
    "proxy_set_header X-Forwarded-For ;",
    "proxy_set_header X-Forwarded-Proto ;",
)

for path in ("nginx-veyra-ssl.conf", "nginx-veyra-site.conf"):
    with io.open(path, encoding="utf-8") as f:
        s = f.read()

    if not any(m in s for m in BROKEN_MARKERS):
        print(f"{path}: 无需修复")
        continue

    out = []
    skip_until_close = False
    for line in s.split("\n"):
        st = line.strip()
        if (st.startswith("proxy_set_header")
                and ("System.Management.Automation" in st
                     or st in ("proxy_set_header X-Real-IP ;",
                               "proxy_set_header X-Forwarded-For ;",
                               "proxy_set_header X-Forwarded-Proto ;"))):
            # 第一个坏行替换成完整的四行
            if not skip_until_close:
                out.append(CORRECT.rstrip("\n"))
                skip_until_close = True
            continue
        out.append(line)

    new = "\n".join(out)
    with io.open(path, "w", encoding="utf-8", newline="\n") as f:
        f.write(new)
    print(f"{path}: 已修复")

# 复查
for path in ("nginx-veyra-ssl.conf", "nginx-veyra-site.conf"):
    with io.open(path, encoding="utf-8") as f:
        s = f.read()
    ok = ("System.Management.Automation" not in s
          and "proxy_set_header Host $host;" in s
          and "proxy_set_header X-Real-IP $remote_addr;" in s)
    print(f"{path}: {'OK' if ok else 'STILL BROKEN'}")
