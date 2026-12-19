//! Clean-room Agent Session Recorder & Deterministic Token-Free Replay helpers.
//!
//! Provides:
//! - Read-only safety classification for recorded Pumen steps
//! - Reverse secret scrubbing (`$AVK_*`) so recorded scripts never persist plaintext secrets
//! - Strict `AVK_*`-only environment variable placeholder resolution at replay time
//! - Standalone zero-dependency Node.js (ESM) and Python 3 deterministic replay exporters
//! - Smart consecutive wait-step coalescing during recording

use crate::model::{RecordedScript, ScriptStep};
use chrono::Utc;
use serde_json::Value;
use std::collections::BTreeSet;

/// Minimum byte length of a secret value eligible for reverse-scrubbing into `$AVK_*`.
const MIN_SCRUB_SECRET_LEN: usize = 4;

/// Returns `true` when `command` is a read-only, navigation, wait, extract, or screenshot
/// Pumen operation; returns `false` for mutating, clicking, typing, delete, proxy-write,
/// script-eval, or unrecognized commands.
pub fn is_step_read_only_safe(command: &str) -> bool {
    let normalized = command.trim().to_ascii_lowercase();
    matches!(
        normalized.as_str(),
        "ping"
            | "runtime.states"
            | "doctor.run"
            | "doctor.check"
            | "avatar.list"
            | "avatar.get"
            | "preset.list"
            | "kernel.list"
            | "kernel.matrix"
            | "kernel.install_hint"
            | "kernel.install_status"
            | "recipe.list"
            | "recipe.mobile_ua_presets"
            | "takeover.inspect"
            | "takeover.discover_profiles"
            | "takeover.probe_binary"
            | "tab.list"
            | "tab.navigate"
            | "tab.open"
            | "page.navigate"
            | "page.goto"
            | "page.wait_for"
            | "page.wait"
            | "page.scroll"
            | "page.pdf"
            | "page.extract"
            | "page.screenshot"
            | "wait"
            | "agent.dom_snapshot"
            | "agent.extract"
            | "agent.snapshot"
            | "debug.screenshot"
            | "debug.procs"
            | "debug.metrics"
            | "cookie.list"
            | "cookie.export_netscape"
            | "bookmark.list"
            | "bookmark.export_html"
            | "history.list"
            | "extension.list"
            | "extension.inspect_dir"
            | "library.list"
            | "identity.verify"
            | "storage.get"
            | "storage.cache_list"
            | "storage.indexeddb_list"
            | "prefs.get"
            | "home.deconstruct"
            | "network.export_har"
            | "proxy.traffic"
            | "snapshot.list"
            | "snapshot.diff"
            | "route.list"
            | "route.pending_list"
            | "protocol.status"
            | "schedule.list"
            | "journal.list"
            | "window.list"
            | "script.list"
            | "script.get"
            | "script.export"
            | "env.list"
    )
}

/// Returns `true` iff every step in `steps` is classified as read-only safe.
pub fn compute_read_only_safe(steps: &[ScriptStep]) -> bool {
    steps.iter().all(|s| is_step_read_only_safe(&s.command))
}

fn is_valid_avk_env_key(key: &str) -> bool {
    let Some(suffix) = key.strip_prefix("AVK_") else {
        return false;
    };
    !suffix.is_empty()
        && suffix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Reverse-scrub any known `$AVK_*` environment variable literal values (length >= 4)
/// back into `"$AVK_<NAME>"` (exact string) or `"${AVK_<NAME>}"` (inline substring)
/// placeholders so recorded scripts never persist plaintext secrets.
///
/// Entries whose key does not start with `AVK_` or whose secret value has length < 4 are ignored.
pub fn scrub_secrets_in_value(val: &Value, env_secrets: &[(String, String)]) -> Value {
    let mut active: Vec<(&str, &str)> = env_secrets
        .iter()
        .filter(|(k, v)| is_valid_avk_env_key(k) && v.len() >= MIN_SCRUB_SECRET_LEN)
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();

    // Sort longest secret values first (tie-break deterministically by key name)
    // so longer secrets are never partially mangled by shorter substrings.
    active.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then_with(|| a.0.cmp(b.0)));

    scrub_value_recursive(val, &active)
}

fn scrub_value_recursive(val: &Value, secrets: &[(&str, &str)]) -> Value {
    if secrets.is_empty() {
        return val.clone();
    }
    match val {
        Value::String(s) => {
            for &(key, secret) in secrets {
                if s == secret {
                    return Value::String(format!("${key}"));
                }
            }
            let mut out = s.clone();
            for &(key, secret) in secrets {
                if out.contains(secret) {
                    let placeholder = format!("${{{key}}}");
                    out = out.replace(secret, &placeholder);
                }
            }
            Value::String(out)
        }
        Value::Array(arr) => Value::Array(
            arr.iter()
                .map(|item| scrub_value_recursive(item, secrets))
                .collect(),
        ),
        Value::Object(map) => {
            let mut next = serde_json::Map::with_capacity(map.len());
            for (k, v) in map {
                next.insert(k.clone(), scrub_value_recursive(v, secrets));
            }
            Value::Object(next)
        }
        _ => val.clone(),
    }
}

/// Resolve exact `"$AVK_<KEY>"` or inline `"${AVK_<KEY>}"` strings at replay time.
///
/// Strictly restricted to the `AVK_` prefix — non-`AVK_` variables (e.g. `$HOME`, `${PATH}`)
/// are never looked up and never substituted.
pub fn resolve_avk_env_placeholders(
    val: &Value,
    env_lookup: &dyn Fn(&str) -> Option<String>,
) -> Value {
    match val {
        Value::String(s) => Value::String(resolve_avk_string(s, env_lookup)),
        Value::Array(arr) => Value::Array(
            arr.iter()
                .map(|item| resolve_avk_env_placeholders(item, env_lookup))
                .collect(),
        ),
        Value::Object(map) => {
            let mut next = serde_json::Map::with_capacity(map.len());
            for (k, v) in map {
                next.insert(k.clone(), resolve_avk_env_placeholders(v, env_lookup));
            }
            Value::Object(next)
        }
        _ => val.clone(),
    }
}

fn resolve_avk_string(input: &str, env_lookup: &dyn Fn(&str) -> Option<String>) -> String {
    // 1. Exact "$AVK_<KEY>" match
    if let Some(candidate) = input.strip_prefix('$') {
        if is_valid_avk_env_key(candidate) {
            if let Some(resolved) = env_lookup(candidate) {
                return resolved;
            }
            return input.to_string();
        }
    }

    // 2. Inline "${AVK_<KEY>}" scan
    if !input.contains("${AVK_") {
        return input.to_string();
    }

    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after_open = &rest[start + 2..];
        if let Some(close) = after_open.find('}') {
            let key = &after_open[..close];
            if is_valid_avk_env_key(key) {
                if let Some(resolved) = env_lookup(key) {
                    out.push_str(&resolved);
                } else {
                    out.push_str(&rest[start..start + 2 + close + 1]);
                }
            } else {
                out.push_str(&rest[start..start + 2 + close + 1]);
            }
            rest = &after_open[close + 1..];
        } else {
            out.push_str(&rest[start..]);
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}

/// Return sorted names of `AVK_*` environment variables currently set in the process.
///
/// Strictly returns NAMES ONLY — never values.
pub fn list_avk_env_key_names() -> Vec<String> {
    let mut names: BTreeSet<String> = BTreeSet::new();
    for (k, _) in std::env::vars() {
        if is_valid_avk_env_key(&k) {
            names.insert(k);
        }
    }
    names.into_iter().collect()
}

/// Collect all distinct `AVK_*` placeholder variable names referenced inside a JSON value.
fn collect_referenced_avk_vars(val: &Value, out: &mut BTreeSet<String>) {
    match val {
        Value::String(s) => {
            if let Some(cand) = s.strip_prefix('$') {
                if is_valid_avk_env_key(cand) {
                    out.insert(cand.to_string());
                    return;
                }
            }
            let mut rest = s.as_str();
            while let Some(start) = rest.find("${") {
                let after = &rest[start + 2..];
                if let Some(close) = after.find('}') {
                    let key = &after[..close];
                    if is_valid_avk_env_key(key) {
                        out.insert(key.to_string());
                    }
                    rest = &after[close + 1..];
                } else {
                    break;
                }
            }
        }
        Value::Array(arr) => {
            for item in arr {
                collect_referenced_avk_vars(item, out);
            }
        }
        Value::Object(map) => {
            for v in map.values() {
                collect_referenced_avk_vars(v, out);
            }
        }
        _ => {}
    }
}

fn sanitize_single_line_comment(s: &str) -> String {
    s.replace(['\r', '\n'], " ").trim().to_string()
}

/// Push a newly recorded step onto `steps`, smartly coalescing duplicate consecutive wait
/// hints while preserving clean deterministic step order.
pub fn push_recorded_step(steps: &mut Vec<ScriptStep>, mut step: ScriptStep) {
    if step.recorded_at.trim().is_empty() {
        step.recorded_at = Utc::now().to_rfc3339();
    }

    if let Some(last) = steps.last_mut() {
        let last_cmd = last.command.trim().to_ascii_lowercase();
        let next_cmd = step.command.trim().to_ascii_lowercase();

        // Merge consecutive identical `page.wait_for` hints (keeping max timeout_ms).
        if last_cmd == "page.wait_for"
            && next_cmd == "page.wait_for"
            && same_wait_for_criteria(&last.params, &step.params)
        {
            let prev_t = last.params.get("timeout_ms").and_then(|v| v.as_u64());
            let next_t = step.params.get("timeout_ms").and_then(|v| v.as_u64());
            if let Some(max_t) = match (prev_t, next_t) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            } {
                if let Some(obj) = last.params.as_object_mut() {
                    obj.insert("timeout_ms".into(), serde_json::json!(max_t));
                }
            }
            last.recorded_at = step.recorded_at;
            if step.note.is_some() {
                last.note = step.note;
            } else if last.note.is_none() {
                last.note = Some("merged consecutive wait_for".into());
            }
            return;
        }

        // Merge consecutive explicit `wait` / `page.wait` delays by summing `ms` / `duration_ms`.
        if (last_cmd == "wait" || last_cmd == "page.wait") && last_cmd == next_cmd {
            let key = if last.params.get("duration_ms").is_some()
                || step.params.get("duration_ms").is_some()
            {
                "duration_ms"
            } else {
                "ms"
            };
            if let (Some(a), Some(b)) = (
                last.params.get(key).and_then(|v| v.as_u64()),
                step.params.get(key).and_then(|v| v.as_u64()),
            ) {
                if let Some(obj) = last.params.as_object_mut() {
                    obj.insert(key.into(), serde_json::json!(a.saturating_add(b)));
                }
                last.recorded_at = step.recorded_at;
                if step.note.is_some() {
                    last.note = step.note;
                } else if last.note.is_none() {
                    last.note = Some("merged consecutive wait".into());
                }
                return;
            }
        }
    }

    steps.push(step);
}

fn same_wait_for_criteria(a: &Value, b: &Value) -> bool {
    let avatar_a = a
        .get("avatar_id")
        .or_else(|| a.get("id"))
        .and_then(|v| v.as_str());
    let avatar_b = b
        .get("avatar_id")
        .or_else(|| b.get("id"))
        .and_then(|v| v.as_str());
    if avatar_a != avatar_b {
        return false;
    }
    for key in ["tab_id", "selector", "text", "url_contains"] {
        if a.get(key) != b.get(key) {
            return false;
        }
    }
    true
}

/// Generate a standalone zero-dependency Node.js ESM replay script using Avalokite's
/// Pumen HTTP API (`POST /pumen`), reading `process.env.AVK_*` for placeholders.
pub fn export_script_as_js(script: &RecordedScript, pumen_port: u16) -> String {
    let mut referenced_vars = BTreeSet::new();
    for step in &script.steps {
        collect_referenced_avk_vars(&step.params, &mut referenced_vars);
    }

    let env_hint = if referenced_vars.is_empty() {
        "None".to_string()
    } else {
        referenced_vars.into_iter().collect::<Vec<_>>().join(", ")
    };

    let steps_payload: Vec<Value> = script
        .steps
        .iter()
        .map(|s| {
            let mut obj = serde_json::Map::new();
            obj.insert("command".into(), Value::String(s.command.clone()));
            obj.insert("params".into(), s.params.clone());
            if let Some(ref note) = s.note {
                obj.insert("note".into(), Value::String(note.clone()));
            }
            Value::Object(obj)
        })
        .collect();
    let steps_json =
        serde_json::to_string_pretty(&steps_payload).unwrap_or_else(|_| "[]".to_string());

    let name_line = sanitize_single_line_comment(&script.name);
    let desc_line = sanitize_single_line_comment(&script.description);
    let id_line = sanitize_single_line_comment(&script.id);
    let safe_flag = script.read_only_safe;

    format!(
        r#"#!/usr/bin/env node
/**
 * Avalokite Deterministic Replay Script (Zero-Token, Zero-Dependency Node ESM)
 * Script Name : {name_line}
 * Script ID   : {id_line}
 * Description : {desc_line}
 * Read-Only   : {safe_flag}
 * Required Env: {env_hint}
 * License     : Apache-2.0
 */

const DEFAULT_PUMEN_URL = 'http://127.0.0.1:{pumen_port}';
const PUMEN_BASE = (process.env.AVK_PUMEN_URL || DEFAULT_PUMEN_URL).replace(/\/+$/, '');
const PUMEN_ENDPOINT = PUMEN_BASE.endsWith('/pumen') ? PUMEN_BASE : `${{PUMEN_BASE}}/pumen`;

function resolveAvkEnv(value) {{
  if (typeof value === 'string') {{
    if (/^\$AVK_[A-Za-z0-9_]+$/.test(value)) {{
      const key = value.slice(1);
      if (!(key in process.env)) {{
        throw new Error(`Missing required environment variable: ${{key}}`);
      }}
      return process.env[key];
    }}
    return value.replace(/\$\{{(AVK_[A-Za-z0-9_]+)\}}/g, (_match, key) => {{
      if (!(key in process.env)) {{
        throw new Error(`Missing required environment variable: ${{key}}`);
      }}
      return process.env[key];
    }});
  }}
  if (Array.isArray(value)) {{
    return value.map(resolveAvkEnv);
  }}
  if (value && typeof value === 'object') {{
    const out = {{}};
    for (const [k, v] of Object.entries(value)) {{
      out[k] = resolveAvkEnv(v);
    }}
    return out;
  }}
  return value;
}}

async function pumenCall(command, params = {{}}) {{
  const res = await fetch(PUMEN_ENDPOINT, {{
    method: 'POST',
    headers: {{ 'Content-Type': 'application/json' }},
    body: JSON.stringify({{ command, params }}),
  }});
  const payload = await res.json();
  if (!payload || !payload.ok) {{
    throw new Error(payload?.error || `Pumen command '${{command}}' failed (HTTP ${{res.status}})`);
  }}
  return payload.data;
}}

const STEPS = {steps_json};

async function main() {{
  console.log(`[Avalokite] Replaying ${{STEPS.length}} step(s) against ${{PUMEN_ENDPOINT}}`);
  const results = [];
  for (let i = 0; i < STEPS.length; i++) {{
    const step = STEPS[i];
    const resolvedParams = resolveAvkEnv(step.params ?? {{}});
    console.log(`[${{i + 1}}/${{STEPS.length}}] ${{step.command}}${{step.note ? ' -- ' + step.note : ''}}`);
    const data = await pumenCall(step.command, resolvedParams);
    results.push({{ index: i, command: step.command, data }});
  }}
  console.log('[Avalokite] Replay completed successfully.');
  return results;
}}

main().catch((err) => {{
  console.error('[Avalokite] Replay failed:', err?.message || err);
  process.exit(1);
}});
"#
    )
}

/// Generate a standalone zero-dependency Python 3 replay script using `urllib.request`
/// and `os.environ` (strictly restricted to `AVK_*` keys).
pub fn export_script_as_python(script: &RecordedScript, pumen_port: u16) -> String {
    let mut referenced_vars = BTreeSet::new();
    for step in &script.steps {
        collect_referenced_avk_vars(&step.params, &mut referenced_vars);
    }

    let env_hint = if referenced_vars.is_empty() {
        "None".to_string()
    } else {
        referenced_vars.into_iter().collect::<Vec<_>>().join(", ")
    };

    let steps_payload: Vec<Value> = script
        .steps
        .iter()
        .map(|s| {
            let mut obj = serde_json::Map::new();
            obj.insert("command".into(), Value::String(s.command.clone()));
            obj.insert("params".into(), s.params.clone());
            if let Some(ref note) = s.note {
                obj.insert("note".into(), Value::String(note.clone()));
            }
            Value::Object(obj)
        })
        .collect();
    let steps_py = json_to_python_literal(&Value::Array(steps_payload), 0);

    let name_line = sanitize_single_line_comment(&script.name);
    let desc_line = sanitize_single_line_comment(&script.description);
    let id_line = sanitize_single_line_comment(&script.id);
    let safe_flag = if script.read_only_safe { "True" } else { "False" };

    format!(
        r#"#!/usr/bin/env python3
"""
Avalokite Deterministic Replay Script (Zero-Token, Zero-Dependency Python 3)
Script Name : {name_line}
Script ID   : {id_line}
Description : {desc_line}
Read-Only   : {safe_flag}
Required Env: {env_hint}
License     : Apache-2.0
"""

import json
import os
import re
import sys
import urllib.error
import urllib.request

DEFAULT_PUMEN_URL = "http://127.0.0.1:{pumen_port}"
_BASE = os.environ.get("AVK_PUMEN_URL", DEFAULT_PUMEN_URL).rstrip("/")
PUMEN_ENDPOINT = _BASE if _BASE.endswith("/pumen") else f"{{_BASE}}/pumen"

_EXACT_AVK_RE = re.compile(r"^\$(AVK_[A-Za-z0-9_]+)$")
_INLINE_AVK_RE = re.compile(r"\$\{{(AVK_[A-Za-z0-9_]+)\}}")


def resolve_avk_env(value):
    if isinstance(value, str):
        m = _EXACT_AVK_RE.match(value)
        if m:
            key = m.group(1)
            if key not in os.environ:
                raise RuntimeError(f"Missing required environment variable: {{key}}")
            return os.environ[key]

        def _replace(match):
            key = match.group(1)
            if key not in os.environ:
                raise RuntimeError(f"Missing required environment variable: {{key}}")
            return os.environ[key]

        return _INLINE_AVK_RE.sub(_replace, value)
    if isinstance(value, list):
        return [resolve_avk_env(item) for item in value]
    if isinstance(value, dict):
        return {{k: resolve_avk_env(v) for k, v in value.items()}}
    return value


def pumen_call(command, params=None):
    body = json.dumps({{"command": command, "params": params or {{}}}}).encode("utf-8")
    req = urllib.request.Request(
        PUMEN_ENDPOINT,
        data=body,
        headers={{"Content-Type": "application/json"}},
        method="POST",
    )
    try:
        with urllib.request.urlopen(req, timeout=30) as resp:
            payload = json.loads(resp.read().decode("utf-8"))
    except urllib.error.HTTPError as err:
        raw = err.read().decode("utf-8", errors="replace")
        try:
            payload = json.loads(raw)
        except Exception as exc:
            raise RuntimeError(f"HTTP {{err.code}} from Pumen: {{raw[:200]}}") from exc
    if not isinstance(payload, dict) or not payload.get("ok"):
        raise RuntimeError(payload.get("error") if isinstance(payload, dict) else f"Pumen call '{{command}}' failed")
    return payload.get("data")


STEPS = {steps_py}


def main():
    print(f"[Avalokite] Replaying {{len(STEPS)}} step(s) against {{PUMEN_ENDPOINT}}")
    results = []
    for idx, step in enumerate(STEPS):
        cmd = step["command"]
        note = step.get("note")
        resolved_params = resolve_avk_env(step.get("params", {{}}))
        suffix = f" -- {{note}}" if note else ""
        print(f"[{{idx + 1}}/{{len(STEPS)}}] {{cmd}}{{suffix}}")
        data = pumen_call(cmd, resolved_params)
        results.append({{"index": idx, "command": cmd, "data": data}})
    print("[Avalokite] Replay completed successfully.")
    return results


if __name__ == "__main__":
    try:
        main()
    except Exception as exc:
        print(f"[Avalokite] Replay failed: {{exc}}", file=sys.stderr)
        sys.exit(1)
"#
    )
}

fn json_to_python_literal(val: &Value, indent: usize) -> String {
    match val {
        Value::Null => "None".to_string(),
        Value::Bool(true) => "True".to_string(),
        Value::Bool(false) => "False".to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string()),
        Value::Array(arr) => {
            if arr.is_empty() {
                return "[]".to_string();
            }
            let pad = " ".repeat(indent + 4);
            let close_pad = " ".repeat(indent);
            let mut out = String::from("[\n");
            for (i, item) in arr.iter().enumerate() {
                out.push_str(&pad);
                out.push_str(&json_to_python_literal(item, indent + 4));
                if i + 1 < arr.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            out.push_str(&close_pad);
            out.push(']');
            out
        }
        Value::Object(map) => {
            if map.is_empty() {
                return "{}".to_string();
            }
            let pad = " ".repeat(indent + 4);
            let close_pad = " ".repeat(indent);
            let mut out = String::from("{\n");
            for (i, (k, v)) in map.iter().enumerate() {
                out.push_str(&pad);
                out.push_str(&serde_json::to_string(k).unwrap_or_else(|_| "\"\"".to_string()));
                out.push_str(": ");
                out.push_str(&json_to_python_literal(v, indent + 4));
                if i + 1 < map.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            out.push_str(&close_pad);
            out.push('}');
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::RefCell;

    #[test]
    fn read_only_safety_classifies_read_nav_wait_vs_mutating_commands() {
        for safe_cmd in [
            "ping",
            "tab.list",
            "tab.navigate",
            "tab.open",
            "page.wait_for",
            "page.pdf",
            "agent.dom_snapshot",
            "debug.screenshot",
            "cookie.list",
            "proxy.traffic",
            "identity.verify",
        ] {
            assert!(
                is_step_read_only_safe(safe_cmd),
                "expected read-only safe for '{safe_cmd}'"
            );
        }

        for unsafe_cmd in [
            "agent.click",
            "agent.type",
            "agent.key",
            "agent.act",
            "avatar.delete",
            "cookie.set",
            "cookie.delete",
            "proxy.rules_set",
            "proxy.seclusion",
            "debug.eval",
            "debug.cdp_raw",
            "debug.replace_page",
            "storage.set",
            "unknown.custom_cmd",
        ] {
            assert!(
                !is_step_read_only_safe(unsafe_cmd),
                "expected non-read-only for '{unsafe_cmd}'"
            );
        }

        let safe_steps = vec![
            ScriptStep {
                command: "tab.navigate".into(),
                params: json!({"url": "https://example.com"}),
                ..Default::default()
            },
            ScriptStep {
                command: "page.wait_for".into(),
                params: json!({"selector": "#main"}),
                ..Default::default()
            },
            ScriptStep {
                command: "debug.screenshot".into(),
                params: json!({"format": "png"}),
                ..Default::default()
            },
        ];
        assert!(compute_read_only_safe(&safe_steps));

        let mut mixed_steps = safe_steps;
        mixed_steps.push(ScriptStep {
            command: "agent.click".into(),
            params: json!({"x": 100, "y": 200}),
            ..Default::default()
        });
        assert!(!compute_read_only_safe(&mixed_steps));
    }

    #[test]
    fn scrub_and_resolve_avk_secrets_strictly_restricts_to_avk_prefix() {
        let env_secrets = vec![
            ("AVK_API_KEY".to_string(), "sk-secret-987654".to_string()),
            ("AVK_SHORT".to_string(), "abc".to_string()), // < 4 chars -> ignored
            ("HOME".to_string(), "/Users/tester".to_string()), // non-AVK_ -> ignored
            ("AVK_PASS".to_string(), "super-pass-1".to_string()),
        ];

        let raw = json!({
            "token": "sk-secret-987654",
            "auth_header": "Bearer sk-secret-987654",
            "url": "https://user:super-pass-1@example.test/api",
            "short_val": "abc",
            "home_dir": "/Users/tester",
            "nested": ["sk-secret-987654", {"keep": "$HOME", "keep2": "${PATH}"}]
        });

        let scrubbed = scrub_secrets_in_value(&raw, &env_secrets);
        assert_eq!(scrubbed["token"], json!("$AVK_API_KEY"));
        assert_eq!(scrubbed["auth_header"], json!("Bearer ${AVK_API_KEY}"));
        assert_eq!(
            scrubbed["url"],
            json!("https://user:${AVK_PASS}@example.test/api")
        );
        // Short secret (<4) and non-AVK_ key must never be scrubbed
        assert_eq!(scrubbed["short_val"], json!("abc"));
        assert_eq!(scrubbed["home_dir"], json!("/Users/tester"));
        assert_eq!(scrubbed["nested"][0], json!("$AVK_API_KEY"));

        // Verify resolution resolves AVK_* and NEVER looks up non-AVK_ keys!
        let looked_up: RefCell<Vec<String>> = RefCell::new(Vec::new());
        let resolved = resolve_avk_env_placeholders(&scrubbed, &|key| {
            looked_up.borrow_mut().push(key.to_string());
            match key {
                "AVK_API_KEY" => Some("sk-secret-987654".to_string()),
                "AVK_PASS" => Some("super-pass-1".to_string()),
                _ => None,
            }
        });

        assert_eq!(resolved["token"], json!("sk-secret-987654"));
        assert_eq!(resolved["auth_header"], json!("Bearer sk-secret-987654"));
        assert_eq!(
            resolved["url"],
            json!("https://user:super-pass-1@example.test/api")
        );
        assert_eq!(resolved["nested"][1]["keep"], json!("$HOME"));
        assert_eq!(resolved["nested"][1]["keep2"], json!("${PATH}"));

        let calls = looked_up.borrow();
        assert!(calls.iter().all(|k| k.starts_with("AVK_")));
        assert!(!calls.iter().any(|k| k == "HOME" || k == "PATH"));
    }

    #[test]
    fn list_avk_env_key_names_returns_sorted_names_only() {
        let names = list_avk_env_key_names();
        let mut sorted = names.clone();
        sorted.sort();
        assert_eq!(names, sorted);
        assert!(names.iter().all(|k| k.starts_with("AVK_") && k.len() > 4));
    }

    #[test]
    fn push_recorded_step_merges_consecutive_duplicate_waits_and_keeps_order() {
        let mut steps = Vec::new();
        push_recorded_step(
            &mut steps,
            ScriptStep {
                command: "tab.navigate".into(),
                params: json!({"avatar_id": "a1", "url": "https://example.test"}),
                note: Some("open page".into()),
                recorded_at: "2026-01-01T00:00:00Z".into(),
            },
        );
        push_recorded_step(
            &mut steps,
            ScriptStep {
                command: "page.wait_for".into(),
                params: json!({"avatar_id": "a1", "selector": "#ready", "timeout_ms": 2000}),
                note: None,
                recorded_at: "2026-01-01T00:00:01Z".into(),
            },
        );
        push_recorded_step(
            &mut steps,
            ScriptStep {
                command: "page.wait_for".into(),
                params: json!({"avatar_id": "a1", "selector": "#ready", "timeout_ms": 5000}),
                note: None,
                recorded_at: "2026-01-01T00:00:02Z".into(),
            },
        );
        // Different wait selector should NOT merge
        push_recorded_step(
            &mut steps,
            ScriptStep {
                command: "page.wait_for".into(),
                params: json!({"avatar_id": "a1", "selector": "#done", "timeout_ms": 1500}),
                note: None,
                recorded_at: "2026-01-01T00:00:03Z".into(),
            },
        );
        // Consecutive generic wait steps sum their ms
        push_recorded_step(
            &mut steps,
            ScriptStep {
                command: "wait".into(),
                params: json!({"ms": 300}),
                note: None,
                recorded_at: "2026-01-01T00:00:04Z".into(),
            },
        );
        push_recorded_step(
            &mut steps,
            ScriptStep {
                command: "wait".into(),
                params: json!({"ms": 700}),
                note: None,
                recorded_at: "2026-01-01T00:00:05Z".into(),
            },
        );

        assert_eq!(steps.len(), 4);
        assert_eq!(steps[0].command, "tab.navigate");
        assert_eq!(steps[1].command, "page.wait_for");
        assert_eq!(steps[1].params["selector"], json!("#ready"));
        assert_eq!(steps[1].params["timeout_ms"], json!(5000));
        assert_eq!(steps[2].params["selector"], json!("#done"));
        assert_eq!(steps[3].command, "wait");
        assert_eq!(steps[3].params["ms"], json!(1000));
    }

    #[test]
    fn export_script_as_js_and_python_generate_standalone_replay_code() {
        let script = RecordedScript {
            id: "scr-demo-1".into(),
            name: "Daily Status Check".into(),
            description: "Navigates and captures DOM snapshot".into(),
            avatar_id: Some("av-1".into()),
            steps: vec![
                ScriptStep {
                    command: "tab.navigate".into(),
                    params: json!({
                        "avatar_id": "av-1",
                        "url": "https://example.test/?key=${AVK_TOKEN}",
                        "exact": "$AVK_SECRET",
                        "flag": true,
                        "empty": null
                    }),
                    note: Some("open dashboard".into()),
                    recorded_at: "2026-01-01T00:00:00Z".into(),
                },
                ScriptStep {
                    command: "agent.dom_snapshot".into(),
                    params: json!({"avatar_id": "av-1", "max_nodes": 50}),
                    note: None,
                    recorded_at: "2026-01-01T00:00:02Z".into(),
                },
            ],
            read_only_safe: true,
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:02Z".into(),
        };

        let js = export_script_as_js(&script, 17890);
        assert!(js.contains("http://127.0.0.1:17890"));
        assert!(js.contains("process.env"));
        assert!(js.contains("AVK_SECRET"));
        assert!(js.contains("AVK_TOKEN"));
        assert!(js.contains("tab.navigate"));
        assert!(js.contains("agent.dom_snapshot"));
        assert!(js.contains("pumenCall"));

        let py = export_script_as_python(&script, 17890);
        assert!(py.contains("import urllib.request"));
        assert!(py.contains("os.environ"));
        assert!(py.contains("http://127.0.0.1:17890"));
        assert!(py.contains("AVK_SECRET"));
        assert!(py.contains("AVK_TOKEN"));
        assert!(py.contains("True"));
        assert!(py.contains("None"));
        assert!(py.contains("pumen_call"));
    }
}
