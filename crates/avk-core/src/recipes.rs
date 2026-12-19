use crate::error::{AvkError, Result};
use crate::model::*;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

const ANDROID_CHROME_UA: &str = "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36";
const IOS_SAFARI_UA: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 17_6 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.6 Mobile/15E148 Safari/604.1";
const ANDROID_EDGE_UA: &str = "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36 EdgA/131.0.0.0";
const ANDROID_WEBVIEW_UA: &str = "Mozilla/5.0 (Linux; Android 14; Generic Mobile Build/UQ1A.240205.002; wv) AppleWebKit/537.36 (KHTML, like Gecko) Version/4.0 Chrome/131.0.6778.81 Mobile Safari/537.36";

/// Reusable mobile User-Agent + viewport emulation presets across all browser engines.
pub fn mobile_ua_presets() -> Vec<MobileUaPreset> {
    vec![
        MobileUaPreset {
            id: "android-chrome".into(),
            name: "Android Chrome (Pixel 8)".into(),
            user_agent: ANDROID_CHROME_UA.into(),
            platform: "Linux armv8l".into(),
            viewport_width: 412,
            viewport_height: 915,
            device_scale_factor: 2.625,
        },
        MobileUaPreset {
            id: "ios-safari".into(),
            name: "iOS Safari (iPhone 15)".into(),
            user_agent: IOS_SAFARI_UA.into(),
            platform: "iPhone".into(),
            viewport_width: 390,
            viewport_height: 844,
            device_scale_factor: 3.0,
        },
        MobileUaPreset {
            id: "android-edge".into(),
            name: "Android Edge Mobile".into(),
            user_agent: ANDROID_EDGE_UA.into(),
            platform: "Linux armv8l".into(),
            viewport_width: 412,
            viewport_height: 915,
            device_scale_factor: 2.625,
        },
        MobileUaPreset {
            id: "android-webview".into(),
            name: "Android Generic WebView".into(),
            user_agent: ANDROID_WEBVIEW_UA.into(),
            platform: "Linux armv8l".into(),
            viewport_width: 393,
            viewport_height: 851,
            device_scale_factor: 2.75,
        },
    ]
}

/// Built-in takeover adapter recipes covering universal engines, mainstream browsers,
/// and domestic / dual-core / regional clients.
pub fn builtin_recipes() -> Vec<AdapterRecipe> {
    vec![
        // ─── Universal Generic Recipes ──────────────────────────────────────
        AdapterRecipe {
            id: "portable-chromium".into(),
            name: "通用便携 / 单内核 Chromium 文件夹".into(),
            kernel_kind: KernelKind::ExternalChromium,
            description: "接管任意解压目录的便携版 Chromium、Ungoogled Chromium、百分/星愿等单内核浏览器可执行文件。".into(),
            verification_status: "verified".into(),
            detect_exe_names: vec![
                "chromium.exe".into(),
                "headless_shell.exe".into(),
                "chrome-headless-shell.exe".into(),
                "twinkstar.exe".into(),
            ],
            default_install_paths: vec![],
            user_data_dir_flag: Some("--user-data-dir".into()),
            cdp_port_flag: Some("--remote-debugging-port".into()),
            proxy_flag: Some("--proxy-server".into()),
            ua_flag: Some("--user-agent".into()),
            extra_args: vec!["--no-first-run".into(), "--no-default-browser-check".into()],
            isolate_env_dirs: false,
            recommend_local_proxy: false,
            recommend_tier2_hook: false,
            associated_schemes: vec!["http".into(), "https".into()],
            default_mobile_ua: Some(ANDROID_CHROME_UA.into()),
            notes: "适合自由拆解便携浏览器的 User Data 文件夹并导入为受管化身，支持完整 CDP 与扩展目录挂载。".into(),
            is_custom: false,
            category: "universal".into(),
        },
        AdapterRecipe {
            id: "universal-dualcore".into(),
            name: "通用国产双核浏览器（Chromium + 兼容内核）".into(),
            kernel_kind: KernelKind::ExternalChromium,
            description: "面向任意国产双核或外壳定制 Chromium 浏览器：默认启用 --user-data-dir 与 LOCALAPPDATA/APPDATA/TEMP 环境目录隔离，并开启本地微代理保障网络层 UA/响应改写与多开互不串号。".into(),
            verification_status: "experimental".into(),
            detect_exe_names: vec![],
            default_install_paths: vec![],
            user_data_dir_flag: Some("--user-data-dir".into()),
            cdp_port_flag: Some("--remote-debugging-port".into()),
            proxy_flag: Some("--proxy-server".into()),
            ua_flag: Some("--user-agent".into()),
            extra_args: vec!["--no-first-run".into()],
            isolate_env_dirs: true,
            recommend_local_proxy: true,
            recommend_tier2_hook: false,
            associated_schemes: vec!["http".into(), "https".into()],
            default_mobile_ua: Some(ANDROID_CHROME_UA.into()),
            notes: "当未知国产双核浏览器忽略单一 --user-data-dir 或裁剪部分 CDP 开关时，环境目录重定向 + 本地微代理仍能确保独立会话与代理改写。".into(),
            is_custom: false,
            category: "universal".into(),
        },
        AdapterRecipe {
            id: "electron-generic".into(),
            name: "通用 Electron / CEF 类浏览器客户端".into(),
            kernel_kind: KernelKind::Electron,
            description: "接管基于 Electron / CEF 打包的桌面应用，通过目录环境隔离 + 远程调试口 + 本地微代理实现多开与调试。".into(),
            verification_status: "experimental".into(),
            detect_exe_names: vec!["electron.exe".into()],
            default_install_paths: vec![],
            user_data_dir_flag: Some("--user-data-dir".into()),
            cdp_port_flag: Some("--remote-debugging-port".into()),
            proxy_flag: Some("--proxy-server".into()),
            ua_flag: Some("--user-agent".into()),
            extra_args: vec![],
            isolate_env_dirs: true,
            recommend_local_proxy: true,
            recommend_tier2_hook: false,
            associated_schemes: vec![],
            default_mobile_ua: Some(ANDROID_CHROME_UA.into()),
            notes: "部分 Electron 客户端需结合本地微代理完成网络层改写，并依赖环境目录隔离绕开单实例配置锁。".into(),
            is_custom: false,
            category: "universal".into(),
        },
        AdapterRecipe {
            id: "firefox-gecko".into(),
            name: "通用 Gecko / Firefox 系".into(),
            kernel_kind: KernelKind::Gecko,
            description: "接管 Mozilla Firefox、Waterfox、LibreWolf、Playwright Firefox 等 Gecko 内核浏览器：使用 -profile 独立目录 + 自动生成 user.js 配置代理与 UA。".into(),
            verification_status: "verified".into(),
            detect_exe_names: vec![
                "firefox.exe".into(),
                "waterfox.exe".into(),
                "librewolf.exe".into(),
            ],
            default_install_paths: vec![
                r"C:\Program Files\Mozilla Firefox\firefox.exe".into(),
                r"C:\Program Files (x86)\Mozilla Firefox\firefox.exe".into(),
            ],
            user_data_dir_flag: Some("-profile".into()),
            cdp_port_flag: None,
            proxy_flag: None,
            ua_flag: None,
            extra_args: vec!["-no-remote".into()],
            isolate_env_dirs: false,
            recommend_local_proxy: false,
            recommend_tier2_hook: false,
            associated_schemes: vec!["http".into(), "https".into()],
            default_mobile_ua: Some(
                "Mozilla/5.0 (Android 14; Mobile; rv:132.0) Gecko/132.0 Firefox/132.0".into(),
            ),
            notes: "Firefox 已废弃 CDP，远程自动化需 WebDriver BiDi；本适配器提供隔离分身、代理与 UA 配置。".into(),
            is_custom: false,
            category: "universal".into(),
        },
        AdapterRecipe {
            id: "webkit-playwright".into(),
            name: "Playwright WebKit（Windows 构建）".into(),
            kernel_kind: KernelKind::WebKit,
            description: "基于 Playwright Windows WebKit / MiniBrowser 构建的轻量隔离实例。".into(),
            verification_status: "verified".into(),
            detect_exe_names: vec!["Playwright.exe".into(), "MiniBrowser.exe".into()],
            default_install_paths: vec![],
            user_data_dir_flag: None,
            cdp_port_flag: None,
            proxy_flag: Some("--proxy".into()),
            ua_flag: None,
            extra_args: vec![],
            isolate_env_dirs: true,
            recommend_local_proxy: false,
            recommend_tier2_hook: false,
            associated_schemes: vec![],
            default_mobile_ua: Some(IOS_SAFARI_UA.into()),
            notes: "Windows WebKit 构建不支持扩展、不支持 CDP，定位为跨引擎验证与轻量隔离。".into(),
            is_custom: false,
            category: "universal".into(),
        },
        // ─── Mainstream Installed Browsers ──────────────────────────────────
        AdapterRecipe {
            id: "chrome-installed".into(),
            name: "Google Chrome（本机安装 / 便携版）".into(),
            kernel_kind: KernelKind::ExternalChromium,
            description: "标准 Chromium 命令行隔离 + 完整 CDP 接管，支持 Cookie/标签/代理/扩展/脚本全量编辑。".into(),
            verification_status: "verified".into(),
            detect_exe_names: vec!["chrome.exe".into()],
            default_install_paths: vec![
                r"C:\Program Files\Google\Chrome\Application\chrome.exe".into(),
                r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe".into(),
                r"%LOCALAPPDATA%\Google\Chrome\Application\chrome.exe".into(),
            ],
            user_data_dir_flag: Some("--user-data-dir".into()),
            cdp_port_flag: Some("--remote-debugging-port".into()),
            proxy_flag: Some("--proxy-server".into()),
            ua_flag: Some("--user-agent".into()),
            extra_args: vec!["--no-first-run".into(), "--no-default-browser-check".into()],
            isolate_env_dirs: false,
            recommend_local_proxy: false,
            recommend_tier2_hook: false,
            associated_schemes: vec!["http".into(), "https".into()],
            default_mobile_ua: Some(ANDROID_CHROME_UA.into()),
            notes: "Chrome 127+ 启用 App-Bound Encryption (ABE)，跨机迁移登录态推荐走 CDP Cookie 导出导入。".into(),
            is_custom: false,
            category: "mainstream".into(),
        },
        AdapterRecipe {
            id: "edge-installed".into(),
            name: "Microsoft Edge（本机安装）".into(),
            kernel_kind: KernelKind::ExternalChromium,
            description: "系统预装 Edge 隔离接管，完整支持 CDP 与扩展目录挂载。".into(),
            verification_status: "verified".into(),
            detect_exe_names: vec!["msedge.exe".into()],
            default_install_paths: vec![
                r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe".into(),
                r"C:\Program Files\Microsoft\Edge\Application\msedge.exe".into(),
            ],
            user_data_dir_flag: Some("--user-data-dir".into()),
            cdp_port_flag: Some("--remote-debugging-port".into()),
            proxy_flag: Some("--proxy-server".into()),
            ua_flag: Some("--user-agent".into()),
            extra_args: vec!["--no-first-run".into(), "--no-default-browser-check".into()],
            isolate_env_dirs: false,
            recommend_local_proxy: false,
            recommend_tier2_hook: false,
            associated_schemes: vec!["http".into(), "https".into()],
            default_mobile_ua: Some(ANDROID_EDGE_UA.into()),
            notes: "Windows 10/11 开箱即用，支持无头与有头双模式。".into(),
            is_custom: false,
            category: "mainstream".into(),
        },
        AdapterRecipe {
            id: "brave-browser".into(),
            name: "Brave Browser".into(),
            kernel_kind: KernelKind::ExternalChromium,
            description: "Brave（Chromium 内核）标准隔离接管，支持独立 --user-data-dir、完整 CDP 与扩展加载。".into(),
            verification_status: "verified".into(),
            detect_exe_names: vec!["brave.exe".into()],
            default_install_paths: vec![
                r"C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe".into(),
                r"C:\Program Files (x86)\BraveSoftware\Brave-Browser\Application\brave.exe".into(),
                r"%LOCALAPPDATA%\BraveSoftware\Brave-Browser\Application\brave.exe".into(),
            ],
            user_data_dir_flag: Some("--user-data-dir".into()),
            cdp_port_flag: Some("--remote-debugging-port".into()),
            proxy_flag: Some("--proxy-server".into()),
            ua_flag: Some("--user-agent".into()),
            extra_args: vec!["--no-first-run".into(), "--no-default-browser-check".into()],
            isolate_env_dirs: false,
            recommend_local_proxy: false,
            recommend_tier2_hook: false,
            associated_schemes: vec!["http".into(), "https".into()],
            default_mobile_ua: Some(ANDROID_CHROME_UA.into()),
            notes: "兼容标准 Chromium 命令行参数与 CDP 调试接口，可与本机 Brave 常规配置完全隔离并存。".into(),
            is_custom: false,
            category: "mainstream".into(),
        },
        AdapterRecipe {
            id: "vivaldi-browser".into(),
            name: "Vivaldi".into(),
            kernel_kind: KernelKind::ExternalChromium,
            description: "Vivaldi（Chromium 内核）隔离接管，完整支持 CDP 调试与多化身并行。".into(),
            verification_status: "verified".into(),
            detect_exe_names: vec!["vivaldi.exe".into()],
            default_install_paths: vec![
                r"%LOCALAPPDATA%\Vivaldi\Application\vivaldi.exe".into(),
                r"C:\Program Files\Vivaldi\Application\vivaldi.exe".into(),
            ],
            user_data_dir_flag: Some("--user-data-dir".into()),
            cdp_port_flag: Some("--remote-debugging-port".into()),
            proxy_flag: Some("--proxy-server".into()),
            ua_flag: Some("--user-agent".into()),
            extra_args: vec!["--no-first-run".into(), "--no-default-browser-check".into()],
            isolate_env_dirs: false,
            recommend_local_proxy: false,
            recommend_tier2_hook: false,
            associated_schemes: vec!["http".into(), "https".into()],
            default_mobile_ua: Some(ANDROID_CHROME_UA.into()),
            notes: "Vivaldi 内置界面层作为扩展页面运行，通过 CDP 连接 page target 时自动操作网页标签。".into(),
            is_custom: false,
            category: "mainstream".into(),
        },
        AdapterRecipe {
            id: "opera-browser".into(),
            name: "Opera / Opera GX".into(),
            kernel_kind: KernelKind::ExternalChromium,
            description: "Opera 与 Opera GX（Chromium 内核）多化身接管，支持独立 --user-data-dir、CDP 与代理覆盖。".into(),
            verification_status: "experimental".into(),
            detect_exe_names: vec!["opera.exe".into(), "launcher.exe".into()],
            default_install_paths: vec![
                r"%LOCALAPPDATA%\Programs\Opera\opera.exe".into(),
                r"%LOCALAPPDATA%\Programs\Opera\launcher.exe".into(),
                r"%LOCALAPPDATA%\Programs\Opera GX\opera.exe".into(),
                r"%LOCALAPPDATA%\Programs\Opera GX\launcher.exe".into(),
                r"C:\Program Files\Opera\opera.exe".into(),
            ],
            user_data_dir_flag: Some("--user-data-dir".into()),
            cdp_port_flag: Some("--remote-debugging-port".into()),
            proxy_flag: Some("--proxy-server".into()),
            ua_flag: Some("--user-agent".into()),
            extra_args: vec!["--no-first-run".into(), "--no-default-browser-check".into()],
            isolate_env_dirs: false,
            recommend_local_proxy: false,
            recommend_tier2_hook: false,
            associated_schemes: vec!["http".into(), "https".into()],
            default_mobile_ua: Some(ANDROID_CHROME_UA.into()),
            notes: "优先指向 opera.exe；若安装目录仅暴露 launcher.exe，其会自动透传 --user-data-dir 与 --remote-debugging-port。".into(),
            is_custom: false,
            category: "mainstream".into(),
        },
        // ─── Domestic / Regional Browsers ───────────────────────────────────
        AdapterRecipe {
            id: "360-se".into(),
            name: "360安全浏览器".into(),
            kernel_kind: KernelKind::ExternalChromium,
            description: "360安全浏览器（双核 Chromium + 兼容模式）隔离接管：独立 --user-data-dir + 环境目录重定向 + 本地微代理保障多开互不串号。".into(),
            verification_status: "experimental".into(),
            detect_exe_names: vec!["360se.exe".into()],
            default_install_paths: vec![
                r"%APPDATA%\360se6\Application\360se.exe".into(),
                r"%LOCALAPPDATA%\360se6\Application\360se.exe".into(),
                r"C:\Program Files (x86)\360\360se6\Application\360se.exe".into(),
                r"C:\Program Files\360\360se6\Application\360se.exe".into(),
            ],
            user_data_dir_flag: Some("--user-data-dir".into()),
            cdp_port_flag: Some("--remote-debugging-port".into()),
            proxy_flag: Some("--proxy-server".into()),
            ua_flag: Some("--user-agent".into()),
            extra_args: vec!["--no-first-run".into()],
            isolate_env_dirs: true,
            recommend_local_proxy: true,
            recommend_tier2_hook: false,
            associated_schemes: vec!["http".into(), "https".into(), "se360".into()],
            default_mobile_ua: Some(ANDROID_CHROME_UA.into()),
            notes: "双核架构在极速（Chromium）模式下支持 CDP；启用 LOCALAPPDATA/APPDATA 环境隔离与本地微代理可避免写入宿主配置。".into(),
            is_custom: false,
            category: "domestic".into(),
        },
        AdapterRecipe {
            id: "360-chrome".into(),
            name: "360极速浏览器 / 360极速X".into(),
            kernel_kind: KernelKind::ExternalChromium,
            description: "360极速浏览器（360chrome.exe）与 360极速X（360chromex.exe）隔离多开接管，支持独立数据目录、环境隔离与本地微代理。".into(),
            verification_status: "experimental".into(),
            detect_exe_names: vec!["360chrome.exe".into(), "360chromex.exe".into()],
            default_install_paths: vec![
                r"%LOCALAPPDATA%\360Chrome\Chrome\Application\360chrome.exe".into(),
                r"%LOCALAPPDATA%\360ChromeX\Chrome\Application\360chromex.exe".into(),
                r"C:\Program Files (x86)\360\360Chrome\Chrome\Application\360chrome.exe".into(),
                r"C:\Program Files\360\360ChromeX\Chrome\Application\360chromex.exe".into(),
            ],
            user_data_dir_flag: Some("--user-data-dir".into()),
            cdp_port_flag: Some("--remote-debugging-port".into()),
            proxy_flag: Some("--proxy-server".into()),
            ua_flag: Some("--user-agent".into()),
            extra_args: vec!["--no-first-run".into()],
            isolate_env_dirs: true,
            recommend_local_proxy: true,
            recommend_tier2_hook: false,
            associated_schemes: vec!["http".into(), "https".into()],
            default_mobile_ua: Some(ANDROID_CHROME_UA.into()),
            notes: "支持极速 Chromium 内核参数与 CDP 调试口，启用环境隔离可彻底分开多账号缓存与配置。".into(),
            is_custom: false,
            category: "domestic".into(),
        },
        AdapterRecipe {
            id: "qq-browser".into(),
            name: "QQ浏览器".into(),
            kernel_kind: KernelKind::ExternalChromium,
            description: "QQ浏览器（双核 Chromium）隔离接管：独立 --user-data-dir + 环境目录隔离 + 本地微代理，支持 qqbrowser:// 协议路由。".into(),
            verification_status: "experimental".into(),
            detect_exe_names: vec!["QQBrowser.exe".into()],
            default_install_paths: vec![
                r"C:\Program Files (x86)\Tencent\QQBrowser\QQBrowser.exe".into(),
                r"C:\Program Files\Tencent\QQBrowser\QQBrowser.exe".into(),
                r"%LOCALAPPDATA%\Tencent\QQBrowser\QQBrowser.exe".into(),
            ],
            user_data_dir_flag: Some("--user-data-dir".into()),
            cdp_port_flag: Some("--remote-debugging-port".into()),
            proxy_flag: Some("--proxy-server".into()),
            ua_flag: Some("--user-agent".into()),
            extra_args: vec!["--no-first-run".into()],
            isolate_env_dirs: true,
            recommend_local_proxy: true,
            recommend_tier2_hook: false,
            associated_schemes: vec!["http".into(), "https".into(), "qqbrowser".into()],
            default_mobile_ua: Some(ANDROID_CHROME_UA.into()),
            notes: "默认开启环境目录重定向与每化身本地微代理，防止多个化身共享宿主的 QQBrowser 配置与缓存。".into(),
            is_custom: false,
            category: "domestic".into(),
        },
        AdapterRecipe {
            id: "sogou-explorer".into(),
            name: "搜狗高速浏览器".into(),
            kernel_kind: KernelKind::ExternalChromium,
            description: "搜狗高速浏览器（双核 Chromium）多化身接管：通过独立数据目录、环境目录隔离与本地微代理实现会话隔离。".into(),
            verification_status: "experimental".into(),
            detect_exe_names: vec!["SogouExplorer.exe".into()],
            default_install_paths: vec![
                r"%LOCALAPPDATA%\SogouExplorer\SogouExplorer.exe".into(),
                r"C:\Program Files (x86)\SogouExplorer\SogouExplorer.exe".into(),
                r"C:\Program Files\SogouExplorer\SogouExplorer.exe".into(),
            ],
            user_data_dir_flag: Some("--user-data-dir".into()),
            cdp_port_flag: Some("--remote-debugging-port".into()),
            proxy_flag: Some("--proxy-server".into()),
            ua_flag: Some("--user-agent".into()),
            extra_args: vec!["--no-first-run".into()],
            isolate_env_dirs: true,
            recommend_local_proxy: true,
            recommend_tier2_hook: false,
            associated_schemes: vec!["http".into(), "https".into()],
            default_mobile_ua: Some(ANDROID_CHROME_UA.into()),
            notes: "搜狗高速浏览器双核外壳依赖 APPDATA/LOCALAPPDATA 存放账号目录，务必保持环境目录隔离开启。".into(),
            is_custom: false,
            category: "domestic".into(),
        },
        AdapterRecipe {
            id: "uc-browser".into(),
            name: "UC浏览器桌面版".into(),
            kernel_kind: KernelKind::ExternalChromium,
            description: "UC浏览器桌面版（Chromium 内核）隔离接管：独立数据目录 + 环境隔离 + 本地微代理。".into(),
            verification_status: "experimental".into(),
            detect_exe_names: vec!["UCBrowser.exe".into()],
            default_install_paths: vec![
                r"C:\Program Files (x86)\UCBrowser\Application\UCBrowser.exe".into(),
                r"C:\Program Files\UCBrowser\Application\UCBrowser.exe".into(),
                r"%LOCALAPPDATA%\UCBrowser\Application\UCBrowser.exe".into(),
            ],
            user_data_dir_flag: Some("--user-data-dir".into()),
            cdp_port_flag: Some("--remote-debugging-port".into()),
            proxy_flag: Some("--proxy-server".into()),
            ua_flag: Some("--user-agent".into()),
            extra_args: vec!["--no-first-run".into()],
            isolate_env_dirs: true,
            recommend_local_proxy: true,
            recommend_tier2_hook: false,
            associated_schemes: vec!["http".into(), "https".into()],
            default_mobile_ua: Some(ANDROID_CHROME_UA.into()),
            notes: "支持独立 User Data 隔离与本地微代理网络层改写。".into(),
            is_custom: false,
            category: "domestic".into(),
        },
        AdapterRecipe {
            id: "2345-explorer".into(),
            name: "2345加速浏览器".into(),
            kernel_kind: KernelKind::ExternalChromium,
            description: "2345加速浏览器（双核 Chromium）隔离接管：独立 --user-data-dir + 环境目录重定向 + 本地微代理。".into(),
            verification_status: "experimental".into(),
            detect_exe_names: vec!["2345Explorer.exe".into()],
            default_install_paths: vec![
                r"C:\Program Files (x86)\2345Soft\2345Explorer\2345Explorer.exe".into(),
                r"C:\Program Files\2345Soft\2345Explorer\2345Explorer.exe".into(),
                r"%LOCALAPPDATA%\2345Explorer\Application\2345Explorer.exe".into(),
            ],
            user_data_dir_flag: Some("--user-data-dir".into()),
            cdp_port_flag: Some("--remote-debugging-port".into()),
            proxy_flag: Some("--proxy-server".into()),
            ua_flag: Some("--user-agent".into()),
            extra_args: vec!["--no-first-run".into()],
            isolate_env_dirs: true,
            recommend_local_proxy: true,
            recommend_tier2_hook: false,
            associated_schemes: vec!["http".into(), "https".into()],
            default_mobile_ua: Some(ANDROID_CHROME_UA.into()),
            notes: "启用环境目录隔离与本地微代理可避免与宿主安装实例产生单实例锁冲突。".into(),
            is_custom: false,
            category: "domestic".into(),
        },
        AdapterRecipe {
            id: "liebao-browser".into(),
            name: "猎豹安全浏览器".into(),
            kernel_kind: KernelKind::ExternalChromium,
            description: "猎豹安全浏览器（双核 Chromium）多化身接管：独立数据目录 + 环境隔离 + 本地微代理。".into(),
            verification_status: "experimental".into(),
            detect_exe_names: vec!["liebao.exe".into()],
            default_install_paths: vec![
                r"%LOCALAPPDATA%\liebao\liebao.exe".into(),
                r"C:\Program Files (x86)\liebao\liebao.exe".into(),
                r"C:\Program Files\liebao\liebao.exe".into(),
            ],
            user_data_dir_flag: Some("--user-data-dir".into()),
            cdp_port_flag: Some("--remote-debugging-port".into()),
            proxy_flag: Some("--proxy-server".into()),
            ua_flag: Some("--user-agent".into()),
            extra_args: vec!["--no-first-run".into()],
            isolate_env_dirs: true,
            recommend_local_proxy: true,
            recommend_tier2_hook: false,
            associated_schemes: vec!["http".into(), "https".into()],
            default_mobile_ua: Some(ANDROID_CHROME_UA.into()),
            notes: "保持环境目录隔离与本地微代理开启，可在同一主机安全运行多个独立化身。".into(),
            is_custom: false,
            category: "domestic".into(),
        },
    ]
}

pub fn find_builtin_recipe(id: &str) -> Option<AdapterRecipe> {
    builtin_recipes().into_iter().find(|r| r.id == id)
}

/// Strictly read-only universal browser binary & folder prober.
///
/// Accepts EITHER an `.exe` file OR a directory (walking up to 2 directory levels deep
/// while ignoring uninstallers, updaters, crashpad, and helper binaries), inspects nearby
/// engine markers (Chromium, Dual-Core, Electron/CEF, Gecko, WebKit), matches custom or
/// built-in recipes, and dynamically synthesizes a usable `AdapterRecipe` for any
/// unknown browser so zero vendor hardcoding is required.
pub fn probe_browser_binary(
    path: &Path,
    custom_recipes: &[AdapterRecipe],
) -> Result<BrowserBinaryProbe> {
    if !path.exists() {
        return Err(AvkError::NotFound(format!(
            "browser path does not exist: {}",
            path.display()
        )));
    }

    let builtins = builtin_recipes();
    let executable = if path.is_file() {
        path.to_path_buf()
    } else if path.is_dir() {
        locate_primary_browser_exe(path, custom_recipes, &builtins)?
    } else {
        return Err(AvkError::InvalidArg(format!(
            "unsupported browser path (neither file nor directory): {}",
            path.display()
        )));
    };

    let exe_name = executable
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_string();
    let exe_name_low = exe_name.to_lowercase();
    let exe_stem = executable
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("browser")
        .to_string();
    let exe_path_str = executable.to_string_lossy().to_string();
    let exe_path_low = exe_path_str.to_lowercase();

    // Scan engine markers strictly read-only in executable's parent directory (+ version/resources subdirs).
    let scan_root = executable.parent().unwrap_or(path);
    let markers = scan_engine_markers(scan_root, &executable, path);

    // Match custom recipes first, then specific built-in recipes, then universal built-in recipes.
    let matched_recipe = match_recipe_for_exe(
        &exe_name_low,
        &exe_path_low,
        custom_recipes,
        &builtins,
    );

    // Determine engine_family from markers (with fallback to matched recipe when stubbed).
    let is_domestic_dualcore_recipe = matched_recipe.as_ref().map_or(false, |r| {
        matches!(
            r.id.as_str(),
            "360-se"
                | "360-chrome"
                | "qq-browser"
                | "sogou-explorer"
                | "uc-browser"
                | "2345-explorer"
                | "liebao-browser"
                | "universal-dualcore"
        )
    });

    let engine_family = if markers.has_webkit && !markers.has_chromium && !markers.has_gecko {
        "webkit"
    } else if markers.has_gecko && !markers.has_chromium && !markers.has_electron {
        "gecko"
    } else if markers.has_electron {
        "electron_cef"
    } else if markers.has_chromium && (markers.has_dualcore || is_domestic_dualcore_recipe) {
        "dualcore_chromium"
    } else if markers.has_chromium {
        "chromium"
    } else if let Some(ref r) = matched_recipe {
        match r.kernel_kind {
            KernelKind::Gecko => "gecko",
            KernelKind::WebKit => "webkit",
            KernelKind::Electron => "electron_cef",
            KernelKind::Chromium | KernelKind::ExternalChromium => {
                if is_domestic_dualcore_recipe || markers.has_dualcore {
                    "dualcore_chromium"
                } else {
                    "chromium"
                }
            }
            KernelKind::Custom => "unknown",
        }
    } else {
        "unknown"
    };

    let matched_recipe_id = matched_recipe.as_ref().map(|r| r.id.clone());
    let synthesized_recipe = match matched_recipe {
        Some(r) => r,
        None => synthesize_universal_recipe(
            &exe_stem,
            &exe_name,
            &exe_path_str,
            engine_family,
        ),
    };

    let supports_cdp_likely = match engine_family {
        "chromium" | "dualcore_chromium" | "electron_cef" => {
            synthesized_recipe.cdp_port_flag.is_some()
        }
        _ => false,
    };
    let supports_extensions_likely = matches!(engine_family, "chromium" | "dualcore_chromium")
        && !matches!(
            synthesized_recipe.kernel_kind,
            KernelKind::Electron | KernelKind::Gecko | KernelKind::WebKit
        );
    let recommend_env_isolation = synthesized_recipe.isolate_env_dirs
        || matches!(engine_family, "dualcore_chromium" | "electron_cef" | "webkit" | "unknown");

    let notes = build_probe_notes(
        engine_family,
        matched_recipe_id.as_deref(),
        &markers.detected,
        supports_cdp_likely,
        recommend_env_isolation,
    );

    Ok(BrowserBinaryProbe {
        input_path: path.to_string_lossy().to_string(),
        executable_path: exe_path_str,
        engine_family: engine_family.to_string(),
        detected_markers: markers.detected,
        matched_recipe_id,
        synthesized_recipe,
        supports_cdp_likely,
        supports_extensions_likely,
        recommend_env_isolation,
        notes,
    })
}

fn is_ignored_helper_exe(file_name_low: &str) -> bool {
    const EXACT_IGNORE: &[&str] = &[
        "unins000.exe",
        "unins001.exe",
        "uninstall.exe",
        "setup.exe",
        "install.exe",
        "updater.exe",
        "update.exe",
        "notification_helper.exe",
        "elevation_service.exe",
        "chrome_proxy.exe",
        "chrome_pwa_launcher.exe",
        "msedge_proxy.exe",
        "pwahelper.exe",
        "identity_helper.exe",
        "cookie_exporter.exe",
        "software_reporter_tool.exe",
        "default-browser-agent.exe",
        "maintenanceservice.exe",
        "maintenanceservice_installer.exe",
        "pingsender.exe",
        "plugin-container.exe",
        "private_browsing.exe",
        "crashreporter.exe",
        "minidump-analyzer.exe",
        "crashpad_handler.exe",
        "os_update_handler.exe",
        "browser_broker.exe",
        "edgeupdate.exe",
        "msedgewebview2.exe",
        "chrmstp.exe",
    ];
    if EXACT_IGNORE.contains(&file_name_low) {
        return true;
    }
    const SUBSTR_IGNORE: &[&str] = &[
        "unins",
        "uninstall",
        "setup",
        "updater",
        "crashpad",
        "crash_handler",
        "crashreport",
        "notification_helper",
        "elevation_service",
        "proxy_helper",
        "minidump",
        "bugreport",
        "repair",
        "vcredist",
        "dxsetup",
        "autoupdate",
        "liveup",
        "dlhelper",
        "downloader",
        "feedback",
        "reporter",
    ];
    SUBSTR_IGNORE.iter().any(|pat| file_name_low.contains(pat))
}

fn locate_primary_browser_exe(
    dir: &Path,
    custom_recipes: &[AdapterRecipe],
    builtins: &[AdapterRecipe],
) -> Result<PathBuf> {
    let dir_name_low = dir
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();

    let mut candidates: Vec<(i64, usize, u64, PathBuf)> = Vec::new();
    // Depth 0 = dir, depth 1 = dir/foo.exe, depth 2 = dir/sub/foo.exe, depth 3 = dir/sub1/sub2/foo.exe
    for entry in WalkDir::new(dir).max_depth(3).into_iter().flatten() {
        if !entry.file_type().is_file() {
            continue;
        }
        let p = entry.path();
        let ext_ok = p
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("exe"))
            .unwrap_or(false);
        if !ext_ok {
            continue;
        }
        let fname = match p.file_name().and_then(|n| n.to_str()) {
            Some(s) => s,
            None => continue,
        };
        let fname_low = fname.to_lowercase();
        if is_ignored_helper_exe(&fname_low) {
            continue;
        }

        let path_low = p.to_string_lossy().to_lowercase();
        let depth = entry.depth();
        let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
        let mut score: i64 = 100 - (depth as i64) * 20;

        if custom_recipes
            .iter()
            .any(|r| recipe_matches_exe(r, &fname_low, &path_low))
        {
            score += 1000;
        } else if builtins
            .iter()
            .any(|r| r.category != "universal" && recipe_matches_exe(r, &fname_low, &path_low))
        {
            score += 800;
        } else if builtins
            .iter()
            .any(|r| r.category == "universal" && recipe_matches_exe(r, &fname_low, &path_low))
        {
            score += 600;
        }

        let stem_low = p
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_lowercase();
        if !dir_name_low.is_empty()
            && !stem_low.is_empty()
            && (dir_name_low.contains(&stem_low) || stem_low.contains(&dir_name_low))
        {
            score += 200;
        }
        // Slight penalty for generic helper-like names not in exact ignore list
        if fname_low.contains("helper") || fname_low.contains("service") || fname_low.contains("daemon") {
            score -= 250;
        }

        candidates.push((score, depth, size, p.to_path_buf()));
    }

    candidates.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| a.3.cmp(&b.3))
    });

    candidates
        .into_iter()
        .next()
        .map(|(_, _, _, p)| p)
        .ok_or_else(|| {
            AvkError::NotFound(format!(
                "no primary browser .exe found within 2 levels of {}",
                dir.display()
            ))
        })
}

fn recipe_matches_exe(recipe: &AdapterRecipe, exe_name_low: &str, exe_path_low: &str) -> bool {
    recipe.detect_exe_names.iter().any(|candidate| {
        let cand_low = candidate.to_lowercase();
        if cand_low != exe_name_low {
            return false;
        }
        // Guard Opera's generic `launcher.exe` so unrelated launchers don't misclassify as Opera.
        if recipe.id == "opera-browser" && cand_low == "launcher.exe" {
            return exe_path_low.contains("opera");
        }
        true
    })
}

fn match_recipe_for_exe(
    exe_name_low: &str,
    exe_path_low: &str,
    custom_recipes: &[AdapterRecipe],
    builtins: &[AdapterRecipe],
) -> Option<AdapterRecipe> {
    if let Some(r) = custom_recipes
        .iter()
        .find(|r| recipe_matches_exe(r, exe_name_low, exe_path_low))
    {
        return Some(r.clone());
    }
    if let Some(r) = builtins
        .iter()
        .find(|r| r.category != "universal" && recipe_matches_exe(r, exe_name_low, exe_path_low))
    {
        return Some(r.clone());
    }
    builtins
        .iter()
        .find(|r| r.category == "universal" && recipe_matches_exe(r, exe_name_low, exe_path_low))
        .cloned()
}

struct EngineMarkerScan {
    detected: Vec<String>,
    has_chromium: bool,
    has_electron: bool,
    has_dualcore: bool,
    has_gecko: bool,
    has_webkit: bool,
}

fn scan_engine_markers(scan_root: &Path, executable: &Path, input_path: &Path) -> EngineMarkerScan {
    const CHROMIUM_MARKERS: &[&str] = &[
        "icudtl.dat",
        "v8_context_snapshot.bin",
        "chrome_100_percent.pak",
        "resources.pak",
        "chrome.dll",
        "msedge.dll",
        "libegl.dll",
        "libglesv2.dll",
        "chrome_elf.dll",
        "widevinecdm",
        "snapshot_blob.bin",
        "opera_browser.dll",
        "360chrome.dll",
        "se_chrome.dll",
        "qbcore.dll",
    ];
    const ELECTRON_CEF_FILES: &[&str] = &[
        "libcef.dll",
        "electron.exe",
        "cef.pak",
        "cef_100_percent.pak",
    ];
    const DUALCORE_CUES: &[&str] = &[
        "360se",
        "360chrome",
        "qqbrowser",
        "sogou",
        "2345",
        "liebao",
        "ucbrowser",
        "ie_proxy",
        "trident",
        "se_core",
        "alisafe",
        "ieproxy",
        "ietab",
    ];
    const GECKO_MARKERS: &[&str] = &[
        "xul.dll",
        "omni.ja",
        "application.ini",
        "mozglue.dll",
    ];
    const WEBKIT_MARKERS: &[&str] = &[
        "webkit2.dll",
        "javascriptcore.dll",
        "playwright.exe",
        "minibrowser.exe",
    ];

    let mut detected_set: BTreeSet<String> = BTreeSet::new();
    let mut has_chromium = false;
    let mut has_electron = false;
    let mut has_dualcore = false;
    let mut has_gecko = false;
    let mut has_webkit = false;

    // Inspect executable name & path itself for cues
    let exe_low = executable.to_string_lossy().to_lowercase();
    let exe_file_low = executable
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_lowercase();

    if exe_file_low == "electron.exe" {
        has_electron = true;
        detected_set.insert("electron.exe".into());
    }
    if exe_file_low == "playwright.exe" || exe_file_low == "minibrowser.exe" {
        has_webkit = true;
        detected_set.insert(
            executable
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&exe_file_low)
                .to_string(),
        );
    }
    for cue in DUALCORE_CUES {
        if exe_low.contains(cue) {
            has_dualcore = true;
            detected_set.insert(format!("dualcore:{cue}"));
        }
    }

    // Build list of directories to scan (executable's parent, and input_path if it is a parent folder).
    let mut roots: Vec<&Path> = vec![scan_root];
    if input_path.is_dir() && input_path != scan_root {
        roots.push(input_path);
    }

    for root in roots {
        // Explicit check for `resources/app.asar`
        let app_asar = root.join("resources").join("app.asar");
        if app_asar.exists() {
            has_electron = true;
            detected_set.insert("resources/app.asar".into());
        }

        for entry in WalkDir::new(root).max_depth(3).into_iter().flatten() {
            let p = entry.path();
            if p == root {
                continue;
            }
            let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let name_low = name.to_lowercase();

            if name_low == "app.asar"
                && p.parent()
                    .and_then(|par| par.file_name())
                    .and_then(|n| n.to_str())
                    .map(|n| n.eq_ignore_ascii_case("resources"))
                    .unwrap_or(false)
            {
                has_electron = true;
                detected_set.insert("resources/app.asar".into());
            }

            if CHROMIUM_MARKERS.contains(&name_low.as_str()) {
                has_chromium = true;
                detected_set.insert(name.to_string());
            }
            if ELECTRON_CEF_FILES.contains(&name_low.as_str()) {
                has_electron = true;
                detected_set.insert(name.to_string());
            }
            if GECKO_MARKERS.contains(&name_low.as_str()) {
                has_gecko = true;
                detected_set.insert(name.to_string());
            }
            if WEBKIT_MARKERS.contains(&name_low.as_str()) {
                has_webkit = true;
                detected_set.insert(name.to_string());
            }
            for cue in DUALCORE_CUES {
                if name_low.contains(cue) {
                    has_dualcore = true;
                    detected_set.insert(format!("dualcore:{name}"));
                }
            }
        }
    }

    EngineMarkerScan {
        detected: detected_set.into_iter().collect(),
        has_chromium,
        has_electron,
        has_dualcore,
        has_gecko,
        has_webkit,
    }
}

fn slugify_identifier(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "browser".to_string()
    } else {
        trimmed
    }
}

fn synthesize_universal_recipe(
    exe_stem: &str,
    exe_name: &str,
    executable_path: &str,
    engine_family: &str,
) -> AdapterRecipe {
    let slug = slugify_identifier(exe_stem);
    let display_stem = if exe_stem.trim().is_empty() {
        "Custom Browser"
    } else {
        exe_stem
    };

    match engine_family {
        "chromium" => AdapterRecipe {
            id: format!("custom:{slug}"),
            name: format!("{display_stem}（自动探测 · Chromium）"),
            kernel_kind: KernelKind::ExternalChromium,
            description: "由通用内核探测器自动生成的 Chromium 接管配方，支持独立数据目录、CDP 调试与本地代理。".into(),
            verification_status: "experimental".into(),
            detect_exe_names: vec![exe_name.to_string()],
            default_install_paths: vec![executable_path.to_string()],
            user_data_dir_flag: Some("--user-data-dir".into()),
            cdp_port_flag: Some("--remote-debugging-port".into()),
            proxy_flag: Some("--proxy-server".into()),
            ua_flag: Some("--user-agent".into()),
            extra_args: vec!["--no-first-run".into(), "--no-default-browser-check".into()],
            isolate_env_dirs: false,
            recommend_local_proxy: false,
            recommend_tier2_hook: false,
            associated_schemes: vec!["http".into(), "https".into()],
            default_mobile_ua: Some(ANDROID_CHROME_UA.into()),
            notes: "探测到标准 Chromium 引擎特征，可按需开启环境隔离或本地微代理。".into(),
            is_custom: false,
            category: "custom".into(),
        },
        "dualcore_chromium" => AdapterRecipe {
            id: format!("custom:{slug}"),
            name: format!("{display_stem}（自动探测 · 双核 Chromium）"),
            kernel_kind: KernelKind::ExternalChromium,
            description: "由通用内核探测器自动生成的双核浏览器接管配方：默认启用环境目录隔离与本地微代理。".into(),
            verification_status: "experimental".into(),
            detect_exe_names: vec![exe_name.to_string()],
            default_install_paths: vec![executable_path.to_string()],
            user_data_dir_flag: Some("--user-data-dir".into()),
            cdp_port_flag: Some("--remote-debugging-port".into()),
            proxy_flag: Some("--proxy-server".into()),
            ua_flag: Some("--user-agent".into()),
            extra_args: vec!["--no-first-run".into()],
            isolate_env_dirs: true,
            recommend_local_proxy: true,
            recommend_tier2_hook: false,
            associated_schemes: vec!["http".into(), "https".into()],
            default_mobile_ua: Some(ANDROID_CHROME_UA.into()),
            notes: "探测到 Chromium 与双核/国产外壳特征，已默认启用 LOCALAPPDATA/APPDATA 环境隔离与本地微代理。".into(),
            is_custom: false,
            category: "custom".into(),
        },
        "electron_cef" => AdapterRecipe {
            id: format!("custom:{slug}"),
            name: format!("{display_stem}（自动探测 · Electron / CEF）"),
            kernel_kind: KernelKind::Electron,
            description: "由通用内核探测器自动生成的 Electron / CEF 应用接管配方：支持目录环境隔离、CDP 与本地微代理。".into(),
            verification_status: "experimental".into(),
            detect_exe_names: vec![exe_name.to_string()],
            default_install_paths: vec![executable_path.to_string()],
            user_data_dir_flag: Some("--user-data-dir".into()),
            cdp_port_flag: Some("--remote-debugging-port".into()),
            proxy_flag: Some("--proxy-server".into()),
            ua_flag: Some("--user-agent".into()),
            extra_args: vec![],
            isolate_env_dirs: true,
            recommend_local_proxy: true,
            recommend_tier2_hook: false,
            associated_schemes: vec![],
            default_mobile_ua: Some(ANDROID_CHROME_UA.into()),
            notes: "探测到 Electron/CEF 特征（app.asar 或 libcef.dll），建议保持环境目录隔离以支持多实例并行。".into(),
            is_custom: false,
            category: "custom".into(),
        },
        "gecko" => AdapterRecipe {
            id: format!("custom:{slug}"),
            name: format!("{display_stem}（自动探测 · Gecko）"),
            kernel_kind: KernelKind::Gecko,
            description: "由通用内核探测器自动生成的 Gecko / Firefox 系接管配方，通过 -profile 与 -no-remote 实现隔离多开。".into(),
            verification_status: "experimental".into(),
            detect_exe_names: vec![exe_name.to_string()],
            default_install_paths: vec![executable_path.to_string()],
            user_data_dir_flag: Some("-profile".into()),
            cdp_port_flag: None,
            proxy_flag: None,
            ua_flag: None,
            extra_args: vec!["-no-remote".into()],
            isolate_env_dirs: false,
            recommend_local_proxy: false,
            recommend_tier2_hook: false,
            associated_schemes: vec!["http".into(), "https".into()],
            default_mobile_ua: Some(
                "Mozilla/5.0 (Android 14; Mobile; rv:132.0) Gecko/132.0 Firefox/132.0".into(),
            ),
            notes: "探测到 Gecko 引擎特征（xul.dll / omni.ja），使用独立 -profile 与 user.js 配置代理和 UA。".into(),
            is_custom: false,
            category: "custom".into(),
        },
        "webkit" => AdapterRecipe {
            id: format!("custom:{slug}"),
            name: format!("{display_stem}（自动探测 · WebKit）"),
            kernel_kind: KernelKind::WebKit,
            description: "由通用内核探测器自动生成的 Windows WebKit 接管配方，采用环境隔离与 --proxy 参数。".into(),
            verification_status: "experimental".into(),
            detect_exe_names: vec![exe_name.to_string()],
            default_install_paths: vec![executable_path.to_string()],
            user_data_dir_flag: None,
            cdp_port_flag: None,
            proxy_flag: Some("--proxy".into()),
            ua_flag: None,
            extra_args: vec![],
            isolate_env_dirs: true,
            recommend_local_proxy: false,
            recommend_tier2_hook: false,
            associated_schemes: vec![],
            default_mobile_ua: Some(IOS_SAFARI_UA.into()),
            notes: "探测到 WebKit 引擎特征，Windows WebKit 不支持扩展与 CDP。".into(),
            is_custom: false,
            category: "custom".into(),
        },
        _ => AdapterRecipe {
            id: format!("custom:{slug}"),
            name: format!("{display_stem}（自定义可执行文件）"),
            kernel_kind: KernelKind::Custom,
            description: "未识别到已知浏览器引擎特征文件，已生成保守隔离配方（环境目录隔离 + 本地微代理）。".into(),
            verification_status: "experimental".into(),
            detect_exe_names: vec![exe_name.to_string()],
            default_install_paths: vec![executable_path.to_string()],
            user_data_dir_flag: Some("--user-data-dir".into()),
            cdp_port_flag: Some("--remote-debugging-port".into()),
            proxy_flag: Some("--proxy-server".into()),
            ua_flag: Some("--user-agent".into()),
            extra_args: vec![],
            isolate_env_dirs: true,
            recommend_local_proxy: true,
            recommend_tier2_hook: false,
            associated_schemes: vec!["http".into(), "https".into()],
            default_mobile_ua: Some(ANDROID_CHROME_UA.into()),
            notes: "若目标程序使用非标准参数，可在自定义配方中调整命令行标志后保存。".into(),
            is_custom: false,
            category: "custom".into(),
        },
    }
}

fn build_probe_notes(
    engine_family: &str,
    matched_recipe_id: Option<&str>,
    markers: &[String],
    supports_cdp_likely: bool,
    recommend_env_isolation: bool,
) -> String {
    let mut parts = Vec::new();
    if let Some(rid) = matched_recipe_id {
        parts.push(format!("已匹配配方: {rid}"));
    } else {
        parts.push(format!("未命中预设可执行文件名，已按 {engine_family} 内核动态合成通用配方"));
    }
    if !markers.is_empty() {
        let preview: Vec<&str> = markers.iter().take(6).map(|s| s.as_str()).collect();
        parts.push(format!("检出特征: {}", preview.join(", ")));
    }
    if supports_cdp_likely {
        parts.push("预计支持 CDP 远程调试".into());
    }
    if recommend_env_isolation {
        parts.push("建议开启 LOCALAPPDATA/APPDATA 环境隔离".into());
    }
    parts.join("；")
}

/// Create an `AvatarProfile` wired to take over an installed/portable/Electron browser.
pub fn build_takeover_profile(
    name: impl Into<String>,
    executable_path: impl Into<String>,
    recipe: &AdapterRecipe,
    source_profile_dir: Option<String>,
    mobile_emulation: bool,
) -> AvatarProfile {
    let mut p = AvatarProfile::default();
    p.name = name.into();
    p.dojo = "接管道场".to_string();
    p.tags.push(format!("recipe:{}", recipe.id));
    p.kernel.kind = recipe.kernel_kind;
    p.kernel.executable_path = Some(executable_path.into());
    p.kernel.recipe_id = Some(recipe.id.clone());
    p.kernel.extra_args = recipe.extra_args.clone();
    p.home.taken_over_from = source_profile_dir;
    p.home.isolate_env_dirs = recipe.isolate_env_dirs;
    p.network.use_local_proxy = recipe.recommend_local_proxy || mobile_emulation;
    p.window.possession_tier = if recipe.recommend_tier2_hook {
        PossessionTier::Tier2Hook
    } else {
        PossessionTier::Tier3Baseline
    };
    p.access.enable_cdp = recipe.cdp_port_flag.is_some();

    if mobile_emulation {
        if let Some(ua) = &recipe.default_mobile_ua {
            p.identity.user_agent = Some(ua.clone());
            p.identity.is_mobile = true;
            p.identity.viewport_width = Some(390);
            p.identity.viewport_height = Some(844);
            p.identity.device_scale_factor = Some(3.0);
            p.identity.platform = Some("Linux armv8l".into());
            // Also add a proxy rewrite rule so even if the client strips CDP, HTTP User-Agent becomes mobile!
            let mut rule = RewriteRule::default();
            rule.name = format!("{} 手机版 UA 覆盖", recipe.name);
            rule.url_pattern = "*".into();
            rule.set_request_headers
                .insert("User-Agent".into(), ua.clone());
            p.network.rewrite_rules.push(rule);
        }
    }
    p
}

/// Inspect an existing browser UserDataFolder (read-only!) to deconstruct its components.
pub fn inspect_profile_dir(dir: &Path) -> Result<ProfileInspection> {
    if !dir.exists() || !dir.is_dir() {
        return Err(AvkError::NotFound(format!(
            "profile directory does not exist: {}",
            dir.display()
        )));
    }

    let default_sub = if dir.join("Default").is_dir() {
        dir.join("Default")
    } else {
        dir.to_path_buf()
    };

    let has_local_state = dir.join("Local State").is_file();
    let has_prefs_js = dir.join("prefs.js").is_file() || dir.join("user.js").is_file();
    let detected_kind = if has_prefs_js && !has_local_state {
        KernelKind::Gecko
    } else {
        KernelKind::ExternalChromium
    };

    let cookies_candidates = [
        default_sub.join("Network").join("Cookies"),
        default_sub.join("Cookies"),
        dir.join("cookies.sqlite"),
    ];
    let has_cookies_db = cookies_candidates.iter().any(|p| p.is_file());

    let bookmarks_path = default_sub.join("Bookmarks");
    let has_bookmarks = bookmarks_path.is_file();
    let bookmark_count = if has_bookmarks {
        std::fs::read_to_string(&bookmarks_path)
            .ok()
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
            .map(|v| count_chromium_bookmarks(&v))
            .unwrap_or(0)
    } else {
        0
    };

    let has_preferences = default_sub.join("Preferences").is_file() || has_prefs_js;

    let has_abe_key = if has_local_state {
        std::fs::read_to_string(dir.join("Local State"))
            .ok()
            .map(|s| s.contains("app_bound_encrypted_key"))
            .unwrap_or(false)
    } else {
        false
    };

    let mut extension_ids = Vec::new();
    let ext_dir = default_sub.join("Extensions");
    if ext_dir.is_dir() {
        if let Ok(entries) = std::fs::read_dir(&ext_dir) {
            for entry in entries.flatten() {
                if entry.path().is_dir() {
                    if let Some(name) = entry.file_name().to_str() {
                        extension_ids.push(name.to_string());
                    }
                }
            }
        }
        extension_ids.sort();
    }

    let mut total_bytes: u64 = 0;
    let mut cache_bytes: u64 = 0;
    for entry in WalkDir::new(dir).max_depth(5).into_iter().flatten() {
        if entry.file_type().is_file() {
            let sz = entry.metadata().map(|m| m.len()).unwrap_or(0);
            total_bytes = total_bytes.saturating_add(sz);
            let p_str = entry.path().to_string_lossy().to_lowercase();
            if p_str.contains("cache") || p_str.contains("gpucache") || p_str.contains("code cache")
            {
                cache_bytes = cache_bytes.saturating_add(sz);
            }
        }
    }

    Ok(ProfileInspection {
        source_dir: dir.to_string_lossy().to_string(),
        detected_kind,
        has_cookies_db,
        has_bookmarks,
        bookmark_count,
        has_preferences,
        has_local_state,
        has_abe_key,
        extension_ids,
        cache_bytes,
        total_bytes,
    })
}

fn count_chromium_bookmarks(val: &serde_json::Value) -> usize {
    match val {
        serde_json::Value::Object(map) => {
            let mut n = 0;
            if map.get("type").and_then(|v| v.as_str()) == Some("url") {
                n += 1;
            }
            for v in map.values() {
                n += count_chromium_bookmarks(v);
            }
            n
        }
        serde_json::Value::Array(arr) => arr.iter().map(count_chromium_bookmarks).sum(),
        _ => 0,
    }
}

/// Deconstruct / copy selected components from an existing browser profile directory into a target avatar's Home dir.
pub fn copy_deconstructed_components(
    source_dir: &Path,
    target_dir: &Path,
    components: &[ComponentKind],
) -> Result<Vec<String>> {
    if !source_dir.is_dir() {
        return Err(AvkError::NotFound(format!(
            "source dir not found: {}",
            source_dir.display()
        )));
    }
    std::fs::create_dir_all(target_dir)?;

    let src_default = if source_dir.join("Default").is_dir() {
        source_dir.join("Default")
    } else {
        source_dir.to_path_buf()
    };
    let dst_default = target_dir.join("Default");
    std::fs::create_dir_all(&dst_default)?;

    let mut copied = Vec::new();

    for comp in components {
        match comp {
            ComponentKind::Bookmarks => {
                let src = src_default.join("Bookmarks");
                if src.is_file() {
                    std::fs::copy(&src, dst_default.join("Bookmarks"))?;
                    copied.push("Default/Bookmarks".into());
                }
            }
            ComponentKind::Cookies => {
                for rel in ["Network/Cookies", "Cookies", "cookies.sqlite"] {
                    let src = src_default.join(rel);
                    if src.is_file() {
                        let dst = dst_default.join(rel);
                        if let Some(parent) = dst.parent() {
                            std::fs::create_dir_all(parent)?;
                        }
                        std::fs::copy(&src, &dst)?;
                        copied.push(format!("Default/{rel}"));
                    }
                }
                let ls = source_dir.join("Local State");
                if ls.is_file() {
                    std::fs::copy(&ls, target_dir.join("Local State"))?;
                    copied.push("Local State".into());
                }
            }
            ComponentKind::Extensions => {
                let src_ext = src_default.join("Extensions");
                if src_ext.is_dir() {
                    copy_dir_recursive(&src_ext, &dst_default.join("Extensions"))?;
                    copied.push("Default/Extensions".into());
                }
            }
            ComponentKind::Storage => {
                for rel in ["Local Storage", "IndexedDB", "Session Storage"] {
                    let src = src_default.join(rel);
                    if src.is_dir() {
                        copy_dir_recursive(&src, &dst_default.join(rel))?;
                        copied.push(format!("Default/{rel}"));
                    }
                }
            }
            ComponentKind::Home => {
                // Full profile copy excluding lock files and volatile caches
                for entry in WalkDir::new(source_dir).into_iter().flatten() {
                    let path = entry.path();
                    let rel = match path.strip_prefix(source_dir) {
                        Ok(r) if !r.as_os_str().is_empty() => r,
                        _ => continue,
                    };
                    let rel_low = rel.to_string_lossy().to_lowercase();
                    if rel_low.contains("singletonlock")
                        || rel_low.contains("lockfile")
                        || rel_low.ends_with(".lock")
                        || rel_low.contains("gpucache")
                        || rel_low.contains("code cache")
                    {
                        continue;
                    }
                    let dst = target_dir.join(rel);
                    if entry.file_type().is_dir() {
                        let _ = std::fs::create_dir_all(&dst);
                    } else if entry.file_type().is_file() {
                        if let Some(p) = dst.parent() {
                            let _ = std::fs::create_dir_all(p);
                        }
                        let _ = std::fs::copy(path, &dst);
                    }
                }
                copied.push("full_profile_files".into());
            }
            _ => {}
        }
    }
    Ok(copied)
}

pub(crate) fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in WalkDir::new(src).into_iter().flatten() {
        let rel = match entry.path().strip_prefix(src) {
            Ok(r) if !r.as_os_str().is_empty() => r,
            _ => continue,
        };
        let target = dst.join(rel);
        if entry.file_type().is_dir() {
            std::fs::create_dir_all(&target)?;
        } else if entry.file_type().is_file() {
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let _ = std::fs::copy(entry.path(), &target);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_recipes_and_mobile_ua_presets_cover_all_families() {
        let recipes = builtin_recipes();
        assert!(recipes.len() >= 16, "expected >= 16 builtin recipes, got {}", recipes.len());

        // Unique IDs and non-empty categories
        let mut ids = std::collections::HashSet::new();
        for r in &recipes {
            assert!(ids.insert(r.id.clone()), "duplicate recipe id: {}", r.id);
            assert!(!r.is_custom, "builtin recipe {} must have is_custom=false", r.id);
            assert!(
                matches!(r.category.as_str(), "universal" | "mainstream" | "domestic"),
                "unexpected category '{}' for {}",
                r.category,
                r.id
            );
        }

        // All 7 legacy IDs + new domestic/mainstream/universal IDs must exist
        for required_id in [
            "portable-chromium",
            "universal-dualcore",
            "electron-generic",
            "firefox-gecko",
            "webkit-playwright",
            "chrome-installed",
            "edge-installed",
            "brave-browser",
            "vivaldi-browser",
            "opera-browser",
            "360-se",
            "360-chrome",
            "qq-browser",
            "sogou-explorer",
            "uc-browser",
            "2345-explorer",
            "liebao-browser",
        ] {
            assert!(
                find_builtin_recipe(required_id).is_some(),
                "missing builtin recipe '{required_id}'"
            );
        }

        let presets = mobile_ua_presets();
        assert!(presets.len() >= 4);
        for p in &presets {
            assert!(!p.id.is_empty());
            assert!(!p.name.is_empty());
            assert!(!p.user_agent.is_empty());
            assert!(p.viewport_width > 0 && p.viewport_height > 0);
            assert!(p.device_scale_factor >= 1.0);
        }
    }

    #[test]
    fn probe_browser_binary_detects_all_engine_families_and_ignores_helpers() {
        use tempfile::tempdir;

        // 1. Unknown portable Chromium directory containing helpers/updaters + versioned subdir
        let tmp_chr = tempdir().unwrap();
        let app_dir = tmp_chr.path().join("Application");
        let ver_dir = app_dir.join("131.0.6778.86");
        std::fs::create_dir_all(&ver_dir).unwrap();
        std::fs::write(tmp_chr.path().join("unins000.exe"), b"stub").unwrap();
        std::fs::write(tmp_chr.path().join("updater.exe"), b"stub").unwrap();
        std::fs::write(app_dir.join("notification_helper.exe"), b"stub").unwrap();
        std::fs::write(app_dir.join("elevation_service.exe"), b"stub").unwrap();
        std::fs::write(app_dir.join("setup.exe"), b"stub").unwrap();
        std::fs::write(app_dir.join("MyPortableBrowser.exe"), b"browser-bin").unwrap();
        std::fs::write(ver_dir.join("icudtl.dat"), b"icu").unwrap();
        std::fs::write(ver_dir.join("chrome.dll"), b"dll").unwrap();
        std::fs::write(ver_dir.join("v8_context_snapshot.bin"), b"v8").unwrap();

        let p_chr = probe_browser_binary(tmp_chr.path(), &[]).unwrap();
        assert!(p_chr.executable_path.ends_with("MyPortableBrowser.exe"));
        assert_eq!(p_chr.engine_family, "chromium");
        assert!(p_chr.matched_recipe_id.is_none());
        assert_eq!(p_chr.synthesized_recipe.kernel_kind, KernelKind::ExternalChromium);
        assert!(p_chr.supports_cdp_likely);
        assert!(p_chr.supports_extensions_likely);
        assert!(!p_chr.recommend_env_isolation);
        assert!(p_chr.detected_markers.iter().any(|m| m.eq_ignore_ascii_case("icudtl.dat")));

        // 2. Unknown domestic dual-core browser
        let tmp_dc = tempdir().unwrap();
        std::fs::write(tmp_dc.path().join("MyDualBrowser.exe"), b"bin").unwrap();
        std::fs::write(tmp_dc.path().join("icudtl.dat"), b"icu").unwrap();
        std::fs::write(tmp_dc.path().join("ie_proxy.dll"), b"trident").unwrap();
        let p_dc = probe_browser_binary(tmp_dc.path(), &[]).unwrap();
        assert_eq!(p_dc.engine_family, "dualcore_chromium");
        assert!(p_dc.recommend_env_isolation);
        assert!(p_dc.synthesized_recipe.isolate_env_dirs);
        assert!(p_dc.synthesized_recipe.recommend_local_proxy);

        // 3. Built-in domestic browser match (360se.exe) + custom recipe priority
        let tmp_360 = tempdir().unwrap();
        let exe_360 = tmp_360.path().join("360se.exe");
        std::fs::write(&exe_360, b"360").unwrap();
        std::fs::write(tmp_360.path().join("resources.pak"), b"pak").unwrap();
        let p_360 = probe_browser_binary(&exe_360, &[]).unwrap();
        assert_eq!(p_360.matched_recipe_id.as_deref(), Some("360-se"));
        assert_eq!(p_360.engine_family, "dualcore_chromium");
        assert!(p_360.recommend_env_isolation);

        let mut custom = AdapterRecipe::default();
        custom.id = "custom:my-360".into();
        custom.name = "My Custom 360".into();
        custom.detect_exe_names = vec!["360se.exe".into()];
        custom.is_custom = true;
        let p_360_custom = probe_browser_binary(&exe_360, &[custom]).unwrap();
        assert_eq!(p_360_custom.matched_recipe_id.as_deref(), Some("custom:my-360"));

        // 4. Electron / CEF application
        let tmp_el = tempdir().unwrap();
        std::fs::create_dir_all(tmp_el.path().join("resources")).unwrap();
        std::fs::write(tmp_el.path().join("MyClient.exe"), b"el").unwrap();
        std::fs::write(tmp_el.path().join("icudtl.dat"), b"icu").unwrap();
        std::fs::write(tmp_el.path().join("resources").join("app.asar"), b"asar").unwrap();
        let p_el = probe_browser_binary(tmp_el.path(), &[]).unwrap();
        assert_eq!(p_el.engine_family, "electron_cef");
        assert_eq!(p_el.synthesized_recipe.kernel_kind, KernelKind::Electron);
        assert!(p_el.supports_cdp_likely);
        assert!(!p_el.supports_extensions_likely);
        assert!(p_el.recommend_env_isolation);

        // 5. Gecko folder
        let tmp_ff = tempdir().unwrap();
        std::fs::write(tmp_ff.path().join("mygecko.exe"), b"ff").unwrap();
        std::fs::write(tmp_ff.path().join("xul.dll"), b"xul").unwrap();
        std::fs::write(tmp_ff.path().join("omni.ja"), b"omni").unwrap();
        let p_ff = probe_browser_binary(tmp_ff.path(), &[]).unwrap();
        assert_eq!(p_ff.engine_family, "gecko");
        assert_eq!(p_ff.synthesized_recipe.kernel_kind, KernelKind::Gecko);
        assert_eq!(p_ff.synthesized_recipe.user_data_dir_flag.as_deref(), Some("-profile"));
        assert!(!p_ff.supports_cdp_likely);

        // 6. WebKit folder
        let tmp_wk = tempdir().unwrap();
        std::fs::write(tmp_wk.path().join("MiniBrowser.exe"), b"wk").unwrap();
        std::fs::write(tmp_wk.path().join("WebKit2.dll"), b"wk2").unwrap();
        let p_wk = probe_browser_binary(tmp_wk.path(), &[]).unwrap();
        assert_eq!(p_wk.engine_family, "webkit");
        assert_eq!(p_wk.synthesized_recipe.kernel_kind, KernelKind::WebKit);
        assert!(!p_wk.supports_cdp_likely);
    }
}
