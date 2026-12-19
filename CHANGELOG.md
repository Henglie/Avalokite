# 更新日志 · CHANGELOG

所有版本的用户可见变更记录于此。同一锁定版本内的多次更新合并在同一版本段内。

---

## [0.0.2] - Unreleased（开发中 · 架构重启内测锁定版）

### 变更（2026-12-19）
- 移除全部夸克专项（内核类型、专属配方、手机 UA 预设与模板、协议路由、演示数据与测试）；接管配方改为 17 套通用/主流/国产配方。
- 应用图标重绘为三叶轮回结（triquetra）+ 金色法轮芯，松绿圆角底；`res/avalokite.svg` 为新源图。
- 视觉/交互验收口径改由后续更强模型以 computer use 自行完成（不再等待人工点验）。

### 新增功能
- 启动 Rust + Tauri v2 跨平台核心架构重构（Windows 10+ 优先，核心层零 Win32 依赖），保留旧 C++17 源码作历史对照并复用可选 `AvalokiteHook.dll`。
- 新增 7 组件化身图谱模型（法相内核 / 居所数据 / 行门网络 / 相貌示现 / 法门扩展脚本 / 窗口资源 / 普门接入）、11 套内置组件库模板、离线 Chromium `Preferences` 原子读写以及物理居所拆解与无损切片移植（书签/配置/扩展/LocalStorage/IndexedDB/缓存），支持批量克隆/启停、阅后即焚自动回收与加密法卷迁移。
- 新增四大官方维护化身预设：无头浏览器（Headless）、Agent 不抢鼠有头浏览器（离屏无激活 + CDP 输入/截图、结构化 DOM Ref、`wait_for`、滚动、媒体仿真与 `Page.printToPDF` 导出）、单内核极简浏览器、游戏 GPU/WASM 优化浏览器，以及每化身独立下载目录隔离。
- 新增通用浏览器接管与探测体系：通过 Windows 注册表 `StartMenuInternet` 与 `App Paths` 自动发现本机任意已装浏览器，内置 17 套通用/主流/国产配方（覆盖通用便携 Chromium、通用国产双核、Electron/CEF、Gecko、WebKit、Chrome、Edge、Brave、Vivaldi、Opera、360安全、360极速、QQ浏览器、搜狗高速、UC、2345、猎豹），支持对任意 `.exe` 或便携目录进行静态引擎识别、隔离实机能力探针与自定义配方持久化，以及支持持久化待选队列、冷启动自动拉起与置顶弹窗的通用协议/链接路由器。
- 新增化身全量状态管理、每化身独立 Loopback 本地微代理（`127.0.0.1`）与实时热重载 HTTPS+HTTP CDP `Fetch` 改写：支持 Netscape `cookies.txt` 往返、书签 CRUD/合并/HTML 往返、历史临时副本只读查询、扩展清单解析与 `.crx`（CRX2/CRX3）/ `.zip` 扩展包安全安装、分项浏览数据清理、真实 `CacheStorage` 缓存替换与 `IndexedDB` 检视、HAR 1.2 导出，以及每化身虚拟 `/etc/hosts`（支持 HTTP+HTTPS CONNECT）、通配域名拦截、模拟延迟、Header 增删/去缓存与 HTTPS/HTTP 局部 Body 实时热改写。
- 新增扩展相貌示现（`navigator.userAgentData` 高熵同步、地理位置、屏幕尺寸/色深、Canvas/Audio/ClientRects 确定性扰动、WebRTC JS 过滤、MediaDevices 脱敏、Battery API 屏蔽、Extra HTTP Headers）与扩维一键相貌自检验证。
- 新增语义快照热冻结/热解冻与快照 Diff 对比，以及极客调试面（原始 CDP、进程树挂起恢复、Job Object 内存限额、进程树内存/线程实时遥测、受反作弊白名单保护的只读模块/内存视图、64MB 特征检索与 32MB 可打印字符串提取）。
- 新增开放三件套与单口回环 CDP/BiDi 网关：`127.0.0.1` 普门内置单口 CDP/BiDi 反向代理网关（`/cdp/<id>/json/*` 与 WebSocket 中继、CSWSH Origin 严格校验、30s WS 心跳与空闲自动回收、优雅停机冲刷 Cookie）、`avk` CLI、`avk-mcp` **108 工具** MCP Server（stdio + 本地 HTTP 三级权限、`Mcp-Session-Id` 多 Agent 会话共享/隔离、`structuredContent.page_state` 状态透传、`--tools` 工具子集裁剪、`--list-tools`、标准 `annotations` 与 `$AVK_*` 密钥占位解析，覆盖 **155 条**统一兼容 `id`/`avatar_id` 的普门指令）、MCP 客户端配置一键生成与零依赖 JavaScript / Python 官方 SDK。
- 新增 W3C WebDriver BiDi 深度控制、纯 Rust 零渲染极速抓取与 AI/安全增强：原生无 geckodriver 的 W3C WebDriver BiDi 客户端打通 Firefox/Gecko 深度受控（标签、Cookie、Storage、前置脚本、JS 执行、PNG 截图、Markdown/结构化提取与语义快照冻结还原）；纯 Rust 零渲染极速抓取引擎「轻羽法相」（`fast.fetch`，零浏览器进程，几 MB 内存、毫秒级支持 HTTP/HTTPS、gzip/deflate、重定向、命名 CookieJar、上游代理、后置 DNS SSRF 防护、`Accept: text/markdown` 内容协商、RFC 8288 `Link:` 响应头解析与 HTML→Markdown/结构化提取）；CDP `Accessibility.getFullAXTree` 预算化语义树（`[i axN]` 交互标记 + `[+N more]` 截断计数）与 `PageState` HTTP 状态码采集；纯 Rust O(1) EasyList 广告/追踪过滤（含 `@@` 例外规则）与每主机令牌桶限速；15 动作平滑输入引擎（Fitts 贝塞尔轨迹、Windows 格齿滚轮、跨 iframe/Shadow DOM 可操作性自动等待）、智能等待（`settled`/`networkidle`/`wait_script`）、WebMCP 桥接、动作录制与 `$AVK_*` 脱敏/零 Token 确定性回放、确定性时钟冻结（`window.__avkPump`）、只读离线站点取证镜像（SHA-256 + 魔数核验）、大帧截图自降级与 64×40 视觉像素 Diff、无依赖 Shadow-DOM 页内「慧眼浮窗」、CRX3 规范 32 位扩展 ID 校验、零注入主窗防截屏保护（复用 Apache-2.0 `AkashaVeil`）及纯本地离线 `system.doctor` 体检。
- 接入去天珩字库的自实现 M3 UI 与无原生边框统一桌面外壳（`decorations: false` + Win11 DWM 圆角 + 无搜索清爽可拖拽顶栏与最小化/最大化/关闭 + 外链自动置顶唤起 + 主窗防截屏开关 + 四边/四角缩放、杨柳青默认种子色、`168px` 横向紧凑胶囊侧栏、全界面统一 M3 边框与自定义 `<select>`、8 语框架 `zh/en` **856 键**全对称，全部 **150 条**前端交互指令完整接入 7 大工作台）。

### 变更
- 建立新版治理文档体系（`agent.md`、`PROGRESS.md`、`发布清单.md`、`多Agent协作.md`），旧交接与旧任务板完整归档至 `docs/archive/`。
- 取消旧版“强制遮蔽代理/Cookie/指纹/沙箱裸词”限制，保留品牌主概念词，让常规配置面向普通用户直白可读。
- 国际化从旧版 2+1 档升级为中大型 8 语档（`zh/en/es/fr/de/ja/ko/ru`，开发期维护 `zh/en`，缺译统一回退中文）。

### 已知限制
- 严守非目标：不内置持续对抗的风控黑盒指纹库；不魔改内核前提下无法伪造底层 TLS/JA3 与 HTTP/2 握手特征。
- Chromium 系为全功能形态；Gecko / WebKit 受限于引擎协议与 Windows 构建差异，以支持矩阵如实标注能力边界。
- 本版本为内测锁定版，macOS / Linux / 鸿蒙端打包延期至 Windows 稳固后。

---

## [0.1.0-legacy-cpp] - 历史 C++17 内部里程碑（未公开发布）

- 2026-07-26 ~ 2026-08-31 完成的 26 轮 C++17 + WebView2 原型开发（详见 `docs/changelog.md` 与 `docs/archive/PROGRESS-2026-08-31.md`），其研究结论、三内核实测数据、`AvalokiteHook.dll` 与三瓣莲图标已由 `0.0.2` 继承。
