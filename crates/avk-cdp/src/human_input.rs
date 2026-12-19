//! Paced/smooth CDP input engine and actionability auto-wait.
//!
//! Clean-room Rust implementation providing:
//! - Fitts' law cubic Bezier mouse trajectory planning with minimum-jerk time-warping
//! - Monotonic-paced smooth mouse move/click with guaranteed `mouseReleased` cleanup
//! - Smooth platform-notch wheel scrolling (accelerate -> cruise -> decelerate)
//! - Modifier bitmask & virtual key combo parser and guaranteed-release dispatcher
//! - Paced ASCII + clean non-ASCII/CJK typing (zero fake typos)
//! - Actionability auto-wait (iframe/shadow piercing, visibility, enabled, 2-rAF stability,
//!   hit-target check) and expanded 15-action `agent_act_ex`.

use crate::CdpSession;
use avk_core::error::{AvkError, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;

/// Default Windows mouse-wheel notch distance in CSS pixels.
pub const WINDOWS_WHEEL_NOTCH_PX: f64 = 100.0;

/// Single waypoint along a planned mouse trajectory.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MouseStep {
    pub x: f64,
    pub y: f64,
    pub delay_ms: u64,
}

/// Single wheel-scroll burst along a planned smooth scroll sequence.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScrollStep {
    pub delta_x: f64,
    pub delta_y: f64,
    pub delay_ms: u64,
}

/// CDP keyboard descriptor for a single key token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyDescriptor {
    pub key: String,
    pub code: String,
    pub windows_virtual_key_code: u32,
    pub text: Option<String>,
    pub is_modifier: bool,
}

/// Parsed keyboard shortcut/combo with exact CDP modifier bitmask (`Alt=1, Ctrl=2, Meta=4, Shift=8`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedKeyCombo {
    pub modifiers: u8,
    pub modifier_keys: Vec<KeyDescriptor>,
    pub key: KeyDescriptor,
}

/// Extended options for [`CdpSession::agent_act_ex`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AgentActOptions {
    #[serde(default)]
    pub smooth: bool,
    #[serde(default)]
    pub timeout_ms: u64,
    #[serde(default)]
    pub wait_actionable: bool,
    #[serde(default)]
    pub value: Option<String>,
    #[serde(default)]
    pub files: Vec<String>,
}

/// Plan a smooth Fitts' law cubic Bezier mouse trajectory from `(from_x, from_y)` to `(to_x, to_y)`.
///
/// - Duration: `140 + 65 * log2(1 + dist / 8)` ms, clamped to `[32, 900]` ms (zero-distance -> `32` ms).
/// - Spatial curve: cubic Bezier with perpendicular arc offset `+/- 0.10 * dist`.
/// - Temporal easing: minimum-jerk polynomial `s(u) = u^3 * (10 - 15u + 6u^2)` peaking smoothly mid-move.
/// - Frame count: `[2, 60]` (~60fps).
/// - Endpoints: first step is exact `(from_x, from_y)` (`delay_ms = 0`), last step is exact `(to_x, to_y)`.
pub fn plan_mouse_trajectory(from_x: f64, from_y: f64, to_x: f64, to_y: f64) -> Vec<MouseStep> {
    let fx = if from_x.is_finite() { from_x } else { 0.0 };
    let fy = if from_y.is_finite() { from_y } else { 0.0 };
    let tx = if to_x.is_finite() { to_x } else { 0.0 };
    let ty = if to_y.is_finite() { to_y } else { 0.0 };

    let dx = tx - fx;
    let dy = ty - fy;
    let dist = dx.hypot(dy);

    if dist < 1e-6 {
        return vec![
            MouseStep {
                x: fx,
                y: fy,
                delay_ms: 0,
            },
            MouseStep {
                x: tx,
                y: ty,
                delay_ms: 32,
            },
        ];
    }

    let total_ms = (140.0 + 65.0 * (1.0 + dist / 8.0).log2()).clamp(32.0, 900.0);
    let frames = ((total_ms / 16.6667).round() as usize).clamp(2, 60);

    // Deterministic curve side based on coordinate bits so trajectories arc naturally
    // both clockwise and counter-clockwise while staying reproducible in tests.
    let parity_seed = (fx.round() as i64 as u64)
        .wrapping_mul(31)
        .wrapping_add(fy.round() as i64 as u64)
        .wrapping_mul(17)
        .wrapping_add(tx.round() as i64 as u64)
        .wrapping_add(ty.round() as i64 as u64);
    let sign = if (parity_seed & 1) == 0 { 1.0 } else { -1.0 };

    let nx = -dy / dist;
    let ny = dx / dist;
    let offset = sign * 0.10 * dist;

    let p1x = fx + dx * 0.28 + nx * offset;
    let p1y = fy + dy * 0.28 + ny * offset;
    let p2x = fx + dx * 0.72 + nx * (offset * 0.65);
    let p2y = fy + dy * 0.72 + ny * (offset * 0.65);

    let mut steps = Vec::with_capacity(frames);
    let mut prev_cum_ms = 0u64;
    let denom = (frames - 1) as f64;

    for i in 0..frames {
        let u = (i as f64) / denom;
        let (x, y) = if i == 0 {
            (fx, fy)
        } else if i == frames - 1 {
            (tx, ty)
        } else {
            // Minimum-jerk progress: u^3 * (10 - 15u + 6u^2)
            let s = u * u * u * (10.0 - 15.0 * u + 6.0 * u * u);
            let omt = 1.0 - s;
            let omt2 = omt * omt;
            let s2 = s * s;
            let bx = omt2 * omt * fx
                + 3.0 * omt2 * s * p1x
                + 3.0 * omt * s2 * p2x
                + s2 * s * tx;
            let by = omt2 * omt * fy
                + 3.0 * omt2 * s * p1y
                + 3.0 * omt * s2 * p2y
                + s2 * s * ty;
            (bx, by)
        };

        let delay_ms = if i == 0 {
            0
        } else {
            let target_cum = ((i as f64 / denom) * total_ms).round() as u64;
            let dt = target_cum.saturating_sub(prev_cum_ms).max(1);
            prev_cum_ms += dt;
            dt
        };

        steps.push(MouseStep { x, y, delay_ms });
    }

    steps
}

/// Plan smooth platform-notch wheel scroll steps with accelerate -> cruise -> decelerate pacing.
///
/// Exact total sum of `step.delta_x` equals `delta_x` and sum of `step.delta_y` equals `delta_y`,
/// preserving full precision for small sub-notch scroll distances as well as whole-notch bursts.
pub fn plan_smooth_scroll_steps(delta_x: f64, delta_y: f64, notch_px: f64) -> Vec<ScrollStep> {
    let dx = if delta_x.is_finite() { delta_x } else { 0.0 };
    let dy = if delta_y.is_finite() { delta_y } else { 0.0 };
    if dx.abs() < 1e-6 && dy.abs() < 1e-6 {
        return Vec::new();
    }

    let notch = if notch_px.is_finite() && notch_px >= 10.0 {
        notch_px
    } else {
        WINDOWS_WHEEL_NOTCH_PX
    };

    let build_axis = |total: f64| -> Vec<f64> {
        if total.abs() < 1e-6 {
            return Vec::new();
        }
        let sign = total.signum();
        let abs_total = total.abs();
        let raw_notches = (abs_total / notch).floor() as usize;
        if raw_notches == 0 {
            return vec![total];
        }
        // Keep step counts bounded for huge distances while staying on whole-notch multiples.
        let notches_per_step = ((raw_notches + 29) / 30).max(1);
        let step_mag = notch * (notches_per_step as f64);
        let mut out = Vec::new();
        let mut remaining = abs_total;
        while remaining + 1e-6 >= step_mag {
            out.push(sign * step_mag);
            remaining -= step_mag;
        }
        if remaining.abs() >= 1e-3 {
            out.push(sign * remaining);
        }
        out
    };

    let xs = build_axis(dx);
    let ys = build_axis(dy);
    let count = xs.len().max(ys.len());
    let mut steps = Vec::with_capacity(count);

    for i in 0..count {
        let sx = xs.get(i).copied().unwrap_or(0.0);
        let sy = ys.get(i).copied().unwrap_or(0.0);

        // Accelerate -> cruise -> decelerate delay profile (ms).
        let delay_ms = if count <= 1 {
            16
        } else {
            let p = (i as f64) / ((count - 1) as f64);
            if p < 0.22 {
                // Accelerate: 44ms -> 20ms
                let t = p / 0.22;
                (44.0 - 24.0 * t).round() as u64
            } else if p <= 0.78 {
                // Cruise: ~18..22ms
                if i % 2 == 0 { 18 } else { 22 }
            } else {
                // Decelerate tail: 22ms -> 58ms
                let t = (p - 0.78) / 0.22;
                (22.0 + 36.0 * t).round() as u64
            }
        };

        steps.push(ScrollStep {
            delta_x: sx,
            delta_y: sy,
            delay_ms,
        });
    }

    steps
}

/// Parse a key or modifier combo string (e.g. `"Control+a"`, `"Shift+Tab"`, `"Alt+ArrowLeft"`,
/// `"Enter"`, `"Escape"`, `"Backspace"`) into CDP `modifiers` bitmask (`Alt=1, Ctrl=2, Meta=4, Shift=8`),
/// modifier key descriptors, and primary key descriptor (`key`, `code`, `windowsVirtualKeyCode`).
pub fn parse_key_combo(combo: &str) -> Result<ParsedKeyCombo> {
    let trimmed = combo.trim();
    if trimmed.is_empty() {
        return Err(AvkError::InvalidArg("key combo must not be empty".into()));
    }

    // Split by '+' while supporting literal '+' key (e.g. "+" or "Control++").
    let mut tokens: Vec<String> = Vec::new();
    if trimmed == "+" {
        tokens.push("+".into());
    } else {
        let mut cur = String::new();
        let chars: Vec<char> = trimmed.chars().collect();
        let mut idx = 0usize;
        while idx < chars.len() {
            if chars[idx] == '+' {
                if !cur.is_empty() {
                    tokens.push(cur.trim().to_string());
                    cur.clear();
                } else if idx + 1 == chars.len() {
                    tokens.push("+".into());
                }
                idx += 1;
                if idx == chars.len() && tokens.last().map(|s| s.as_str()) != Some("+") {
                    tokens.push("+".into());
                }
            } else {
                cur.push(chars[idx]);
                idx += 1;
            }
        }
        if !cur.is_empty() {
            tokens.push(cur.trim().to_string());
        }
    }

    if tokens.is_empty() {
        return Err(AvkError::InvalidArg(format!("invalid key combo: {combo}")));
    }

    let primary_raw = tokens.pop().unwrap();
    let mut modifiers: u8 = 0;
    let mut modifier_keys: Vec<KeyDescriptor> = Vec::new();

    for tok in tokens {
        let Some((bit, desc)) = lookup_modifier(&tok) else {
            return Err(AvkError::InvalidArg(format!(
                "unknown modifier '{tok}' in key combo '{combo}'"
            )));
        };
        if (modifiers & bit) == 0 {
            modifiers |= bit;
            modifier_keys.push(desc);
        }
    }

    // Check if the primary key itself is a modifier (e.g. "Shift") or a normal key.
    let (mut key_desc, implied_shift) = if let Some((bit, desc)) = lookup_modifier(&primary_raw) {
        modifiers |= bit;
        (desc, false)
    } else {
        lookup_primary_key(&primary_raw)?
    };

    if implied_shift && (modifiers & 8) == 0 {
        modifiers |= 8;
        modifier_keys.push(shift_descriptor());
    }

    // When Shift is explicitly active on a lowercase ASCII letter without Ctrl/Alt/Meta,
    // reflect the uppercase key text if applicable.
    if (modifiers & 8) != 0 && key_desc.key.len() == 1 {
        let ch = key_desc.key.chars().next().unwrap();
        if ch.is_ascii_lowercase() && (modifiers & 7) == 0 {
            let up = ch.to_ascii_uppercase().to_string();
            key_desc.key = up.clone();
            key_desc.text = Some(up);
        }
    }

    // Control / Alt / Meta shortcuts do not produce printable char events.
    if (modifiers & 7) != 0 {
        key_desc.text = None;
    }

    Ok(ParsedKeyCombo {
        modifiers,
        modifier_keys,
        key: key_desc,
    })
}

fn shift_descriptor() -> KeyDescriptor {
    KeyDescriptor {
        key: "Shift".into(),
        code: "ShiftLeft".into(),
        windows_virtual_key_code: 16,
        text: None,
        is_modifier: true,
    }
}

fn lookup_modifier(token: &str) -> Option<(u8, KeyDescriptor)> {
    match token.trim().to_ascii_lowercase().as_str() {
        "alt" | "option" => Some((
            1,
            KeyDescriptor {
                key: "Alt".into(),
                code: "AltLeft".into(),
                windows_virtual_key_code: 18,
                text: None,
                is_modifier: true,
            },
        )),
        "control" | "ctrl" => Some((
            2,
            KeyDescriptor {
                key: "Control".into(),
                code: "ControlLeft".into(),
                windows_virtual_key_code: 17,
                text: None,
                is_modifier: true,
            },
        )),
        "meta" | "command" | "cmd" | "super" | "win" => Some((
            4,
            KeyDescriptor {
                key: "Meta".into(),
                code: "MetaLeft".into(),
                windows_virtual_key_code: 91,
                text: None,
                is_modifier: true,
            },
        )),
        "shift" => Some((8, shift_descriptor())),
        _ => None,
    }
}

fn lookup_primary_key(raw: &str) -> Result<(KeyDescriptor, bool)> {
    let lower = raw.to_ascii_lowercase();
    let named: Option<(&str, &str, u32, Option<&str>)> = match lower.as_str() {
        "enter" | "return" => Some(("Enter", "Enter", 13, Some("\r"))),
        "tab" => Some(("Tab", "Tab", 9, None)),
        "escape" | "esc" => Some(("Escape", "Escape", 27, None)),
        "backspace" => Some(("Backspace", "Backspace", 8, None)),
        "delete" | "del" => Some(("Delete", "Delete", 46, None)),
        "insert" | "ins" => Some(("Insert", "Insert", 45, None)),
        "space" | "spacebar" => Some((" ", "Space", 32, Some(" "))),
        "arrowleft" | "left" => Some(("ArrowLeft", "ArrowLeft", 37, None)),
        "arrowup" | "up" => Some(("ArrowUp", "ArrowUp", 38, None)),
        "arrowright" | "right" => Some(("ArrowRight", "ArrowRight", 39, None)),
        "arrowdown" | "down" => Some(("ArrowDown", "ArrowDown", 40, None)),
        "home" => Some(("Home", "Home", 36, None)),
        "end" => Some(("End", "End", 35, None)),
        "pageup" => Some(("PageUp", "PageUp", 33, None)),
        "pagedown" => Some(("PageDown", "PageDown", 34, None)),
        "capslock" => Some(("CapsLock", "CapsLock", 20, None)),
        "f1" => Some(("F1", "F1", 112, None)),
        "f2" => Some(("F2", "F2", 113, None)),
        "f3" => Some(("F3", "F3", 114, None)),
        "f4" => Some(("F4", "F4", 115, None)),
        "f5" => Some(("F5", "F5", 116, None)),
        "f6" => Some(("F6", "F6", 117, None)),
        "f7" => Some(("F7", "F7", 118, None)),
        "f8" => Some(("F8", "F8", 119, None)),
        "f9" => Some(("F9", "F9", 120, None)),
        "f10" => Some(("F10", "F10", 121, None)),
        "f11" => Some(("F11", "F11", 122, None)),
        "f12" => Some(("F12", "F12", 123, None)),
        _ => None,
    };

    if let Some((key, code, vk, text)) = named {
        return Ok((
            KeyDescriptor {
                key: key.into(),
                code: code.into(),
                windows_virtual_key_code: vk,
                text: text.map(|s| s.to_string()),
                is_modifier: false,
            },
            false,
        ));
    }

    let mut chars = raw.chars();
    if let (Some(ch), None) = (chars.next(), chars.next()) {
        return Ok(descriptor_for_char(ch));
    }

    // Fallback for any other DOM key name.
    Ok((
        KeyDescriptor {
            key: raw.to_string(),
            code: raw.to_string(),
            windows_virtual_key_code: 0,
            text: None,
            is_modifier: false,
        },
        false,
    ))
}

/// Map a single character to `(KeyDescriptor, needs_shift)`.
fn descriptor_for_char(ch: char) -> (KeyDescriptor, bool) {
    match ch {
        'a'..='z' => {
            let up = ch.to_ascii_uppercase();
            (
                KeyDescriptor {
                    key: ch.to_string(),
                    code: format!("Key{up}"),
                    windows_virtual_key_code: up as u32,
                    text: Some(ch.to_string()),
                    is_modifier: false,
                },
                false,
            )
        }
        'A'..='Z' => (
            KeyDescriptor {
                key: ch.to_string(),
                code: format!("Key{ch}"),
                windows_virtual_key_code: ch as u32,
                text: Some(ch.to_string()),
                is_modifier: false,
            },
            true,
        ),
        '0'..='9' => (
            KeyDescriptor {
                key: ch.to_string(),
                code: format!("Digit{ch}"),
                windows_virtual_key_code: ch as u32,
                text: Some(ch.to_string()),
                is_modifier: false,
            },
            false,
        ),
        ' ' => (
            KeyDescriptor {
                key: " ".into(),
                code: "Space".into(),
                windows_virtual_key_code: 32,
                text: Some(" ".into()),
                is_modifier: false,
            },
            false,
        ),
        '-' => (simple_punct('-', "Minus", 189), false),
        '_' => (simple_punct('_', "Minus", 189), true),
        '=' => (simple_punct('=', "Equal", 187), false),
        '+' => (simple_punct('+', "Equal", 187), true),
        '[' => (simple_punct('[', "BracketLeft", 219), false),
        '{' => (simple_punct('{', "BracketLeft", 219), true),
        ']' => (simple_punct(']', "BracketRight", 221), false),
        '}' => (simple_punct('}', "BracketRight", 221), true),
        '\\' => (simple_punct('\\', "Backslash", 220), false),
        '|' => (simple_punct('|', "Backslash", 220), true),
        ';' => (simple_punct(';', "Semicolon", 186), false),
        ':' => (simple_punct(':', "Semicolon", 186), true),
        '\'' => (simple_punct('\'', "Quote", 222), false),
        '"' => (simple_punct('"', "Quote", 222), true),
        ',' => (simple_punct(',', "Comma", 188), false),
        '<' => (simple_punct('<', "Comma", 188), true),
        '.' => (simple_punct('.', "Period", 190), false),
        '>' => (simple_punct('>', "Period", 190), true),
        '/' => (simple_punct('/', "Slash", 191), false),
        '?' => (simple_punct('?', "Slash", 191), true),
        '`' => (simple_punct('`', "Backquote", 192), false),
        '~' => (simple_punct('~', "Backquote", 192), true),
        '!' => (simple_punct('!', "Digit1", 49), true),
        '@' => (simple_punct('@', "Digit2", 50), true),
        '#' => (simple_punct('#', "Digit3", 51), true),
        '$' => (simple_punct('$', "Digit4", 52), true),
        '%' => (simple_punct('%', "Digit5", 53), true),
        '^' => (simple_punct('^', "Digit6", 54), true),
        '&' => (simple_punct('&', "Digit7", 55), true),
        '*' => (simple_punct('*', "Digit8", 56), true),
        '(' => (simple_punct('(', "Digit9", 57), true),
        ')' => (simple_punct(')', "Digit0", 48), true),
        _ => (
            KeyDescriptor {
                key: ch.to_string(),
                code: String::new(),
                windows_virtual_key_code: 0,
                text: Some(ch.to_string()),
                is_modifier: false,
            },
            false,
        ),
    }
}

fn simple_punct(ch: char, code: &str, vk: u32) -> KeyDescriptor {
    KeyDescriptor {
        key: ch.to_string(),
        code: code.into(),
        windows_virtual_key_code: vk,
        text: Some(ch.to_string()),
        is_modifier: false,
    }
}

/// Compute realistic inter-key delay in `[40, 110]` ms (plus brief natural boundary pause).
fn keystroke_delay_ms(ch: char, index: usize) -> u64 {
    // Deterministic pseudo-variation within 40..=92ms baseline.
    let hash = ((index as u64).wrapping_mul(2654435761) ^ (ch as u64).wrapping_mul(40503)) >> 16;
    let base = 42 + (hash % 50); // 42..=91 ms
    match ch {
        '.' | ',' | '!' | '?' | ';' | ':' | '\n' => (base + 18).min(110),
        ' ' => (base + 10).min(110),
        _ => base.clamp(40, 110),
    }
}

fn modifier_bit_for(key: &str) -> u8 {
    match key {
        "Alt" => 1,
        "Control" => 2,
        "Meta" => 4,
        "Shift" => 8,
        _ => 0,
    }
}

impl CdpSession {
    /// Dispatch a smooth cubic Bezier mouse move from `(from_x, from_y)` to `(to_x, to_y)`
    /// with monotonic frame pacing.
    pub async fn dispatch_smooth_move(
        &self,
        from_x: f64,
        from_y: f64,
        to_x: f64,
        to_y: f64,
    ) -> Result<()> {
        let steps = plan_mouse_trajectory(from_x, from_y, to_x, to_y);
        let started = tokio::time::Instant::now();
        let mut target_elapsed_ms: u64 = 0;

        for step in steps {
            target_elapsed_ms = target_elapsed_ms.saturating_add(step.delay_ms);
            let target_instant = started + Duration::from_millis(target_elapsed_ms);
            let now = tokio::time::Instant::now();
            if target_instant > now {
                tokio::time::sleep_until(target_instant).await;
            }
            self.send(
                "Input.dispatchMouseEvent",
                json!({
                    "type": "mouseMoved",
                    "x": step.x,
                    "y": step.y
                }),
            )
            .await?;
            self.set_last_mouse_pos(step.x, step.y);
        }

        Ok(())
    }

    /// Dispatch a smooth mouse trajectory to `(x, y)` followed by 1 or 2 real clicks,
    /// guaranteeing `mouseReleased` cleanup whenever `mousePressed` was dispatched.
    pub async fn dispatch_smooth_click(
        &self,
        from_x: f64,
        from_y: f64,
        x: f64,
        y: f64,
        button: &str,
        double_click: bool,
    ) -> Result<()> {
        let (btn, buttons_mask) = match button {
            "right" => ("right", 2),
            "middle" => ("middle", 4),
            _ => ("left", 1),
        };

        self.dispatch_smooth_move(from_x, from_y, x, y).await?;
        tokio::time::sleep(Duration::from_millis(16)).await;

        let clicks = if double_click { 2 } else { 1 };
        for click_count in 1..=clicks {
            self.dispatch_click_cycle(x, y, btn, buttons_mask, click_count, 32)
                .await?;
            if click_count < clicks {
                tokio::time::sleep(Duration::from_millis(52)).await;
            }
        }
        self.set_last_mouse_pos(x, y);
        Ok(())
    }

    async fn dispatch_click_cycle(
        &self,
        x: f64,
        y: f64,
        btn: &str,
        buttons_mask: u32,
        click_count: u32,
        hold_ms: u64,
    ) -> Result<()> {
        self.send(
            "Input.dispatchMouseEvent",
            json!({
                "type": "mousePressed",
                "x": x,
                "y": y,
                "button": btn,
                "buttons": buttons_mask,
                "clickCount": click_count
            }),
        )
        .await?;

        if hold_ms > 0 {
            tokio::time::sleep(Duration::from_millis(hold_ms)).await;
        }

        let release_payload = json!({
            "type": "mouseReleased",
            "x": x,
            "y": y,
            "button": btn,
            "buttons": 0,
            "clickCount": click_count
        });
        if let Err(err) = self
            .send("Input.dispatchMouseEvent", release_payload.clone())
            .await
        {
            // Best-effort retry release so button state is never left stuck down.
            let _ = self.send("Input.dispatchMouseEvent", release_payload).await;
            return Err(err);
        }
        Ok(())
    }

    /// Dispatch realistic whole-notch CDP `mouseWheel` scrolling in smooth
    /// accelerate -> cruise -> decelerate bursts, supporting vertical and horizontal deltas.
    pub async fn dispatch_smooth_scroll(
        &self,
        x: f64,
        y: f64,
        delta_x: f64,
        delta_y: f64,
    ) -> Result<()> {
        let steps = plan_smooth_scroll_steps(delta_x, delta_y, WINDOWS_WHEEL_NOTCH_PX);
        if steps.is_empty() {
            return Ok(());
        }

        let started = tokio::time::Instant::now();
        let mut target_elapsed_ms: u64 = 0;

        for (idx, step) in steps.into_iter().enumerate() {
            if idx > 0 {
                target_elapsed_ms = target_elapsed_ms.saturating_add(step.delay_ms);
                let target_instant = started + Duration::from_millis(target_elapsed_ms);
                let now = tokio::time::Instant::now();
                if target_instant > now {
                    tokio::time::sleep_until(target_instant).await;
                }
            }
            self.send(
                "Input.dispatchMouseEvent",
                json!({
                    "type": "mouseWheel",
                    "x": x,
                    "y": y,
                    "deltaX": step.delta_x,
                    "deltaY": step.delta_y
                }),
            )
            .await?;
        }

        Ok(())
    }

    /// Dispatch a key or modifier combo (e.g. `"Control+a"`, `"Shift+Tab"`, `"Alt+ArrowLeft"`,
    /// `"Enter"`, `"Escape"`, `"Backspace"`) via CDP `Input.dispatchKeyEvent`, always releasing
    /// any pressed modifiers even if an intermediate CDP command fails.
    pub async fn dispatch_key_combo(&self, combo: &str) -> Result<()> {
        let parsed = parse_key_combo(combo)?;
        let mut pressed_mods: Vec<KeyDescriptor> = Vec::new();
        let mut active_mask: u8 = 0;
        let mut first_err: Option<AvkError> = None;

        for m in &parsed.modifier_keys {
            active_mask |= modifier_bit_for(&m.key);
            let res = self
                .send(
                    "Input.dispatchKeyEvent",
                    json!({
                        "type": "rawKeyDown",
                        "modifiers": active_mask,
                        "key": m.key,
                        "code": m.code,
                        "windowsVirtualKeyCode": m.windows_virtual_key_code,
                        "nativeVirtualKeyCode": m.windows_virtual_key_code
                    }),
                )
                .await;
            match res {
                Ok(_) => pressed_mods.push(m.clone()),
                Err(e) => {
                    first_err = Some(e);
                    break;
                }
            }
        }

        if first_err.is_none() {
            let k = &parsed.key;
            let mut down_params = json!({
                "type": "rawKeyDown",
                "modifiers": parsed.modifiers,
                "key": k.key,
                "code": k.code,
                "windowsVirtualKeyCode": k.windows_virtual_key_code,
                "nativeVirtualKeyCode": k.windows_virtual_key_code
            });
            if let Some(ref txt) = k.text {
                down_params["text"] = json!(txt);
                down_params["unmodifiedText"] = json!(txt);
            }

            if let Err(e) = self.send("Input.dispatchKeyEvent", down_params).await {
                first_err = Some(e);
            } else {
                if let Some(ref txt) = k.text {
                    if (parsed.modifiers & 7) == 0 {
                        if let Err(e) = self
                            .send(
                                "Input.dispatchKeyEvent",
                                json!({
                                    "type": "char",
                                    "modifiers": parsed.modifiers,
                                    "text": txt,
                                    "unmodifiedText": txt,
                                    "key": k.key,
                                    "code": k.code,
                                    "windowsVirtualKeyCode": k.windows_virtual_key_code
                                }),
                            )
                            .await
                        {
                            first_err = Some(e);
                        }
                    }
                }

                // Always attempt primary keyUp once rawKeyDown succeeded.
                let up_res = self
                    .send(
                        "Input.dispatchKeyEvent",
                        json!({
                            "type": "keyUp",
                            "modifiers": parsed.modifiers,
                            "key": k.key,
                            "code": k.code,
                            "windowsVirtualKeyCode": k.windows_virtual_key_code,
                            "nativeVirtualKeyCode": k.windows_virtual_key_code
                        }),
                    )
                    .await;
                if first_err.is_none() {
                    if let Err(e) = up_res {
                        first_err = Some(e);
                    }
                }
            }
        }

        // Guaranteed modifier release in reverse order even on error.
        while let Some(m) = pressed_mods.pop() {
            active_mask &= !modifier_bit_for(&m.key);
            let _ = self
                .send(
                    "Input.dispatchKeyEvent",
                    json!({
                        "type": "keyUp",
                        "modifiers": active_mask,
                        "key": m.key,
                        "code": m.code,
                        "windowsVirtualKeyCode": m.windows_virtual_key_code,
                        "nativeVirtualKeyCode": m.windows_virtual_key_code
                    }),
                )
                .await;
        }

        match first_err {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// Type text into the focused element.
    ///
    /// - When `smooth == false`: uses fast `Input.insertText`.
    /// - When `smooth == true`: dispatches printable ASCII via CDP `rawKeyDown` + `char` + `keyUp`
    ///   at realistic human cadence (40-110ms per char, zero typos), and dispatches non-ASCII/CJK
    ///   cleanly via `Input.insertText`. Always releases any pressed Shift modifier on error.
    pub async fn dispatch_paced_type(&self, text: &str, smooth: bool) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        if !smooth {
            let _ = self
                .send("Input.insertText", json!({ "text": text }))
                .await?;
            return Ok(());
        }

        let normalized = text.replace("\r\n", "\n");
        let chars: Vec<char> = normalized.chars().collect();
        let mut idx = 0usize;

        while idx < chars.len() {
            let ch = chars[idx];
            if ch == '\n' {
                self.dispatch_key_combo("Enter").await?;
                idx += 1;
                if idx < chars.len() {
                    tokio::time::sleep(Duration::from_millis(keystroke_delay_ms(ch, idx))).await;
                }
                continue;
            }
            if ch == '\t' {
                self.dispatch_key_combo("Tab").await?;
                idx += 1;
                if idx < chars.len() {
                    tokio::time::sleep(Duration::from_millis(keystroke_delay_ms(ch, idx))).await;
                }
                continue;
            }
            if ch.is_ascii() && !ch.is_ascii_control() {
                let (desc, needs_shift) = descriptor_for_char(ch);
                self.dispatch_single_ascii_key(&desc, needs_shift).await?;
                idx += 1;
                if idx < chars.len() {
                    tokio::time::sleep(Duration::from_millis(keystroke_delay_ms(ch, idx))).await;
                }
            } else {
                // Collect contiguous non-ASCII/CJK segment and insert cleanly via Input.insertText.
                let start = idx;
                while idx < chars.len()
                    && (!chars[idx].is_ascii() || chars[idx].is_ascii_control())
                    && chars[idx] != '\n'
                    && chars[idx] != '\t'
                {
                    idx += 1;
                }
                let segment: String = chars[start..idx].iter().collect();
                let _ = self
                    .send("Input.insertText", json!({ "text": segment }))
                    .await?;
                if idx < chars.len() {
                    tokio::time::sleep(Duration::from_millis(65)).await;
                }
            }
        }

        Ok(())
    }

    async fn dispatch_single_ascii_key(
        &self,
        desc: &KeyDescriptor,
        needs_shift: bool,
    ) -> Result<()> {
        let shift = shift_descriptor();
        let mut shift_held = false;
        let modifiers: u8 = if needs_shift { 8 } else { 0 };
        let mut first_err: Option<AvkError> = None;

        if needs_shift {
            match self
                .send(
                    "Input.dispatchKeyEvent",
                    json!({
                        "type": "rawKeyDown",
                        "modifiers": 8,
                        "key": shift.key,
                        "code": shift.code,
                        "windowsVirtualKeyCode": shift.windows_virtual_key_code,
                        "nativeVirtualKeyCode": shift.windows_virtual_key_code
                    }),
                )
                .await
            {
                Ok(_) => shift_held = true,
                Err(e) => return Err(e),
            }
        }

        let txt = desc.text.as_deref().unwrap_or(&desc.key);
        if let Err(e) = self
            .send(
                "Input.dispatchKeyEvent",
                json!({
                    "type": "rawKeyDown",
                    "modifiers": modifiers,
                    "key": desc.key,
                    "code": desc.code,
                    "text": txt,
                    "unmodifiedText": txt,
                    "windowsVirtualKeyCode": desc.windows_virtual_key_code,
                    "nativeVirtualKeyCode": desc.windows_virtual_key_code
                }),
            )
            .await
        {
            first_err = Some(e);
        } else {
            if let Err(e) = self
                .send(
                    "Input.dispatchKeyEvent",
                    json!({
                        "type": "char",
                        "modifiers": modifiers,
                        "key": desc.key,
                        "code": desc.code,
                        "text": txt,
                        "unmodifiedText": txt,
                        "windowsVirtualKeyCode": desc.windows_virtual_key_code
                    }),
                )
                .await
            {
                first_err = Some(e);
            }

            let up_res = self
                .send(
                    "Input.dispatchKeyEvent",
                    json!({
                        "type": "keyUp",
                        "modifiers": modifiers,
                        "key": desc.key,
                        "code": desc.code,
                        "windowsVirtualKeyCode": desc.windows_virtual_key_code,
                        "nativeVirtualKeyCode": desc.windows_virtual_key_code
                    }),
                )
                .await;
            if first_err.is_none() {
                if let Err(e) = up_res {
                    first_err = Some(e);
                }
            }
        }

        if shift_held {
            let _ = self
                .send(
                    "Input.dispatchKeyEvent",
                    json!({
                        "type": "keyUp",
                        "modifiers": 0,
                        "key": shift.key,
                        "code": shift.code,
                        "windowsVirtualKeyCode": shift.windows_virtual_key_code,
                        "nativeVirtualKeyCode": shift.windows_virtual_key_code
                    }),
                )
                .await;
        }

        match first_err {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// Expanded non-stealing CDP action engine supporting 15 actions, same-origin iframe & shadow DOM
    /// piercing, optional actionability auto-wait (visibility, enabled, 2-rAF rect stability,
    /// hit-target check), and smooth Bezier/paced input.
    ///
    /// Supported actions:
    /// `click`, `double_click`, `right_click`, `hover`, `focus`, `type`, `fill`, `press`,
    /// `select_option`, `check`, `uncheck`, `upload_file`, `back`, `forward`, `reload`.
    pub async fn agent_act_ex(
        &self,
        target: &str,
        action: &str,
        text: Option<&str>,
        opts: &AgentActOptions,
    ) -> Result<Value> {
        let act_low = action.trim().to_ascii_lowercase();

        // 1. Navigation actions (do not require a DOM element).
        match act_low.as_str() {
            "back" | "forward" => {
                let _ = self.send("Page.enable", json!({})).await;
                let hist = self.send("Page.getNavigationHistory", json!({})).await?;
                let cur_idx = hist
                    .get("currentIndex")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0);
                let entries = hist
                    .get("entries")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();
                let next_idx = if act_low == "back" {
                    cur_idx - 1
                } else {
                    cur_idx + 1
                };
                if next_idx >= 0 && (next_idx as usize) < entries.len() {
                    let entry = &entries[next_idx as usize];
                    let entry_id = entry.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
                    let entry_url = entry
                        .get("url")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    self.send(
                        "Page.navigateToHistoryEntry",
                        json!({ "entryId": entry_id }),
                    )
                    .await?;
                    return Ok(json!({
                        "ok": true,
                        "action": act_low,
                        "navigated": true,
                        "entry_id": entry_id,
                        "url": entry_url
                    }));
                }
                return Ok(json!({
                    "ok": true,
                    "action": act_low,
                    "navigated": false,
                    "url": entries
                        .get(cur_idx.max(0) as usize)
                        .and_then(|e| e.get("url"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                }));
            }
            "reload" => {
                let _ = self.send("Page.enable", json!({})).await;
                self.send("Page.reload", json!({ "ignoreCache": false }))
                    .await?;
                return Ok(json!({
                    "ok": true,
                    "action": "reload"
                }));
            }
            "upload_file" => {
                return self.agent_upload_file(target, opts).await;
            }
            "press"
                if target.trim().is_empty()
                    || target.eq_ignore_ascii_case("window")
                    || target.eq_ignore_ascii_case("document") =>
            {
                let key = text
                    .or(opts.value.as_deref())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Enter");
                self.dispatch_key_combo(key).await?;
                return Ok(json!({
                    "ok": true,
                    "action": "press",
                    "target": target,
                    "key": key
                }));
            }
            "click" | "double_click" | "right_click" | "hover" | "focus" | "type" | "fill"
            | "press" | "select_option" | "check" | "uncheck" => {}
            other => {
                return Err(AvkError::InvalidArg(format!(
                    "unsupported agent action '{other}': expected click|double_click|right_click|hover|focus|type|fill|press|select_option|check|uncheck|upload_file|back|forward|reload"
                )));
            }
        }

        // 2. Locate element (with optional actionability auto-wait + backoff).
        let require_actionable = opts.wait_actionable || opts.timeout_ms > 0;
        let check_hit_target = !matches!(act_low.as_str(), "select_option");
        let located = self
            .locate_element_with_wait(target, require_actionable, check_hit_target, opts.timeout_ms)
            .await?;

        let cx = located.get("cx").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let cy = located.get("cy").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let (fx, fy) = self.last_mouse_pos();

        // 3. Execute element action.
        match act_low.as_str() {
            "click" => {
                if opts.smooth {
                    self.dispatch_smooth_click(fx, fy, cx, cy, "left", false)
                        .await?;
                } else {
                    self.dispatch_click(cx, cy, "left").await?;
                }
            }
            "double_click" => {
                if opts.smooth {
                    self.dispatch_smooth_click(fx, fy, cx, cy, "left", true)
                        .await?;
                } else {
                    self.send(
                        "Input.dispatchMouseEvent",
                        json!({ "type": "mouseMoved", "x": cx, "y": cy }),
                    )
                    .await?;
                    self.dispatch_click_cycle(cx, cy, "left", 1, 1, 0).await?;
                    self.dispatch_click_cycle(cx, cy, "left", 1, 2, 0).await?;
                    self.set_last_mouse_pos(cx, cy);
                }
            }
            "right_click" => {
                if opts.smooth {
                    self.dispatch_smooth_click(fx, fy, cx, cy, "right", false)
                        .await?;
                } else {
                    self.dispatch_click(cx, cy, "right").await?;
                }
            }
            "hover" => {
                if opts.smooth {
                    self.dispatch_smooth_move(fx, fy, cx, cy).await?;
                } else {
                    self.send(
                        "Input.dispatchMouseEvent",
                        json!({ "type": "mouseMoved", "x": cx, "y": cy }),
                    )
                    .await?;
                    self.set_last_mouse_pos(cx, cy);
                }
            }
            "focus" => {
                if opts.smooth {
                    self.dispatch_smooth_click(fx, fy, cx, cy, "left", false)
                        .await?;
                } else {
                    self.dispatch_click(cx, cy, "left").await?;
                }
            }
            "type" => {
                if opts.smooth {
                    self.dispatch_smooth_click(fx, fy, cx, cy, "left", false)
                        .await?;
                } else {
                    self.dispatch_click(cx, cy, "left").await?;
                }
                if let Some(t) = text.or(opts.value.as_deref()) {
                    self.dispatch_paced_type(t, opts.smooth).await?;
                }
            }
            "fill" => {
                let fill_val = opts.value.as_deref().or(text).unwrap_or("");
                if opts.smooth {
                    self.dispatch_smooth_click(fx, fy, cx, cy, "left", false)
                        .await?;
                } else {
                    self.dispatch_click(cx, cy, "left").await?;
                }
                self.dispatch_key_combo("Control+a").await?;
                self.dispatch_key_combo("Backspace").await?;
                if opts.smooth && !fill_val.is_empty() {
                    self.dispatch_paced_type(fill_val, true).await?;
                }
                // Sync controlled React/Vue input state cleanly and emit input + change events.
                let synced = self.apply_controlled_fill_js(target, fill_val).await?;
                return Ok(json!({
                    "ok": true,
                    "action": act_low,
                    "target": target,
                    "tag": located.get("tag").cloned().unwrap_or(json!("")),
                    "text": located.get("text").cloned().unwrap_or(json!("")),
                    "cx": cx,
                    "cy": cy,
                    "value": synced.get("value").cloned().unwrap_or_else(|| json!(fill_val))
                }));
            }
            "press" => {
                if opts.smooth {
                    self.dispatch_smooth_click(fx, fy, cx, cy, "left", false)
                        .await?;
                } else {
                    self.dispatch_click(cx, cy, "left").await?;
                }
                let key = text
                    .or(opts.value.as_deref())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Enter");
                self.dispatch_key_combo(key).await?;
            }
            "select_option" => {
                let wanted = opts
                    .value
                    .as_deref()
                    .or(text)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        AvkError::InvalidArg(
                            "select_option requires value or text specifying option value/label"
                                .into(),
                        )
                    })?;
                let sel_res = self.apply_select_option_js(target, wanted).await?;
                return Ok(json!({
                    "ok": true,
                    "action": act_low,
                    "target": target,
                    "tag": located.get("tag").cloned().unwrap_or(json!("select")),
                    "text": sel_res.get("label").cloned().unwrap_or(json!("")),
                    "selected_value": sel_res.get("value").cloned().unwrap_or(json!("")),
                    "selected_label": sel_res.get("label").cloned().unwrap_or(json!("")),
                    "cx": cx,
                    "cy": cy
                }));
            }
            "check" | "uncheck" => {
                let desired = act_low == "check";
                let currently_checked = located
                    .get("checked")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let mut changed = false;
                if currently_checked != desired {
                    if opts.smooth {
                        self.dispatch_smooth_click(fx, fy, cx, cy, "left", false)
                            .await?;
                    } else {
                        self.dispatch_click(cx, cy, "left").await?;
                    }
                    // Verify state and enforce via DOM event fallback if custom wrapper missed toggle.
                    let _ = self.ensure_checked_state_js(target, desired).await;
                    changed = true;
                }
                return Ok(json!({
                    "ok": true,
                    "action": act_low,
                    "target": target,
                    "tag": located.get("tag").cloned().unwrap_or(json!("")),
                    "text": located.get("text").cloned().unwrap_or(json!("")),
                    "checked": desired,
                    "changed": changed,
                    "cx": cx,
                    "cy": cy
                }));
            }
            _ => unreachable!(),
        }

        Ok(json!({
            "ok": true,
            "action": act_low,
            "target": target,
            "tag": located.get("tag").cloned().unwrap_or(json!("")),
            "text": located.get("text").cloned().unwrap_or(json!("")),
            "cx": cx,
            "cy": cy
        }))
    }

    async fn locate_element_with_wait(
        &self,
        target: &str,
        require_actionable: bool,
        check_hit_target: bool,
        timeout_ms: u64,
    ) -> Result<Value> {
        let target_json = serde_json::to_string(target)?;
        let check_actionable_js = if require_actionable { "true" } else { "false" };
        let check_hit_js = if check_hit_target { "true" } else { "false" };

        let probe_js = format!(
            r#"(async () => {{
  const q = {target_json};
  const checkActionable = {check_actionable_js};
  const checkHit = {check_hit_js};
  const escAttr = (s) => s.replace(/\\/g, '\\\\').replace(/"/g, '\\"');
  const queryInRoot = (root) => {{
    let el = null;
    try {{ el = root.querySelector('[data-avk-ref="' + escAttr(q) + '"]'); }} catch (_) {{}}
    if (!el) {{
      try {{ el = root.querySelector(q); }} catch (_) {{}}
    }}
    return el;
  }};

  const findDeep = (root, offX, offY, iframes) => {{
    const direct = queryInRoot(root);
    if (direct) return {{ el: direct, offX, offY, iframes }};
    let all = [];
    try {{ all = Array.from(root.querySelectorAll('*')); }} catch (_) {{ all = []; }}
    for (const node of all) {{
      if (node.shadowRoot) {{
        const hit = findDeep(node.shadowRoot, offX, offY, iframes);
        if (hit) return hit;
      }}
      if (node.tagName === 'IFRAME') {{
        try {{
          const doc = node.contentDocument;
          if (doc) {{
            const fr = node.getBoundingClientRect();
            const hit = findDeep(doc, offX + fr.left, offY + fr.top, iframes.concat([node]));
            if (hit) return hit;
          }}
        }} catch (_) {{}}
      }}
    }}
    return null;
  }};

  const found = findDeep(document, 0, 0, []);
  if (!found || !found.el) {{
    return {{ found: false, actionable: false, reason: 'not_found' }};
  }}
  const el = found.el;
  for (const fr of found.iframes) {{
    try {{ fr.scrollIntoView({{ block: 'center', inline: 'center', behavior: 'instant' }}); }} catch (_) {{}}
  }}
  try {{ el.scrollIntoView({{ block: 'center', inline: 'center', behavior: 'instant' }}); }} catch (_) {{}}

  const computeOff = () => {{
    let ox = 0, oy = 0;
    for (const fr of found.iframes) {{
      const frRect = fr.getBoundingClientRect();
      ox += frRect.left + (fr.clientLeft || 0);
      oy += frRect.top + (fr.clientTop || 0);
    }}
    return {{ ox, oy }};
  }};

  const readRect = () => {{
    const r = el.getBoundingClientRect();
    const {{ ox, oy }} = computeOff();
    return {{
      left: r.left + ox,
      top: r.top + oy,
      width: r.width,
      height: r.height
    }};
  }};

  const r1 = readRect();
  const win = (el.ownerDocument && el.ownerDocument.defaultView) || window;
  const style = win.getComputedStyle ? win.getComputedStyle(el) : null;
  const isChecked = Boolean(
    typeof el.checked === 'boolean'
      ? el.checked
      : (el.getAttribute && el.getAttribute('aria-checked') === 'true')
  );
  const tag = (el.tagName || '').toLowerCase();
  const labelText = (el.innerText || el.value || (el.getAttribute && (el.getAttribute('aria-label') || el.getAttribute('title'))) || '')
    .replace(/\s+/g, ' ').trim().slice(0, 120);

  if (!checkActionable) {{
    return {{
      found: true,
      actionable: true,
      reason: 'ok',
      tag,
      text: labelText,
      checked: isChecked,
      cx: r1.left + r1.width / 2,
      cy: r1.top + r1.height / 2,
      width: r1.width,
      height: r1.height
    }};
  }}

  // 1. Visibility check
  if (r1.width <= 0 || r1.height <= 0) {{
    return {{ found: true, actionable: false, reason: 'zero_size' }};
  }}
  if (style && (style.display === 'none' || style.visibility === 'hidden' || parseFloat(style.opacity || '1') <= 0)) {{
    return {{ found: true, actionable: false, reason: 'not_visible' }};
  }}

  // 2. Enabled check
  const isDisabled = Boolean(
    el.disabled ||
    (el.getAttribute && el.getAttribute('aria-disabled') === 'true') ||
    (el.closest && el.closest('fieldset[disabled]'))
  );
  if (isDisabled) {{
    return {{ found: true, actionable: false, reason: 'disabled' }};
  }}

  // 3. Stability across 2 rAF frames (skip when deterministic time-freeze is active,
  //    and race against a 80ms timer so background/offscreen tabs with paused rAF never stall).
  if (typeof window.__avkPump !== 'function' && typeof requestAnimationFrame === 'function') {{
    await new Promise((resolve) => {{
      let done = false;
      const finish = () => {{ if (!done) {{ done = true; resolve(); }} }};
      const timer = setTimeout(finish, 80);
      requestAnimationFrame(() => requestAnimationFrame(() => {{ clearTimeout(timer); finish(); }}));
    }});
  }}
  const r2 = readRect();
  const stable =
    Math.abs(r1.left - r2.left) < 1.5 &&
    Math.abs(r1.top - r2.top) < 1.5 &&
    Math.abs(r1.width - r2.width) < 1.5 &&
    Math.abs(r1.height - r2.height) < 1.5;
  if (!stable) {{
    return {{ found: true, actionable: false, reason: 'unstable_layout' }};
  }}

  const cx = r2.left + r2.width / 2;
  const cy = r2.top + r2.height / 2;

  // 4. Hit-target check
  if (checkHit && typeof document.elementFromPoint === 'function') {{
    const hit = document.elementFromPoint(cx, cy);
    let hitOk = false;
    if (hit) {{
      if (hit === el || (el.contains && el.contains(hit)) || (hit.contains && hit.contains(el))) {{
        hitOk = true;
      }} else if (found.iframes.length > 0) {{
        hitOk = found.iframes.some((f) => hit === f || (hit.contains && hit.contains(f)));
      }} else if (el.getRootNode) {{
        const rootNode = el.getRootNode();
        if (rootNode && rootNode !== document && typeof rootNode.elementFromPoint === 'function') {{
          const sHit = rootNode.elementFromPoint(cx, cy);
          if (sHit === el || (el.contains && el.contains(sHit))) hitOk = true;
        }}
      }}
    }}
    if (!hitOk) {{
      return {{ found: true, actionable: false, reason: 'obscured_hit_target' }};
    }}
  }}

  return {{
    found: true,
    actionable: true,
    reason: 'ok',
    tag,
    text: labelText,
    checked: isChecked,
    cx,
    cy,
    width: r2.width,
    height: r2.height
  }};
}})()"#
        );

        if !require_actionable {
            let located = self.eval_js(&probe_js).await?;
            if !located
                .get("found")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            {
                return Err(AvkError::NotFound(format!(
                    "DOM element not found for ref/selector: {target}"
                )));
            }
            return Ok(located);
        }

        let max_wait_ms = if timeout_ms > 0 {
            timeout_ms.clamp(0, 30_000)
        } else {
            5_000
        };
        const BACKOFF_MS: [u64; 5] = [0, 25, 75, 150, 300];
        let started = tokio::time::Instant::now();
        let deadline = started + Duration::from_millis(max_wait_ms);
        let mut attempt = 0usize;
        let mut last_reason = String::from("not_found");

        loop {
            let delay = BACKOFF_MS[attempt.min(BACKOFF_MS.len() - 1)];
            if delay > 0 {
                let now = tokio::time::Instant::now();
                if now >= deadline {
                    break;
                }
                let remaining = deadline.saturating_duration_since(now);
                tokio::time::sleep(Duration::from_millis(delay).min(remaining)).await;
            }
            attempt += 1;

            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            let probe_res = tokio::time::timeout(
                remaining.max(Duration::from_millis(250)),
                self.eval_js(&probe_js),
            )
            .await;
            match probe_res {
                Ok(Ok(val)) => {
                    let found = val.get("found").and_then(|v| v.as_bool()).unwrap_or(false);
                    let actionable = val
                        .get("actionable")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    if found && actionable {
                        return Ok(val);
                    }
                    if let Some(reason) = val.get("reason").and_then(|v| v.as_str()) {
                        last_reason = reason.to_string();
                    }
                }
                Ok(Err(e)) => {
                    last_reason = format!("eval_error: {e}");
                }
                Err(_) => {
                    last_reason = "probe_timeout".to_string();
                }
            }

            if tokio::time::Instant::now() >= deadline {
                break;
            }
        }

        if last_reason == "not_found" {
            Err(AvkError::NotFound(format!(
                "DOM element not found within {max_wait_ms}ms for ref/selector: {target}"
            )))
        } else {
            Err(AvkError::Runtime(format!(
                "element '{target}' not actionable within {max_wait_ms}ms (last reason: {last_reason})"
            )))
        }
    }

    async fn apply_controlled_fill_js(&self, target: &str, value: &str) -> Result<Value> {
        let target_json = serde_json::to_string(target)?;
        let value_json = serde_json::to_string(value)?;
        let js = format!(
            r#"(() => {{
  const q = {target_json};
  const val = {value_json};
  const escAttr = (s) => s.replace(/\\/g, '\\\\').replace(/"/g, '\\"');
  const findDeep = (root) => {{
    let el = null;
    try {{ el = root.querySelector('[data-avk-ref="' + escAttr(q) + '"]'); }} catch (_) {{}}
    if (!el) {{ try {{ el = root.querySelector(q); }} catch (_) {{}} }}
    if (el) return el;
    let all = [];
    try {{ all = Array.from(root.querySelectorAll('*')); }} catch (_) {{}}
    for (const node of all) {{
      if (node.shadowRoot) {{
        const hit = findDeep(node.shadowRoot);
        if (hit) return hit;
      }}
      if (node.tagName === 'IFRAME') {{
        try {{
          if (node.contentDocument) {{
            const hit = findDeep(node.contentDocument);
            if (hit) return hit;
          }}
        }} catch (_) {{}}
      }}
    }}
    return null;
  }};
  const el = findDeep(document);
  if (!el) return {{ ok: false }};
  try {{ el.focus(); }} catch (_) {{}}
  const tag = (el.tagName || '').toLowerCase();
  if (tag === 'input' || tag === 'textarea') {{
    const win = (el.ownerDocument && el.ownerDocument.defaultView) || window;
    const proto = tag === 'textarea' ? win.HTMLTextAreaElement.prototype : win.HTMLInputElement.prototype;
    const desc = Object.getOwnPropertyDescriptor(proto, 'value');
    if (desc && typeof desc.set === 'function') {{
      desc.set.call(el, val);
    }} else {{
      el.value = val;
    }}
    el.dispatchEvent(new Event('input', {{ bubbles: true, cancelable: true }}));
    el.dispatchEvent(new Event('change', {{ bubbles: true, cancelable: true }}));
    return {{ ok: true, value: el.value }};
  }}
  if (el.isContentEditable) {{
    el.textContent = val;
    el.dispatchEvent(new Event('input', {{ bubbles: true, cancelable: true }}));
    el.dispatchEvent(new Event('change', {{ bubbles: true, cancelable: true }}));
    return {{ ok: true, value: el.textContent }};
  }}
  return {{ ok: true, value: val }};
}})()"#
        );
        self.eval_js(&js).await
    }

    async fn apply_select_option_js(&self, target: &str, wanted: &str) -> Result<Value> {
        let target_json = serde_json::to_string(target)?;
        let wanted_json = serde_json::to_string(wanted)?;
        let js = format!(
            r#"(() => {{
  const q = {target_json};
  const wanted = {wanted_json};
  const escAttr = (s) => s.replace(/\\/g, '\\\\').replace(/"/g, '\\"');
  const findDeep = (root) => {{
    let el = null;
    try {{ el = root.querySelector('[data-avk-ref="' + escAttr(q) + '"]'); }} catch (_) {{}}
    if (!el) {{ try {{ el = root.querySelector(q); }} catch (_) {{}} }}
    if (el) return el;
    let all = [];
    try {{ all = Array.from(root.querySelectorAll('*')); }} catch (_) {{}}
    for (const node of all) {{
      if (node.shadowRoot) {{
        const hit = findDeep(node.shadowRoot);
        if (hit) return hit;
      }}
      if (node.tagName === 'IFRAME') {{
        try {{
          if (node.contentDocument) {{
            const hit = findDeep(node.contentDocument);
            if (hit) return hit;
          }}
        }} catch (_) {{}}
      }}
    }}
    return null;
  }};
  const el = findDeep(document);
  if (!el) return {{ found: false, error: 'element_not_found' }};
  if ((el.tagName || '').toLowerCase() !== 'select') {{
    return {{ found: false, error: 'not_select_element' }};
  }}
  const opts = Array.from(el.options || []);
  let chosen = opts.find((o) => o.value === wanted)
    || opts.find((o) => (o.textContent || '').trim() === wanted)
    || opts.find((o) => (o.textContent || '').trim().toLowerCase() === wanted.trim().toLowerCase());
  if (!chosen) return {{ found: false, error: 'option_not_found' }};
  chosen.selected = true;
  el.value = chosen.value;
  el.dispatchEvent(new Event('input', {{ bubbles: true }}));
  el.dispatchEvent(new Event('change', {{ bubbles: true }}));
  return {{ found: true, value: chosen.value, label: (chosen.textContent || '').trim() }};
}})()"#
        );
        let val = self.eval_js(&js).await?;
        if !val.get("found").and_then(|v| v.as_bool()).unwrap_or(false) {
            let reason = val
                .get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("option_not_found");
            return Err(AvkError::NotFound(format!(
                "select_option failed on '{target}' for '{wanted}': {reason}"
            )));
        }
        Ok(val)
    }

    async fn ensure_checked_state_js(&self, target: &str, desired: bool) -> Result<Value> {
        let target_json = serde_json::to_string(target)?;
        let desired_js = if desired { "true" } else { "false" };
        let js = format!(
            r#"(() => {{
  const q = {target_json};
  const desired = {desired_js};
  const escAttr = (s) => s.replace(/\\/g, '\\\\').replace(/"/g, '\\"');
  const findDeep = (root) => {{
    let el = null;
    try {{ el = root.querySelector('[data-avk-ref="' + escAttr(q) + '"]'); }} catch (_) {{}}
    if (!el) {{ try {{ el = root.querySelector(q); }} catch (_) {{}} }}
    if (el) return el;
    let all = [];
    try {{ all = Array.from(root.querySelectorAll('*')); }} catch (_) {{}}
    for (const node of all) {{
      if (node.shadowRoot) {{
        const hit = findDeep(node.shadowRoot);
        if (hit) return hit;
      }}
      if (node.tagName === 'IFRAME') {{
        try {{
          if (node.contentDocument) {{
            const hit = findDeep(node.contentDocument);
            if (hit) return hit;
          }}
        }} catch (_) {{}}
      }}
    }}
    return null;
  }};
  const el = findDeep(document);
  if (!el) return {{ ok: false }};
  if (typeof el.checked === 'boolean' && el.checked !== desired) {{
    el.checked = desired;
    el.dispatchEvent(new Event('input', {{ bubbles: true }}));
    el.dispatchEvent(new Event('change', {{ bubbles: true }}));
  }}
  return {{ ok: true, checked: Boolean(el.checked) }};
}})()"#
        );
        self.eval_js(&js).await
    }

    async fn agent_upload_file(&self, target: &str, opts: &AgentActOptions) -> Result<Value> {
        if opts.files.is_empty() {
            return Err(AvkError::InvalidArg(
                "upload_file requires at least one file path in opts.files".into(),
            ));
        }
        let _ = self.send("DOM.enable", json!({})).await;
        let doc = self
            .send("DOM.getDocument", json!({ "depth": -1, "pierce": true }))
            .await?;
        let root_id = doc
            .pointer("/root/nodeId")
            .and_then(|v| v.as_i64())
            .ok_or_else(|| AvkError::Runtime("DOM.getDocument missing root.nodeId".into()))?;

        let escaped = target.replace('\\', "\\\\").replace('"', "\\\"");
        let ref_selector = format!("[data-avk-ref=\"{escaped}\"]");

        let mut node_id = self
            .send(
                "DOM.querySelector",
                json!({ "nodeId": root_id, "selector": ref_selector }),
            )
            .await
            .ok()
            .and_then(|v| v.get("nodeId").and_then(|n| n.as_i64()))
            .unwrap_or(0);

        if node_id == 0 {
            node_id = self
                .send(
                    "DOM.querySelector",
                    json!({ "nodeId": root_id, "selector": target }),
                )
                .await
                .ok()
                .and_then(|v| v.get("nodeId").and_then(|n| n.as_i64()))
                .unwrap_or(0);
        }

        // Fallback: resolve across shadow DOM / same-origin iframes via Runtime.evaluate -> DOM.requestNode.
        if node_id == 0 {
            let target_json = serde_json::to_string(target)?;
            let eval_res = self
                .send(
                    "Runtime.evaluate",
                    json!({
                        "expression": format!(
                            r#"(() => {{
  const q = {target_json};
  const esc = (s) => s.replace(/\\/g, '\\\\').replace(/"/g, '\\"');
  const findDeep = (root) => {{
    let el = null;
    try {{ el = root.querySelector('[data-avk-ref="' + esc(q) + '"]'); }} catch (_) {{}}
    if (!el) {{ try {{ el = root.querySelector(q); }} catch (_) {{}} }}
    if (el) return el;
    for (const node of Array.from(root.querySelectorAll('*'))) {{
      if (node.shadowRoot) {{ const h = findDeep(node.shadowRoot); if (h) return h; }}
      if (node.tagName === 'IFRAME') {{ try {{ if (node.contentDocument) {{ const h = findDeep(node.contentDocument); if (h) return h; }} }} catch (_) {{}} }}
    }}
    return null;
  }};
  return findDeep(document);
}})()"#
                        ),
                        "returnByValue": false
                    }),
                )
                .await?;
            if let Some(obj_id) = eval_res.pointer("/result/objectId").and_then(|v| v.as_str()) {
                let req_node = self
                    .send("DOM.requestNode", json!({ "objectId": obj_id }))
                    .await?;
                node_id = req_node.get("nodeId").and_then(|v| v.as_i64()).unwrap_or(0);
            }
        }

        if node_id == 0 {
            return Err(AvkError::NotFound(format!(
                "file input DOM node not found for ref/selector: {target}"
            )));
        }

        self.send(
            "DOM.setFileInputFiles",
            json!({
                "nodeId": node_id,
                "files": opts.files
            }),
        )
        .await?;

        Ok(json!({
            "ok": true,
            "action": "upload_file",
            "target": target,
            "node_id": node_id,
            "files": opts.files
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    use std::sync::{Arc, Mutex as StdMutex};
    use tokio::net::TcpListener;
    use tokio_tungstenite::tungstenite::Message;

    #[test]
    fn mouse_trajectory_satisfies_fitts_endpoints_duration_and_frame_bounds() {
        let steps = plan_mouse_trajectory(20.0, 40.0, 520.0, 440.0);
        assert!(
            (2..=60).contains(&steps.len()),
            "frame count {} out of [2, 60]",
            steps.len()
        );
        let first = steps.first().unwrap();
        let last = steps.last().unwrap();
        assert!((first.x - 20.0).abs() < 1e-9);
        assert!((first.y - 40.0).abs() < 1e-9);
        assert!((last.x - 520.0).abs() < 1e-9);
        assert!((last.y - 440.0).abs() < 1e-9);
        assert_eq!(first.delay_ms, 0);

        // Monotonic non-zero cumulative duration in Fitts' law [32, 900] ms range.
        let mut cum = 0u64;
        for step in &steps[1..] {
            assert!(step.delay_ms > 0, "expected non-zero frame delay");
            cum += step.delay_ms;
        }
        assert!(
            (32..=900).contains(&cum),
            "total duration {cum}ms out of [32, 900]"
        );

        // Trajectory must actually arc off the straight line (Bezier curvature).
        let mid = &steps[steps.len() / 2];
        let dx = 500.0_f64;
        let dy = 400.0_f64;
        let dist = dx.hypot(dy);
        let perp_dist = ((mid.x - 20.0) * (-dy) + (mid.y - 40.0) * dx).abs() / dist;
        assert!(
            perp_dist > 5.0,
            "expected curved Bezier arc, got perpendicular offset {perp_dist}"
        );

        // Zero-distance and huge-distance edge cases stay within bounds.
        let zero = plan_mouse_trajectory(10.0, 10.0, 10.0, 10.0);
        assert_eq!(zero.len(), 2);
        assert_eq!(zero.iter().map(|s| s.delay_ms).sum::<u64>(), 32);

        let huge = plan_mouse_trajectory(0.0, 0.0, 50_000.0, 50_000.0);
        assert!((2..=60).contains(&huge.len()));
        let huge_ms: u64 = huge.iter().map(|s| s.delay_ms).sum();
        assert_eq!(huge_ms, 900);
    }

    #[test]
    fn smooth_scroll_plan_preserves_exact_totals_and_notches() {
        let steps = plan_smooth_scroll_steps(0.0, 540.0, 100.0);
        assert_eq!(steps.len(), 6); // 5 * 100 + 40 remainder
        let sum_y: f64 = steps.iter().map(|s| s.delta_y).sum();
        assert!((sum_y - 540.0).abs() < 1e-6);
        assert!((steps[0].delta_y - 100.0).abs() < 1e-6);
        assert!((steps[5].delta_y - 40.0).abs() < 1e-6);
        // Deceleration tail delay should be longer than cruise delay.
        assert!(steps.last().unwrap().delay_ms > steps[2].delay_ms);

        // Sub-notch distance preserves remainder precision.
        let tiny = plan_smooth_scroll_steps(-25.0, 35.0, 100.0);
        assert_eq!(tiny.len(), 1);
        assert!((tiny[0].delta_x - (-25.0)).abs() < 1e-6);
        assert!((tiny[0].delta_y - 35.0).abs() < 1e-6);
    }

    #[test]
    fn key_combo_parser_decodes_modifiers_codes_and_virtual_keys() {
        let ctrl_a = parse_key_combo("Control+a").unwrap();
        assert_eq!(ctrl_a.modifiers, 2);
        assert_eq!(ctrl_a.modifier_keys.len(), 1);
        assert_eq!(ctrl_a.modifier_keys[0].key, "Control");
        assert_eq!(ctrl_a.key.key, "a");
        assert_eq!(ctrl_a.key.code, "KeyA");
        assert_eq!(ctrl_a.key.windows_virtual_key_code, 65);
        assert_eq!(ctrl_a.key.text, None);

        let shift_tab = parse_key_combo("Shift+Tab").unwrap();
        assert_eq!(shift_tab.modifiers, 8);
        assert_eq!(shift_tab.key.key, "Tab");
        assert_eq!(shift_tab.key.code, "Tab");
        assert_eq!(shift_tab.key.windows_virtual_key_code, 9);

        let alt_left = parse_key_combo("Alt+ArrowLeft").unwrap();
        assert_eq!(alt_left.modifiers, 1);
        assert_eq!(alt_left.key.key, "ArrowLeft");
        assert_eq!(alt_left.key.windows_virtual_key_code, 37);

        let enter = parse_key_combo("Enter").unwrap();
        assert_eq!(enter.modifiers, 0);
        assert_eq!(enter.key.key, "Enter");
        assert_eq!(enter.key.code, "Enter");
        assert_eq!(enter.key.windows_virtual_key_code, 13);
        assert_eq!(enter.key.text.as_deref(), Some("\r"));

        let esc = parse_key_combo("Escape").unwrap();
        assert_eq!(esc.key.windows_virtual_key_code, 27);

        let bs = parse_key_combo("Backspace").unwrap();
        assert_eq!(bs.key.windows_virtual_key_code, 8);

        let multi = parse_key_combo("Ctrl+Shift+Meta+Alt+z").unwrap();
        assert_eq!(multi.modifiers, 1 | 2 | 4 | 8);
        assert_eq!(multi.key.code, "KeyZ");
        assert_eq!(multi.key.windows_virtual_key_code, 90);
    }

    #[tokio::test]
    async fn smooth_input_key_combo_cleanup_and_agent_act_ex_over_mock_ws() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let recorded: Arc<StdMutex<Vec<(String, Value)>>> = Arc::new(StdMutex::new(Vec::new()));
        let rec_srv = recorded.clone();

        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            let mut wait_tries = 0u32;
            while let Some(Ok(msg)) = ws.next().await {
                let Message::Text(txt) = msg else { continue };
                let req: Value = serde_json::from_str(&txt).unwrap();
                let id = req["id"].as_u64().unwrap();
                let method = req["method"].as_str().unwrap_or("").to_string();
                let params = req["params"].clone();
                rec_srv.lock().unwrap().push((method.clone(), params.clone()));

                let resp = match method.as_str() {
                    "Page.getNavigationHistory" => json!({
                        "id": id,
                        "result": {
                            "currentIndex": 1,
                            "entries": [
                                { "id": 10, "url": "https://example.test/prev" },
                                { "id": 11, "url": "https://example.test/now" },
                                { "id": 12, "url": "https://example.test/next" }
                            ]
                        }
                    }),
                    "DOM.getDocument" => json!({
                        "id": id,
                        "result": { "root": { "nodeId": 1 } }
                    }),
                    "DOM.querySelector" => json!({
                        "id": id,
                        "result": { "nodeId": 42 }
                    }),
                    "Input.dispatchKeyEvent" => {
                        // Simulate failure on key 'x' to verify guaranteed modifier release.
                        if params["type"] == "rawKeyDown" && params["key"] == "x" {
                            json!({
                                "id": id,
                                "error": { "code": -32000, "message": "simulated key failure" }
                            })
                        } else {
                            json!({ "id": id, "result": {} })
                        }
                    }
                    "Runtime.evaluate" => {
                        let expr = params["expression"].as_str().unwrap_or("");
                        let value = if expr.contains("checkActionable") {
                            wait_tries += 1;
                            if expr.contains("const checkActionable = true") && wait_tries == 1 {
                                json!({ "found": true, "actionable": false, "reason": "unstable_layout" })
                            } else {
                                json!({
                                    "found": true,
                                    "actionable": true,
                                    "reason": "ok",
                                    "tag": "input",
                                    "text": "Email",
                                    "checked": false,
                                    "cx": 150.0,
                                    "cy": 90.0,
                                    "width": 120.0,
                                    "height": 32.0
                                })
                            }
                        } else if expr.contains("HTMLInputElement.prototype") {
                            json!({ "ok": true, "value": "alice@example.test" })
                        } else if expr.contains("not_select_element") {
                            json!({ "found": true, "value": "cn", "label": "China" })
                        } else {
                            json!({ "ok": true, "checked": true })
                        };
                        json!({ "id": id, "result": { "result": { "value": value } } })
                    }
                    _ => json!({ "id": id, "result": {} }),
                };
                ws.send(Message::Text(resp.to_string().into())).await.unwrap();
            }
        });

        let sess = CdpSession::connect(&format!("ws://127.0.0.1:{port}"))
            .await
            .unwrap();

        // 1. Modifier combo failure still guarantees Control keyUp cleanup.
        let err = sess.dispatch_key_combo("Control+x").await;
        assert!(err.is_err());
        {
            let log = recorded.lock().unwrap();
            assert!(log.iter().any(|(m, p)| {
                m == "Input.dispatchKeyEvent" && p["type"] == "keyUp" && p["key"] == "Control"
            }));
        }

        // 2. Smooth click + smooth scroll + paced type (ASCII + CJK).
        sess.dispatch_smooth_click(10.0, 10.0, 80.0, 60.0, "left", true)
            .await
            .unwrap();
        sess.dispatch_smooth_scroll(80.0, 60.0, 0.0, 250.0)
            .await
            .unwrap();
        sess.dispatch_paced_type("Hi你好", true).await.unwrap();
        {
            let log = recorded.lock().unwrap();
            assert!(log
                .iter()
                .any(|(m, p)| m == "Input.insertText" && p["text"] == "你好"));
            assert!(log
                .iter()
                .any(|(m, p)| m == "Input.dispatchMouseEvent" && p["type"] == "mouseWheel"));
        }

        // 3. agent_act_ex: actionability retry + fill + select_option + upload_file + back/forward/reload.
        let fill_opts = AgentActOptions {
            smooth: false,
            timeout_ms: 1500,
            wait_actionable: true,
            value: Some("alice@example.test".into()),
            files: vec![],
        };
        let fill_res = sess
            .agent_act_ex("#email", "fill", None, &fill_opts)
            .await
            .unwrap();
        assert_eq!(fill_res["ok"], true);
        assert_eq!(fill_res["value"], "alice@example.test");

        let sel_opts = AgentActOptions {
            value: Some("China".into()),
            ..Default::default()
        };
        let sel_res = sess
            .agent_act_ex("#country", "select_option", None, &sel_opts)
            .await
            .unwrap();
        assert_eq!(sel_res["selected_value"], "cn");

        let up_opts = AgentActOptions {
            files: vec![r"C:\tmp\demo.txt".into()],
            ..Default::default()
        };
        let up_res = sess
            .agent_act_ex("#file", "upload_file", None, &up_opts)
            .await
            .unwrap();
        assert_eq!(up_res["node_id"], 42);

        let back_res = sess
            .agent_act_ex("", "back", None, &AgentActOptions::default())
            .await
            .unwrap();
        assert_eq!(back_res["navigated"], true);
        assert_eq!(back_res["url"], "https://example.test/prev");

        let fwd_res = sess
            .agent_act_ex("", "forward", None, &AgentActOptions::default())
            .await
            .unwrap();
        assert_eq!(fwd_res["url"], "https://example.test/next");

        let rel_res = sess
            .agent_act_ex("", "reload", None, &AgentActOptions::default())
            .await
            .unwrap();
        assert_eq!(rel_res["action"], "reload");
    }
}
