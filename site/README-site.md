# Veyra 官网（静态站点）

本地即可打开，不需要服务器。双击 `index.html` 就能预览。

## 文件说明

| 文件 | 作用 |
|---|---|
| `index.html` | 首页：产品介绍、功能、三步上手、常见问题 |
| `download.html` | 下载页：Windows / Android 产物 + Linux 构建说明、支持平台 |
| `docs.html` | 使用文档：图形界面操作、命令行、多网络、排障 |
| `style.css` | 全站样式（响应式，无外部依赖、无 CDN、无字体外链） |
| `veyra.png` / `veyra.ico` | Logo 与站点图标 |
| `version.json` | 版本清单（客户端据此检查更新） |
| `robots.txt` | 爬虫规则（允许抓取页面，禁止抓取安装脚本与二进制） |
| `sitemap.xml` | 站点地图，供搜索引擎提交 |

## 发布前要改的地方

1. **换成自己的域名**：把三个 HTML、`robots.txt`、`sitemap.xml` 里的
   `veyra.axzt.top` 替换为你自己的域名。
2. **上 HTTPS**：有域名后用 Let's Encrypt 签一张免费证书即可。
   参考仓库根目录的 `deploy/Caddyfile`。
3. **同步产物与清单**：把构建好的二进制放进 `download/`，
   并更新 `version.json` 里的 `size` / `sha256`——必须与实际文件一致，
   否则客户端校验会失败。
4. **提交站点地图并验证归属**：
   - Google Search Console：添加资源 → 验证 → 提交 `sitemap.xml`
   - Bing Webmaster Tools：同上（可直接从 GSC 导入）
   - 百度搜索资源平台：验证后提交 sitemap

## 产品定位口径（重要）

Veyra 1.0.0 是**完全开源**（MIT）且**支持自建服务端**的。站内文案必须与此一致：

- 可以且应当写：开源、可自托管、客户端可改服务器地址、端到端加密
- **不要**写「不支持自建服务器」「闭源」这类旧口径
- 不要宣称尚未实现的能力（前向保密、集群、服务端身份验证）
- 不要列出未实际构建的产物（例如 32 位 Windows、Linux i386/armv7）

安全相关的表述要如实：数据面是 ChaCha20-Poly1305，服务端只保存 `verify_key`；
但**当前没有前向保密**，密码泄露 + 流量被录制时历史数据可被解密。

## 本地预览

直接双击 `index.html`；或者起一个本地服务（推荐，路径行为与线上一致）：

```bash
# 在 site 目录下执行
python -m http.server 8080
# 浏览器打开 http://127.0.0.1:8080/
```
