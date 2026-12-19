use crate::model::IdentityComponent;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientHintsMetadata {
    pub brands: Vec<BrandVersion>,
    pub full_version_list: Vec<BrandVersion>,
    pub platform: String,
    pub platform_version: String,
    pub architecture: String,
    pub model: String,
    pub mobile: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrandVersion {
    pub brand: String,
    pub version: String,
}

/// Derive coherent Client Hints (`userAgentMetadata`) from a User-Agent string
/// so UA and `Sec-CH-UA*` headers/JS properties never contradict each other.
pub fn derive_client_hints(identity: &IdentityComponent) -> Option<ClientHintsMetadata> {
    let ua = identity.user_agent.as_deref()?.trim();
    if ua.is_empty() {
        return None;
    }
    let major = extract_chrome_major(ua).unwrap_or_else(|| "131".to_string());
    let full = extract_chrome_full(ua).unwrap_or_else(|| format!("{major}.0.0.0"));
    let mobile = identity.is_mobile || ua.contains("Mobile") || ua.contains("Android");

    let (platform, platform_version, arch, model) = if ua.contains("Android") {
        ("Android", "14.0.0", "", "Pixel 8")
    } else if ua.contains("iPhone") || ua.contains("iPad") {
        ("iOS", "17.0.0", "", "iPhone")
    } else if ua.contains("Mac OS X") || ua.contains("Macintosh") {
        ("macOS", "14.5.0", "arm", "")
    } else if ua.contains("Linux") {
        ("Linux", "6.8.0", "x86", "")
    } else {
        ("Windows", "15.0.0", "x86", "")
    };

    let mut brands = vec![
        BrandVersion {
            brand: "Chromium".into(),
            version: major.clone(),
        },
        BrandVersion {
            brand: "Not_A Brand".into(),
            version: "24".into(),
        },
    ];
    let mut full_list = vec![
        BrandVersion {
            brand: "Chromium".into(),
            version: full.clone(),
        },
        BrandVersion {
            brand: "Not_A Brand".into(),
            version: "24.0.0.0".into(),
        },
    ];
    if ua.contains("Edg/") || ua.contains("EdgA/") {
        brands.push(BrandVersion {
            brand: "Microsoft Edge".into(),
            version: major,
        });
        full_list.push(BrandVersion {
            brand: "Microsoft Edge".into(),
            version: full,
        });
    } else {
        brands.push(BrandVersion {
            brand: "Google Chrome".into(),
            version: major,
        });
        full_list.push(BrandVersion {
            brand: "Google Chrome".into(),
            version: full,
        });
    }

    Some(ClientHintsMetadata {
        brands,
        full_version_list: full_list,
        platform: platform.into(),
        platform_version: platform_version.into(),
        architecture: arch.into(),
        model: model.into(),
        mobile,
    })
}

fn extract_chrome_major(ua: &str) -> Option<String> {
    let idx = ua.find("Chrome/")?;
    let rest = &ua[idx + 7..];
    let major: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if major.is_empty() {
        None
    } else {
        Some(major)
    }
}

fn extract_chrome_full(ua: &str) -> Option<String> {
    let idx = ua.find("Chrome/")?;
    let rest = &ua[idx + 7..];
    let ver: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    if ver.is_empty() {
        None
    } else {
        Some(ver)
    }
}

/// Generate a transparent, deterministic preload JS script for `Page.addScriptToEvaluateOnNewDocument`
/// that enforces user-configured identity parameters (fonts JS shield, hardware, platform,
/// languages, WebGL, optional seeded Canvas noise, webdriver flag).
pub fn build_identity_preload_js(identity: &IdentityComponent) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();

    if identity.hide_webdriver {
        parts.push(
            "try{Object.defineProperty(Navigator.prototype,'webdriver',{get:()=>false,configurable:true});}catch(_){}"
                .into(),
        );
    }

    if let Some(cores) = identity.hardware_concurrency {
        parts.push(format!(
            "try{{Object.defineProperty(Navigator.prototype,'hardwareConcurrency',{{get:()=>{cores},configurable:true}});}}catch(_){{}}"
        ));
    }

    if let Some(mem) = identity.device_memory_gb {
        parts.push(format!(
            "try{{Object.defineProperty(Navigator.prototype,'deviceMemory',{{get:()=>{mem},configurable:true}});}}catch(_){{}}"
        ));
    }

    if let Some(platform) = &identity.platform {
        if !platform.is_empty() {
            let p_json = serde_json::to_string(platform).unwrap_or_else(|_| "\"Win32\"".into());
            parts.push(format!(
                "try{{Object.defineProperty(Navigator.prototype,'platform',{{get:()=>{p_json},configurable:true}});}}catch(_){{}}"
            ));
        }
    }

    if identity.sync_client_hints {
        if let Some(ch) = derive_client_hints(identity) {
            let ua_full_version = ch
                .full_version_list
                .first()
                .map(|b| b.version.as_str())
                .unwrap_or("131.0.0.0");
            let brands_json = serde_json::to_string(&ch.brands).unwrap_or_else(|_| "[]".into());
            let full_list_json =
                serde_json::to_string(&ch.full_version_list).unwrap_or_else(|_| "[]".into());
            let platform_json =
                serde_json::to_string(&ch.platform).unwrap_or_else(|_| "\"Windows\"".into());
            let platform_ver_json =
                serde_json::to_string(&ch.platform_version).unwrap_or_else(|_| "\"15.0.0\"".into());
            let arch_json =
                serde_json::to_string(&ch.architecture).unwrap_or_else(|_| "\"x86\"".into());
            let model_json = serde_json::to_string(&ch.model).unwrap_or_else(|_| "\"\"".into());
            let ua_full_json =
                serde_json::to_string(ua_full_version).unwrap_or_else(|_| "\"131.0.0.0\"".into());
            let mobile_js = if ch.mobile { "true" } else { "false" };

            parts.push(format!(
                r#"try{{
  const __avkChBrands = {brands_json};
  const __avkChFullList = {full_list_json};
  const __avkChMobile = {mobile_js};
  const __avkChPlatform = {platform_json};
  const __avkChHigh = {{
    architecture: {arch_json},
    bitness: "64",
    brands: __avkChBrands,
    fullVersionList: __avkChFullList,
    mobile: __avkChMobile,
    model: {model_json},
    platform: __avkChPlatform,
    platformVersion: {platform_ver_json},
    uaFullVersion: {ua_full_json}
  }};
  const __avkCloneBrands = (list) => list.map(b => Object.freeze({{ brand: b.brand, version: b.version }}));
  const __avkUad = Object.freeze({{
    get brands() {{ return Object.freeze(__avkCloneBrands(__avkChBrands)); }},
    get mobile() {{ return __avkChMobile; }},
    get platform() {{ return __avkChPlatform; }},
    toJSON() {{
      return {{
        brands: __avkCloneBrands(__avkChBrands),
        mobile: __avkChMobile,
        platform: __avkChPlatform
      }};
    }},
    getHighEntropyValues(hints) {{
      const out = {{
        brands: __avkCloneBrands(__avkChBrands),
        mobile: __avkChMobile,
        platform: __avkChPlatform
      }};
      if (Array.isArray(hints)) {{
        for (const h of hints) {{
          if (Object.prototype.hasOwnProperty.call(__avkChHigh, h)) {{
            const v = __avkChHigh[h];
            out[h] = (h === 'brands' || h === 'fullVersionList') ? __avkCloneBrands(v) : v;
          }}
        }}
      }}
      return Promise.resolve(out);
    }}
  }});
  Object.defineProperty(Navigator.prototype, 'userAgentData', {{
    get: () => __avkUad,
    configurable: true
  }});
}}catch(_){{}}"#
            ));
        }
    }

    if let Some(lang) = &identity.accept_language {
        let langs: Vec<String> = lang
            .split(',')
            .map(|s| s.split(';').next().unwrap_or("").trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if !langs.is_empty() {
            let first = serde_json::to_string(&langs[0]).unwrap();
            let arr = serde_json::to_string(&langs).unwrap();
            parts.push(format!(
                "try{{Object.defineProperty(Navigator.prototype,'language',{{get:()=>{first},configurable:true}});Object.defineProperty(Navigator.prototype,'languages',{{get:()=>Object.freeze({arr}),configurable:true}});}}catch(_){{}}"
            ));
        }
    }

    // Fonts JS shield (honoring ACG finding: C++ DirectWrite hook is blocked by Chrome 151+ MEMORY_PROTECT).
    if !identity.font_allowlist.is_empty() {
        let allow_json = serde_json::to_string(&identity.font_allowlist).unwrap();
        parts.push(format!(
            r#"try{{
  const __avkAllow = new Set(({allow_json}).map(s => String(s).toLowerCase().trim()));
  const __avkGeneric = new Set(['serif','sans-serif','monospace','cursive','fantasy','system-ui','ui-sans-serif','ui-serif','ui-monospace']);
  const __avkAllowed = (family) => {{
    if (!family) return true;
    const clean = String(family).replace(/["']/g,'').toLowerCase().trim();
    return __avkGeneric.has(clean) || __avkAllow.has(clean);
  }};
  if (document.fonts && typeof document.fonts.check === 'function') {{
    const origCheck = document.fonts.check.bind(document.fonts);
    document.fonts.check = function(font, text) {{
      const m = String(font || '').match(/(?:^|\s)(?:"([^"]+)"|'([^']+)'|([A-Za-z0-9 _-]+))\s*$/);
      const fam = m ? (m[1] || m[2] || m[3] || '') : '';
      if (fam && !__avkAllowed(fam)) return false;
      return origCheck(font, text);
    }};
  }}
  const origMeasure = CanvasRenderingContext2D.prototype.measureText;
  CanvasRenderingContext2D.prototype.measureText = function(text) {{
    const f = String(this.font || '');
    const parts = f.split(',');
    const primary = parts[0] ? parts[0].replace(/^\s*(?:\d+(?:\.\d+)?(?:px|pt|em|rem|%)\s*)+/i, '').trim() : '';
    if (primary && !__avkAllowed(primary)) {{
      const saved = this.font;
      this.font = saved.replace(primary, 'sans-serif');
      const res = origMeasure.call(this, text);
      this.font = saved;
      return res;
    }}
    return origMeasure.call(this, text);
  }};
}}catch(_){{}}"#
        ));
    }

    if identity.webgl_vendor.is_some() || identity.webgl_renderer.is_some() {
        let vendor = serde_json::to_string(identity.webgl_vendor.as_deref().unwrap_or("")).unwrap();
        let renderer =
            serde_json::to_string(identity.webgl_renderer.as_deref().unwrap_or("")).unwrap();
        parts.push(format!(
            r#"try{{
  const __v = {vendor}, __r = {renderer};
  const patch = (proto) => {{
    if (!proto || !proto.getParameter) return;
    const orig = proto.getParameter;
    proto.getParameter = function(p) {{
      if (p === 37445 && __v) return __v;
      if (p === 37446 && __r) return __r;
      return orig.call(this, p);
    }};
  }};
  if (typeof WebGLRenderingContext !== 'undefined') patch(WebGLRenderingContext.prototype);
  if (typeof WebGL2RenderingContext !== 'undefined') patch(WebGL2RenderingContext.prototype);
}}catch(_){{}}"#
        ));
    }

    if let Some(seed) = identity.canvas_noise_seed {
        let delta = ((seed % 3) as i32) - 1; // deterministic -1..+1 tiny perturbation on pixel 0
        let d = if delta == 0 { 1 } else { delta };
        parts.push(format!(
            r#"try{{
  const __avkCanvasDelta = {d};
  const __avkCanvasMaxDim = 1024;
  const __avkOrigGetImageData = typeof CanvasRenderingContext2D !== 'undefined' ? CanvasRenderingContext2D.prototype.getImageData : null;
  const __avkOrigToDataURL = typeof HTMLCanvasElement !== 'undefined' ? HTMLCanvasElement.prototype.toDataURL : null;
  const __avkOrigToBlob = typeof HTMLCanvasElement !== 'undefined' ? HTMLCanvasElement.prototype.toBlob : null;
  const __avkWithCanvasPerturb = (canvas, invoke) => {{
    let ctx = null, img = null, origR = 0, perturbed = false;
    try {{
      if (__avkOrigGetImageData && canvas && canvas.width > 0 && canvas.height > 0 && canvas.width <= __avkCanvasMaxDim && canvas.height <= __avkCanvasMaxDim) {{
        ctx = canvas.getContext('2d');
        if (ctx) {{
          img = __avkOrigGetImageData.call(ctx, 0, 0, 1, 1);
          if (img && img.data && img.data.length >= 4) {{
            origR = img.data[0];
            img.data[0] = (origR + __avkCanvasDelta + 256) % 256;
            ctx.putImageData(img, 0, 0);
            perturbed = true;
          }}
        }}
      }}
    }} catch(_) {{}}
    try {{
      return invoke();
    }} finally {{
      if (perturbed && ctx && img) {{
        try {{
          img.data[0] = origR;
          ctx.putImageData(img, 0, 0);
        }} catch(_) {{}}
      }}
    }}
  }};
  if (__avkOrigToDataURL) {{
    HTMLCanvasElement.prototype.toDataURL = function(...args) {{
      return __avkWithCanvasPerturb(this, () => __avkOrigToDataURL.apply(this, args));
    }};
  }}
  if (__avkOrigToBlob) {{
    HTMLCanvasElement.prototype.toBlob = function(...args) {{
      return __avkWithCanvasPerturb(this, () => __avkOrigToBlob.apply(this, args));
    }};
  }}
  if (__avkOrigGetImageData) {{
    CanvasRenderingContext2D.prototype.getImageData = function(...args) {{
      const img = __avkOrigGetImageData.apply(this, args);
      try {{
        if (img && img.data && img.data.length >= 4 && img.width > 0 && img.height > 0 && img.width <= __avkCanvasMaxDim && img.height <= __avkCanvasMaxDim) {{
          img.data[0] = (img.data[0] + __avkCanvasDelta + 256) % 256;
        }}
      }} catch(_) {{}}
      return img;
    }};
  }}
}}catch(_){{}}"#
        ));
    }

    if let Some(seed) = identity.client_rects_noise_seed {
        let raw_dx = (((seed % 19) as f64) - 9.0) * 1.0e-4;
        let dx = if raw_dx.abs() < 1.0e-5 { 1.0e-4 } else { raw_dx };
        let raw_dy = ((((seed / 19) % 19) as f64) - 9.0) * 1.0e-4;
        let dy = if raw_dy.abs() < 1.0e-5 { -1.0e-4 } else { raw_dy };
        parts.push(format!(
            r#"try{{
  if (typeof Element !== 'undefined' && Element.prototype) {{
    const __avkRectDx = {dx:.6};
    const __avkRectDy = {dy:.6};
    const __avkShiftRect = (r) => {{
      if (!r || (r.width === 0 && r.height === 0 && r.x === 0 && r.y === 0)) return r;
      const x = r.x + __avkRectDx;
      const y = r.y + __avkRectDy;
      const w = r.width + __avkRectDx;
      const h = r.height + __avkRectDy;
      if (typeof DOMRect === 'function') {{
        return new DOMRect(x, y, w, h);
      }}
      return {{ x, y, width: w, height: h, top: y, left: x, right: x + w, bottom: y + h, toJSON() {{ return {{ x, y, width: w, height: h, top: y, left: x, right: x + w, bottom: y + h }}; }} }};
    }};
    if (typeof Element.prototype.getBoundingClientRect === 'function') {{
      const __avkOrigGetBCR = Element.prototype.getBoundingClientRect;
      Element.prototype.getBoundingClientRect = function() {{
        return __avkShiftRect(__avkOrigGetBCR.call(this));
      }};
    }}
    if (typeof Element.prototype.getClientRects === 'function') {{
      const __avkOrigGetCR = Element.prototype.getClientRects;
      Element.prototype.getClientRects = function() {{
        const list = __avkOrigGetCR.call(this);
        if (!list || typeof list.length !== 'number') return list;
        const out = [];
        for (let i = 0; i < list.length; i++) {{
          out.push(__avkShiftRect(list[i]));
        }}
        Object.defineProperty(out, 'item', {{
          value: (idx) => (idx >= 0 && idx < out.length ? out[idx] : null),
          enumerable: false,
          configurable: true
        }});
        return out;
      }};
    }}
  }}
}}catch(_){{}}"#
        ));
    }

    if identity.block_webrtc_js {
        parts.push(
            r#"try{
  const __avkIsHostIce = (ev) => {
    if (!ev || !ev.candidate) return false;
    const c = ev.candidate;
    if (c.type === 'host') return true;
    const s = String(c.candidate || '');
    return /\btyp\s+host\b/i.test(s);
  };
  const __avkPatchRtc = (Ctor) => {
    if (!Ctor || !Ctor.prototype || Ctor.prototype.__avkRtcPatched) return;
    Object.defineProperty(Ctor.prototype, '__avkRtcPatched', { value: true, enumerable: false });
    const desc = Object.getOwnPropertyDescriptor(Ctor.prototype, 'onicecandidate');
    if (desc && typeof desc.set === 'function') {
      const handlerMap = new WeakMap();
      Object.defineProperty(Ctor.prototype, 'onicecandidate', {
        configurable: true,
        enumerable: desc.enumerable,
        get() {
          return handlerMap.has(this) ? handlerMap.get(this) : (desc.get ? desc.get.call(this) : null);
        },
        set(fn) {
          if (typeof fn !== 'function') {
            handlerMap.delete(this);
            desc.set.call(this, fn);
            return;
          }
          handlerMap.set(this, fn);
          desc.set.call(this, function(ev) {
            if (__avkIsHostIce(ev)) return;
            return fn.call(this, ev);
          });
        }
      });
    }
    const origAdd = Ctor.prototype.addEventListener;
    const origRemove = Ctor.prototype.removeEventListener;
    if (typeof origAdd === 'function') {
      const listenerMap = new WeakMap();
      Ctor.prototype.addEventListener = function(type, listener, options) {
        if (type === 'icecandidate' && listener && (typeof listener === 'function' || typeof listener.handleEvent === 'function')) {
          let wrapped = listenerMap.get(listener);
          if (!wrapped) {
            wrapped = function(ev) {
              if (__avkIsHostIce(ev)) return;
              if (typeof listener === 'function') return listener.call(this, ev);
              return listener.handleEvent(ev);
            };
            listenerMap.set(listener, wrapped);
          }
          return origAdd.call(this, type, wrapped, options);
        }
        return origAdd.call(this, type, listener, options);
      };
      if (typeof origRemove === 'function') {
        Ctor.prototype.removeEventListener = function(type, listener, options) {
          if (type === 'icecandidate' && listener && listenerMap.has(listener)) {
            return origRemove.call(this, type, listenerMap.get(listener), options);
          }
          return origRemove.call(this, type, listener, options);
        };
      }
    }
  };
  if (typeof RTCPeerConnection !== 'undefined') __avkPatchRtc(RTCPeerConnection);
  if (typeof webkitRTCPeerConnection !== 'undefined') __avkPatchRtc(webkitRTCPeerConnection);
}catch(_){}"#
                .into(),
        );
    }

    if identity.sanitize_media_devices {
        parts.push(
            r#"try{
  const __avkGenericDevices = () => {
    const mk = (deviceId, groupId, kind) => Object.freeze({
      deviceId,
      groupId,
      kind,
      label: '',
      toJSON() { return { deviceId, groupId, kind, label: '' }; }
    });
    return [
      mk('default', 'default-audio-group', 'audioinput'),
      mk('default-camera', 'default-video-group', 'videoinput'),
      mk('default', 'default-audio-group', 'audiooutput')
    ];
  };
  if (typeof MediaDevices !== 'undefined' && MediaDevices.prototype && typeof MediaDevices.prototype.enumerateDevices === 'function') {
    MediaDevices.prototype.enumerateDevices = function() {
      return Promise.resolve(__avkGenericDevices());
    };
  } else if (typeof navigator !== 'undefined' && navigator.mediaDevices && typeof navigator.mediaDevices.enumerateDevices === 'function') {
    navigator.mediaDevices.enumerateDevices = function() {
      return Promise.resolve(__avkGenericDevices());
    };
  }
}catch(_){}"#
                .into(),
        );
    }

    if identity.screen_width.is_some()
        || identity.screen_height.is_some()
        || identity.color_depth.is_some()
    {
        let mut screen_ops = Vec::new();
        if let Some(w) = identity.screen_width {
            screen_ops.push(format!(
                "Object.defineProperty(Screen.prototype,'width',{{get:()=>{w},configurable:true}});Object.defineProperty(Screen.prototype,'availWidth',{{get:()=>{w},configurable:true}});"
            ));
        }
        if let Some(h) = identity.screen_height {
            screen_ops.push(format!(
                "Object.defineProperty(Screen.prototype,'height',{{get:()=>{h},configurable:true}});Object.defineProperty(Screen.prototype,'availHeight',{{get:()=>{h},configurable:true}});"
            ));
        }
        if let Some(cd) = identity.color_depth {
            screen_ops.push(format!(
                "Object.defineProperty(Screen.prototype,'colorDepth',{{get:()=>{cd},configurable:true}});Object.defineProperty(Screen.prototype,'pixelDepth',{{get:()=>{cd},configurable:true}});"
            ));
        }
        parts.push(format!("try{{if(typeof Screen!=='undefined'){{{}}}}}catch(_){{}}", screen_ops.join("")));
    }

    if let Some(seed) = identity.audio_noise_seed {
        // Deterministic tiny float perturbation (~1e-7) applied once per AudioBuffer instance.
        let norm = ((seed % 97) as f64 + 1.0) * 1.0e-7;
        parts.push(format!(
            r#"try{{
  if (typeof AudioBuffer !== 'undefined' && AudioBuffer.prototype && AudioBuffer.prototype.getChannelData) {{
    const __avkAudioDone = new WeakSet();
    const __avkOrigAudio = AudioBuffer.prototype.getChannelData;
    const __avkAudioDelta = {norm:.10};
    AudioBuffer.prototype.getChannelData = function(channel) {{
      const data = __avkOrigAudio.call(this, channel);
      try {{
        if (data && data.length > 0 && !__avkAudioDone.has(this)) {{
          __avkAudioDone.add(this);
          const step = Math.max(1, Math.floor(data.length / 64));
          for (let i = 0; i < data.length; i += step) {{
            data[i] = data[i] + ((i % 2 === 0 ? 1 : -1) * __avkAudioDelta);
          }}
        }}
      }} catch(_) {{}}
      return data;
    }};
  }}
}}catch(_){{}}"#
        ));
    }

    if identity.block_battery_api {
        parts.push(
            "try{Object.defineProperty(Navigator.prototype,'getBattery',{value:undefined,configurable:true});}catch(_){}"
                .into(),
        );
    }

    if parts.is_empty() {
        None
    } else {
        Some(format!(
            "(function(){{\n'use strict';\n{}\n}})();",
            parts.join("\n")
        ))
    }
}

/// Default pinned epoch (`2023-11-14T22:13:20.000Z`) used when deterministic freeze is enabled
/// and `IdentityComponent::freeze_epoch_ms` is `None`.
pub const DEFAULT_FREEZE_EPOCH_MS: i64 = 1_700_000_000_000;
/// Default Mulberry32 PRNG seed used when deterministic freeze is enabled and
/// `IdentityComponent::freeze_seed` is `None`.
pub const DEFAULT_FREEZE_SEED: u32 = 42;

/// Generate a clean-room document-start JS shim that pins `Date.now`, `new Date()` (preserving
/// explicit constructor arguments), `performance.now` (starting at `0`), Mulberry32 `Math.random`
/// (with `window.__avkReseed(seed)`), deterministic `requestAnimationFrame` queue, and
/// `window.__avkPump(dtMs, frames)` to advance the virtual clock and flush queued animation frames.
///
/// Returns `None` when `!identity.deterministic_freeze`.
pub fn build_deterministic_freeze_js(identity: &IdentityComponent) -> Option<String> {
    if !identity.deterministic_freeze {
        return None;
    }

    let epoch_ms = identity.freeze_epoch_ms.unwrap_or(DEFAULT_FREEZE_EPOCH_MS);
    let seed = identity.freeze_seed.unwrap_or(DEFAULT_FREEZE_SEED);
    let freeze_css = if identity.freeze_css_animations {
        "true"
    } else {
        "false"
    };

    Some(format!(
        r#"(function(){{
'use strict';
const __g = typeof window !== 'undefined' ? window : globalThis;
if (__g.__AVK_FREEZE_INSTALLED__) return;
Object.defineProperty(__g, '__AVK_FREEZE_INSTALLED__', {{ value: true, enumerable: false }});

let __avkEpoch = {epoch_ms};
let __avkPerf = 0;

// 1. Deterministic Date (preserves explicit constructor arguments & instanceof Date)
try {{
  const __NativeDate = __g.Date;
  function AvkDate(...args) {{
    if (!new.target) {{
      return new __NativeDate(__avkEpoch).toString();
    }}
    if (args.length === 0) {{
      return Reflect.construct(__NativeDate, [__avkEpoch], new.target);
    }}
    return Reflect.construct(__NativeDate, args, new.target);
  }}
  AvkDate.prototype = __NativeDate.prototype;
  Object.setPrototypeOf(AvkDate, __NativeDate);
  AvkDate.now = () => __avkEpoch;
  AvkDate.parse = __NativeDate.parse;
  AvkDate.UTC = __NativeDate.UTC;
  __g.Date = AvkDate;
}} catch (_) {{}}

// 2. Deterministic performance.now starting at 0
try {{
  if (typeof Performance !== 'undefined' && Performance.prototype) {{
    Object.defineProperty(Performance.prototype, 'now', {{
      value: () => __avkPerf,
      configurable: true,
      writable: true
    }});
  }}
  if (__g.performance) {{
    Object.defineProperty(__g.performance, 'now', {{
      value: () => __avkPerf,
      configurable: true,
      writable: true
    }});
  }}
}} catch (_) {{}}

// 3. Seeded Mulberry32 PRNG for Math.random + window.__avkReseed(seed)
let __avkRngState = ({seed}) >>> 0;
function __avkMulberry32() {{
  __avkRngState = (__avkRngState + 0x6D2B79F5) >>> 0;
  let t = Math.imul(__avkRngState ^ (__avkRngState >>> 15), 1 | __avkRngState);
  t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
  return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
}}
try {{
  Math.random = __avkMulberry32;
}} catch (_) {{}}
__g.__avkReseed = function(nextSeed) {{
  __avkRngState = (Number(nextSeed) || 0) >>> 0;
  return __avkRngState;
}};

// 4. Deterministic requestAnimationFrame queue + window.__avkPump(dtMs, frames)
let __avkRafSeq = 1;
const __avkRafQueue = new Map();
__g.requestAnimationFrame = function(cb) {{
  const id = __avkRafSeq++;
  if (typeof cb === 'function') {{
    __avkRafQueue.set(id, cb);
  }}
  return id;
}};
__g.cancelAnimationFrame = function(id) {{
  __avkRafQueue.delete(id);
}};
__g.__avkPump = function(dtMs, frames) {{
  const step = Number.isFinite(Number(dtMs)) ? Number(dtMs) : 16;
  const count = Math.max(1, Math.floor(Number(frames) || 1));
  let callbacksRun = 0;
  for (let i = 0; i < count; i++) {{
    __avkEpoch += step;
    __avkPerf += step;
    const batch = Array.from(__avkRafQueue.entries());
    __avkRafQueue.clear();
    for (let j = 0; j < batch.length; j++) {{
      try {{
        batch[j][1](__avkPerf);
      }} catch (_) {{}}
      callbacksRun++;
    }}
  }}
  return {{ epochMs: __avkEpoch, perfNow: __avkPerf, framesPumped: count, callbacksRun }};
}};

// 5. Optional CSS animation & transition freeze
if ({freeze_css} && typeof document !== 'undefined') {{
  const __injectFreezeCss = () => {{
    try {{
      if (document.getElementById('__avk_freeze_css__')) return;
      const st = document.createElement('style');
      st.id = '__avk_freeze_css__';
      st.textContent = '*,*::before,*::after{{animation-play-state:paused !important;transition:none !important;scroll-behavior:auto !important;}}';
      (document.head || document.documentElement).appendChild(st);
    }} catch (_) {{}}
  }};
  if (document.head || document.documentElement) {{
    __injectFreezeCss();
  }} else {{
    document.addEventListener('DOMContentLoaded', __injectFreezeCss, {{ once: true }});
  }}
}}
}})();"#
    ))
}

fn escape_js_string_for_script_tag(raw: &str) -> String {
    serde_json::to_string(raw)
        .unwrap_or_else(|_| "\"\"".to_string())
        .replace("</", "<\\/")
}

/// Generate a compact (< 16 KB), zero-dependency, Shadow-DOM-isolated Material 3
/// In-Page Floating DevTools Overlay ("慧眼浮窗") with Yangliu Green (`#5A7052`) styling.
///
/// Captures live `console.*`, intercepts `fetch`/`XMLHttpRequest`/`WebSocket` (120-entry ring buffer),
/// inspects `document.cookie`/`localStorage`/`sessionStorage`, provides an interactive DOM Element Picker,
/// and displays the Avatar Identity HUD. Idempotent: calling again toggles panel visibility.
pub fn build_inpage_devtools_js(avatar_name: &str, proxy_hint: &str, ua_hint: &str) -> String {
    let name_js = escape_js_string_for_script_tag(avatar_name);
    let proxy_js = escape_js_string_for_script_tag(proxy_hint);
    let ua_js = escape_js_string_for_script_tag(ua_hint);

    format!(
        r#"(function(){{
'use strict';
if (window.__AVK_DEVTOOLS_MOUNTED__) {{ window.__AVK_DEVTOOLS_TOGGLE__?.(); return; }}
window.__AVK_DEVTOOLS_MOUNTED__ = true;
const CFG={{name:{name_js},proxy:{proxy_js},ua:{ua_js}}},MAX=120,logs=[],net=[];
let tab='console',open=false,picking=false,picked=null,rerender=null;
const push=(a,v)=>{{a.push(v);if(a.length>MAX)a.shift();if(open&&rerender)rerender();}};
const ts=()=>new Date().toTimeString().slice(0,8);
const str=(v)=>typeof v==='string'?v:(()=>{{try{{return JSON.stringify(v);}}catch(_){{return String(v);}}}})();
const esc=(s)=>String(s).replace(/&/g,'&amp;').replace(/</g,'&lt;').replace(/>/g,'&gt;').replace(/"/g,'&quot;');
const escCss=(s)=>typeof CSS!=='undefined'&&CSS.escape?CSS.escape(s):String(s).replace(/([^\w-])/g,'\\$1');
for(const lvl of ['log','info','warn','error']){{
  try{{const o=console[lvl].bind(console);console[lvl]=function(...a){{push(logs,{{t:ts(),lvl,m:a.map(str).join(' ').slice(0,400)}});return o(...a);}};}}catch(_){{}}
}}
if(typeof window.fetch==='function'){{
  const of=window.fetch.bind(window);
  window.fetch=function(i,init){{
    const t0=performance.now(),u=typeof i==='string'?i:(i&&i.url)||String(i),m=String((init&&init.method)||(i&&i.method)||'GET').toUpperCase();
    return of(i,init).then(r=>{{push(net,{{t:ts(),m,u:String(u),s:r.status,ms:Math.round(performance.now()-t0)}});return r;}},e=>{{push(net,{{t:ts(),m,u:String(u),s:'ERR',ms:Math.round(performance.now()-t0)}});throw e;}});
  }};
}}
if(typeof XMLHttpRequest!=='undefined'&&XMLHttpRequest.prototype){{
  const oo=XMLHttpRequest.prototype.open,os=XMLHttpRequest.prototype.send;
  XMLHttpRequest.prototype.open=function(m,u){{this.__avkN={{m:String(m||'GET').toUpperCase(),u:String(u||'')}};return oo.apply(this,arguments);}};
  XMLHttpRequest.prototype.send=function(){{
    const n=this.__avkN||{{m:'GET',u:''}},t0=performance.now();
    this.addEventListener('loadend',()=>push(net,{{t:ts(),m:n.m,u:n.u,s:this.status||'ERR',ms:Math.round(performance.now()-t0)}}),{{once:true}});
    return os.apply(this,arguments);
  }};
}}
if(typeof window.WebSocket==='function'){{
  const OW=window.WebSocket;
  window.WebSocket=function(u,p){{
    const t0=performance.now(),ws=p!==undefined?new OW(u,p):new OW(u),su=String(u);
    push(net,{{t:ts(),m:'WS',u:su,s:'OPENING',ms:0}});
    ws.addEventListener('open',()=>push(net,{{t:ts(),m:'WS',u:su,s:'OPEN',ms:Math.round(performance.now()-t0)}}),{{once:true}});
    ws.addEventListener('close',e=>push(net,{{t:ts(),m:'WS',u:su,s:'CLOSE '+(e.code||0),ms:Math.round(performance.now()-t0)}}),{{once:true}});
    ws.addEventListener('error',()=>push(net,{{t:ts(),m:'WS',u:su,s:'ERR',ms:Math.round(performance.now()-t0)}}),{{once:true}});
    return ws;
  }};
  window.WebSocket.prototype=OW.prototype;Object.setPrototypeOf(window.WebSocket,OW);
}}
function cssPath(el){{
  if(!el||el.nodeType!==1)return '';
  if(el.id)return '#'+escCss(el.id);
  const p=[];let c=el;
  while(c&&c.nodeType===1&&p.length<5){{
    if(c.id){{p.unshift('#'+escCss(c.id));break;}}
    let g=c.tagName.toLowerCase()+Array.from(c.classList||[]).slice(0,2).map(x=>'.'+escCss(x)).join('');
    if(c.parentElement){{const sb=Array.from(c.parentElement.children).filter(x=>x.tagName===c.tagName);if(sb.length>1)g+=':nth-of-type('+(sb.indexOf(c)+1)+')';}}
    p.unshift(g);c=c.parentElement;
  }}
  return p.join(' > ');
}}
function copy(t){{
  try{{if(navigator.clipboard&&navigator.clipboard.writeText){{navigator.clipboard.writeText(t);return;}}}}catch(_){{}}
  try{{const a=document.createElement('textarea');a.value=t;a.style.cssText='position:fixed;opacity:0';document.body.appendChild(a);a.select();document.execCommand('copy');a.remove();}}catch(_){{}}
}}
function readStore(st){{
  const r=[];try{{for(let i=0;i<st.length&&i<60;i++){{const k=st.key(i);r.push([k,String(st.getItem(k)||'').slice(0,160)]);}}}}catch(_){{}}return r;
}}
function mount(){{
  if(document.getElementById('__avk_devtools_host__'))return;
  const par=document.body||document.documentElement;if(!par)return;
  const host=document.createElement('div');
  host.id='__avk_devtools_host__';
  host.style.cssText='all:initial;position:fixed;inset:0;pointer-events:none;z-index:2147483647;';
  const sh=host.attachShadow({{ mode: 'open' }});
  const st=document.createElement('style');
  st.textContent=':host{{font-family:system-ui,-apple-system,"Segoe UI",sans-serif;color:#1D241C}}.pill{{position:fixed;right:18px;bottom:18px;pointer-events:auto;display:inline-flex;align-items:center;gap:6px;height:36px;padding:0 13px;border-radius:999px;border:1px solid rgba(255,255,255,.22);background:#5A7052;color:#F8FAF7;font-size:12px;font-weight:600;cursor:grab;user-select:none;box-shadow:0 6px 18px rgba(20,32,18,.28)}}.dot{{color:#C6E8B8;font-size:10px}}.panel{{position:fixed;right:18px;bottom:62px;width:420px;max-width:calc(100vw - 32px);height:340px;max-height:calc(100vh - 90px);pointer-events:auto;display:none;flex-direction:column;border-radius:16px;background:#F6F8F5;border:1px solid #D3DCD0;box-shadow:0 12px 34px rgba(18,28,16,.24);overflow:hidden}}.panel.open{{display:flex}}.hdr{{display:flex;align-items:center;justify-content:space-between;padding:8px 12px;background:#5A7052;color:#FFF;font-size:12px;font-weight:600}}.act,.tabs{{display:flex;gap:5px}}.tabs{{padding:6px 8px;background:#EBF0E9;border-bottom:1px solid #D8E0D5;flex-wrap:wrap}}.btn,.tab{{border:none;border-radius:999px;padding:3px 9px;font-size:11px;font-weight:600;cursor:pointer;background:#E2EAE0;color:#243121}}.hdr .btn{{background:rgba(255,255,255,.18);color:#FFF}}.tab{{background:transparent;color:#3D4C39}}.tab.on,.btn.on{{background:#5A7052;color:#FFF}}.bd{{flex:1;overflow:auto;padding:8px 10px;font:11px/1.45 ui-monospace,SFMono-Regular,Consolas,monospace}}.r{{padding:4px 5px;border-bottom:1px solid #E4EAE2;word-break:break-all}}.warn{{background:#FFF8E6;color:#7A5200}}.error{{background:#FDECEC;color:#9B1C1C}}.kv{{display:grid;grid-template-columns:104px 1fr;gap:4px 8px;padding:4px 0;border-bottom:1px solid #E4EAE2}}.k{{font-weight:700;color:#44563F}}.hl{{position:fixed;pointer-events:none;border:2px solid #5A7052;background:rgba(90,112,82,.18);border-radius:4px;display:none;box-sizing:border-box}}.cd{{background:#E9EFE7;padding:6px;border-radius:8px;white-space:pre-wrap;word-break:break-all;margin-top:6px}}';
  sh.appendChild(st);
  const hl=document.createElement('div');hl.className='hl';sh.appendChild(hl);
  const pn=document.createElement('div');pn.className='panel';
  pn.innerHTML='<div class="hdr"><span>● 慧眼浮窗 · '+esc(CFG.name||'Avalokite')+'</span><div class="act"><button class="btn" id="c">Clear</button><button class="btn" id="m">▼</button></div></div><div class="tabs"><button class="tab on" data-t="console">Console</button><button class="tab" data-t="network">Network</button><button class="tab" data-t="storage">Storage</button><button class="tab" data-t="dom">DOM</button><button class="tab" data-t="hud">HUD</button></div><div class="bd" id="b"></div>';
  sh.appendChild(pn);
  const pl=document.createElement('button');pl.className='pill';pl.type='button';
  pl.innerHTML='<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><circle cx="12" cy="12" r="9"/><circle cx="12" cy="12" r="3"/></svg><span>慧眼浮窗</span><span class="dot">●</span>';
  sh.appendChild(pl);
  const bd=sh.getElementById('b');
  const setOpen=(v)=>{{open=Boolean(v);pn.classList.toggle('open',open);if(open)render();}};
  window.__AVK_DEVTOOLS_TOGGLE__=()=>setOpen(!open);
  let dg=null;
  pl.addEventListener('pointerdown',e=>{{const r=pl.getBoundingClientRect();dg={{x:e.clientX,y:e.clientY,rx:window.innerWidth-r.right,by:window.innerHeight-r.bottom,mv:false}};pl.setPointerCapture?.(e.pointerId);}});
  pl.addEventListener('pointermove',e=>{{if(!dg)return;const dx=e.clientX-dg.x,dy=e.clientY-dg.y;if(Math.abs(dx)>4||Math.abs(dy)>4)dg.mv=true;if(dg.mv){{const nr=Math.max(8,Math.min(window.innerWidth-96,dg.rx-dx)),nb=Math.max(8,Math.min(window.innerHeight-44,dg.by-dy));pl.style.right=nr+'px';pl.style.bottom=nb+'px';pn.style.right=nr+'px';pn.style.bottom=(nb+44)+'px';}}}});
  pl.addEventListener('pointerup',()=>{{const mv=dg&&dg.mv;dg=null;if(!mv)setOpen(!open);}});
  sh.getElementById('m').addEventListener('click',()=>setOpen(false));
  sh.getElementById('c').addEventListener('click',()=>{{if(tab==='console')logs.length=0;if(tab==='network')net.length=0;render();}});
  sh.querySelectorAll('.tab').forEach(b=>b.addEventListener('click',()=>{{tab=b.getAttribute('data-t');sh.querySelectorAll('.tab').forEach(x=>x.classList.toggle('on',x===b));render();}}));
  const onMv=e=>{{if(!picking)return;const el=document.elementFromPoint(e.clientX,e.clientY);if(!el||el===host||host.contains(el)){{hl.style.display='none';return;}}const r=el.getBoundingClientRect();hl.style.cssText='display:block;left:'+r.left+'px;top:'+r.top+'px;width:'+r.width+'px;height:'+r.height+'px;';}};
  const onCk=e=>{{if(!picking)return;const el=document.elementFromPoint(e.clientX,e.clientY);if(!el||el===host||host.contains(el))return;e.preventDefault();e.stopPropagation();const sel=cssPath(el);picked={{sel,html:(el.outerHTML||'').slice(0,500)}};copy(sel);stopPick();setOpen(true);render();}};
  function stopPick(){{picking=false;hl.style.display='none';window.removeEventListener('mousemove',onMv,true);window.removeEventListener('click',onCk,true);}}
  function startPick(){{picking=true;window.addEventListener('mousemove',onMv,true);window.addEventListener('click',onCk,true);render();}}
  function render(){{
    if(tab==='console'){{
      bd.innerHTML=logs.length?logs.slice().reverse().map(l=>'<div class="r '+l.lvl+'">['+l.t+'] <b>'+l.lvl.toUpperCase()+'</b> '+esc(l.m)+'</div>').join(''):'<div class="r">No console logs.</div>';
    }}else if(tab==='network'){{
      bd.innerHTML=net.length?net.slice().reverse().map(n=>'<div class="r">['+n.t+'] <b>'+esc(n.m)+'</b> '+esc(n.s)+' ('+n.ms+'ms) '+esc(n.u.slice(0,180))+'</div>').join(''):'<div class="r">No network entries.</div>';
    }}else if(tab==='storage'){{
      const ck=(document.cookie||'').split(';').map(s=>s.trim()).filter(Boolean),ls=readStore(window.localStorage),ss=readStore(window.sessionStorage);
      bd.innerHTML='<div class="r"><b>Cookies ('+ck.length+')</b></div>'+(ck.length?ck.map(c=>'<div class="r">'+esc(c.slice(0,180))+'</div>').join(''):'<div class="r">-</div>')+'<div class="r"><b>localStorage ('+ls.length+')</b></div>'+(ls.length?ls.map(([k,v])=>'<div class="kv"><span class="k">'+esc(k)+'</span><span>'+esc(v)+'</span></div>').join(''):'<div class="r">-</div>')+'<div class="r"><b>sessionStorage ('+ss.length+')</b></div>'+(ss.length?ss.map(([k,v])=>'<div class="kv"><span class="k">'+esc(k)+'</span><span>'+esc(v)+'</span></div>').join(''):'<div class="r">-</div>');
    }}else if(tab==='dom'){{
      bd.innerHTML='<button class="btn '+(picking?'on':'')+'" id="pk">'+(picking?'× Cancel Pick':'● Pick Element')+'</button>'+(picked?'<div class="cd"><b>✓ Copied:</b> '+esc(picked.sel)+'</div><div class="cd">'+esc(picked.html)+'</div>':'<div class="r">Click Pick Element, hover target, then click to copy CSS selector.</div>');
      const pk=sh.getElementById('pk');if(pk)pk.addEventListener('click',()=>picking?stopPick():startPick());
    }}else{{
      const rows=[['Avatar',CFG.name||'-'],['Proxy',CFG.proxy||'direct'],['UA Hint',CFG.ua||'-'],['Live UA',navigator.userAgent||'-'],['Viewport',window.innerWidth+'x'+window.innerHeight+' @'+(window.devicePixelRatio||1)+'x'],['URL',location.href],['Freeze',window.__AVK_FREEZE_INSTALLED__?'✓ active':'off']];
      bd.innerHTML=rows.map(([k,v])=>'<div class="kv"><span class="k">'+esc(k)+'</span><span>'+esc(v)+'</span></div>').join('');
    }}
  }}
  rerender=render;par.appendChild(host);
}}
if(document.body||document.documentElement)mount();else document.addEventListener('DOMContentLoaded',mount,{{once:true}});
}})();"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_identity_produces_no_preload_script() {
        let id = IdentityComponent::default();
        assert!(derive_client_hints(&id).is_none());
        assert!(build_identity_preload_js(&id).is_none());
    }

    #[test]
    fn identity_preload_supports_screen_audio_and_battery_overrides() {
        let mut id = IdentityComponent::default();
        id.screen_width = Some(1920);
        id.screen_height = Some(1080);
        id.color_depth = Some(30);
        id.audio_noise_seed = Some(77);
        id.block_battery_api = true;

        let js = build_identity_preload_js(&id).unwrap();
        assert!(js.contains("Screen.prototype,'width'"));
        assert!(js.contains("1920"));
        assert!(js.contains("Screen.prototype,'height'"));
        assert!(js.contains("1080"));
        assert!(js.contains("Screen.prototype,'colorDepth'"));
        assert!(js.contains("30"));
        assert!(js.contains("AudioBuffer.prototype.getChannelData"));
        assert!(js.contains("Navigator.prototype,'getBattery'"));
    }

    #[test]
    fn identity_preload_emits_high_entropy_user_agent_data_matching_client_hints() {
        let mut id = IdentityComponent::default();
        id.user_agent = Some(
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.6998.89 Safari/537.36 Edg/134.0.0.0"
                .into(),
        );
        id.sync_client_hints = true;

        let ch = derive_client_hints(&id).unwrap();
        assert_eq!(ch.platform, "Windows");
        assert!(ch.brands.iter().any(|b| b.brand == "Microsoft Edge" && b.version == "134"));

        let js = build_identity_preload_js(&id).unwrap();
        assert!(js.contains("Navigator.prototype, 'userAgentData'"));
        assert!(js.contains("getHighEntropyValues"));
        assert!(js.contains("toJSON()"));
        assert!(js.contains("bitness: \"64\""));
        assert!(js.contains("fullVersionList"));
        assert!(js.contains("platformVersion"));
        assert!(js.contains("uaFullVersion: \"134.0.6998.89\""));
        assert!(js.contains("Microsoft Edge"));

        // When sync_client_hints is false, userAgentData must not be injected
        id.sync_client_hints = false;
        assert!(build_identity_preload_js(&id).is_none());
    }

    #[test]
    fn identity_preload_emits_canvas_client_rects_webrtc_and_media_devices_guards() {
        let mut id = IdentityComponent::default();
        id.canvas_noise_seed = Some(1337);
        id.client_rects_noise_seed = Some(42);
        id.block_webrtc_js = true;
        id.sanitize_media_devices = true;

        let js = build_identity_preload_js(&id).unwrap();
        // Canvas toDataURL, toBlob, getImageData
        assert!(js.contains("HTMLCanvasElement.prototype.toDataURL"));
        assert!(js.contains("HTMLCanvasElement.prototype.toBlob"));
        assert!(js.contains("CanvasRenderingContext2D.prototype.getImageData"));
        // ClientRects
        assert!(js.contains("Element.prototype.getBoundingClientRect"));
        assert!(js.contains("Element.prototype.getClientRects"));
        // WebRTC JS ICE host candidate guard
        assert!(js.contains("RTCPeerConnection"));
        assert!(js.contains("onicecandidate"));
        assert!(js.contains("addEventListener"));
        assert!(js.contains("typ\\s+host"));
        // MediaDevices sanitizer
        assert!(js.contains("enumerateDevices"));
        assert!(js.contains("audioinput"));
        assert!(js.contains("videoinput"));
        assert!(js.contains("audiooutput"));
    }

    #[test]
    fn deterministic_freeze_js_returns_none_by_default_and_emits_clock_rng_raf_css_shims() {
        let mut id = IdentityComponent::default();
        assert!(build_deterministic_freeze_js(&id).is_none());

        // Enabled with default epoch & seed, CSS freeze off
        id.deterministic_freeze = true;
        let js_default = build_deterministic_freeze_js(&id).unwrap();
        assert!(js_default.contains(&DEFAULT_FREEZE_EPOCH_MS.to_string()));
        assert!(js_default.contains(&format!("({}) >>> 0", DEFAULT_FREEZE_SEED)));
        assert!(js_default.contains("AvkDate.now = () => __avkEpoch"));
        assert!(js_default.contains("Reflect.construct(__NativeDate, args, new.target)"));
        assert!(js_default.contains("performance"));
        assert!(js_default.contains("__avkMulberry32"));
        assert!(js_default.contains("__avkReseed"));
        assert!(js_default.contains("__avkPump"));
        assert!(js_default.contains("requestAnimationFrame"));
        assert!(js_default.contains("if (false && typeof document"));
        assert!(!js_default.contains("</script>"));

        // Enabled with explicit epoch, seed, and CSS animation freeze
        id.freeze_epoch_ms = Some(1_735_689_600_000);
        id.freeze_seed = Some(1337);
        id.freeze_css_animations = true;
        let js_custom = build_deterministic_freeze_js(&id).unwrap();
        assert!(js_custom.contains("1735689600000"));
        assert!(js_custom.contains("(1337) >>> 0"));
        assert!(js_custom.contains("if (true && typeof document"));
        assert!(js_custom.contains("animation-play-state:paused !important"));
        assert!(js_custom.contains("transition:none !important"));
    }

    #[test]
    fn inpage_devtools_js_is_compact_shadow_dom_idempotent_and_zero_emoji() {
        let js = build_inpage_devtools_js(
            "Agent </script> One",
            "http://127.0.0.1:18080",
            "Chrome/134.0.0.0",
        );
        assert!(
            js.len() < 16 * 1024,
            "inpage devtools JS must stay < 16 KB, got {} bytes",
            js.len()
        );
        assert!(js.contains("if (window.__AVK_DEVTOOLS_MOUNTED__) { window.__AVK_DEVTOOLS_TOGGLE__?.(); return; }"));
        assert!(js.contains("attachShadow({ mode: 'open' })"));
        assert!(js.contains("#5A7052"));
        assert!(js.contains("慧眼浮窗"));
        assert!(js.contains("window.fetch"));
        assert!(js.contains("XMLHttpRequest"));
        assert!(js.contains("window.WebSocket"));
        assert!(js.contains("document.cookie"));
        assert!(js.contains("localStorage"));
        assert!(js.contains("sessionStorage"));
        assert!(js.contains("elementFromPoint"));
        // Escaped </script> safely so proxy HTML injection cannot break out of <script>
        assert!(!js.contains("</script>"));
        assert!(js.contains("<\\/script>"));

        // Zero colored emoji policy check
        for ch in js.chars() {
            let cp = ch as u32;
            let is_forbidden_block = (0x1F300..=0x1FAFF).contains(&cp)
                || ((0x2600..=0x27BF).contains(&cp)
                    && !matches!(ch, '\u{2713}' | '\u{2715}' | '\u{2717}' | '\u{2605}' | '\u{2606}'));
            assert!(
                !is_forbidden_block,
                "forbidden emoji-range character U+{cp:04X} found in inpage devtools JS"
            );
        }
    }
}
