# 观世音 Avalokite

一体千身，随类现形。开源的浏览器超管理器（Browser Hypervisor）。

> 站在重型虚拟机沙箱与脚本托管器之间的高自由度中间层：Playwright 源核工厂 + 全浏览器接管 + 组件化编排解构 + 极客调试 + AI Agent 开放面。

[![License](https://img.shields.io/badge/license-Apache--2.0-blue)](LICENSE)
[![Platform](https://img.shields.io/badge/platform-Windows%2010%2B%20x64-lightgrey)](#)
[![Stack](https://img.shields.io/badge/stack-Rust%20%2B%20Tauri%20v2-orange)](#)
[![Version](https://img.shields.io/badge/version-0.0.2--beta-green)](CHANGELOG.md)
[![Status](https://img.shields.io/badge/status-half--finished%20%C2%B7%20%E9%9A%8F%E7%BC%98%E5%BC%80%E5%8F%91-orange)](#)

> **项目状态：半成品 · 随缘开发。** 0.0.2 内测版仍在演进，功能、接口与行为可能随时间与兴趣调整；欢迎试用与反馈，但不承诺固定排期。

中文 · [English](README.en.md)

---

## 北极星

**做成最强开源的浏览器超管理器（Browser Hypervisor）。**

不做黑盒对抗的指纹浏览器，也不做重型虚拟机：在浏览器语义层把「隔离、接管、编辑、解构、冻结、自动化」做到开源世界里最自由、最诚实、最可组合。一具化身可以是真实浏览器，也可以是 Playwright 内核或任意本机客户端；用户始终拥有对自己浏览器的控制权与知情权。

---

## 这是什么，适合谁

**观世音 Avalokite** 是一个开源、纯本地、零采集的**浏览器超管理器**。它不引入 Docker 或重型虚拟机，也不做黑盒风控对抗，而是在浏览器语义层提供高自由度的隔离、接管、编辑、解构、冻结与自动化能力：

- **普通电脑用户**：用 Material 3 中文桌面界面一键多开与隔离浏览器；通过注册表与引擎探针通用接管本机已装任意浏览器（Chrome / Edge / Firefox / Brave / Vivaldi / Opera / **360安全 / 360极速 / QQ / 搜狗 / UC / 2345 / 猎豹**）、便携单内核目录或 Electron 应用，支持一键多开、4 档手机 UA 切换、自定义接管配方，并通过支持自动置顶弹窗与冷启动拉起的**通用协议/链接路由器**决定外部链接由哪具化身打开。
- **极客与开发者**：自由编辑任意化身的 Cookie（Netscape `cookies.txt` 往返）、书签（合并与 HTML 往返）、历史、扩展（支持 `.crx`/`.zip` 安装与 CRX3 规范 32 位 ID 校验）、离线 `Preferences`、物理组件切片移植、标签页、Storage、分项清理、`CacheStorage` 实时缓存替换与 `IndexedDB`；使用 11 套组件库一键换装；每化身独立微代理 + 热重载 HTTPS CDP `Fetch` 支持虚拟 `/etc/hosts`、域名屏蔽、纯 Rust O(1) EasyList 广告/追踪过滤（含 `@@` 例外）、每主机令牌桶限速、按资源类型实时屏蔽、后置 DNS SSRF 内网 CIDR 拦截与 HTTPS/HTTP 整页及局部 Body 实时改写；原生 **W3C WebDriver BiDi** 客户端免 geckodriver 打通 Firefox 深度操控与语义快照；内置单口回环 CDP/BiDi 网关（含 CSWSH 源校验、30s 心跳与空闲自动回收）、纯 Rust 零渲染极速抓取引擎「轻羽法相」（HTTP/HTTPS+gzip+CookieJar+SSRF 毫秒级抓取）、确定性时钟/随机数冻结（`window.__avkPump`）、只读离线站点取证镜像（SHA-256 与魔数核验）、64×40 视觉像素 Diff、无依赖 Shadow-DOM 页内「慧眼浮窗」（兼容无 CDP 的 Gecko/WebKit）、零注入主窗防截屏（`SetWindowDisplayAffinity`）、离线自检 `avk doctor`、一键相貌自检、HAR 1.2 / PDF 导出、热冻结/解冻与快照 Diff、Job 内存限额、进程树遥测与受反作弊保护的内存检索/字符串提取。
- **AI Agent 与自动化**：内置 CLI（`avk`）、**108 工具** MCP Server（`avk-mcp`，支持 stdio 与本地 HTTP 三级权限、`Mcp-Session-Id` 多 Agent 会话共享与隔离、`structuredContent.page_state` HTTP 状态透传、`--tools` 裁剪、标准 `annotations` 与 `$AVK_*` 密钥占位解析，覆盖 **155 条**普门指令）、单口回环 CDP/BiDi 网关与零依赖 JavaScript / Python SDK，提供 CDP `Accessibility.getFullAXTree` 预算化语义树（`[i axN]` 标记 + `[+N more]` 截断计数）、结构化 DOM Ref、15 动作平滑输入与跨 iframe 可操作性自动等待、Markdown 内容协商与非破坏性去噪、结构化数据（JSON-LD/OG/Meta/RFC 8288 `Link:`）提取、零渲染纯 Rust `fast.fetch`、智能等待（`settled`/`networkidle`/`wait_script`）、WebMCP 桥接、动作录制与 `$AVK_*` 脱敏/零 Token 确定性脚本回放、批量克隆启停与四大官方维护预设（无头 / 不抢鼠 Agent 有头 / 单内核极简 / 游戏 GPU+WASM）。

---

## 核心能力

### 1. 7 组件图谱：自由组合与解构
每一具化身由 7 个独立组件构成：**法相（内核）+ 居所（物理隔离数据目录）+ 行门（代理/闭关断网/微代理改写）+ 相貌（UA + Client Hints 同步 / 时区 / 语言 / 字体白名单 JS 遮蔽 / 硬件与 WebGL 参数）+ 法门（解压扩展与前置脚本）+ 窗口与资源 + 普门（CDP / MCP / SDK 接入）**。支持按预设一键组装，也支持把外部浏览器的配置目录拆解、跨化身置换组件或导出加密「法卷」（`.avpack`）迁移。

### 2. 四大官方维护化身预设
| 预设 | 定位 | 关键机制 |
|---|---|---|
| **无头浏览器** | 自动化 / CI / 轻量化工具 | `--headless=new`、精简后台服务、直出 CDP / MCP |
| **Agent 有头浏览器（不抢鼠）** | AI Agent 视觉任务 | 完整有头渲染与真实截图、离屏无激活窗口、全量走 CDP `Input.*` 派发点击键入，不抢占物理键鼠与焦点 |
| **单内核极简浏览器** | 纯净快速浏览 | 关闭同步、翻译、遥测与后台组件更新，极速冷启 |
| **游戏 / WASM 优化浏览器** | 网页游戏 / 重 WASM 计算 | 显式启用 ANGLE/D3D11 硬件 GPU、WebGL2/WebGPU、WASM SIMD 与关闭后台标签页降频 |

### 3. 全浏览器接管与协议路由器
- 自动扫描本机已装浏览器与 Playwright `kernels/`（遵循 `PLAYWRIGHT_BROWSERS_PATH` 目录布局）。
- 内置可插拔**接管配方（Adapter Recipe）**：Chrome、Edge、便携/单内核 Chromium、Firefox (Gecko)、Playwright WebKit、通用 Electron/CEF 与通用双核/国产客户端（独立目录 + `LOCALAPPDATA`/`APPDATA` 环境隔离 + 本地微代理手机 UA 改写）。
- **协议/链接路由器**：按协议与域名通配规则将外部链接精准派发到指定化身，或触发选择弹窗，支持用户主动注册/卸载 `HKCU` 协议入口。

### 4. 三内核真实能力矩阵（诚实标注）
| 能力 | Chromium / 外接 Chromium | Electron / 双核配方 | Gecko (Firefox) | WebKit (Playwright Win) |
|---|---|---|---|---|
| 物理目录隔离多开 | ✓ | ✓（含环境变量隔离） | ✓ (`-profile`) | ✓ |
| 独立代理 / 本地微代理 | ✓ | ✓ | ✓ (`user.js`) | ✓ (`--proxy`) |
| 完整远程控制（标签/Cookie/截图/JS） | ✓（CDP） | 视宿主是否保留调试口（缺失时走微代理） | ✓（原生 W3C WebDriver BiDi，免 geckodriver） | ×（可用微代理注入慧眼浮窗） |
| 扩展挂载 (`--load-extension`) | ✓ | × | × | × |
| 语义快照冻结 / 恢复 | ✓ | 视调试口支持 | ✓（BiDi 标签+Cookie+Storage） | × |

---

## 快速开始

### 运行环境
- **系统**：Windows 10 / 11 x64（需系统自带 WebView2 Runtime，Win11 与新版 Win10 已预装）。
- **发行形态**：
  - **精简版**：`Avalokite.exe` + `avk.exe` + `avk-mcp.exe` + `sdk/`（复用系统浏览器或按需下载 Playwright 内核）。
  - **全内核版**：精简版 + `kernels/` 内置 Playwright 三内核（Chromium / Gecko / WebKit）。

### 从源码构建
需要 Rust（1.85+，MSVC 工具链）。所有核心依赖在编译期完成，无外部运行时 DLL 依赖：

```powershell
# 运行全工作区测试
cargo test --workspace

# 构建 Release 桌面端、CLI 与 MCP Server
cargo build --release --workspace
```

产物位于 `target\release\`：
- `avalokite.exe` —— Tauri v2 桌面主程序（内置基于 Material 3 的自实现 UI，默认杨柳青主题色，支持昼夜跟随系统与 8 语切换）
- `avk.exe` —— 命令行工具与协议路由入口
- `avk-mcp.exe` —— AI Agent MCP Server（stdio / 本地 HTTP）

可选拉取 Playwright 三内核到 `kernels/`：
```powershell
$env:PLAYWRIGHT_BROWSERS_PATH = "$PWD\kernels"
npx playwright install chromium firefox webkit
```

---

## CLI / MCP / SDK 接入

所有接口默认仅监听 `127.0.0.1`（普门端口默认 `17890`）：

```powershell
# 启动本地普门服务
.\target\release\avk.exe daemon --port 17890

# 创建并启动一个 Agent 有头化身
.\target\release\avk.exe --server http://127.0.0.1:17890 avatar create-preset "Agent-1" --preset agent_headed
.\target\release\avk.exe --server http://127.0.0.1:17890 avatar launch <AVATAR_ID>
```

**MCP 客户端配置（Claude Desktop / Cursor / Antigravity）**：
```json
{
  "mcpServers": {
    "avalokite": {
      "command": "avk-mcp.exe",
      "args": ["--stdio", "--tier", "manage", "--pumen-url", "http://127.0.0.1:17890"]
    }
  }
}
```
权限支持三档：`readonly`（只读查看与截图）/ `manage`（管理与操控化身）/ `admin`（含 JS 执行、页面替换、删除与内存只读检查）。

官方零依赖 SDK 见 [sdk/js/README.md](sdk/js/README.md) 与 [sdk/python/README.md](sdk/python/README.md)。

---

## 架构概览

```text
  [Tauri v2 GUI (自实现 M3 UI)]    [avk CLI]    [avk-mcp]    [JS / Python SDK]
                     \                  |           |               /
                      └──────── 普门统一命令协议 (127.0.0.1) ────────┘
                                        |
              avk-runtime（编排 / 本地 HTTP 服务 / 轮回调度 / 协议路由）
              ├── avk-core   （零 Win32 核心：7 组件模型 / SQLite / 预设 / 配方 / 法卷 / 快照）
              ├── avk-cdp    （原生异步 CDP / 标签 / Cookie / 示现 / Agent 输入 / Fetch）
              ├── avk-proxy  （每化身微代理 / 上游代理链 / 闭关断网 / 请求与页面改写）
              └── avk-win    （Windows 特权层：Job Object / 回收站 / 窗口 / 受控调试 / 协议注册）
```

---

## 已知边界与天花板（诚实声明）

1. **不做黑盒风控对抗**：观世音不内置反检测规则库。不魔改浏览器网络栈的前提下，底层 TLS/JA3 与 HTTP/2 握手特征不可伪造。
2. **内存现实**：每一具运行中的化身是独立浏览器进程树，单实例约 200–350 MB；管理端本身按需拉起内核，不常驻闲置引擎。
3. **Chrome 127+ ABE 与 Chrome 151+ ACG**：Chrome 127+ 启用 App-Bound Encryption，离线直接复制磁盘 Cookie 文件跨机无效，跨机迁移请使用内置 CDP Cookie 通道；Chrome 151+ ACG 封死 C++ DirectWrite 字体 Hook，字体隔离由 JS/CDP 层提供。
4. **安全红线**：极客进程/内存检查严格限定在受管化身进程树内，内置反作弊与核心系统进程黑名单保护；删除一律走回收站。

---

## 最新更新（v0.0.2）

> 完整历史见 [CHANGELOG.md](CHANGELOG.md)。

- 变更（2026-12-19）：按恒烈指示移除全部夸克专项（内核类型、专属配方、手机 UA 预设与模板、演示数据与测试）；视觉/交互验收改由后续更强模型以 computer use 自行完成；应用图标换为三叶轮回结新图标。
- 新增功能：重启为 Rust + Tauri v2 通用浏览器超管理器架构，落地 7 组件图谱、11 套内置组件库、离线 `Preferences` 读写与物理组件切片移植、四大官方预设、Windows 注册表通用发现与 17 套通用/主流/国产接管配方（含 360/QQ/搜狗/UC/2345/猎豹/Brave/Vivaldi/Opera 及任意 `.exe` 静态与实机探针、自定义持久化配方）、Playwright 一键安装器、带冷启动拉起与自动置顶弹窗的通用协议路由器、书签/历史/扩展（CRX2/CRX3 规范 ID 校验/ZIP）/Netscape Cookie/分项清理、真实 `CacheStorage` 替换与 `IndexedDB`、HAR 1.2 与 PDF 导出、热重载 HTTPS+HTTP CDP `Fetch`（含按资源类型屏蔽）与每化身虚拟 `/etc/hosts`/屏蔽/EasyList 过滤/每主机令牌桶限速/SSRF 内网 CIDR 防护微代理、原生 W3C WebDriver BiDi 客户端打通 Firefox 深度控制与语义快照、纯 Rust 零渲染极速抓取引擎「轻羽法相」（`fast.fetch` HTTP/HTTPS+gzip+CookieJar+内容协商+RFC 8288 `Link:`）、CDP `AXTree` 预算化语义树与 `PageState` HTTP 状态码、单口回环 CDP/BiDi 网关（CSWSH 校验+30s 心跳+空闲回收）、15 动作平滑输入与跨 iframe 可操作性等待、Markdown 去噪与结构化数据提取、智能等待与 WebMCP、动作录制/`$AVK_*` 脱敏/零 Token 确定性回放、确定性时钟冻结/只读站点镜像/64×40 视觉像素 Diff、无依赖 Shadow-DOM「慧眼浮窗」、零注入主窗防截屏、纯本地离线 `avk doctor`、`avk-mcp` **108 工具**服务器（`Mcp-Session-Id` 多 Agent 共享+`structuredContent.page_state`+`--tools` 裁剪+标准注解，**155 普门指令**）与 JS/Python 零依赖 SDK。
- 新增功能：接入基于 Material 3 的自实现 UI 与无原生边框统一桌面外壳（Win11 DWM 圆角、无搜索清爽顶栏拖拽与窗控、主窗防截屏、`168px` 横向紧凑侧栏、统一 M3 控件边框、杨柳青默认种子、8 语框架 `zh/en` **855 键**完整）。
- 变更：取消强制遮词限制，保留品牌主概念词，常规设置项面向普通用户直白可读。
- 验证：**165/165** 工作区单测、7 项合规机检、Playwright 四维交互回归、**29/29** 实机浏览器端到端验收（含真实 Firefox 153 BiDi 与零浏览器轻羽 HTTPS/gzip/SSRF 实测）与 S1–S7 **7/7** 原始提示词真机验收全部通过。

---

## 许可与致谢

本项目采用 **Apache License 2.0** 开源，详见 [LICENSE](LICENSE) 与第三方声明 [NOTICE](NOTICE)。UI 为基于 Material 3 的自实现方案，不含任何非商用字库。
