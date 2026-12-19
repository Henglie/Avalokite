//! Built-in reusable Component Library (积木库) presets for Identity, Preload Scripts,
//! and Rewrite Rules, plus helpers to apply templates onto an `AvatarProfile`.

use crate::error::{AvkError, Result};
use crate::model::*;
use std::collections::BTreeMap;

/// Return all built-in Component Library presets (identity, script, rewrite).
pub fn builtin_component_templates() -> Vec<ComponentTemplate> {
    vec![
        // ─── Identity Presets ───────────────────────────────────────────────
        {
            let mut id = IdentityComponent::default();
            id.user_agent = Some(
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36"
                    .into(),
            );
            id.sync_client_hints = true;
            id.platform = Some("Win32".into());
            id.accept_language = Some("zh-CN,zh;q=0.9,en;q=0.8".into());
            id.locale = Some("zh-CN".into());
            id.timezone = Some("Asia/Shanghai".into());
            id.viewport_width = Some(1920);
            id.viewport_height = Some(1080);
            id.screen_width = Some(1920);
            id.screen_height = Some(1080);
            id.color_depth = Some(24);
            id.device_scale_factor = Some(1.0);
            id.hardware_concurrency = Some(8);
            id.device_memory_gb = Some(8.0);
            id.font_allowlist = vec![
                "Segoe UI".into(),
                "Microsoft YaHei".into(),
                "Arial".into(),
                "Consolas".into(),
            ];
            id.webgl_vendor = Some("Google Inc. (NVIDIA)".into());
            id.webgl_renderer = Some("ANGLE (NVIDIA, Direct3D11 vs_5_0 ps_5_0)".into());
            ComponentTemplate {
                id: "tpl:id:win11-chrome".into(),
                kind: "identity".into(),
                name: "Windows 11 Desktop Chrome".into(),
                description: "标准 Windows 11 桌面端 Chrome 131 身份积木，同步 Client Hints、常见系统字体与 1080p 屏幕参数。".into(),
                builtin: true,
                payload: serde_json::to_value(&id).unwrap_or_default(),
            }
        },
        {
            let mut id = IdentityComponent::default();
            id.user_agent = Some(
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36"
                    .into(),
            );
            id.sync_client_hints = true;
            id.platform = Some("MacIntel".into());
            id.accept_language = Some("en-US,en;q=0.9".into());
            id.locale = Some("en-US".into());
            id.timezone = Some("America/Los_Angeles".into());
            id.viewport_width = Some(1440);
            id.viewport_height = Some(900);
            id.screen_width = Some(1440);
            id.screen_height = Some(900);
            id.color_depth = Some(30);
            id.device_scale_factor = Some(2.0);
            id.hardware_concurrency = Some(8);
            id.device_memory_gb = Some(8.0);
            id.font_allowlist = vec![
                "Helvetica Neue".into(),
                "SF Pro Text".into(),
                "Arial".into(),
                "Menlo".into(),
            ];
            id.webgl_vendor = Some("Google Inc. (Apple)".into());
            id.webgl_renderer = Some("ANGLE (Apple, Apple M2, OpenGL 4.1)".into());
            ComponentTemplate {
                id: "tpl:id:macos-chrome".into(),
                kind: "identity".into(),
                name: "macOS Apple Silicon Chrome".into(),
                description: "macOS Retina (2x DPR) Chrome 131 桌面身份积木，适配跨平台前端调试与美西时区测试。".into(),
                builtin: true,
                payload: serde_json::to_value(&id).unwrap_or_default(),
            }
        },
        {
            let mut id = IdentityComponent::default();
            id.user_agent = Some(
                "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36"
                    .into(),
            );
            id.sync_client_hints = true;
            id.platform = Some("Linux armv8l".into());
            id.accept_language = Some("zh-CN,zh;q=0.9".into());
            id.locale = Some("zh-CN".into());
            id.timezone = Some("Asia/Shanghai".into());
            id.viewport_width = Some(412);
            id.viewport_height = Some(915);
            id.screen_width = Some(412);
            id.screen_height = Some(915);
            id.color_depth = Some(24);
            id.device_scale_factor = Some(2.625);
            id.is_mobile = true;
            id.hardware_concurrency = Some(8);
            id.device_memory_gb = Some(8.0);
            ComponentTemplate {
                id: "tpl:id:android-chrome-mobile".into(),
                kind: "identity".into(),
                name: "Android Chrome 手机端 (Pixel 8)".into(),
                description: "Android 14 Chrome 131 移动端身份积木（412x915 @2.625 + 移动端 Client Hints），适合移动端 H5 视图。".into(),
                builtin: true,
                payload: serde_json::to_value(&id).unwrap_or_default(),
            }
        },
        {
            let mut id = IdentityComponent::default();
            id.user_agent = Some(
                "Mozilla/5.0 (iPhone; CPU iPhone OS 17_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Mobile/15E148 Safari/604.1"
                    .into(),
            );
            id.sync_client_hints = true;
            id.platform = Some("iPhone".into());
            id.accept_language = Some("zh-CN,zh-Hans;q=0.9".into());
            id.locale = Some("zh-CN".into());
            id.timezone = Some("Asia/Shanghai".into());
            id.viewport_width = Some(390);
            id.viewport_height = Some(844);
            id.screen_width = Some(390);
            id.screen_height = Some(844);
            id.color_depth = Some(24);
            id.device_scale_factor = Some(3.0);
            id.is_mobile = true;
            id.hardware_concurrency = Some(6);
            ComponentTemplate {
                id: "tpl:id:ios-safari-mobile".into(),
                kind: "identity".into(),
                name: "iOS 17 Safari Mobile".into(),
                description: "iPhone iOS 17.5 Safari 移动端视口与身份积木，适合移动端兼容验证。".into(),
                builtin: true,
                payload: serde_json::to_value(&id).unwrap_or_default(),
            }
        },
        {
            let mut id = IdentityComponent::default();
            id.sync_client_hints = true;
            id.hardware_concurrency = Some(4);
            id.device_memory_gb = Some(4.0);
            id.screen_width = Some(1280);
            id.screen_height = Some(800);
            id.color_depth = Some(24);
            id.font_allowlist = vec!["Arial".into(), "Times New Roman".into(), "Courier New".into()];
            id.canvas_noise_seed = Some(42);
            id.audio_noise_seed = Some(42);
            id.hide_webdriver = true;
            id.block_battery_api = true;
            ComponentTemplate {
                id: "tpl:id:privacy-minimal".into(),
                kind: "identity".into(),
                name: "极简隐私表面 (Privacy Minimal)".into(),
                description: "最小化硬件与字体暴露面：统一 4C/4G 屏幕参数、字体白名单、确定性 Canvas/Audio 微扰与禁用 Battery API。".into(),
                builtin: true,
                payload: serde_json::to_value(&id).unwrap_or_default(),
            }
        },
        // ─── Preload Script Presets ─────────────────────────────────────────
        {
            let script = PreloadScript {
                id: "tpl:script:block-visibility-blur".into(),
                name: "阻止后台失焦/切页暂停检测".into(),
                enabled: true,
                code: r#"(function(){
'use strict';
try {
  Object.defineProperty(Document.prototype, 'hidden', { get: () => false, configurable: true });
  Object.defineProperty(Document.prototype, 'visibilityState', { get: () => 'visible', configurable: true });
  document.hasFocus = () => true;
  const blockEvents = new Set(['visibilitychange', 'webkitvisibilitychange', 'blur', 'pagehide']);
  const origDocAdd = EventTarget.prototype.addEventListener;
  EventTarget.prototype.addEventListener = function(type, listener, options) {
    if (blockEvents.has(String(type).toLowerCase()) && (this === document || this === window)) {
      return;
    }
    return origDocAdd.call(this, type, listener, options);
  };
} catch(_) {}
})();"#
                    .into(),
            };
            ComponentTemplate {
                id: "tpl:script:block-visibility-blur".into(),
                kind: "script".into(),
                name: "阻止后台失焦检测 (Visibility & Blur Shield)".into(),
                description: "固定 document.visibilityState='visible' 并拦截 visibilitychange/blur 事件，防止后台运行或离屏渲染时网页暂停播放/脚本降频。".into(),
                builtin: true,
                payload: serde_json::to_value(&script).unwrap_or_default(),
            }
        },
        {
            let script = PreloadScript {
                id: "tpl:script:allow-copy-paste".into(),
                name: "恢复右键菜单与自由复制粘贴".into(),
                enabled: true,
                code: r#"(function(){
'use strict';
try {
  const allowed = ['copy', 'cut', 'paste', 'contextmenu', 'selectstart'];
  for (const evt of allowed) {
    window.addEventListener(evt, (e) => { e.stopImmediatePropagation(); }, true);
  }
  const style = document.createElement('style');
  style.textContent = '*, *::before, *::after { user-select: text !important; -webkit-user-select: text !important; }';
  (document.head || document.documentElement).appendChild(style);
} catch(_) {}
})();"#
                    .into(),
            };
            ComponentTemplate {
                id: "tpl:script:allow-copy-paste".into(),
                kind: "script".into(),
                name: "恢复右键与复制粘贴 (Allow Copy & Paste)".into(),
                description: "解除网页对右键菜单、文本选择及 copy/cut/paste 事件的阻断。".into(),
                builtin: true,
                payload: serde_json::to_value(&script).unwrap_or_default(),
            }
        },
        {
            let script = PreloadScript {
                id: "tpl:script:console-hook".into(),
                name: "控制台网络请求监听 (Fetch/XHR Hook)".into(),
                enabled: true,
                code: r#"(function(){
'use strict';
try {
  if (typeof window.fetch === 'function') {
    const origFetch = window.fetch;
    window.fetch = function(input, init) {
      const url = typeof input === 'string' ? input : (input && input.url) || '';
      const method = (init && init.method) || (typeof input !== 'string' && input && input.method) || 'GET';
      console.info('[AVK-FETCH]', method.toUpperCase(), url);
      return origFetch.apply(this, arguments);
    };
  }
  const origOpen = XMLHttpRequest.prototype.open;
  XMLHttpRequest.prototype.open = function(method, url) {
    console.info('[AVK-XHR]', String(method || 'GET').toUpperCase(), String(url || ''));
    return origOpen.apply(this, arguments);
  };
} catch(_) {}
})();"#
                    .into(),
            };
            ComponentTemplate {
                id: "tpl:script:console-hook".into(),
                kind: "script".into(),
                name: "Fetch / XHR 控制台日志钩子".into(),
                description: "在 DevTools 控制台记录所有页面发起的 fetch 与 XHR 请求方法及 URL，便于极客抓包分析。".into(),
                builtin: true,
                payload: serde_json::to_value(&script).unwrap_or_default(),
            }
        },
        // ─── Rewrite Rule Presets ───────────────────────────────────────────
        {
            let mut rule = RewriteRule::default();
            rule.id = "tpl:rewrite:mobile-ua-android".into();
            rule.name = "Android Chrome 手机版 UA 请求头改写".into();
            rule.url_pattern = "*".into();
            rule.set_request_headers = BTreeMap::from([(
                "User-Agent".into(),
                "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36"
                    .into(),
            )]);
            ComponentTemplate {
                id: "tpl:rewrite:mobile-ua-android".into(),
                kind: "rewrite".into(),
                name: "Android Chrome 手机版 UA 改写规则".into(),
                description: "在微代理/CDP 请求层覆盖 User-Agent 为 Android Chrome 手机版。".into(),
                builtin: true,
                payload: serde_json::to_value(&rule).unwrap_or_default(),
            }
        },
        {
            let mut rule = RewriteRule::default();
            rule.id = "tpl:rewrite:disable-cache".into();
            rule.name = "强制禁用 HTTP 缓存".into();
            rule.url_pattern = "*".into();
            rule.disable_cache = true;
            rule.set_response_headers = BTreeMap::from([(
                "Cache-Control".into(),
                "no-store, no-cache, must-revalidate".into(),
            )]);
            ComponentTemplate {
                id: "tpl:rewrite:disable-cache".into(),
                kind: "rewrite".into(),
                name: "强制禁用缓存 (Disable HTTP Cache)".into(),
                description: "剔除请求 If-None-Match 与响应 ETag 并注入 Cache-Control: no-store，保证每次加载最新页面。".into(),
                builtin: true,
                payload: serde_json::to_value(&rule).unwrap_or_default(),
            }
        },
        {
            let mut rule = RewriteRule::default();
            rule.id = "tpl:rewrite:inject-banner".into();
            rule.name = "页面右下角注入受管调试角标".into();
            rule.url_pattern = "*".into();
            rule.body_find = Some("</body>".into());
            rule.body_replace = Some(
                r#"<div data-avk-banner="1" style="position:fixed;right:10px;bottom:10px;z-index:2147483647;background:#1e293b;color:#f8fafc;padding:4px 10px;border-radius:6px;font:12px/1.4 sans-serif;opacity:0.86;pointer-events:none;">Avalokite Managed</div></body>"#
                    .into(),
            );
            ComponentTemplate {
                id: "tpl:rewrite:inject-banner".into(),
                kind: "rewrite".into(),
                name: "页面调试角标注入 (Inject Banner)".into(),
                description: "通过局部响应体替换在 </body> 前注入无干扰的受管环境角标，快速区分多开化身窗口。".into(),
                builtin: true,
                payload: serde_json::to_value(&rule).unwrap_or_default(),
            }
        },
    ]
}

/// Find a built-in component template by its exact ID.
pub fn find_builtin_template(id: &str) -> Option<ComponentTemplate> {
    builtin_component_templates()
        .into_iter()
        .find(|t| t.id == id)
}

/// Apply a `ComponentTemplate` (`identity` | `network` | `script` | `rewrite`) onto an `AvatarProfile`.
pub fn apply_component_template(profile: &mut AvatarProfile, tpl: &ComponentTemplate) -> Result<()> {
    match tpl.kind.as_str() {
        "identity" => {
            let id: IdentityComponent = serde_json::from_value(tpl.payload.clone())?;
            profile.identity = id;
        }
        "network" => {
            let net: NetworkComponent = serde_json::from_value(tpl.payload.clone())?;
            profile.network = net;
        }
        "script" => {
            let mut script: PreloadScript = serde_json::from_value(tpl.payload.clone())?;
            if script.id.trim().is_empty() {
                script.id = uuid::Uuid::new_v4().to_string();
            }
            if let Some(existing) = profile
                .extensions
                .preload_scripts
                .iter_mut()
                .find(|s| s.id == script.id)
            {
                *existing = script;
            } else {
                profile.extensions.preload_scripts.push(script);
            }
        }
        "rewrite" => {
            let mut rule: RewriteRule = serde_json::from_value(tpl.payload.clone())?;
            if rule.id.trim().is_empty() {
                rule.id = uuid::Uuid::new_v4().to_string();
            }
            if let Some(existing) = profile
                .network
                .rewrite_rules
                .iter_mut()
                .find(|r| r.id == rule.id)
            {
                *existing = rule;
            } else {
                profile.network.rewrite_rules.push(rule);
            }
        }
        other => {
            return Err(AvkError::InvalidArg(format!(
                "unsupported component template kind: {other}"
            )));
        }
    }
    profile.updated_at = chrono::Utc::now();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::AvkStore;
    use tempfile::tempdir;

    #[test]
    fn builtin_library_and_store_persistence_and_migration() {
        let builtins = builtin_component_templates();
        assert_eq!(builtins.len(), 11);
        for required in [
            "tpl:id:win11-chrome",
            "tpl:id:macos-chrome",
            "tpl:id:android-chrome-mobile",
            "tpl:id:ios-safari-mobile",
            "tpl:id:privacy-minimal",
            "tpl:script:block-visibility-blur",
            "tpl:script:allow-copy-paste",
            "tpl:script:console-hook",
            "tpl:rewrite:mobile-ua-android",
            "tpl:rewrite:disable-cache",
            "tpl:rewrite:inject-banner",
        ] {
            assert!(
                find_builtin_template(required).is_some(),
                "missing builtin template {required}"
            );
        }

        let dir = tempdir().unwrap();
        let store = AvkStore::open(dir.path()).unwrap();

        let all = store.list_component_templates(None).unwrap();
        assert_eq!(all.len(), 11);
        assert_eq!(store.list_component_templates(Some("identity")).unwrap().len(), 5);
        assert_eq!(store.list_component_templates(Some("script")).unwrap().len(), 3);
        assert_eq!(store.list_component_templates(Some("rewrite")).unwrap().len(), 3);

        // Save custom template and reload
        let mut custom = ComponentTemplate::default();
        custom.id = "tpl:custom:tokyo-geo".into();
        custom.kind = "identity".into();
        custom.name = "Tokyo Geo".into();
        let mut id = IdentityComponent::default();
        id.timezone = Some("Asia/Tokyo".into());
        id.geolocation = Some(GeoLocation {
            latitude: 35.6762,
            longitude: 139.6503,
            accuracy: 25.0,
        });
        custom.payload = serde_json::to_value(&id).unwrap();

        let saved = store.upsert_component_template(custom).unwrap();
        assert!(!saved.builtin);
        assert_eq!(store.list_component_templates(Some("identity")).unwrap().len(), 6);

        // Apply templates to an avatar profile
        let mut profile = AvatarProfile::default();
        apply_component_template(&mut profile, &saved).unwrap();
        assert_eq!(profile.identity.timezone.as_deref(), Some("Asia/Tokyo"));
        assert!(profile.identity.geolocation.is_some());

        let banner = find_builtin_template("tpl:rewrite:inject-banner").unwrap();
        apply_component_template(&mut profile, &banner).unwrap();
        assert_eq!(profile.network.rewrite_rules.len(), 1);
        assert_eq!(
            profile.network.rewrite_rules[0].body_find.as_deref(),
            Some("</body>")
        );

        let vis = find_builtin_template("tpl:script:block-visibility-blur").unwrap();
        apply_component_template(&mut profile, &vis).unwrap();
        assert_eq!(profile.extensions.preload_scripts.len(), 1);

        // Builtin delete refused, custom delete succeeds
        assert!(store.delete_component_template("tpl:id:win11-chrome").is_err());
        store.delete_component_template("tpl:custom:tokyo-geo").unwrap();
        assert_eq!(store.list_component_templates(Some("identity")).unwrap().len(), 5);
    }
}
