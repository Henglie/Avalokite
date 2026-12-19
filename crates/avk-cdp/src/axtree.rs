//! Clean-room CDP `Accessibility.getFullAXTree` budgeted SemanticTree and `PageState`.
//!
//! 100% Apache-2.0 clean-room implementation providing:
//! - Lightweight [`PageState`] capture (URL, title, document `readyState`, Navigation Timing HTTP status)
//! - Pure-Rust, UTF-8 byte-budgeted Accessibility Tree formatter ([`format_ax_tree_budgeted`]) that
//!   prunes ignored/layout wrapper nodes (`none`, `presentation`, `generic`, `InlineTextBox`) while
//!   hoisting their meaningful children, drops empty `StaticText`, assigns `[i ax1]`..`[i axN]`
//!   interactive references, and enforces a strict UTF-8 byte cap with `[+N more nodes truncated]`
//! - [`CdpSession::capture_page_state`], [`CdpSession::capture_semantic_tree`], and optional
//!   [`CdpSession::stamp_ax_refs`] helpers.

use crate::CdpSession;
use avk_core::error::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

/// Default UTF-8 byte budget for [`format_ax_tree_budgeted`] when `max_bytes == 0`.
pub const DEFAULT_AX_TREE_MAX_BYTES: usize = 16_384;

/// Minimum clamped UTF-8 byte budget for [`format_ax_tree_budgeted`].
pub const MIN_AX_TREE_MAX_BYTES: usize = 512;

/// Maximum clamped UTF-8 byte budget for [`format_ax_tree_budgeted`].
pub const MAX_AX_TREE_MAX_BYTES: usize = 262_144;

/// Maximum indentation depth emitted in the formatted semantic tree.
const MAX_TREE_INDENT_DEPTH: usize = 24;

/// Lightweight snapshot of the active document's navigation and lifecycle state.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PageState {
    pub url: String,
    pub title: String,
    pub http_status: Option<u16>,
    pub ready_state: String,
}

/// Interactive element reference assigned during semantic tree formatting (`ax1`..`axN`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AxInteractiveRef {
    pub ref_id: String,
    pub role: String,
    pub name: String,
    pub backend_dom_node_id: Option<i64>,
    pub value: Option<String>,
    pub url: Option<String>,
}

/// Result returned by [`CdpSession::capture_semantic_tree`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SemanticTreeResult {
    pub url: String,
    pub title: String,
    pub http_status: Option<u16>,
    pub node_count: usize,
    pub interactive_count: usize,
    pub dropped_nodes: usize,
    pub truncated: bool,
    pub byte_len: usize,
    pub tree: String,
    pub interactive_refs: Vec<AxInteractiveRef>,
}

/// Returns true if the ARIA/CDP accessibility role represents an interactive control.
pub fn is_interactive_ax_role(role: &str) -> bool {
    matches!(
        role.trim().to_ascii_lowercase().as_str(),
        "link"
            | "button"
            | "textbox"
            | "searchbox"
            | "combobox"
            | "checkbox"
            | "radio"
            | "switch"
            | "tab"
            | "menuitem"
            | "slider"
            | "spinbutton"
            | "option"
            | "listbox"
    )
}

fn is_pruned_wrapper_role(role: &str) -> bool {
    matches!(
        role.trim().to_ascii_lowercase().as_str(),
        "" | "none" | "presentation" | "generic" | "inlinetextbox" | "ignored"
    )
}

fn collapse_whitespace(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_ws = false;
    for ch in input.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() && !prev_ws {
                out.push(' ');
            }
            prev_ws = true;
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn escape_quoted(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            _ => out.push(ch),
        }
    }
    out
}

fn ax_id_string(val: Option<&Value>) -> Option<String> {
    match val? {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn ax_field_string(val: Option<&Value>) -> Option<String> {
    let v = val?;
    let inner = v.get("value").unwrap_or(v);
    match inner {
        Value::String(s) => Some(s.clone()),
        Value::Bool(b) => Some(if *b { "true" } else { "false" }.to_string()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn ax_prop_bool(val: &Value) -> Option<bool> {
    let inner = val.get("value").unwrap_or(val);
    match inner {
        Value::Bool(b) => Some(*b),
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

fn ax_prop_i64(val: &Value) -> Option<i64> {
    let inner = val.get("value").unwrap_or(val);
    match inner {
        Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_u64().and_then(|u| i64::try_from(u).ok()))
            .or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

#[derive(Debug, Clone)]
struct ParsedAxNode {
    node_id: String,
    ignored: bool,
    role: String,
    name: String,
    value: Option<String>,
    url: Option<String>,
    backend_dom_node_id: Option<i64>,
    props: Vec<String>,
    child_ids: Vec<String>,
}

fn parse_ax_node(raw: &Value) -> Option<ParsedAxNode> {
    let node_id = ax_id_string(raw.get("nodeId"))?;
    let ignored = raw
        .get("ignored")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let role = ax_field_string(raw.get("role"))
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let name = ax_field_string(raw.get("name"))
        .map(|s| collapse_whitespace(&s))
        .unwrap_or_default();
    let value = ax_field_string(raw.get("value"))
        .map(|s| collapse_whitespace(&s))
        .filter(|s| !s.is_empty());
    let backend_dom_node_id = raw.get("backendDOMNodeId").and_then(|v| v.as_i64());

    let mut url: Option<String> = None;
    let mut props: Vec<String> = Vec::new();

    if let Some(prop_arr) = raw.get("properties").and_then(|v| v.as_array()) {
        for prop in prop_arr {
            let Some(prop_name) = prop.get("name").and_then(|v| v.as_str()) else {
                continue;
            };
            let Some(prop_val) = prop.get("value") else {
                continue;
            };
            match prop_name {
                "url" => {
                    if let Some(u) = ax_field_string(Some(prop_val)) {
                        let trimmed = u.trim();
                        if !trimmed.is_empty() {
                            url = Some(trimmed.to_string());
                        }
                    }
                }
                "level" => {
                    if let Some(lvl) = ax_prop_i64(prop_val) {
                        props.push(format!("level={lvl}"));
                    }
                }
                "checked" => {
                    if let Some(s) = ax_field_string(Some(prop_val)) {
                        let low = s.trim().to_ascii_lowercase();
                        if matches!(low.as_str(), "true" | "false" | "mixed") {
                            props.push(format!("checked={low}"));
                        }
                    }
                }
                "expanded" => {
                    if let Some(b) = ax_prop_bool(prop_val) {
                        props.push(format!("expanded={b}"));
                    }
                }
                "disabled" => {
                    if ax_prop_bool(prop_val) == Some(true) {
                        props.push("disabled=true".to_string());
                    }
                }
                "selected" => {
                    if ax_prop_bool(prop_val) == Some(true) {
                        props.push("selected=true".to_string());
                    }
                }
                "focused" => {
                    if ax_prop_bool(prop_val) == Some(true) {
                        props.push("focused=true".to_string());
                    }
                }
                "required" => {
                    if ax_prop_bool(prop_val) == Some(true) {
                        props.push("required=true".to_string());
                    }
                }
                _ => {}
            }
        }
    }

    if url.is_none() {
        if let Some(u) = ax_field_string(raw.get("url")) {
            let trimmed = u.trim();
            if !trimmed.is_empty() {
                url = Some(trimmed.to_string());
            }
        }
    }

    let child_ids = raw
        .get("childIds")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|c| ax_id_string(Some(c)))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    Some(ParsedAxNode {
        node_id,
        ignored,
        role,
        name,
        value,
        url,
        backend_dom_node_id,
        props,
        child_ids,
    })
}

struct MeaningfulEntry {
    depth: usize,
    role: String,
    name: String,
    value: Option<String>,
    url: Option<String>,
    backend_dom_node_id: Option<i64>,
    props: Vec<String>,
    interactive: bool,
}

fn collect_meaningful_dfs(
    node_id: &str,
    depth: usize,
    nodes_by_id: &HashMap<String, usize>,
    parsed: &[ParsedAxNode],
    children_map: &HashMap<String, Vec<String>>,
    visited: &mut HashSet<String>,
    out: &mut Vec<MeaningfulEntry>,
) {
    if !visited.insert(node_id.to_string()) {
        return;
    }
    let Some(&idx) = nodes_by_id.get(node_id) else {
        return;
    };
    let node = &parsed[idx];

    let is_static_text = node.role.eq_ignore_ascii_case("StaticText");
    let is_empty_static_text =
        is_static_text && node.name.is_empty() && node.value.is_none();
    let should_prune =
        node.ignored || is_pruned_wrapper_role(&node.role) || is_empty_static_text;

    let next_depth = if should_prune {
        depth
    } else {
        let interactive = is_interactive_ax_role(&node.role);
        out.push(MeaningfulEntry {
            depth,
            role: node.role.clone(),
            name: node.name.clone(),
            value: node.value.clone(),
            url: node.url.clone(),
            backend_dom_node_id: node.backend_dom_node_id,
            props: node.props.clone(),
            interactive,
        });
        depth + 1
    };

    if let Some(children) = children_map.get(node_id) {
        for cid in children {
            collect_meaningful_dfs(
                cid,
                next_depth,
                nodes_by_id,
                parsed,
                children_map,
                visited,
                out,
            );
        }
    }
}

fn format_meaningful_line(
    entry: &MeaningfulEntry,
    ref_id: Option<&str>,
    include_urls: bool,
) -> String {
    let indent = "  ".repeat(entry.depth.min(MAX_TREE_INDENT_DEPTH));
    let mut line = String::with_capacity(indent.len() + 64);
    line.push_str(&indent);
    if let Some(rid) = ref_id {
        line.push_str("[i ");
        line.push_str(rid);
        line.push_str("] ");
    }
    line.push_str(&entry.role);
    if !entry.name.is_empty() {
        line.push_str(" \"");
        line.push_str(&escape_quoted(&entry.name));
        line.push('"');
    }
    if include_urls {
        if let Some(ref u) = entry.url {
            line.push_str(" (");
            line.push_str(u);
            line.push(')');
        }
    }

    let mut attrs: Vec<String> = Vec::with_capacity(entry.props.len() + 1);
    if let Some(ref val) = entry.value {
        attrs.push(format!("value=\"{}\"", escape_quoted(val)));
    }
    attrs.extend(entry.props.iter().cloned());

    if !attrs.is_empty() {
        line.push_str(" [");
        line.push_str(&attrs.join(", "));
        line.push(']');
    }
    line
}

fn truncate_utf8_prefix(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut cut = max_bytes;
    while cut > 0 && !s.is_char_boundary(cut) {
        cut -= 1;
    }
    &s[..cut]
}

/// Format a CDP `Accessibility.getFullAXTree` `nodes` slice into a compact, indented,
/// UTF-8 byte-budgeted semantic tree.
///
/// Returns `(tree, interactive_refs, node_count, interactive_count, dropped_nodes, truncated)`.
///
/// - `max_bytes`: `0` defaults to `16_384`; otherwise clamped to `512..=262_144`.
/// - `include_urls`: when `true`, renders link URLs inline as ` (https://...)`.
pub fn format_ax_tree_budgeted(
    nodes: &[Value],
    max_bytes: usize,
    include_urls: bool,
) -> (String, Vec<AxInteractiveRef>, usize, usize, usize, bool) {
    let budget = if max_bytes == 0 {
        DEFAULT_AX_TREE_MAX_BYTES
    } else {
        max_bytes.clamp(MIN_AX_TREE_MAX_BYTES, MAX_AX_TREE_MAX_BYTES)
    };

    if nodes.is_empty() {
        return (String::new(), Vec::new(), 0, 0, 0, false);
    }

    let mut parsed: Vec<ParsedAxNode> = Vec::with_capacity(nodes.len());
    let mut nodes_by_id: HashMap<String, usize> = HashMap::with_capacity(nodes.len());

    for raw in nodes {
        if let Some(node) = parse_ax_node(raw) {
            if !nodes_by_id.contains_key(&node.node_id) {
                let idx = parsed.len();
                nodes_by_id.insert(node.node_id.clone(), idx);
                parsed.push(node);
            }
        }
    }

    if parsed.is_empty() {
        return (String::new(), Vec::new(), 0, 0, 0, false);
    }

    let mut children_map: HashMap<String, Vec<String>> = HashMap::with_capacity(parsed.len());
    let mut referenced_children: HashSet<String> = HashSet::with_capacity(parsed.len());

    for node in &parsed {
        if !node.child_ids.is_empty() {
            let entry = children_map.entry(node.node_id.clone()).or_default();
            for cid in &node.child_ids {
                if nodes_by_id.contains_key(cid) {
                    entry.push(cid.clone());
                    referenced_children.insert(cid.clone());
                }
            }
        }
    }

    // Also link parentId relationships when a node was not listed in its parent's childIds.
    for raw in nodes {
        if let (Some(nid), Some(pid)) = (
            ax_id_string(raw.get("nodeId")),
            ax_id_string(raw.get("parentId")),
        ) {
            if nodes_by_id.contains_key(&nid) && nodes_by_id.contains_key(&pid) {
                let entry = children_map.entry(pid).or_default();
                if !entry.iter().any(|c| c == &nid) {
                    entry.push(nid.clone());
                }
                referenced_children.insert(nid);
            }
        }
    }

    let mut roots: Vec<String> = parsed
        .iter()
        .filter(|n| !referenced_children.contains(&n.node_id))
        .map(|n| n.node_id.clone())
        .collect();
    if roots.is_empty() {
        roots.push(parsed[0].node_id.clone());
    }

    let mut visited: HashSet<String> = HashSet::with_capacity(parsed.len());
    let mut meaningful: Vec<MeaningfulEntry> = Vec::with_capacity(parsed.len());

    for root_id in &roots {
        collect_meaningful_dfs(
            root_id,
            0,
            &nodes_by_id,
            &parsed,
            &children_map,
            &mut visited,
            &mut meaningful,
        );
    }

    // Include any disconnected components that were never reached from the detected roots.
    if visited.len() < parsed.len() {
        for node in &parsed {
            if !visited.contains(&node.node_id) {
                collect_meaningful_dfs(
                    &node.node_id,
                    0,
                    &nodes_by_id,
                    &parsed,
                    &children_map,
                    &mut visited,
                    &mut meaningful,
                );
            }
        }
    }

    let total_meaningful = meaningful.len();
    if total_meaningful == 0 {
        return (String::new(), Vec::new(), 0, 0, 0, false);
    }

    let mut emitted_lines: Vec<(String, bool)> = Vec::new();
    let mut interactive_refs: Vec<AxInteractiveRef> = Vec::new();
    let mut emitted_bytes: usize = 0;
    let mut hit_budget = false;
    let mut next_ref_idx: usize = 1;

    for entry in &meaningful {
        let assigned_ref = if entry.interactive {
            Some(format!("ax{next_ref_idx}"))
        } else {
            None
        };
        let line = format_meaningful_line(entry, assigned_ref.as_deref(), include_urls);
        let sep = if emitted_lines.is_empty() { 0 } else { 1 };

        if emitted_bytes + sep + line.len() <= budget {
            emitted_bytes += sep + line.len();
            emitted_lines.push((line, entry.interactive));
            if let Some(ref_id) = assigned_ref {
                next_ref_idx += 1;
                interactive_refs.push(AxInteractiveRef {
                    ref_id,
                    role: entry.role.clone(),
                    name: entry.name.clone(),
                    backend_dom_node_id: entry.backend_dom_node_id,
                    value: entry.value.clone(),
                    url: entry.url.clone(),
                });
            }
        } else {
            hit_budget = true;
            break;
        }
    }

    if !hit_budget {
        let tree = emitted_lines
            .iter()
            .map(|(l, _)| l.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let node_count = emitted_lines.len();
        let interactive_count = interactive_refs.len();
        return (tree, interactive_refs, node_count, interactive_count, 0, false);
    }

    // Budget was exceeded. Ensure room for `\n[+{dropped_nodes} more nodes truncated]`
    // while strictly honoring `tree.len() <= budget`.
    let mut dropped_nodes = total_meaningful.saturating_sub(emitted_lines.len());

    // Special case: if even the very first line alone exceeded the budget, emit a
    // UTF-8 safe clipped version of the first node so callers still see its header.
    if emitted_lines.is_empty() {
        let first = &meaningful[0];
        let assigned_ref = if first.interactive {
            Some("ax1".to_string())
        } else {
            None
        };
        let full_first = format_meaningful_line(first, assigned_ref.as_deref(), include_urls);
        dropped_nodes = total_meaningful.saturating_sub(1);
        let suffix = if dropped_nodes > 0 {
            format!("\n[+{dropped_nodes} more nodes truncated]")
        } else {
            String::new()
        };
        let avail = budget.saturating_sub(suffix.len() + 3);
        let clipped = format!("{}...", truncate_utf8_prefix(&full_first, avail));
        let mut tree = String::with_capacity(clipped.len() + suffix.len());
        tree.push_str(&clipped);
        tree.push_str(&suffix);
        if let Some(ref_id) = assigned_ref {
            interactive_refs.push(AxInteractiveRef {
                ref_id,
                role: first.role.clone(),
                name: first.name.clone(),
                backend_dom_node_id: first.backend_dom_node_id,
                value: first.value.clone(),
                url: first.url.clone(),
            });
        }
        let interactive_count = interactive_refs.len();
        return (tree, interactive_refs, 1, interactive_count, dropped_nodes, true);
    }

    loop {
        let suffix = if emitted_lines.is_empty() {
            format!("[+{dropped_nodes} more nodes truncated]")
        } else {
            format!("\n[+{dropped_nodes} more nodes truncated]")
        };
        if emitted_bytes + suffix.len() <= budget {
            let mut tree = String::with_capacity(emitted_bytes + suffix.len());
            for (idx, (line, _)) in emitted_lines.iter().enumerate() {
                if idx > 0 {
                    tree.push('\n');
                }
                tree.push_str(line);
            }
            tree.push_str(&suffix);
            let node_count = emitted_lines.len();
            let interactive_count = interactive_refs.len();
            return (
                tree,
                interactive_refs,
                node_count,
                interactive_count,
                dropped_nodes,
                true,
            );
        }

        if let Some((removed_line, was_interactive)) = emitted_lines.pop() {
            let sep = if emitted_lines.is_empty() { 0 } else { 1 };
            emitted_bytes = emitted_bytes.saturating_sub(removed_line.len() + sep);
            if was_interactive {
                interactive_refs.pop();
            }
            dropped_nodes += 1;
        } else {
            let bare_suffix = format!("[+{dropped_nodes} more nodes truncated]");
            let tree = truncate_utf8_prefix(&bare_suffix, budget).to_string();
            return (tree, Vec::new(), 0, 0, dropped_nodes, true);
        }
    }
}

impl CdpSession {
    /// Capture lightweight navigation and lifecycle state (`url`, `title`, `ready_state`,
    /// and Navigation Timing HTTP `responseStatus` when available).
    pub async fn capture_page_state(&self) -> Result<PageState> {
        let js = r#"(() => {
  const url = (typeof location !== 'undefined' && location.href) ? String(location.href) : '';
  const title = (typeof document !== 'undefined' && document.title) ? String(document.title) : '';
  const ready_state = (typeof document !== 'undefined' && document.readyState) ? String(document.readyState) : '';
  let http_status = null;
  try {
    if (typeof performance !== 'undefined' && typeof performance.getEntriesByType === 'function') {
      const nav = performance.getEntriesByType('navigation');
      if (nav && nav.length > 0) {
        const st = nav[0].responseStatus;
        if (typeof st === 'number' && Number.isFinite(st) && st > 0) {
          http_status = Math.trunc(st);
        }
      }
    }
  } catch (_) {}
  return { url, title, http_status, ready_state };
})()"#;

        let val = self.eval_js(js).await?;
        let url = val
            .get("url")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let title = val
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let ready_state = val
            .get("ready_state")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let http_status = val.get("http_status").and_then(|v| {
            let n = v
                .as_u64()
                .or_else(|| v.as_f64().filter(|f| *f > 0.0).map(|f| f as u64))?;
            if n > 0 && n <= u16::MAX as u64 {
                Some(n as u16)
            } else {
                None
            }
        });

        Ok(PageState {
            url,
            title,
            http_status,
            ready_state,
        })
    }

    /// Capture a UTF-8 byte-budgeted semantic accessibility tree via CDP
    /// `Accessibility.getFullAXTree`, combined with [`PageState`] metadata and
    /// `backend_dom_node_id`-backed interactive references (`[i ax1]`..`[i axN]`).
    pub async fn capture_semantic_tree(
        &self,
        max_bytes: usize,
        include_urls: bool,
    ) -> Result<SemanticTreeResult> {
        let page_state = self.capture_page_state().await?;
        let _ = self.send("Accessibility.enable", json!({})).await;
        let raw = self.send("Accessibility.getFullAXTree", json!({})).await?;
        let nodes = raw
            .get("nodes")
            .and_then(|v| v.as_array())
            .map(|a| a.as_slice())
            .unwrap_or(&[]);

        let (tree, interactive_refs, node_count, interactive_count, dropped_nodes, truncated) =
            format_ax_tree_budgeted(nodes, max_bytes, include_urls);
        let byte_len = tree.len();

        Ok(SemanticTreeResult {
            url: page_state.url,
            title: page_state.title,
            http_status: page_state.http_status,
            node_count,
            interactive_count,
            dropped_nodes,
            truncated,
            byte_len,
            tree,
            interactive_refs,
        })
    }

    /// Best-effort helper to stamp `data-avk-ax="axN"` attributes on live DOM elements
    /// referenced by [`AxInteractiveRef::backend_dom_node_id`].
    ///
    /// Returns the number of DOM elements successfully stamped.
    pub async fn stamp_ax_refs(&self, refs: &[AxInteractiveRef]) -> Result<usize> {
        let mut stamped = 0usize;
        for item in refs {
            let Some(backend_id) = item.backend_dom_node_id else {
                continue;
            };
            let Ok(resolved) = self
                .send("DOM.resolveNode", json!({ "backendNodeId": backend_id }))
                .await
            else {
                continue;
            };
            let Some(object_id) = resolved
                .pointer("/object/objectId")
                .and_then(|v| v.as_str())
            else {
                continue;
            };
            let ok = self
                .send(
                    "Runtime.callFunctionOn",
                    json!({
                        "objectId": object_id,
                        "functionDeclaration": "function(refId) { if (this && this.setAttribute) { this.setAttribute('data-avk-ax', refId); return true; } return false; }",
                        "arguments": [{ "value": item.ref_id }],
                        "returnByValue": true
                    }),
                )
                .await
                .ok()
                .and_then(|v| v.pointer("/result/value").and_then(|b| b.as_bool()))
                .unwrap_or(false);
            if ok {
                stamped += 1;
            }
        }
        Ok(stamped)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    use tokio::net::TcpListener;
    use tokio_tungstenite::tungstenite::Message;

    fn sample_ax_nodes() -> Vec<Value> {
        vec![
            json!({
                "nodeId": "1",
                "ignored": false,
                "role": { "type": "role", "value": "RootWebArea" },
                "name": { "type": "computedString", "value": "Avalokite Docs" },
                "childIds": ["2", "3", "9"]
            }),
            json!({
                "nodeId": "2",
                "ignored": true,
                "role": { "type": "role", "value": "generic" },
                "childIds": ["4", "5"]
            }),
            json!({
                "nodeId": "3",
                "ignored": false,
                "role": { "type": "role", "value": "presentation" },
                "childIds": ["6", "7", "8"]
            }),
            json!({
                "nodeId": "4",
                "ignored": false,
                "role": { "type": "role", "value": "heading" },
                "name": { "type": "computedString", "value": "Title" },
                "properties": [
                    { "name": "level", "value": { "type": "integer", "value": 1 } }
                ],
                "childIds": ["4a"]
            }),
            json!({
                "nodeId": "4a",
                "ignored": false,
                "role": { "type": "role", "value": "InlineTextBox" },
                "name": { "type": "computedString", "value": "Title" },
                "childIds": []
            }),
            json!({
                "nodeId": "5",
                "ignored": false,
                "role": { "type": "role", "value": "StaticText" },
                "name": { "type": "computedString", "value": "   \n\t  " },
                "childIds": []
            }),
            json!({
                "nodeId": "6",
                "ignored": false,
                "role": { "type": "role", "value": "link" },
                "name": { "type": "computedString", "value": "Docs" },
                "backendDOMNodeId": 101,
                "properties": [
                    { "name": "url", "value": { "type": "string", "value": "https://avk.test/docs" } }
                ],
                "childIds": []
            }),
            json!({
                "nodeId": "7",
                "ignored": false,
                "role": { "type": "role", "value": "checkbox" },
                "name": { "type": "computedString", "value": "Agree" },
                "backendDOMNodeId": 102,
                "properties": [
                    { "name": "checked", "value": { "type": "tristate", "value": "true" } },
                    { "name": "required", "value": { "type": "boolean", "value": true } }
                ],
                "childIds": []
            }),
            json!({
                "nodeId": "8",
                "ignored": false,
                "role": { "type": "role", "value": "textbox" },
                "name": { "type": "computedString", "value": "Search" },
                "value": { "type": "string", "value": "cdp" },
                "backendDOMNodeId": 103,
                "properties": [
                    { "name": "focused", "value": { "type": "boolean", "value": true } },
                    { "name": "disabled", "value": { "type": "boolean", "value": false } }
                ],
                "childIds": []
            }),
            json!({
                "nodeId": "9",
                "ignored": false,
                "role": { "type": "role", "value": "none" },
                "childIds": ["10"]
            }),
            json!({
                "nodeId": "10",
                "ignored": false,
                "role": { "type": "role", "value": "button" },
                "name": { "type": "computedString", "value": "Submit" },
                "backendDOMNodeId": 104,
                "properties": [
                    { "name": "disabled", "value": { "type": "boolean", "value": true } },
                    { "name": "expanded", "value": { "type": "boolean", "value": false } }
                ],
                "childIds": []
            }),
        ]
    }

    #[test]
    fn format_ax_tree_hoists_wrappers_marks_interactive_refs_and_flags() {
        let nodes = sample_ax_nodes();
        let (tree, refs, node_count, interactive_count, dropped, truncated) =
            format_ax_tree_budgeted(&nodes, 16_384, true);

        assert!(!truncated);
        assert_eq!(dropped, 0);
        // Meaningful nodes: RootWebArea, heading, link, checkbox, textbox, button
        assert_eq!(node_count, 6);
        assert_eq!(interactive_count, 4);
        assert_eq!(refs.len(), 4);

        let lines: Vec<&str> = tree.lines().collect();
        assert_eq!(lines[0], r#"RootWebArea "Avalokite Docs""#);
        assert_eq!(lines[1], r#"  heading "Title" [level=1]"#);
        assert_eq!(lines[2], r#"  [i ax1] link "Docs" (https://avk.test/docs)"#);
        assert_eq!(
            lines[3],
            r#"  [i ax2] checkbox "Agree" [checked=true, required=true]"#
        );
        assert_eq!(
            lines[4],
            r#"  [i ax3] textbox "Search" [value="cdp", focused=true]"#
        );
        assert_eq!(
            lines[5],
            r#"  [i ax4] button "Submit" [disabled=true, expanded=false]"#
        );

        assert_eq!(refs[0].ref_id, "ax1");
        assert_eq!(refs[0].role, "link");
        assert_eq!(refs[0].backend_dom_node_id, Some(101));
        assert_eq!(refs[0].url.as_deref(), Some("https://avk.test/docs"));

        assert_eq!(refs[2].ref_id, "ax3");
        assert_eq!(refs[2].value.as_deref(), Some("cdp"));
        assert_eq!(refs[3].ref_id, "ax4");
        assert_eq!(refs[3].backend_dom_node_id, Some(104));
    }

    #[test]
    fn format_ax_tree_respects_include_urls_toggle() {
        let nodes = sample_ax_nodes();
        let (tree_without_urls, refs, _, _, _, _) = format_ax_tree_budgeted(&nodes, 16_384, false);

        assert!(tree_without_urls.contains(r#"  [i ax1] link "Docs""#));
        assert!(!tree_without_urls.contains("https://avk.test/docs"));
        // Structured ref still preserves the URL metadata for programmatic callers.
        assert_eq!(refs[0].url.as_deref(), Some("https://avk.test/docs"));
    }

    #[test]
    fn format_ax_tree_enforces_utf8_byte_budget_and_counts_dropped_nodes() {
        let mut nodes = vec![json!({
            "nodeId": "root",
            "ignored": false,
            "role": { "type": "role", "value": "RootWebArea" },
            "name": { "type": "computedString", "value": "中文语义树测试页面" },
            "childIds": (1..=60).map(|i| format!("n{i}")).collect::<Vec<_>>()
        })];

        for i in 1..=60 {
            nodes.push(json!({
                "nodeId": format!("n{i}"),
                "ignored": false,
                "role": { "type": "role", "value": "link" },
                "name": { "type": "computedString", "value": format!("观世音文档条目编号 {i}") },
                "backendDOMNodeId": i as i64,
                "properties": [
                    { "name": "url", "value": { "type": "string", "value": format!("https://avk.test/doc/{i}") } }
                ],
                "childIds": []
            }));
        }

        // Request below minimum 512 clamps cleanly to 512.
        let (tree, refs, node_count, interactive_count, dropped, truncated) =
            format_ax_tree_budgeted(&nodes, 256, true);

        assert!(truncated);
        assert!(
            tree.len() <= MIN_AX_TREE_MAX_BYTES,
            "tree byte len {} exceeded clamped budget {}",
            tree.len(),
            MIN_AX_TREE_MAX_BYTES
        );
        assert!(dropped > 0);
        assert_eq!(node_count + dropped, 61);
        assert_eq!(interactive_count, refs.len());
        assert_eq!(interactive_count, node_count - 1);
        let expected_suffix = format!("\n[+{dropped} more nodes truncated]");
        assert!(
            tree.ends_with(&expected_suffix),
            "expected suffix {expected_suffix:?} in {tree:?}"
        );
    }

    #[test]
    fn format_ax_tree_handles_oversized_single_utf8_node_safely() {
        let huge_cjk = "语义树超长单节点测试".repeat(120);
        let nodes = vec![
            json!({
                "nodeId": "1",
                "ignored": false,
                "role": { "type": "role", "value": "StaticText" },
                "name": { "type": "computedString", "value": huge_cjk },
                "childIds": []
            }),
            json!({
                "nodeId": "2",
                "ignored": false,
                "role": { "type": "role", "value": "button" },
                "name": { "type": "computedString", "value": "Next" },
                "childIds": []
            }),
        ];

        let (tree, refs, node_count, interactive_count, dropped, truncated) =
            format_ax_tree_budgeted(&nodes, 512, false);

        assert!(truncated);
        assert!(tree.len() <= 512);
        assert_eq!(node_count, 1);
        assert_eq!(interactive_count, 0);
        assert!(refs.is_empty());
        assert_eq!(dropped, 1);
        assert!(tree.ends_with("\n[+1 more nodes truncated]"));
    }

    #[test]
    fn format_ax_tree_handles_all_interactive_roles_and_cycles() {
        let roles = [
            "link",
            "button",
            "textbox",
            "searchbox",
            "combobox",
            "checkbox",
            "radio",
            "switch",
            "tab",
            "menuitem",
            "slider",
            "spinbutton",
            "option",
            "listbox",
        ];
        let mut nodes = vec![json!({
            "nodeId": "root",
            "ignored": false,
            "role": { "value": "RootWebArea" },
            "name": { "value": "Controls" },
            "childIds": (0..roles.len()).map(|i| format!("c{i}")).collect::<Vec<_>>()
        })];
        for (i, role) in roles.iter().enumerate() {
            // Deliberately add a back-edge to "root" on the last child to verify cycle guard.
            let children = if i + 1 == roles.len() {
                vec!["root"]
            } else {
                vec![]
            };
            nodes.push(json!({
                "nodeId": format!("c{i}"),
                "ignored": false,
                "role": { "value": role },
                "name": { "value": format!("Item {i}") },
                "properties": [
                    { "name": "selected", "value": { "type": "boolean", "value": i == 8 } }
                ],
                "childIds": children
            }));
        }

        let (tree, refs, node_count, interactive_count, dropped, truncated) =
            format_ax_tree_budgeted(&nodes, 16_384, false);

        assert!(!truncated);
        assert_eq!(dropped, 0);
        assert_eq!(node_count, roles.len() + 1);
        assert_eq!(interactive_count, roles.len());
        assert_eq!(refs.len(), roles.len());
        assert_eq!(refs[0].ref_id, "ax1");
        assert_eq!(refs[13].ref_id, "ax14");
        assert!(tree.contains(r#"[i ax9] tab "Item 8" [selected=true]"#));
    }

    #[tokio::test]
    async fn capture_page_state_and_semantic_tree_over_mock_ws() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let ax_nodes = sample_ax_nodes();

        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            while let Some(Ok(msg)) = ws.next().await {
                let Message::Text(txt) = msg else { continue };
                let req: Value = serde_json::from_str(&txt).unwrap();
                let id = req["id"].as_u64().unwrap();
                let method = req["method"].as_str().unwrap_or("");
                let params = &req["params"];

                let resp = match method {
                    "Runtime.evaluate" => {
                        let expr = params["expression"].as_str().unwrap_or("");
                        if expr.contains("responseStatus") {
                            json!({
                                "id": id,
                                "result": {
                                    "result": {
                                        "value": {
                                            "url": "https://avk.test/missing-page",
                                            "title": "404 Not Found",
                                            "http_status": 404,
                                            "ready_state": "complete"
                                        }
                                    }
                                }
                            })
                        } else {
                            json!({ "id": id, "result": { "result": { "value": {} } } })
                        }
                    }
                    "Accessibility.enable" => json!({ "id": id, "result": {} }),
                    "Accessibility.getFullAXTree" => json!({
                        "id": id,
                        "result": {
                            "nodes": ax_nodes
                        }
                    }),
                    "DOM.resolveNode" => {
                        let bid = params["backendNodeId"].as_i64().unwrap_or(0);
                        json!({
                            "id": id,
                            "result": { "object": { "objectId": format!("obj-{bid}") } }
                        })
                    }
                    "Runtime.callFunctionOn" => json!({
                        "id": id,
                        "result": { "result": { "value": true } }
                    }),
                    _ => json!({ "id": id, "result": {} }),
                };
                ws.send(Message::Text(resp.to_string().into())).await.unwrap();
            }
        });

        let sess = CdpSession::connect(&format!("ws://127.0.0.1:{port}"))
            .await
            .unwrap();

        let state = sess.capture_page_state().await.unwrap();
        assert_eq!(state.url, "https://avk.test/missing-page");
        assert_eq!(state.title, "404 Not Found");
        assert_eq!(state.http_status, Some(404));
        assert_eq!(state.ready_state, "complete");

        let sem = sess.capture_semantic_tree(0, true).await.unwrap();
        assert_eq!(sem.url, "https://avk.test/missing-page");
        assert_eq!(sem.title, "404 Not Found");
        assert_eq!(sem.http_status, Some(404));
        assert_eq!(sem.node_count, 6);
        assert_eq!(sem.interactive_count, 4);
        assert_eq!(sem.dropped_nodes, 0);
        assert!(!sem.truncated);
        assert_eq!(sem.byte_len, sem.tree.len());
        assert!(sem.tree.contains(r#"[i ax1] link "Docs" (https://avk.test/docs)"#));
        assert!(sem.tree.contains(r#"[i ax2] checkbox "Agree" [checked=true, required=true]"#));
        assert_eq!(sem.interactive_refs[0].backend_dom_node_id, Some(101));

        let stamped = sess.stamp_ax_refs(&sem.interactive_refs).await.unwrap();
        assert_eq!(stamped, 4);
    }
}
