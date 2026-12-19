//! Chromium `Default/Bookmarks` reader, writer, deduplicating merger,
//! and Netscape Bookmark HTML exporter / importer.

use crate::error::{AvkError, Result};
use crate::history::{utc_now_webkit_micros, webkit_micros_to_rfc3339};
use crate::model::BookmarkItem;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BookmarkMergeResult {
    pub added: usize,
    pub skipped: usize,
}

fn resolve_read_bookmarks_path(data_dir: &Path) -> Option<PathBuf> {
    let def = data_dir.join("Default").join("Bookmarks");
    if def.is_file() {
        return Some(def);
    }
    let direct = data_dir.join("Bookmarks");
    if direct.is_file() {
        return Some(direct);
    }
    None
}

fn resolve_write_bookmarks_path(data_dir: &Path) -> PathBuf {
    let def_dir = data_dir.join("Default");
    let direct = data_dir.join("Bookmarks");
    if direct.is_file() && !def_dir.is_dir() {
        direct
    } else {
        def_dir.join("Bookmarks")
    }
}

fn empty_chromium_bookmarks() -> Value {
    let ts = utc_now_webkit_micros().to_string();
    json!({
        "checksum": "",
        "roots": {
            "bookmark_bar": {
                "children": [],
                "date_added": ts,
                "date_last_used": "0",
                "date_modified": ts,
                "guid": uuid::Uuid::new_v4().to_string(),
                "id": "1",
                "name": "Bookmarks bar",
                "type": "folder"
            },
            "other": {
                "children": [],
                "date_added": ts,
                "date_last_used": "0",
                "date_modified": ts,
                "guid": uuid::Uuid::new_v4().to_string(),
                "id": "2",
                "name": "Other bookmarks",
                "type": "folder"
            },
            "synced": {
                "children": [],
                "date_added": ts,
                "date_last_used": "0",
                "date_modified": ts,
                "guid": uuid::Uuid::new_v4().to_string(),
                "id": "3",
                "name": "Mobile bookmarks",
                "type": "folder"
            }
        },
        "version": 1
    })
}

fn load_or_init_bookmarks_doc(data_dir: &Path) -> Result<(PathBuf, Value)> {
    let write_path = resolve_write_bookmarks_path(data_dir);
    if let Some(read_path) = resolve_read_bookmarks_path(data_dir) {
        let raw = std::fs::read_to_string(&read_path)?;
        let val: Value = serde_json::from_str(&raw)?;
        Ok((read_path, val))
    } else {
        Ok((write_path, empty_chromium_bookmarks()))
    }
}

fn save_bookmarks_doc(path: &Path, doc: &Value) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let bytes = serde_json::to_vec_pretty(doc)?;
    std::fs::write(path, bytes)?;
    Ok(())
}

/// Read and flatten Chromium `Default/Bookmarks` JSON into `Vec<BookmarkItem>`.
pub fn read_bookmarks(data_dir: &Path) -> Result<Vec<BookmarkItem>> {
    let Some(path) = resolve_read_bookmarks_path(data_dir) else {
        return Ok(Vec::new());
    };
    let raw = std::fs::read_to_string(&path)?;
    parse_chromium_bookmarks_json(&raw)
}

/// Parse a Chromium Bookmarks JSON string into flattened `Vec<BookmarkItem>`.
pub fn parse_chromium_bookmarks_json(raw: &str) -> Result<Vec<BookmarkItem>> {
    let doc: Value = serde_json::from_str(raw)?;
    let mut out = Vec::new();
    if let Some(roots) = doc.get("roots").and_then(|v| v.as_object()) {
        for (root_key, root_node) in roots {
            collect_bookmarks_node(root_node, root_key, &mut out);
        }
    }
    Ok(out)
}

fn format_bookmark_date(raw: Option<&str>) -> Option<String> {
    let s = raw?.trim();
    if s.is_empty() || s == "0" {
        return None;
    }
    if let Ok(us) = s.parse::<i64>() {
        if let Some(rfc) = webkit_micros_to_rfc3339(us) {
            return Some(rfc);
        }
    }
    Some(s.to_string())
}

fn collect_bookmarks_node(node: &Value, folder_path: &str, out: &mut Vec<BookmarkItem>) {
    let Some(obj) = node.as_object() else {
        return;
    };
    let node_type = obj.get("type").and_then(|v| v.as_str()).unwrap_or("");
    if node_type == "url" {
        let id = obj
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let name = obj
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let url = obj
            .get("url")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let date_added = format_bookmark_date(obj.get("date_added").and_then(|v| v.as_str()));
        if !url.is_empty() {
            out.push(BookmarkItem {
                id,
                folder: folder_path.to_string(),
                name,
                url,
                date_added,
            });
        }
        return;
    }

    if let Some(children) = obj.get("children").and_then(|v| v.as_array()) {
        for child in children {
            let child_type = child.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if child_type == "folder" {
                let child_name = child
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Folder");
                let next_path = if folder_path.is_empty() {
                    child_name.to_string()
                } else {
                    format!("{folder_path}/{child_name}")
                };
                collect_bookmarks_node(child, &next_path, out);
            } else {
                collect_bookmarks_node(child, folder_path, out);
            }
        }
    }
}

fn find_max_node_id(val: &Value) -> u64 {
    match val {
        Value::Object(map) => {
            let mut m = map
                .get("id")
                .and_then(|v| v.as_str())
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            for v in map.values() {
                m = m.max(find_max_node_id(v));
            }
            m
        }
        Value::Array(arr) => arr.iter().map(find_max_node_id).max().unwrap_or(0),
        _ => 0,
    }
}

fn parse_folder_segments(folder: &str) -> (&'static str, Vec<String>) {
    let raw_parts: Vec<&str> = folder
        .split('/')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    if raw_parts.is_empty() {
        return ("bookmark_bar", Vec::new());
    }
    let first = raw_parts[0];
    let first_low = first.to_lowercase();
    if first_low == "bookmark_bar"
        || first_low == "bookmarks bar"
        || first_low == "bookmarks toolbar"
        || first == "书签栏"
    {
        return (
            "bookmark_bar",
            raw_parts[1..].iter().map(|s| (*s).to_string()).collect(),
        );
    }
    if first_low == "other" || first_low == "other bookmarks" || first == "其他书签" {
        return (
            "other",
            raw_parts[1..].iter().map(|s| (*s).to_string()).collect(),
        );
    }
    if first_low == "synced" || first_low == "mobile bookmarks" || first == "移动设备书签" {
        return (
            "synced",
            raw_parts[1..].iter().map(|s| (*s).to_string()).collect(),
        );
    }
    (
        "bookmark_bar",
        raw_parts.iter().map(|s| (*s).to_string()).collect(),
    )
}

fn insert_bookmark_into_doc(
    doc: &mut Value,
    next_id: &mut u64,
    folder: &str,
    name: &str,
    url: &str,
) -> Result<BookmarkItem> {
    let (root_key, sub_folders) = parse_folder_segments(folder);
    let ts_us = utc_now_webkit_micros();
    let ts_str = ts_us.to_string();

    if doc.get("roots").and_then(|v| v.as_object()).is_none() {
        *doc = empty_chromium_bookmarks();
        *next_id = find_max_node_id(doc) + 1;
    }

    let roots = doc
        .get_mut("roots")
        .and_then(|v| v.as_object_mut())
        .ok_or_else(|| AvkError::Runtime("invalid Bookmarks JSON: missing roots".into()))?;

    if !roots.contains_key(root_key) {
        let rid = *next_id;
        *next_id += 1;
        roots.insert(
            root_key.to_string(),
            json!({
                "children": [],
                "date_added": ts_str,
                "date_last_used": "0",
                "date_modified": ts_str,
                "guid": uuid::Uuid::new_v4().to_string(),
                "id": rid.to_string(),
                "name": root_key,
                "type": "folder"
            }),
        );
    }

    let mut current = roots
        .get_mut(root_key)
        .ok_or_else(|| AvkError::Runtime("missing bookmark root".into()))?;

    for seg in &sub_folders {
        let children = ensure_children_array(current);
        let existing_idx = children.iter().position(|c| {
            c.get("type").and_then(|v| v.as_str()) == Some("folder")
                && c.get("name").and_then(|v| v.as_str()) == Some(seg.as_str())
        });
        let idx = if let Some(i) = existing_idx {
            i
        } else {
            let fid = *next_id;
            *next_id += 1;
            children.push(json!({
                "children": [],
                "date_added": ts_str,
                "date_last_used": "0",
                "date_modified": ts_str,
                "guid": uuid::Uuid::new_v4().to_string(),
                "id": fid.to_string(),
                "name": seg,
                "type": "folder"
            }));
            children.len() - 1
        };
        current = &mut children[idx];
    }

    let item_id = *next_id;
    *next_id += 1;
    let display_name = if name.trim().is_empty() { url } else { name };
    let children = ensure_children_array(current);
    children.push(json!({
        "date_added": ts_str,
        "date_last_used": "0",
        "guid": uuid::Uuid::new_v4().to_string(),
        "id": item_id.to_string(),
        "name": display_name,
        "type": "url",
        "url": url
    }));

    let normalized_folder = if sub_folders.is_empty() {
        root_key.to_string()
    } else {
        format!("{root_key}/{}", sub_folders.join("/"))
    };

    Ok(BookmarkItem {
        id: item_id.to_string(),
        folder: normalized_folder,
        name: display_name.to_string(),
        url: url.to_string(),
        date_added: webkit_micros_to_rfc3339(ts_us),
    })
}

fn ensure_children_array(folder_node: &mut Value) -> &mut Vec<Value> {
    if !folder_node.is_object() {
        *folder_node = Value::Object(Map::new());
    }
    let obj = folder_node.as_object_mut().unwrap();
    if !obj.get("children").map(|v| v.is_array()).unwrap_or(false) {
        obj.insert("children".to_string(), Value::Array(Vec::new()));
    }
    obj.get_mut("children").unwrap().as_array_mut().unwrap()
}

/// Add a single bookmark into Chromium `Default/Bookmarks` (initializing valid JSON if absent).
pub fn add_bookmark(
    data_dir: &Path,
    folder: &str,
    name: &str,
    url: &str,
) -> Result<BookmarkItem> {
    if url.trim().is_empty() {
        return Err(AvkError::InvalidArg("bookmark url is required".into()));
    }
    let (path, mut doc) = load_or_init_bookmarks_doc(data_dir)?;
    let mut next_id = find_max_node_id(&doc) + 1;
    let item = insert_bookmark_into_doc(&mut doc, &mut next_id, folder, name, url.trim())?;
    save_bookmarks_doc(&path, &doc)?;
    Ok(item)
}

fn remove_url_recursive(node: &mut Value, target_url: &str) -> usize {
    let mut removed = 0usize;
    if let Some(obj) = node.as_object_mut() {
        if let Some(children) = obj.get_mut("children").and_then(|v| v.as_array_mut()) {
            let before = children.len();
            children.retain(|c| {
                !(c.get("type").and_then(|v| v.as_str()) == Some("url")
                    && c.get("url").and_then(|v| v.as_str()) == Some(target_url))
            });
            removed += before - children.len();
            for child in children.iter_mut() {
                removed += remove_url_recursive(child, target_url);
            }
        }
    }
    removed
}

/// Delete all bookmarks matching `url` from Chromium `Default/Bookmarks`. Returns count removed.
pub fn delete_bookmark_by_url(data_dir: &Path, url: &str) -> Result<usize> {
    let Some(path) = resolve_read_bookmarks_path(data_dir) else {
        return Ok(0);
    };
    let raw = std::fs::read_to_string(&path)?;
    let mut doc: Value = serde_json::from_str(&raw)?;
    let mut removed = 0usize;
    if let Some(roots) = doc.get_mut("roots").and_then(|v| v.as_object_mut()) {
        for (_, root_node) in roots.iter_mut() {
            removed += remove_url_recursive(root_node, url);
        }
    }
    if removed > 0 {
        save_bookmarks_doc(&path, &doc)?;
    }
    Ok(removed)
}

/// Merge bookmarks from `source_data_dir` into `target_data_dir` with URL deduplication.
pub fn merge_bookmarks_from(
    target_data_dir: &Path,
    source_data_dir: &Path,
) -> Result<BookmarkMergeResult> {
    let source_items = read_bookmarks(source_data_dir)?;
    let (target_path, mut target_doc) = load_or_init_bookmarks_doc(target_data_dir)?;

    let mut existing_items = Vec::new();
    if let Some(roots) = target_doc.get("roots").and_then(|v| v.as_object()) {
        for (root_key, root_node) in roots {
            collect_bookmarks_node(root_node, root_key, &mut existing_items);
        }
    }
    let mut seen_urls: HashSet<String> = existing_items.into_iter().map(|b| b.url).collect();
    let mut next_id = find_max_node_id(&target_doc) + 1;

    let mut added = 0usize;
    let mut skipped = 0usize;
    for item in source_items {
        if seen_urls.contains(&item.url) {
            skipped += 1;
            continue;
        }
        insert_bookmark_into_doc(
            &mut target_doc,
            &mut next_id,
            &item.folder,
            &item.name,
            &item.url,
        )?;
        seen_urls.insert(item.url);
        added += 1;
    }

    if added > 0 || !target_path.is_file() {
        save_bookmarks_doc(&target_path, &target_doc)?;
    }

    Ok(BookmarkMergeResult { added, skipped })
}

#[derive(Default)]
struct FolderNode<'a> {
    items: Vec<&'a BookmarkItem>,
    children: BTreeMap<String, FolderNode<'a>>,
}

fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn unescape_html(s: &str) -> String {
    s.replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

fn date_to_unix_secs(date_added: Option<&str>) -> Option<i64> {
    let raw = date_added?.trim();
    if raw.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(raw) {
        return Some(dt.timestamp());
    }
    if let Ok(n) = raw.parse::<i64>() {
        if n > 0 {
            return Some(n);
        }
    }
    None
}

fn render_folder_html(node: &FolderNode<'_>, indent: usize, out: &mut String) {
    let pad = "    ".repeat(indent);
    for item in &node.items {
        let href = escape_html(&item.url);
        let name = escape_html(if item.name.is_empty() {
            &item.url
        } else {
            &item.name
        });
        if let Some(secs) = date_to_unix_secs(item.date_added.as_deref()) {
            out.push_str(&format!(
                "{pad}<DT><A HREF=\"{href}\" ADD_DATE=\"{secs}\">{name}</A>\n"
            ));
        } else {
            out.push_str(&format!("{pad}<DT><A HREF=\"{href}\">{name}</A>\n"));
        }
    }
    for (folder_name, child) in &node.children {
        let esc_name = escape_html(folder_name);
        out.push_str(&format!("{pad}<DT><H3>{esc_name}</H3>\n"));
        out.push_str(&format!("{pad}<DL><p>\n"));
        render_folder_html(child, indent + 1, out);
        out.push_str(&format!("{pad}</DL><p>\n"));
    }
}

/// Export bookmarks into standard Netscape Bookmark HTML format (`NETSCAPE-Bookmark-file-1`).
pub fn export_bookmarks_netscape_html(items: &[BookmarkItem]) -> String {
    let mut root = FolderNode::default();
    for item in items {
        let segments: Vec<&str> = item
            .folder
            .split('/')
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect();
        let mut curr = &mut root;
        for seg in segments {
            curr = curr.children.entry(seg.to_string()).or_default();
        }
        curr.items.push(item);
    }

    let mut out = String::new();
    out.push_str("<!DOCTYPE NETSCAPE-Bookmark-file-1>\n");
    out.push_str("<!-- This is an automatically generated file by Avalokite. -->\n");
    out.push_str("<META HTTP-EQUIV=\"Content-Type\" CONTENT=\"text/html; charset=UTF-8\">\n");
    out.push_str("<TITLE>Bookmarks</TITLE>\n");
    out.push_str("<H1>Bookmarks</H1>\n");
    out.push_str("<DL><p>\n");
    render_folder_html(&root, 1, &mut out);
    out.push_str("</DL><p>\n");
    out
}

/// Parse standard Netscape Bookmark HTML into flattened `Vec<BookmarkItem>`.
pub fn import_bookmarks_netscape_html(html: &str) -> Vec<BookmarkItem> {
    let mut items = Vec::new();
    let mut folder_stack: Vec<Option<String>> = Vec::new();
    let mut pending_folder: Option<String> = None;
    let mut next_id = 1usize;

    let mut i = 0usize;
    let bytes = html.as_bytes();
    while i < bytes.len() {
        let Some(lt_rel) = html[i..].find('<') else {
            break;
        };
        let tag_start = i + lt_rel;
        let Some(gt_rel) = html[tag_start..].find('>') else {
            break;
        };
        let tag_end = tag_start + gt_rel;
        let tag_raw = html[tag_start + 1..tag_end].trim();
        let tag_upper = tag_raw.to_ascii_uppercase();

        if tag_upper.starts_with("H3") && is_tag_boundary(&tag_upper, 2) {
            if let Some((inner, after_close)) = read_until_close_tag(html, tag_end + 1, "H3") {
                let folder_name = unescape_html(inner.trim());
                if !folder_name.is_empty() {
                    pending_folder = Some(folder_name);
                }
                i = after_close;
                continue;
            }
        } else if tag_upper.starts_with("DL") && is_tag_boundary(&tag_upper, 2) {
            folder_stack.push(pending_folder.take());
        } else if tag_upper.starts_with("/DL") && is_tag_boundary(&tag_upper, 3) {
            folder_stack.pop();
        } else if tag_upper.starts_with('A') && is_tag_boundary(&tag_upper, 1) {
            let attrs = &tag_raw[1..];
            let href = extract_html_attr(attrs, "HREF").map(|s| unescape_html(&s));
            let add_date = extract_html_attr(attrs, "ADD_DATE").and_then(|s| {
                s.trim()
                    .parse::<i64>()
                    .ok()
                    .and_then(|secs| DateTime::<Utc>::from_timestamp(secs, 0))
                    .map(|dt| dt.to_rfc3339())
            });
            if let Some((inner, after_close)) = read_until_close_tag(html, tag_end + 1, "A") {
                if let Some(url) = href.filter(|u| !u.trim().is_empty()) {
                    let name = unescape_html(inner.trim());
                    let folder_parts: Vec<&str> = folder_stack
                        .iter()
                        .filter_map(|o| o.as_deref())
                        .collect();
                    let folder = if folder_parts.is_empty() {
                        "bookmark_bar".to_string()
                    } else {
                        folder_parts.join("/")
                    };
                    items.push(BookmarkItem {
                        id: next_id.to_string(),
                        folder,
                        name: if name.is_empty() { url.clone() } else { name },
                        url,
                        date_added: add_date,
                    });
                    next_id += 1;
                }
                i = after_close;
                continue;
            }
        }

        i = tag_end + 1;
    }

    items
}

fn is_tag_boundary(upper: &str, len: usize) -> bool {
    match upper.as_bytes().get(len) {
        None => true,
        Some(b) => b.is_ascii_whitespace() || *b == b'/',
    }
}

fn read_until_close_tag<'a>(
    html: &'a str,
    from: usize,
    tag_upper: &str,
) -> Option<(&'a str, usize)> {
    let needle = format!("</{tag_upper}");
    let slice = &html[from..];
    let upper = slice.to_ascii_uppercase();
    let rel = upper.find(&needle)?;
    let close_start = from + rel;
    let gt_rel = html[close_start..].find('>')?;
    Some((&html[from..close_start], close_start + gt_rel + 1))
}

fn extract_html_attr(attrs: &str, key_upper: &str) -> Option<String> {
    let bytes = attrs.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let name_start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'=' {
            i += 1;
        }
        let name = attrs[name_start..i].trim().to_ascii_uppercase();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let val = if bytes[i] == b'"' || bytes[i] == b'\'' {
            let quote = bytes[i];
            i += 1;
            let val_start = i;
            while i < bytes.len() && bytes[i] != quote {
                i += 1;
            }
            let v = &attrs[val_start..i];
            if i < bytes.len() {
                i += 1;
            }
            v
        } else {
            let val_start = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            &attrs[val_start..i]
        };
        if name == key_upper {
            return Some(val.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn bookmarks_crud_merge_and_netscape_html_roundtrip() {
        let dir_a = tempdir().unwrap();
        let dir_b = tempdir().unwrap();

        let b1 = add_bookmark(dir_a.path(), "Dev/Rust", "Rust Lang", "https://www.rust-lang.org/").unwrap();
        assert_eq!(b1.folder, "bookmark_bar/Dev/Rust");
        add_bookmark(dir_a.path(), "other", "Docs", "https://docs.rs/").unwrap();

        let list_a = read_bookmarks(dir_a.path()).unwrap();
        assert_eq!(list_a.len(), 2);

        // Dir B has one overlapping URL and one new URL
        add_bookmark(dir_b.path(), "Dev/Rust", "Rust Duplicate", "https://www.rust-lang.org/").unwrap();
        add_bookmark(dir_b.path(), "AI", "MCP Spec", "https://modelcontextprotocol.io/").unwrap();

        let merged = merge_bookmarks_from(dir_a.path(), dir_b.path()).unwrap();
        assert_eq!(merged, BookmarkMergeResult { added: 1, skipped: 1 });
        assert_eq!(read_bookmarks(dir_a.path()).unwrap().len(), 3);

        // Netscape HTML export/import roundtrip
        let items = read_bookmarks(dir_a.path()).unwrap();
        let html = export_bookmarks_netscape_html(&items);
        assert!(html.contains("NETSCAPE-Bookmark-file-1"));
        assert!(html.contains("https://modelcontextprotocol.io/"));
        let imported = import_bookmarks_netscape_html(&html);
        assert_eq!(imported.len(), 3);
        assert!(imported
            .iter()
            .any(|b| b.folder == "bookmark_bar/Dev/Rust" && b.url == "https://www.rust-lang.org/"));
        assert!(imported
            .iter()
            .any(|b| b.folder == "bookmark_bar/AI" && b.name == "MCP Spec"));

        // Delete by URL
        let removed = delete_bookmark_by_url(dir_a.path(), "https://docs.rs/").unwrap();
        assert_eq!(removed, 1);
        assert_eq!(read_bookmarks(dir_a.path()).unwrap().len(), 2);
    }
}
