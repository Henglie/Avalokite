//! Official 4 maintained browser presets tuned strictly via prebuilt Chromium CLI flags
//! (no Chromium source compilation; honoring architectural ruling D-20261204-11).
//!
//! 1. `Headless` — Pure `--headless=new` background worker with minimal footprint.
//! 2. `AgentHeaded` — Non-stealing offscreen headed renderer (`WindowMode::OffscreenNoActivate`)
//!    with full compositor screenshot fidelity and headless-grade memory trimming.
//! 3. `BareChromium` — Fast cold-start minimal Chromium with background telemetry/sync stripped.
//! 4. `GameWasm` — Hardware GPU rasterization, WebGL2/WebGPU, WASM SIMD/Threads, zero throttling.

use crate::model::*;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PresetDefinition {
    pub kind: PresetKind,
    pub id: &'static str,
    pub name_zh: &'static str,
    pub name_en: &'static str,
    pub summary_zh: &'static str,
    pub summary_en: &'static str,
    pub target_use: &'static str,
}

pub fn list_official_presets() -> Vec<PresetDefinition> {
    vec![
        PresetDefinition {
            kind: PresetKind::Headless,
            id: "headless",
            name_zh: "无头浏览器",
            name_en: "Headless Browser",
            summary_zh: "纯后台无窗口运行（--headless=new），关闭多余扩展与音频，直出 CDP / MCP 接口，低资源占用。",
            summary_en: "Pure headless Chromium (--headless=new), zero UI overhead, direct CDP/MCP endpoint.",
            target_use: "automation / scraping / CI / lightweight AI tools",
        },
        PresetDefinition {
            kind: PresetKind::AgentHeaded,
            id: "agent_headed",
            name_zh: "Agent 有头浏览器（不抢鼠）",
            name_en: "Agent Headed (Non-Stealing)",
            summary_zh: "完整有头渲染管线，支持真实截图与 DOM/WebGL；默认无激活离屏运行、走 CDP Input 派发点击键入，绝不抢占用户鼠标与焦点，裁剪冗余服务并限制渲染进程数，内存占用接近无头。",
            summary_en: "Full headed compositor & crisp screenshot support, offscreen no-activate window, CDP Input dispatch (never steals user mouse/focus), trimmed background services & renderer cap for near-headless memory.",
            target_use: "AI Agents / visual tasks / anti-headless sites",
        },
        PresetDefinition {
            kind: PresetKind::BareChromium,
            id: "bare_chromium",
            name_zh: "单内核极简浏览器",
            name_en: "Bare Chromium",
            summary_zh: "最简现代 Chromium 内核：禁用同步、翻译、崩溃上报、后台组件更新与冗余服务，极速冷启、纯净浏览。",
            summary_en: "Minimal modern Chromium: disables sync, background networking, component updater, and telemetry for instant cold start.",
            target_use: "clean browsing / fast testing / minimal footprint",
        },
        PresetDefinition {
            kind: PresetKind::GameWasm,
            id: "game_wasm",
            name_zh: "游戏 / WASM 优化浏览器",
            name_en: "Game & WASM Optimized",
            summary_zh: "显式启用硬件 GPU 光栅化、WebGL2/WebGPU 与 WASM SIMD，关闭后台标签页降频与定时器节流，适配网页游戏与重计算应用。",
            summary_en: "Hardware GPU rasterization, WebGL2/WebGPU, WASM SIMD, and disabled background tab throttling for web games & heavy WASM apps.",
            target_use: "web games / WebGPU / heavy WASM workloads",
        },
    ]
}

/// Apply one of the 4 official maintained presets onto an `AvatarProfile`.
pub fn apply_preset(profile: &mut AvatarProfile, preset: PresetKind) {
    profile.preset = preset;
    profile.kernel.kind = KernelKind::Chromium;
    profile.access.enable_cdp = true;
    profile.access.allow_mcp = true;

    match preset {
        PresetKind::Headless => {
            // Pure background `--headless=new` worker with GPU/audio/extensions disabled.
            profile.window.mode = WindowMode::Headless;
            profile.window.muted = true;
            profile.window.gpu_accelerated = false;
            profile.window.wasm_optimized = false;
            profile.kernel.extra_args = vec![
                "--headless=new".into(),
                "--disable-gpu".into(),
                "--disable-software-rasterizer".into(),
                "--disable-extensions".into(),
                "--disable-dev-shm-usage".into(),
                "--disable-background-networking".into(),
                "--disable-sync".into(),
                "--disable-default-apps".into(),
                "--metrics-recording-only".into(),
                "--no-first-run".into(),
                "--no-default-browser-check".into(),
                "--mute-audio".into(),
                "--renderer-process-limit=2".into(),
            ];
            if !profile.tags.iter().any(|t| t == "preset:headless") {
                profile.tags.push("preset:headless".into());
            }
        }
        PresetKind::AgentHeaded => {
            // Non-stealing offscreen headed browser: preserves hardware/compositor rendering
            // for crisp real screenshots while stripping bloat services and capping renderers
            // to keep memory footprint close to Headless.
            profile.window.mode = WindowMode::OffscreenNoActivate;
            profile.window.width = 1280;
            profile.window.height = 800;
            profile.window.muted = true;
            profile.window.gpu_accelerated = true;
            profile.window.wasm_optimized = false;
            profile.kernel.extra_args = vec![
                "--no-first-run".into(),
                "--no-default-browser-check".into(),
                "--disable-extensions".into(),
                "--disable-dev-shm-usage".into(),
                "--disable-background-networking".into(),
                "--disable-background-timer-throttling".into(),
                "--disable-backgrounding-occluded-windows".into(),
                "--disable-renderer-backgrounding".into(),
                "--disable-sync".into(),
                "--disable-default-apps".into(),
                "--disable-component-update".into(),
                "--disable-domain-reliability".into(),
                "--disable-client-side-phishing-detection".into(),
                "--metrics-recording-only".into(),
                "--disable-features=Translate,OptimizationHints,MediaRouter".into(),
                "--mute-audio".into(),
                "--window-position=-2400,-2400".into(),
                "--renderer-process-limit=2".into(),
            ];
            if !profile.tags.iter().any(|t| t == "preset:agent-headed") {
                profile.tags.push("preset:agent-headed".into());
            }
        }
        PresetKind::BareChromium => {
            // Minimal single-kernel Chromium for fast cold start and zero telemetry noise.
            profile.window.mode = WindowMode::Normal;
            profile.window.width = 1280;
            profile.window.height = 800;
            profile.window.gpu_accelerated = true;
            profile.window.wasm_optimized = false;
            profile.kernel.extra_args = vec![
                "--no-first-run".into(),
                "--no-default-browser-check".into(),
                "--disable-sync".into(),
                "--disable-background-networking".into(),
                "--disable-component-update".into(),
                "--disable-default-apps".into(),
                "--disable-domain-reliability".into(),
                "--disable-client-side-phishing-detection".into(),
                "--disable-features=Translate,MediaRouter,DialMediaRouteProvider".into(),
                "--metrics-recording-only".into(),
            ];
            if !profile.tags.iter().any(|t| t == "preset:bare") {
                profile.tags.push("preset:bare".into());
            }
        }
        PresetKind::GameWasm => {
            // Hardware GPU rasterization + WebGL2/WebGPU + WASM SIMD + zero background throttling.
            profile.window.mode = WindowMode::Normal;
            profile.window.width = 1440;
            profile.window.height = 900;
            profile.window.muted = false;
            profile.window.gpu_accelerated = true;
            profile.window.wasm_optimized = true;
            profile.kernel.extra_args = vec![
                "--no-first-run".into(),
                "--no-default-browser-check".into(),
                "--ignore-gpu-blocklist".into(),
                "--enable-gpu-rasterization".into(),
                "--enable-zero-copy".into(),
                "--enable-unsafe-webgpu".into(),
                "--use-angle=d3d11".into(),
                "--disable-background-timer-throttling".into(),
                "--disable-backgrounding-occluded-windows".into(),
                "--disable-renderer-backgrounding".into(),
                "--enable-features=WebAssemblySimd,WebAssemblyLazyCompilation,SharedArrayBuffer"
                    .into(),
                "--disable-frame-rate-limit".into(),
            ];
            if !profile.tags.iter().any(|t| t == "preset:game-wasm") {
                profile.tags.push("preset:game-wasm".into());
            }
        }
        PresetKind::Custom => {}
    }
}

/// Create a ready-to-use profile from an official preset.
pub fn build_preset_profile(name: impl Into<String>, preset: PresetKind) -> AvatarProfile {
    let mut profile = AvatarProfile::default();
    profile.name = name.into();
    apply_preset(&mut profile, preset);
    profile
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn official_four_presets_have_tuned_key_flags() {
        let defs = list_official_presets();
        assert_eq!(defs.len(), 4);

        // 1. Headless
        let headless = build_preset_profile("Headless-1", PresetKind::Headless);
        assert_eq!(headless.window.mode, WindowMode::Headless);
        assert!(headless.window.muted);
        assert!(!headless.window.gpu_accelerated);
        assert!(headless.access.enable_cdp && headless.access.allow_mcp);
        for flag in [
            "--headless=new",
            "--disable-gpu",
            "--disable-extensions",
            "--renderer-process-limit=2",
        ] {
            assert!(
                headless.kernel.extra_args.iter().any(|a| a == flag),
                "Headless missing expected flag {flag}"
            );
        }

        // 2. AgentHeaded (non-stealing, real screenshots, near-headless memory)
        let agent = build_preset_profile("AgentHeaded-1", PresetKind::AgentHeaded);
        assert_eq!(agent.window.mode, WindowMode::OffscreenNoActivate);
        assert!(agent.window.muted);
        assert!(agent.window.gpu_accelerated);
        assert!(!agent
            .kernel
            .extra_args
            .iter()
            .any(|a| a.starts_with("--headless") || a == "--disable-gpu"));
        for flag in [
            "--window-position=-2400,-2400",
            "--disable-extensions",
            "--disable-dev-shm-usage",
            "--metrics-recording-only",
            "--disable-domain-reliability",
            "--disable-client-side-phishing-detection",
            "--disable-background-timer-throttling",
            "--disable-backgrounding-occluded-windows",
            "--disable-renderer-backgrounding",
            "--renderer-process-limit=2",
        ] {
            assert!(
                agent.kernel.extra_args.iter().any(|a| a == flag),
                "AgentHeaded missing expected flag {flag}"
            );
        }
        assert!(agent.tags.iter().any(|t| t == "preset:agent-headed"));

        // 3. BareChromium
        let bare = build_preset_profile("Bare-1", PresetKind::BareChromium);
        assert_eq!(bare.window.mode, WindowMode::Normal);
        assert!(bare.window.gpu_accelerated);
        for flag in [
            "--disable-sync",
            "--disable-component-update",
            "--disable-domain-reliability",
            "--disable-client-side-phishing-detection",
            "--metrics-recording-only",
        ] {
            assert!(
                bare.kernel.extra_args.iter().any(|a| a == flag),
                "BareChromium missing expected flag {flag}"
            );
        }

        // 4. GameWasm
        let game = build_preset_profile("GameWasm-1", PresetKind::GameWasm);
        assert_eq!(game.window.mode, WindowMode::Normal);
        assert!(game.window.gpu_accelerated);
        assert!(game.window.wasm_optimized);
        assert!(!game.window.muted);
        for flag in [
            "--ignore-gpu-blocklist",
            "--enable-gpu-rasterization",
            "--enable-zero-copy",
            "--enable-unsafe-webgpu",
            "--disable-frame-rate-limit",
        ] {
            assert!(
                game.kernel.extra_args.iter().any(|a| a == flag),
                "GameWasm missing expected flag {flag}"
            );
        }
        assert!(game
            .kernel
            .extra_args
            .iter()
            .any(|a| a.contains("WebAssemblySimd") && a.contains("SharedArrayBuffer")));
    }
}
