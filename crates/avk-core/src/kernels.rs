use crate::model::*;
use std::path::{Path, PathBuf};

/// Return the honest, real-machine verified capability matrix for each kernel kind.
pub fn capability_matrix(kind: KernelKind) -> CapabilityMatrix {
    match kind {
        KernelKind::Chromium | KernelKind::ExternalChromium => CapabilityMatrix {
            kind,
            isolated_profile: true,
            headless: true,
            cdp_full_control: true,
            webdriver_bidi: false,
            proxy_per_avatar: true,
            ua_and_client_hints: true,
            extensions_unpacked: true,
            js_identity_shield: true,
            tier2_hook: true,
            semantic_snapshot: true,
            notes: "全功能形态：完整支持物理隔离、CDP 控制、Cookie/缓存/标签编辑、扩展挂载、字体 JS 遮蔽与语义快照。".into(),
        },
        KernelKind::Electron => CapabilityMatrix {
            kind,
            isolated_profile: true,
            headless: false,
            cdp_full_control: true,
            webdriver_bidi: false,
            proxy_per_avatar: true,
            ua_and_client_hints: true,
            extensions_unpacked: false,
            js_identity_shield: true,
            tier2_hook: true,
            semantic_snapshot: true,
            notes: "Electron/CEF 类浏览器形态：支持目录/环境隔离、CDP 调试口（视宿主开关而定）与本地微代理拦截。".into(),
        },
        KernelKind::Gecko => CapabilityMatrix {
            kind,
            isolated_profile: true,
            headless: true,
            cdp_full_control: false,
            webdriver_bidi: true,
            proxy_per_avatar: true,
            ua_and_client_hints: true,
            extensions_unpacked: false,
            js_identity_shield: true,
            tier2_hook: false,
            semantic_snapshot: true,
            notes: "Gecko / WebDriver BiDi 深度受控形态：通过 -profile 与 user.js 隔离配置，原生接入 W3C WebDriver BiDi（--remote-debugging-port）支持标签管理、Cookie 读写、前置脚本注入、JS 执行、截图与语义快照（不依赖 geckodriver）。".into(),
        },
        KernelKind::WebKit => CapabilityMatrix {
            kind,
            isolated_profile: true,
            headless: false,
            cdp_full_control: false,
            webdriver_bidi: false,
            proxy_per_avatar: true,
            ua_and_client_hints: false,
            extensions_unpacked: false,
            js_identity_shield: false,
            tier2_hook: false,
            semantic_snapshot: false,
            notes: "跨引擎验证形态（Playwright Windows WebKit）：不支持扩展、不支持 CDP/BiDi 与可靠无头模式；可通过本地微代理注入慧眼浮窗。".into(),
        },
        KernelKind::Custom => CapabilityMatrix {
            kind,
            isolated_profile: true,
            headless: false,
            cdp_full_control: false,
            webdriver_bidi: false,
            proxy_per_avatar: true,
            ua_and_client_hints: false,
            extensions_unpacked: false,
            js_identity_shield: false,
            tier2_hook: false,
            semantic_snapshot: false,
            notes: "自定义可执行文件形态：能力取决于目标二进制实际支持的命令行与代理接口。".into(),
        },
    }
}

/// Scan a Playwright `kernels/` directory (following `PLAYWRIGHT_BROWSERS_PATH` layout).
pub fn scan_playwright_kernels(kernels_root: &Path) -> Vec<KernelRecord> {
    let mut results = Vec::new();
    if !kernels_root.is_dir() {
        return results;
    }

    let entries = match std::fs::read_dir(kernels_root) {
        Ok(e) => e,
        Err(_) => return results,
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let dir_name = match entry.file_name().to_str() {
            Some(s) => s.to_string(),
            None => continue,
        };
        let low = dir_name.to_lowercase();

        let (kind, exe_candidates, recipe_id): (KernelKind, &[&str], &str) =
            if low.starts_with("chromium-") {
                (
                    KernelKind::Chromium,
                    &[
                        "chrome-win/chrome.exe",
                        "chrome-win64/chrome.exe",
                        "chrome.exe",
                    ],
                    "portable-chromium",
                )
            } else if low.starts_with("chromium_headless_shell-") {
                (
                    KernelKind::Chromium,
                    &[
                        "chrome-win/headless_shell.exe",
                        "chrome-headless-shell-win64/chrome-headless-shell.exe",
                        "headless_shell.exe",
                    ],
                    "portable-chromium",
                )
            } else if low.starts_with("firefox-") {
                (
                    KernelKind::Gecko,
                    &["firefox/firefox.exe", "firefox.exe"],
                    "firefox-gecko",
                )
            } else if low.starts_with("webkit-") {
                (
                    KernelKind::WebKit,
                    &["Playwright.exe", "MiniBrowser.exe"],
                    "webkit-playwright",
                )
            } else {
                continue;
            };

        let found_exe: Option<PathBuf> = exe_candidates
            .iter()
            .map(|rel| path.join(rel))
            .find(|p| p.is_file());

        if let Some(exe) = found_exe {
            let version = dir_name
                .split_once('-')
                .map(|(_, v)| v.to_string())
                .unwrap_or_else(|| "unknown".into());
            results.push(KernelRecord {
                id: format!("pw:{dir_name}"),
                name: format!("Playwright {dir_name}"),
                kind,
                source: "playwright".into(),
                version,
                executable_path: exe.to_string_lossy().to_string(),
                install_dir: path.to_string_lossy().to_string(),
                recipe_id: Some(recipe_id.into()),
                verified: true,
                capabilities: capability_matrix(kind),
            });
        }
    }

    results.sort_by(|a, b| a.id.cmp(&b.id));
    results
}

/// Choose the best default Chromium executable from discovered kernels.
pub fn pick_best_chromium_kernel(kernels: &[KernelRecord]) -> Option<&KernelRecord> {
    // Prefer full Playwright Chromium > installed Chrome > installed Edge > headless shell
    kernels
        .iter()
        .find(|k| k.source == "playwright" && k.kind == KernelKind::Chromium && !k.id.contains("headless_shell"))
        .or_else(|| {
            kernels
                .iter()
                .find(|k| k.kind == KernelKind::ExternalChromium && k.executable_path.to_lowercase().ends_with("chrome.exe"))
        })
        .or_else(|| {
            kernels
                .iter()
                .find(|k| k.kind == KernelKind::ExternalChromium && k.executable_path.to_lowercase().ends_with("msedge.exe"))
        })
        .or_else(|| kernels.iter().find(|k| k.kind == KernelKind::Chromium))
}

/// Choose the best headless executable (prefers headless_shell or full Chromium).
pub fn pick_best_headless_kernel(kernels: &[KernelRecord]) -> Option<&KernelRecord> {
    pick_best_chromium_kernel(kernels).or_else(|| {
        kernels
            .iter()
            .find(|k| k.kind == KernelKind::Chromium && k.id.contains("headless_shell"))
    })
}

/// Return the command needed to install Playwright kernels into `kernels_dir`.
pub fn playwright_install_hint(kernels_dir: &Path, target: &str) -> String {
    let browser = match target {
        "chromium" | "firefox" | "webkit" | "all" => target,
        _ => "chromium",
    };
    let arg = if browser == "all" {
        "chromium firefox webkit"
    } else {
        browser
    };
    format!(
        "$env:PLAYWRIGHT_BROWSERS_PATH='{}'; playwright install {}",
        kernels_dir.display(),
        arg
    )
}
