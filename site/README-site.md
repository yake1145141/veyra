# Veyra 官网（静态站点）

本地即可打开，不需要服务器。双击 `index.html` 就能预览。

## 文件说明

| 文件 | 作用 |
|---|---|
| `index.html` | 首页：产品介绍、功能、三步上手、常见问题 |
| `download.html` | 下载页：Windows 安装包 + Linux 一键安装命令、系统要求 |
| `docs.html` | 使用文档：图形界面操作、命令行、多网络、排障 |
| `style.css` | 全站样式（响应式，无外部依赖、无 CDN、无字体外链） |
| `veyra.png` / `veyra.ico` | Logo 与站点图标 |
| `robots.txt` | 爬虫规则（允许抓取页面，禁止抓取安装脚本与二进制） |
| `sitemap.xml` | 站点地图，供搜索引擎提交 |

## 已做的 SEO 工作

- 每页独立的 `<title>` / `meta description` / `meta keywords`
- `<link rel="canonical">`、`og:` / `twitter:` 社交分享卡片
- **结构化数据 JSON-LD**：`SoftwareApplication` + `Organization` + `FAQPage`（首页）、`DownloadAction`（下载页）、`TechArticle`（文档页）
- 语义化标签：`header/nav/main/section/article/footer`、单页唯一 `h1`、层级化 `h2/h3`
- 图片带 `alt`，页面纯静态、无 JS 阻塞，移动端响应式
- `robots.txt` + `sitemap.xml`

## 发布前要改的地方（3 步）

1. **换成自己的域名**：把三个 HTML 里的 `http://150.242.246.20` 全局替换为你的域名（如 `https://veyra.example.com`），`robots.txt` 和 `sitemap.xml` 里也各有一处。
2. **上 HTTPS**：搜索引擎对 HTTPS 站点更友好。有域名后用 Let's Encrypt 签一张免费证书即可。
3. **提交站点地图并验证归属**：
   - Google Search Console：添加资源 → 验证（HTML 标签方式最方便）→ 提交 `sitemap.xml`
   - Bing Webmaster Tools：同上（可直接从 GSC 导入）
   - 百度搜索资源平台：验证后提交 sitemap（国内收录主要看百度）

   验证用的 `<meta name="google-site-verification" content="...">` 之类的标签，加到对应页面 `<head>` 里即可。

## 产品定位口径（重要）

Veyra 目前是**闭源软件**，且**不支持自建总服务器**：客户端内置官方服务器地址（界面上不显示、不可修改）。
因此站内文案必须避免「自建服务器 / 自己部署总服务器 / 开源」这类表述，已按这个口径调整：

- 主标题与页脚：`一键组网工具`、`私有虚拟局域网`（不用「自建」）
- FAQ 明确写明：**不支持自建服务器**、**闭源免费**；这两条也写进了 `FAQPage` 结构化数据
- 文档页只公开客户端命令，不写服务器端命令（`supernode` / `admin`）

## 本地预览

直接双击 `index.html`；或者起一个本地服务（推荐，路径行为与线上一致）：

```bash
# 在 site 目录下执行
python -m http.server 8080
# 浏览器打开 http://127.0.0.1:8080/
```

## 说明

下载按钮指向现有的文件服务器（`http://150.242.246.20/...`），所以即使站点只在本地打开，下载链接也能正常使用。
