//! Pumen (普门) Unified Command Bus & Loopback HTTP Server (`127.0.0.1`).
//!
//! Single command contract consumed by Tauri GUI, `avk` CLI, `avk-mcp`, and JS/Python SDKs.

pub use crate::gateway::is_allowed_ws_origin;

use crate::gateway::{handle_cdp_gateway_request, is_loopback_host_header};
use crate::AvalokiteRuntime;
use avk_cdp::AgentActOptions;
use avk_core::deconstruct::HomeSliceKind;
use avk_core::error::{AvkError, Result};
use avk_core::model::*;
use avk_core::prefs::ChromiumPrefsPatch;
use avk_core::pumen::{PermissionTier, PumenRequest, PumenResponse};
use avk_core::APP_VERSION;
use avk_win::WindowArrangeMode;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// Classify required permission tier for each Pumen command (enforced by MCP & optional remote gates).
pub fn required_tier(command: &str) -> PermissionTier {
    match command {
        "ping"
        | "avatar.list"
        | "avatar.get"
        | "runtime.states"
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
        | "cookie.list"
        | "cookie.export_netscape"
        | "bookmark.list"
        | "bookmark.export_html"
        | "history.list"
        | "extension.list"
        | "extension.inspect_dir"
        | "library.list"
        | "identity.verify"
        | "agent.dom_snapshot"
        | "storage.get"
        | "storage.cache_list"
        | "storage.indexeddb_list"
        | "prefs.get"
        | "home.deconstruct"
        | "network.export_har"
        | "page.pdf"
        | "page.wait_for"
        | "page.markdown"
        | "page.structured_data"
        | "page.webmcp_list"
        | "page.semantic_tree"
        | "page.state"
        | "fast.session_list"
        | "bidi.status"
        | "proxy.traffic"
        | "snapshot.list"
        | "snapshot.diff"
        | "snapshot.visual_diff"
        | "script.list"
        | "script.export"
        | "gateway.endpoints"
        | "system.doctor"
        | "system.env_keys"
        | "route.list"
        | "route.pending_list"
        | "protocol.status"
        | "schedule.list"
        | "journal.list"
        | "window.list"
        | "debug.procs"
        | "debug.metrics"
        | "debug.screenshot" => PermissionTier::ReadOnly,

        "debug.modules"
        | "debug.memory_map"
        | "debug.read_memory"
        | "debug.search_memory"
        | "debug.extract_strings"
        | "debug.cdp_raw"
        | "bidi.raw"
        | "debug.eval"
        | "debug.replace_page"
        | "protocol.register"
        | "protocol.unregister"
        | "avatar.delete"
        | "pack.import" => PermissionTier::FullAdmin,

        _ => PermissionTier::Manage,
    }
}

/// Execute any Pumen command against `AvalokiteRuntime` with permission checks.
pub async fn execute_pumen(
    rt: &Arc<AvalokiteRuntime>,
    req: PumenRequest,
    granted: PermissionTier,
) -> PumenResponse {
    Box::pin(execute_pumen_inner(rt, req, granted, true)).await
}

async fn execute_pumen_inner(
    rt: &Arc<AvalokiteRuntime>,
    req: PumenRequest,
    granted: PermissionTier,
    record: bool,
) -> PumenResponse {
    let needed = required_tier(&req.command);
    if granted < needed {
        return PumenResponse::err(format!(
            "permission denied: command '{}' requires {:?} (granted {:?})",
            req.command, needed, granted
        ));
    }

    let cmd = req.command;
    let params_for_record = if record {
        Some(req.params.clone())
    } else {
        None
    };

    match Box::pin(dispatch_inner(rt, &cmd, req.params, granted)).await {
        Ok(val) => {
            if let Some(ref rec_params) = params_for_record {
                rt.maybe_record_command(&cmd, rec_params).await;
            }
            PumenResponse::ok(val)
        }
        Err(e) => PumenResponse::err(e.to_string()),
    }
}

enum RouteErr {
    NotHandled,
    Err(AvkError),
}

impl From<AvkError> for RouteErr {
    fn from(e: AvkError) -> Self {
        Self::Err(e)
    }
}

impl From<serde_json::Error> for RouteErr {
    fn from(e: serde_json::Error) -> Self {
        Self::Err(AvkError::from(e))
    }
}

impl From<std::io::Error> for RouteErr {
    fn from(e: std::io::Error) -> Self {
        Self::Err(AvkError::from(e))
    }
}

fn p_str(p: &Value, key: &str) -> Result<String> {
    p.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| AvkError::InvalidArg(format!("missing string param '{key}'")))
}

fn p_avatar_id(p: &Value) -> Result<String> {
    p.get("avatar_id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            p.get("id")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
        })
        .map(|s| s.to_string())
        .ok_or_else(|| AvkError::InvalidArg("missing string param 'avatar_id' (or 'id')".into()))
}

fn p_snapshot_id(p: &Value) -> Result<String> {
    p.get("snapshot_id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            p.get("id")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
        })
        .map(|s| s.to_string())
        .ok_or_else(|| {
            AvkError::InvalidArg("missing string param 'snapshot_id' (or 'id')".into())
        })
}

async fn dispatch_inner(
    rt: &Arc<AvalokiteRuntime>,
    cmd: &str,
    p: Value,
    granted: PermissionTier,
) -> Result<Value> {
    match Box::pin(dispatch_core_and_takeover(rt, cmd, &p)).await {
        Ok(v) => return Ok(v),
        Err(RouteErr::Err(e)) => return Err(e),
        Err(RouteErr::NotHandled) => {}
    }
    match Box::pin(dispatch_live_state(rt, cmd, &p)).await {
        Ok(v) => return Ok(v),
        Err(RouteErr::Err(e)) => return Err(e),
        Err(RouteErr::NotHandled) => {}
    }
    match Box::pin(dispatch_proxy_and_debug(rt, cmd, &p)).await {
        Ok(v) => return Ok(v),
        Err(RouteErr::Err(e)) => return Err(e),
        Err(RouteErr::NotHandled) => {}
    }
    match Box::pin(dispatch_snapshots_and_routes(rt, cmd, &p)).await {
        Ok(v) => return Ok(v),
        Err(RouteErr::Err(e)) => return Err(e),
        Err(RouteErr::NotHandled) => {}
    }
    match Box::pin(dispatch_prefs_batch_and_pages(rt, cmd, &p)).await {
        Ok(v) => return Ok(v),
        Err(RouteErr::Err(e)) => return Err(e),
        Err(RouteErr::NotHandled) => {}
    }
    match Box::pin(dispatch_wave4_and_scripts(rt, cmd, &p, granted)).await {
        Ok(v) => return Ok(v),
        Err(RouteErr::Err(e)) => return Err(e),
        Err(RouteErr::NotHandled) => {}
    }
    match Box::pin(dispatch_route_a_and_bidi(rt, cmd, &p)).await {
        Ok(v) => return Ok(v),
        Err(RouteErr::Err(e)) => return Err(e),
        Err(RouteErr::NotHandled) => {}
    }
    Err(AvkError::NotFound(format!("unknown Pumen command: {cmd}")))
}

async fn dispatch_core_and_takeover(
    rt: &Arc<AvalokiteRuntime>,
    cmd: &str,
    p: &Value,
) -> std::result::Result<Value, RouteErr> {
    let str_arg = |key: &str| p_str(p, key);
    let avatar_id_arg = || p_avatar_id(p);

    match cmd {
        "ping" => Ok(json!({
            "app": "Avalokite",
            "name_zh": "观世音",
            "version": APP_VERSION,
            "data_root": rt.data_root,
            "kernels_dir": rt.kernels_dir,
            "hook_dll_available": rt.hook_dll_path.is_some(),
        })),

        // ─── Avatars & Presets ──────────────────────────────────────────
        "avatar.list" => Ok(json!({
            "avatars": rt.store.list_avatars()?,
            "states": rt.runtime_states().await
        })),
        "avatar.get" => Ok(serde_json::to_value(rt.store.get_avatar(&avatar_id_arg()?)?)?),
        "avatar.upsert" => {
            let profile: AvatarProfile = serde_json::from_value(
                p.get("profile").cloned().unwrap_or(p.clone()),
            )?;
            let saved = rt.store.upsert_avatar(profile)?;
            rt.sync_live_access_config(
                &saved.id,
                saved.access.idle_timeout_secs,
                saved.access.cdp_gateway_enabled,
            )
            .await;
            let _ = rt.store.append_journal(
                "upsert",
                Some(&saved.id),
                &format!("保存化身「{}」", saved.name),
                "",
            );
            Ok(serde_json::to_value(saved)?)
        }
        "avatar.delete" => {
            let id = avatar_id_arg()?;
            let del_dir = p.get("delete_data_dir").and_then(|v| v.as_bool()).unwrap_or(true);
            rt.delete_avatar(&id, del_dir).await?;
            Ok(json!({ "deleted": id }))
        }
        "avatar.clone" => {
            let id = avatar_id_arg()?;
            let name = p.get("name").and_then(|v| v.as_str()).map(|s| s.to_string());
            let copy_files = p.get("copy_home_files").and_then(|v| v.as_bool()).unwrap_or(true);
            Ok(serde_json::to_value(rt.clone_avatar(&id, name, copy_files)?)?)
        }
        "avatar.batch_create" => {
            let prefix = str_arg("prefix")?;
            let count = p.get("count").and_then(|v| v.as_u64()).unwrap_or(2) as usize;
            let preset: PresetKind = p
                .get("preset")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or(PresetKind::BareChromium);
            let dojo = p.get("dojo").and_then(|v| v.as_str()).map(|s| s.to_string());
            Ok(serde_json::to_value(rt.batch_create(&prefix, count, preset, dojo)?)?)
        }
        "avatar.swap_components" => {
            let target_id = str_arg("target_id")?;
            let source_id = str_arg("source_id")?;
            let components: Vec<ComponentKind> = serde_json::from_value(
                p.get("components").cloned().unwrap_or(json!([])),
            )?;
            Ok(serde_json::to_value(
                rt.swap_avatar_components(&target_id, &source_id, &components)?,
            )?)
        }
        "avatar.launch" => Ok(serde_json::to_value(
            Box::pin(rt.launch_avatar(&avatar_id_arg()?)).await?,
        )?),
        "avatar.stop" => {
            let id = avatar_id_arg()?;
            let ephemeral_recycled = rt.stop_avatar(&id).await?;
            Ok(json!({ "stopped": id, "ephemeral_recycled": ephemeral_recycled }))
        }
        "avatar.stop_all" => Ok(json!({ "stopped_count": rt.stop_all_avatars().await })),
        "runtime.states" => Ok(serde_json::to_value(rt.runtime_states().await)?),

        "preset.list" => Ok(serde_json::to_value(rt.presets())?),
        "preset.create" => {
            let name = str_arg("name")?;
            let preset: PresetKind = serde_json::from_value(
                p.get("preset")
                    .cloned()
                    .ok_or_else(|| AvkError::InvalidArg("missing preset".into()))?,
            )?;
            Ok(serde_json::to_value(rt.create_from_preset(&name, preset)?)?)
        }

        // ─── Kernels & Takeover ─────────────────────────────────────────
        "kernel.list" => Ok(serde_json::to_value(rt.list_all_kernels()?)?),
        "kernel.matrix" => Ok(serde_json::to_value(rt.capability_matrix_all())?),
        "kernel.install_hint" => {
            let target = p.get("target").and_then(|v| v.as_str()).unwrap_or("all");
            Ok(json!({ "command": rt.playwright_install_command(target) }))
        }
        "kernel.install_start" => {
            let target = p.get("target").and_then(|v| v.as_str()).unwrap_or("chromium");
            let proxy_url = p
                .get("proxy_url")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            Ok(rt.start_kernel_install(target, proxy_url).await?)
        }
        "kernel.install_status" => {
            let task_id = p.get("task_id").and_then(|v| v.as_str());
            let tasks = rt.kernel_install_status(task_id).await;
            Ok(json!({ "tasks": tasks }))
        }
        "kernel.register" => {
            let rec: KernelRecord = serde_json::from_value(p.clone())?;
            Ok(serde_json::to_value(rt.store.upsert_kernel(rec)?)?)
        }
        "recipe.list" => Ok(serde_json::to_value(rt.list_recipes()?)?),
        "recipe.upsert" => {
            let rec: AdapterRecipe = serde_json::from_value(
                p.get("recipe").cloned().unwrap_or_else(|| p.clone()),
            )?;
            Ok(serde_json::to_value(rt.upsert_recipe(rec)?)?)
        }
        "recipe.delete" => {
            let id = str_arg("id")?;
            rt.delete_recipe(&id)?;
            Ok(json!({ "ok": true, "deleted": id }))
        }
        "recipe.mobile_ua_presets" => Ok(serde_json::to_value(rt.mobile_ua_presets())?),
        "takeover.inspect" => Ok(serde_json::to_value(
            rt.inspect_external_profile(&str_arg("dir")?)?,
        )?),
        "takeover.discover_profiles" => Ok(serde_json::to_value(
            rt.discover_external_profiles(),
        )?),
        "takeover.probe_binary" => Ok(serde_json::to_value(
            rt.probe_browser_binary(&str_arg("path")?)?,
        )?),
        "takeover.live_probe" => {
            let exe = str_arg("executable_path")?;
            let isolate = p.get("isolate_env_dirs").and_then(|v| v.as_bool());
            Ok(Box::pin(rt.live_probe_browser(&exe, isolate)).await?)
        }
        "takeover.create" => {
            let name = str_arg("name")?;
            let exe = str_arg("executable_path")?;
            let recipe_id = str_arg("recipe_id")?;
            let src_dir = p
                .get("source_profile_dir")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let comps: Vec<ComponentKind> = p
                .get("copy_components")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default();
            let mobile = p
                .get("mobile_emulation")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            Ok(serde_json::to_value(rt.takeover_browser(
                &name, &exe, &recipe_id, src_dir, &comps, mobile,
            )?)?)
        }
        _ => Err(RouteErr::NotHandled),
    }
}

async fn dispatch_live_state(
    rt: &Arc<AvalokiteRuntime>,
    cmd: &str,
    p: &Value,
) -> std::result::Result<Value, RouteErr> {
    let str_arg = |key: &str| p_str(p, key);
    let avatar_id_arg = || p_avatar_id(p);

    match cmd {
        // ─── Live Browser State Editing ─────────────────────────────────
        "tab.list" => Ok(serde_json::to_value(rt.list_tabs(&avatar_id_arg()?).await?)?),
        "tab.open" => Ok(serde_json::to_value(
            rt.open_tab(&avatar_id_arg()?, &str_arg("url")?).await?,
        )?),
        "tab.close" => Ok(json!({
            "result": rt.close_tab(&avatar_id_arg()?, &str_arg("tab_id")?).await?
        })),
        "tab.navigate" => Ok(rt
            .navigate_tab(
                &avatar_id_arg()?,
                p.get("tab_id").and_then(|v| v.as_str()),
                &str_arg("url")?,
            )
            .await?),
        "cookie.list" => Ok(serde_json::to_value(rt.get_cookies(&avatar_id_arg()?).await?)?),
        "cookie.set" => {
            let id = avatar_id_arg()?;
            let cookies: Vec<Value> = if let Some(arr) = p.get("cookies").and_then(|v| v.as_array())
            {
                arr.clone()
            } else if let Some(single) = p.get("cookie") {
                vec![single.clone()]
            } else {
                return Err(RouteErr::Err(AvkError::InvalidArg(
                    "missing cookie or cookies".into(),
                )));
            };
            let n = rt.set_cookies(&id, cookies).await?;
            Ok(json!({ "injected": n }))
        }
        "cookie.delete" => {
            rt.delete_cookie(
                &avatar_id_arg()?,
                &str_arg("name")?,
                p.get("domain").and_then(|v| v.as_str()),
                p.get("url").and_then(|v| v.as_str()),
            )
            .await?;
            Ok(json!({ "ok": true }))
        }
        "cookie.export_netscape" => {
            let (text, count) = rt.export_cookies_netscape(&avatar_id_arg()?).await?;
            Ok(json!({ "text": text, "count": count }))
        }
        "cookie.import_netscape" => {
            let (parsed, injected) = rt
                .import_cookies_netscape(&avatar_id_arg()?, &str_arg("text")?)
                .await?;
            Ok(json!({ "parsed": parsed, "injected": injected }))
        }
        "bookmark.list" => Ok(serde_json::to_value(rt.list_bookmarks(&avatar_id_arg()?)?)?),
        "bookmark.add" => {
            let id = avatar_id_arg()?;
            let folder = p
                .get("folder")
                .and_then(|v| v.as_str())
                .unwrap_or("bookmark_bar");
            let name = str_arg("name")?;
            let url = str_arg("url")?;
            Ok(serde_json::to_value(
                rt.add_bookmark_item(&id, folder, &name, &url)?,
            )?)
        }
        "bookmark.delete" => {
            let removed = rt.delete_bookmark_item(&avatar_id_arg()?, &str_arg("url")?)?;
            Ok(json!({ "removed": removed }))
        }
        "bookmark.merge" => Ok(serde_json::to_value(
            rt.merge_bookmarks(&avatar_id_arg()?, &str_arg("source_dir")?)?,
        )?),
        "bookmark.export_html" => {
            let (html, count) = rt.export_bookmarks_html(&avatar_id_arg()?)?;
            Ok(json!({ "html": html, "count": count }))
        }
        "bookmark.import_html" => Ok(serde_json::to_value(
            rt.import_bookmarks_html(&avatar_id_arg()?, &str_arg("html")?)?,
        )?),
        "history.list" => {
            let id = avatar_id_arg()?;
            let query = p.get("query").and_then(|v| v.as_str());
            let limit = p.get("limit").and_then(|v| v.as_u64()).unwrap_or(200) as usize;
            Ok(serde_json::to_value(rt.list_history(&id, query, limit)?)?)
        }
        "extension.list" => Ok(serde_json::to_value(rt.list_extensions(&avatar_id_arg()?)?)?),
        "extension.inspect_dir" => Ok(serde_json::to_value(
            rt.inspect_extension(&str_arg("dir")?),
        )?),
        "extension.install_archive" => {
            let avatar_id = avatar_id_arg()?;
            let archive_path = str_arg("archive_path")?;
            let (extension, extension_dirs) =
                rt.install_extension_archive(&avatar_id, &archive_path)?;
            Ok(json!({
                "extension": extension,
                "extension_dirs": extension_dirs
            }))
        }
        "library.list" => {
            let kind = p.get("kind").and_then(|v| v.as_str());
            Ok(serde_json::to_value(
                rt.store.list_component_templates(kind)?,
            )?)
        }
        "library.upsert" => {
            let tpl: ComponentTemplate =
                serde_json::from_value(p.get("template").cloned().unwrap_or(p.clone()))?;
            Ok(serde_json::to_value(
                rt.store.upsert_component_template(tpl)?,
            )?)
        }
        "library.delete" => {
            rt.store.delete_component_template(&str_arg("id")?)?;
            Ok(json!({ "ok": true }))
        }
        "library.apply" => {
            let avatar_id = avatar_id_arg()?;
            let template_id = str_arg("template_id")?;
            Ok(serde_json::to_value(
                rt.apply_library_template(&avatar_id, &template_id).await?,
            )?)
        }
        "identity.verify" => Ok(serde_json::to_value(
            rt.verify_avatar_identity(
                &avatar_id_arg()?,
                p.get("tab_id").and_then(|v| v.as_str()),
            )
            .await?,
        )?),
        "cache.clear" => {
            rt.clear_cache(&avatar_id_arg()?).await?;
            Ok(json!({ "ok": true }))
        }
        "storage.get" => Ok(serde_json::to_value(
            rt.get_storage(&avatar_id_arg()?, p.get("tab_id").and_then(|v| v.as_str()))
                .await?,
        )?),
        "storage.set" => {
            rt.set_storage(
                &avatar_id_arg()?,
                p.get("tab_id").and_then(|v| v.as_str()),
                p.get("kind").and_then(|v| v.as_str()).unwrap_or("local"),
                &str_arg("key")?,
                &str_arg("value")?,
            )
            .await?;
            Ok(json!({ "ok": true }))
        }
        "storage.clear_browsing_data" => {
            let avatar_id = avatar_id_arg()?;
            let tab_id = p.get("tab_id").and_then(|v| v.as_str());
            let clear_cookies = p
                .get("clear_cookies")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let clear_cache = p
                .get("clear_cache")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let clear_storage = p
                .get("clear_storage")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let origin = p.get("origin").and_then(|v| v.as_str());
            Ok(rt
                .clear_browsing_data(
                    &avatar_id,
                    tab_id,
                    clear_cookies,
                    clear_cache,
                    clear_storage,
                    origin,
                )
                .await?)
        }
        _ => Err(RouteErr::NotHandled),
    }
}

async fn dispatch_proxy_and_debug(
    rt: &Arc<AvalokiteRuntime>,
    cmd: &str,
    p: &Value,
) -> std::result::Result<Value, RouteErr> {
    let str_arg = |key: &str| p_str(p, key);
    let avatar_id_arg = || p_avatar_id(p);

    match cmd {
        // ─── Proxy & Rewrite Rules ──────────────────────────────────────
        "proxy.seclusion" => {
            let offline = p.get("offline").and_then(|v| v.as_bool()).unwrap_or(false);
            rt.set_seclusion(&avatar_id_arg()?, offline).await?;
            Ok(json!({ "offline": offline }))
        }
        "proxy.rules_set" => {
            let rules: Vec<RewriteRule> = serde_json::from_value(
                p.get("rules").cloned().unwrap_or(json!([])),
            )?;
            rt.update_rewrite_rules(&avatar_id_arg()?, rules).await?;
            Ok(json!({ "ok": true }))
        }
        "proxy.traffic" => {
            let limit = p.get("limit").and_then(|v| v.as_u64()).unwrap_or(50) as usize;
            Ok(serde_json::to_value(
                rt.proxy_traffic(&avatar_id_arg()?, limit).await?,
            )?)
        }

        // ─── Agent & Geek Debugging ─────────────────────────────────────
        "debug.screenshot" => {
            let fmt = p.get("format").and_then(|v| v.as_str()).unwrap_or("png");
            let quality = p
                .get("quality")
                .and_then(|v| v.as_u64())
                .map(|v| v.clamp(1, 100) as u8);
            let full = p.get("full_page").and_then(|v| v.as_bool()).unwrap_or(false);
            let auto_jpeg_fallback = p
                .get("auto_jpeg_fallback")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let shot = rt
                .screenshot_opts(
                    &avatar_id_arg()?,
                    p.get("tab_id").and_then(|v| v.as_str()),
                    fmt,
                    quality,
                    full,
                    auto_jpeg_fallback,
                )
                .await?;
            Ok(json!({
                "format": shot.format,
                "base64": shot.base64,
                "byte_len": shot.byte_len,
                "fallback_used": shot.fallback_used,
                "width_hint": shot.width_hint,
                "height_hint": shot.height_hint
            }))
        }
        "agent.click" => {
            let x = p.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let y = p.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let btn = p.get("button").and_then(|v| v.as_str()).unwrap_or("left");
            rt.agent_click(
                &avatar_id_arg()?,
                p.get("tab_id").and_then(|v| v.as_str()),
                x,
                y,
                btn,
            )
            .await?;
            Ok(json!({ "ok": true }))
        }
        "agent.type" => {
            rt.agent_type(
                &avatar_id_arg()?,
                p.get("tab_id").and_then(|v| v.as_str()),
                &str_arg("text")?,
            )
            .await?;
            Ok(json!({ "ok": true }))
        }
        "agent.key" => {
            rt.agent_key(
                &avatar_id_arg()?,
                p.get("tab_id").and_then(|v| v.as_str()),
                &str_arg("key")?,
            )
            .await?;
            Ok(json!({ "ok": true }))
        }
        "agent.dom_snapshot" => {
            let max_nodes = p.get("max_nodes").and_then(|v| v.as_u64()).unwrap_or(120) as usize;
            Ok(serde_json::to_value(
                rt.agent_dom_snapshot(
                    &avatar_id_arg()?,
                    p.get("tab_id").and_then(|v| v.as_str()),
                    max_nodes,
                )
                .await?,
            )?)
        }
        "agent.act" => {
            let avatar_id = avatar_id_arg()?;
            let tab_id = p.get("tab_id").and_then(|v| v.as_str());
            let action = str_arg("action")?;
            let act_low = action.trim().to_ascii_lowercase();
            let target = p.get("target").and_then(|v| v.as_str()).unwrap_or("");
            if target.trim().is_empty()
                && !matches!(act_low.as_str(), "back" | "forward" | "reload" | "press")
            {
                return Err(RouteErr::Err(AvkError::InvalidArg(
                    "missing string param 'target'".into(),
                )));
            }
            let text = p.get("text").and_then(|v| v.as_str());
            let files: Vec<String> = p
                .get("files")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default();
            let opts = AgentActOptions {
                smooth: p.get("smooth").and_then(|v| v.as_bool()).unwrap_or(false),
                timeout_ms: p.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(0),
                wait_actionable: p
                    .get("wait_actionable")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                value: p
                    .get("value")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string()),
                files,
            };
            Ok(rt
                .agent_act_ex(&avatar_id, tab_id, target, &action, text, &opts)
                .await?)
        }
        "debug.eval" => Ok(rt
            .eval_js(
                &avatar_id_arg()?,
                p.get("tab_id").and_then(|v| v.as_str()),
                &str_arg("expression")?,
            )
            .await
            .map(|val| json!({ "value": val }))?),
        "debug.cdp_raw" => Ok(rt
            .cdp_raw(
                &avatar_id_arg()?,
                p.get("tab_id").and_then(|v| v.as_str()),
                &str_arg("method")?,
                p.get("params").cloned().unwrap_or(json!({})),
            )
            .await?),
        "debug.replace_page" => {
            rt.replace_page(
                &avatar_id_arg()?,
                p.get("tab_id").and_then(|v| v.as_str()),
                &str_arg("html")?,
            )
            .await?;
            Ok(json!({ "ok": true }))
        }
        "debug.procs" => Ok(serde_json::to_value(rt.process_tree(&avatar_id_arg()?).await?)?),
        "debug.suspend" => Ok(json!({
            "suspended_processes": rt.suspend_avatar(&avatar_id_arg()?).await?
        })),
        "debug.resume" => Ok(json!({
            "resumed_processes": rt.resume_avatar(&avatar_id_arg()?).await?
        })),
        "debug.modules" => Ok(serde_json::to_value(
            rt.inspect_modules(
                &avatar_id_arg()?,
                p.get("pid").and_then(|v| v.as_u64()).map(|v| v as u32),
            )
            .await?,
        )?),
        "debug.memory_map" => {
            let limit = p.get("limit").and_then(|v| v.as_u64()).unwrap_or(64) as usize;
            Ok(serde_json::to_value(
                rt.inspect_memory_map(
                    &avatar_id_arg()?,
                    p.get("pid").and_then(|v| v.as_u64()).map(|v| v as u32),
                    limit,
                )
                .await?,
            )?)
        }
        "debug.read_memory" => {
            let addr_val = p
                .get("address")
                .ok_or_else(|| AvkError::InvalidArg("missing address".into()))?;
            let addr = if let Some(n) = addr_val.as_u64() {
                n
            } else if let Some(s) = addr_val.as_str() {
                u64::from_str_radix(s.trim_start_matches("0x").trim_start_matches("0X"), 16)
                    .map_err(|_| AvkError::InvalidArg("invalid hex address".into()))?
            } else {
                return Err(RouteErr::Err(AvkError::InvalidArg(
                    "invalid address type".into(),
                )));
            };
            let size = p.get("size").and_then(|v| v.as_u64()).unwrap_or(256) as usize;
            Ok(serde_json::to_value(
                rt.read_memory(
                    &avatar_id_arg()?,
                    p.get("pid").and_then(|v| v.as_u64()).map(|v| v as u32),
                    addr,
                    size,
                )
                .await?,
            )?)
        }
        "debug.search_memory" => {
            let hex_mode = p.get("hex_mode").and_then(|v| v.as_bool()).unwrap_or(false);
            let max_matches = p
                .get("max_matches")
                .and_then(|v| v.as_u64())
                .unwrap_or(32) as usize;
            Ok(serde_json::to_value(
                rt.search_memory(
                    &avatar_id_arg()?,
                    p.get("pid").and_then(|v| v.as_u64()).map(|v| v as u32),
                    &str_arg("query")?,
                    hex_mode,
                    max_matches,
                )
                .await?,
            )?)
        }
        _ => Err(RouteErr::NotHandled),
    }
}

async fn dispatch_snapshots_and_routes(
    rt: &Arc<AvalokiteRuntime>,
    cmd: &str,
    p: &Value,
) -> std::result::Result<Value, RouteErr> {
    let str_arg = |key: &str| p_str(p, key);
    let avatar_id_arg = || p_avatar_id(p);
    let snapshot_id_arg = || p_snapshot_id(p);

    match cmd {
        // ─── Snapshots (Freeze / Thaw) & Fajuan Pack ────────────────────
        "snapshot.freeze" => {
            let id = avatar_id_arg()?;
            let name = p
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("快速冻结快照");
            let inc = p
                .get("include_files")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let notes = p.get("notes").and_then(|v| v.as_str()).unwrap_or("");
            Ok(serde_json::to_value(
                rt.freeze_snapshot(&id, name, inc, notes).await?,
            )?)
        }
        "snapshot.list" => Ok(serde_json::to_value(
            rt.store.list_snapshots(
                p.get("avatar_id")
                    .or_else(|| p.get("id"))
                    .and_then(|v| v.as_str()),
            )?,
        )?),
        "snapshot.restore" => Ok(rt.restore_snapshot(&snapshot_id_arg()?).await?),
        "snapshot.delete" => {
            rt.delete_snapshot(&snapshot_id_arg()?)?;
            Ok(json!({ "ok": true }))
        }
        "snapshot.diff" => Ok(serde_json::to_value(
            rt.diff_snapshots_by_id(&str_arg("snapshot_a")?, &str_arg("snapshot_b")?)?,
        )?),
        "snapshot.hot_freeze" => {
            let id = avatar_id_arg()?;
            let name = p
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("热冻结快照");
            let inc = p
                .get("include_files")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            Ok(rt.hot_freeze_avatar(&id, name, inc).await?)
        }
        "snapshot.hot_thaw" => {
            let id = avatar_id_arg()?;
            let snap_id = p.get("snapshot_id").and_then(|v| v.as_str());
            Ok(rt.hot_thaw_avatar(&id, snap_id).await?)
        }
        "pack.export" => {
            let id = avatar_id_arg()?;
            let out_path = str_arg("out_path")?;
            let comps: Vec<ComponentKind> = p
                .get("components")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default();
            let inc = p
                .get("include_home_files")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let pw = p
                .get("password")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            Ok(serde_json::to_value(
                rt.export_pack(&id, comps, inc, pw, &out_path).await?,
            )?)
        }
        "pack.import" => {
            let pack_path = str_arg("pack_path")?;
            let pw = p
                .get("password")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let into = p
                .get("into_avatar_id")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            Ok(rt.import_pack(&pack_path, pw, into).await?)
        }

        // ─── Protocol & Link Dispatcher ─────────────────────────────────
        "route.list" => Ok(serde_json::to_value(rt.store.list_protocol_routes()?)?),
        "route.upsert" => {
            let rule: ProtocolRouteRule = serde_json::from_value(p.clone())?;
            Ok(serde_json::to_value(rt.store.upsert_protocol_route(rule)?)?)
        }
        "route.delete" => {
            rt.store.delete_protocol_route(&str_arg("id")?)?;
            Ok(json!({ "ok": true }))
        }
        "route.dispatch" => Ok(Box::pin(rt.dispatch_url(
            &str_arg("url")?,
            p.get("avatar_id").and_then(|v| v.as_str()),
        ))
        .await?),
        "route.pending_list" => Ok(serde_json::to_value(rt.list_pending_links().await?)?),
        "route.resolve_pending" => {
            let pending_id = str_arg("pending_id")?;
            let avatar_id = p.get("avatar_id").and_then(|v| v.as_str());
            let remember = p
                .get("remember_host_rule")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let dismiss = p.get("dismiss").and_then(|v| v.as_bool()).unwrap_or(false);
            Ok(Box::pin(rt.resolve_pending_link(&pending_id, avatar_id, remember, dismiss)).await?)
        }
        "protocol.status" => Ok(serde_json::to_value(
            rt.protocol_status(&str_arg("scheme")?),
        )?),
        "protocol.register" => {
            let scheme = str_arg("scheme")?;
            let cli_exe = p
                .get("cli_path")
                .and_then(|v| v.as_str())
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    std::env::current_exe()
                        .ok()
                        .and_then(|e| e.parent().map(|d| d.join("avk.exe")))
                        .unwrap_or_else(|| PathBuf::from("avk.exe"))
                });
            Ok(serde_json::to_value(rt.protocol_register(&scheme, &cli_exe)?)?)
        }
        "protocol.unregister" => {
            rt.protocol_unregister(&str_arg("scheme")?)?;
            Ok(json!({ "ok": true }))
        }

        // ─── Windows, Schedules, Journal ────────────────────────────────
        "window.list" => Ok(serde_json::to_value(rt.list_windows().await?)?),
        "window.arrange" => {
            let mode: WindowArrangeMode = serde_json::from_value(
                p.get("mode").cloned().unwrap_or(json!("tile")),
            )?;
            let ids: Option<Vec<String>> = p
                .get("avatar_ids")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok());
            Ok(json!({ "arranged": rt.arrange_avatar_windows(ids, mode).await? }))
        }
        "schedule.list" => Ok(serde_json::to_value(rt.store.list_schedules()?)?),
        "schedule.upsert" => {
            let rule: ScheduleRule = serde_json::from_value(p.clone())?;
            Ok(serde_json::to_value(rt.store.upsert_schedule(rule)?)?)
        }
        "schedule.delete" => {
            rt.store.delete_schedule(&str_arg("id")?)?;
            Ok(json!({ "ok": true }))
        }
        "journal.list" => {
            let limit = p.get("limit").and_then(|v| v.as_u64()).unwrap_or(100) as usize;
            Ok(serde_json::to_value(rt.store.list_journal(limit)?)?)
        }
        _ => Err(RouteErr::NotHandled),
    }
}

async fn dispatch_prefs_batch_and_pages(
    rt: &Arc<AvalokiteRuntime>,
    cmd: &str,
    p: &Value,
) -> std::result::Result<Value, RouteErr> {
    let str_arg = |key: &str| p_str(p, key);
    let avatar_id_arg = || p_avatar_id(p);

    match cmd {
        // ─── Offline Preferences Surgery & Home Deconstruction / Transplant ─
        "prefs.get" => {
            let avatar_id = avatar_id_arg()?;
            if let Some(dot_path) = p
                .get("dot_path")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let val = rt.get_pref_path(&avatar_id, dot_path)?;
                Ok(json!({
                    "avatar_id": avatar_id,
                    "dot_path": dot_path,
                    "exists": val.is_some(),
                    "value": val
                }))
            } else {
                Ok(serde_json::to_value(rt.get_prefs(&avatar_id)?)?)
            }
        }
        "prefs.set" => {
            let avatar_id = avatar_id_arg()?;
            let patch: ChromiumPrefsPatch =
                serde_json::from_value(p.get("patch").cloned().unwrap_or_else(|| p.clone()))?;
            Ok(serde_json::to_value(rt.set_prefs(&avatar_id, &patch)?)?)
        }
        "home.deconstruct" => {
            let avatar_id = p
                .get("avatar_id")
                .or_else(|| p.get("id"))
                .and_then(|v| v.as_str());
            let source_dir = p.get("source_dir").and_then(|v| v.as_str());
            Ok(serde_json::to_value(
                rt.deconstruct_home(avatar_id, source_dir)?,
            )?)
        }
        "home.transplant" => {
            let source_avatar_id = p.get("source_avatar_id").and_then(|v| v.as_str());
            let source_dir = p.get("source_dir").and_then(|v| v.as_str());
            let target_avatar_id = str_arg("target_avatar_id")?;
            let slices: Vec<HomeSliceKind> = serde_json::from_value(
                p.get("slices")
                    .cloned()
                    .ok_or_else(|| AvkError::InvalidArg("missing array param 'slices'".into()))?,
            )?;
            let force = p.get("force").and_then(|v| v.as_bool()).unwrap_or(false);
            let (report, warning) = rt
                .transplant_home(source_avatar_id, source_dir, &target_avatar_id, &slices, force)
                .await?;
            let mut val = serde_json::to_value(&report)?;
            if let (Some(warn), Some(obj)) = (warning, val.as_object_mut()) {
                obj.insert("warning".into(), json!(warn));
            }
            Ok(val)
        }

        // ─── Batch Avatar Operations ────────────────────────────────────
        "avatar.batch_clone" => {
            let source_avatar_id = p
                .get("source_avatar_id")
                .or_else(|| p.get("avatar_id"))
                .or_else(|| p.get("id"))
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    AvkError::InvalidArg("missing string param 'source_avatar_id'".into())
                })?;
            let count = p.get("count").and_then(|v| v.as_u64()).unwrap_or(1) as usize;
            let name_prefix = p
                .get("name_prefix")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let copy_data = p
                .get("copy_data")
                .or_else(|| p.get("copy_home_files"))
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            Ok(serde_json::to_value(rt.batch_clone_avatar(
                source_avatar_id,
                count,
                name_prefix,
                copy_data,
            )?)?)
        }
        "avatar.batch_launch" => {
            let avatar_ids: Vec<String> = serde_json::from_value(
                p.get("avatar_ids")
                    .cloned()
                    .ok_or_else(|| AvkError::InvalidArg("missing array param 'avatar_ids'".into()))?,
            )?;
            Ok(Box::pin(rt.batch_launch_avatars(&avatar_ids)).await)
        }
        "avatar.batch_stop" => {
            let avatar_ids: Vec<String> = serde_json::from_value(
                p.get("avatar_ids")
                    .cloned()
                    .ok_or_else(|| AvkError::InvalidArg("missing array param 'avatar_ids'".into()))?,
            )?;
            Ok(rt.batch_stop_avatars(&avatar_ids).await)
        }
        "avatar.batch_apply_library" => {
            let avatar_ids: Vec<String> = serde_json::from_value(
                p.get("avatar_ids")
                    .cloned()
                    .ok_or_else(|| AvkError::InvalidArg("missing array param 'avatar_ids'".into()))?,
            )?;
            let template_id = str_arg("template_id")?;
            Ok(rt.batch_apply_library(&avatar_ids, &template_id).await)
        }

        // ─── Live Cache Storage, IndexedDB, HAR & Page Super-Controls ───
        "storage.cache_list" => {
            let avatar_id = avatar_id_arg()?;
            let tab_id = p.get("tab_id").and_then(|v| v.as_str());
            let origin = p.get("origin").and_then(|v| v.as_str()).unwrap_or("");
            Ok(serde_json::to_value(
                rt.list_cache_storages(&avatar_id, tab_id, origin).await?,
            )?)
        }
        "storage.cache_put" => {
            let avatar_id = avatar_id_arg()?;
            let tab_id = p.get("tab_id").and_then(|v| v.as_str());
            let cache_name = str_arg("cache_name")?;
            let url = str_arg("url")?;
            let status = p.get("status").and_then(|v| v.as_u64()).unwrap_or(200) as u16;
            let content_type = p
                .get("content_type")
                .and_then(|v| v.as_str())
                .unwrap_or("text/plain; charset=utf-8");
            let body = str_arg("body")?;
            Ok(rt
                .put_cache_entry(
                    &avatar_id,
                    tab_id,
                    &cache_name,
                    &url,
                    status,
                    content_type,
                    &body,
                )
                .await?)
        }
        "storage.cache_delete" => {
            let avatar_id = avatar_id_arg()?;
            let tab_id = p.get("tab_id").and_then(|v| v.as_str());
            let cache_name = str_arg("cache_name")?;
            let url = str_arg("url")?;
            let deleted = rt
                .delete_cache_entry(&avatar_id, tab_id, &cache_name, &url)
                .await?;
            Ok(json!({
                "deleted": deleted,
                "cache_name": cache_name,
                "url": url
            }))
        }
        "storage.indexeddb_list" => {
            let avatar_id = avatar_id_arg()?;
            let tab_id = p.get("tab_id").and_then(|v| v.as_str());
            let origin = p.get("origin").and_then(|v| v.as_str()).unwrap_or("");
            Ok(serde_json::to_value(
                rt.list_indexed_db(&avatar_id, tab_id, origin).await?,
            )?)
        }
        "network.export_har" => {
            let avatar_id = avatar_id_arg()?;
            let tab_id = p.get("tab_id").and_then(|v| v.as_str());
            Ok(rt.export_har(&avatar_id, tab_id).await?)
        }
        "page.pdf" => {
            let avatar_id = avatar_id_arg()?;
            let tab_id = p.get("tab_id").and_then(|v| v.as_str());
            let landscape = p
                .get("landscape")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let print_background = p
                .get("print_background")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let (pdf_base64, byte_len) = rt
                .print_pdf(&avatar_id, tab_id, landscape, print_background)
                .await?;
            Ok(json!({
                "pdf_base64": pdf_base64,
                "byte_len": byte_len
            }))
        }
        "page.wait_for" => {
            let avatar_id = avatar_id_arg()?;
            let tab_id = p.get("tab_id").and_then(|v| v.as_str());
            let wait_until = p.get("wait_until").and_then(|v| v.as_str());
            let selector = p.get("selector").and_then(|v| v.as_str());
            let text = p.get("text").and_then(|v| v.as_str());
            let url_contains = p.get("url_contains").and_then(|v| v.as_str());
            let wait_script = p.get("wait_script").and_then(|v| v.as_str());
            let timeout_ms = p.get("timeout_ms").and_then(|v| v.as_u64()).unwrap_or(5000);
            Ok(rt
                .wait_for_advanced(
                    &avatar_id,
                    tab_id,
                    wait_until,
                    selector,
                    text,
                    url_contains,
                    wait_script,
                    timeout_ms,
                )
                .await?)
        }
        "page.scroll" => {
            let avatar_id = avatar_id_arg()?;
            let tab_id = p.get("tab_id").and_then(|v| v.as_str());
            let x = p.get("x").and_then(|v| v.as_f64());
            let y = p.get("y").and_then(|v| v.as_f64());
            let delta_x = p.get("delta_x").and_then(|v| v.as_f64());
            let delta_y = p.get("delta_y").and_then(|v| v.as_f64());
            let selector = p.get("selector").and_then(|v| v.as_str());
            Ok(rt
                .scroll_page(&avatar_id, tab_id, x, y, delta_x, delta_y, selector)
                .await?)
        }
        "page.emulate_media" => {
            let avatar_id = avatar_id_arg()?;
            let tab_id = p.get("tab_id").and_then(|v| v.as_str());
            let media = p.get("media").and_then(|v| v.as_str());
            let color_scheme = p.get("color_scheme").and_then(|v| v.as_str());
            let reduced_motion = p.get("reduced_motion").and_then(|v| v.as_str());
            rt.emulate_media(&avatar_id, tab_id, media, color_scheme, reduced_motion)
                .await?;
            Ok(json!({
                "ok": true,
                "avatar_id": avatar_id,
                "media": media,
                "color_scheme": color_scheme,
                "reduced_motion": reduced_motion
            }))
        }
        "page.set_download_dir" => {
            let avatar_id = avatar_id_arg()?;
            let download_path = str_arg("download_path")?;
            let live_applied = rt.set_download_dir(&avatar_id, &download_path).await?;
            Ok(json!({
                "ok": true,
                "avatar_id": avatar_id,
                "download_path": download_path,
                "live_applied": live_applied
            }))
        }

        // ─── Proxy Virtual Hosts, Blocklist, Latency & Clear Traffic ────
        "proxy.set_host_overrides" => {
            let avatar_id = avatar_id_arg()?;
            let host_overrides: BTreeMap<String, String> = serde_json::from_value(
                p.get("host_overrides").cloned().unwrap_or_else(|| json!({})),
            )?;
            let count = host_overrides.len();
            let live_applied = rt
                .set_proxy_host_overrides(&avatar_id, host_overrides)
                .await?;
            Ok(json!({
                "ok": true,
                "avatar_id": avatar_id,
                "count": count,
                "live_applied": live_applied
            }))
        }
        "proxy.set_blocked_hosts" => {
            let avatar_id = avatar_id_arg()?;
            let blocked_hosts: Vec<String> = serde_json::from_value(
                p.get("blocked_hosts").cloned().unwrap_or_else(|| json!([])),
            )?;
            let count = blocked_hosts.len();
            let live_applied = rt
                .set_proxy_blocked_hosts(&avatar_id, blocked_hosts)
                .await?;
            Ok(json!({
                "ok": true,
                "avatar_id": avatar_id,
                "count": count,
                "live_applied": live_applied
            }))
        }
        "proxy.set_latency" => {
            let avatar_id = avatar_id_arg()?;
            let latency_ms = p.get("latency_ms").and_then(|v| v.as_u64()).unwrap_or(0);
            let live_applied = rt.set_proxy_latency(&avatar_id, latency_ms).await?;
            Ok(json!({
                "ok": true,
                "avatar_id": avatar_id,
                "latency_ms": latency_ms,
                "live_applied": live_applied
            }))
        }
        "proxy.traffic_clear" => {
            let avatar_id = avatar_id_arg()?;
            let cleared = rt.clear_proxy_traffic(&avatar_id).await?;
            Ok(json!({
                "ok": true,
                "avatar_id": avatar_id,
                "cleared": cleared
            }))
        }

        // ─── Process Tree Metrics & Guarded String Extractor ────────────
        "debug.metrics" => {
            let avatar_id = avatar_id_arg()?;
            Ok(serde_json::to_value(
                rt.collect_avatar_metrics(&avatar_id).await?,
            )?)
        }
        "debug.extract_strings" => {
            let avatar_id = avatar_id_arg()?;
            let pid = p.get("pid").and_then(|v| v.as_u64()).map(|v| v as u32);
            let min_len = p.get("min_len").and_then(|v| v.as_u64()).unwrap_or(6) as usize;
            let max_results = p
                .get("max_results")
                .and_then(|v| v.as_u64())
                .unwrap_or(100) as usize;
            Ok(serde_json::to_value(
                rt.extract_avatar_strings(&avatar_id, pid, min_len, max_results)
                    .await?,
            )?)
        }
        _ => Err(RouteErr::NotHandled),
    }
}

async fn dispatch_wave4_and_scripts(
    rt: &Arc<AvalokiteRuntime>,
    cmd: &str,
    p: &Value,
    granted: PermissionTier,
) -> std::result::Result<Value, RouteErr> {
    let str_arg = |key: &str| p_str(p, key);
    let avatar_id_arg = || p_avatar_id(p);

    match cmd {
        // ─── AI Extraction, Mirror, Dialogs, WebMCP, Time Pump & Visual Diff ─
        "page.markdown" => {
            let avatar_id = avatar_id_arg()?;
            let tab_id = p.get("tab_id").and_then(|v| v.as_str());
            let strip_mode = p
                .get("strip_mode")
                .and_then(|v| v.as_str())
                .unwrap_or("clutter");
            let selector = p.get("selector").and_then(|v| v.as_str());
            let max_bytes = p
                .get("max_bytes")
                .and_then(|v| v.as_u64())
                .unwrap_or(65_536) as usize;
            let include_frames = p
                .get("include_frames")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let prefer_content_negotiation = p
                .get("prefer_content_negotiation")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            Ok(serde_json::to_value(
                rt.page_markdown(
                    &avatar_id,
                    tab_id,
                    strip_mode,
                    selector,
                    max_bytes,
                    include_frames,
                    prefer_content_negotiation,
                )
                .await?,
            )?)
        }
        "page.structured_data" => {
            let avatar_id = avatar_id_arg()?;
            let tab_id = p.get("tab_id").and_then(|v| v.as_str());
            Ok(serde_json::to_value(
                rt.page_structured_data(&avatar_id, tab_id).await?,
            )?)
        }
        "page.mirror_capture" => {
            let avatar_id = avatar_id_arg()?;
            let tab_id = p.get("tab_id").and_then(|v| v.as_str());
            let out_dir = p.get("out_dir").and_then(|v| v.as_str());
            let max_assets = p
                .get("max_assets")
                .and_then(|v| v.as_u64())
                .unwrap_or(80) as usize;
            Ok(serde_json::to_value(
                rt.page_mirror_capture(&avatar_id, tab_id, out_dir, max_assets)
                    .await?,
            )?)
        }
        "page.handle_dialog" => {
            let avatar_id = avatar_id_arg()?;
            let tab_id = p.get("tab_id").and_then(|v| v.as_str());
            let accept = p.get("accept").and_then(|v| v.as_bool()).unwrap_or(true);
            let prompt_text = p.get("prompt_text").and_then(|v| v.as_str());
            let arm_upcoming = p
                .get("arm_upcoming")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            Ok(rt
                .page_handle_dialog(&avatar_id, tab_id, accept, prompt_text, arm_upcoming)
                .await?)
        }
        "page.webmcp_list" => {
            let avatar_id = avatar_id_arg()?;
            let tab_id = p.get("tab_id").and_then(|v| v.as_str());
            Ok(rt.page_webmcp_list(&avatar_id, tab_id).await?)
        }
        "page.webmcp_call" => {
            let avatar_id = avatar_id_arg()?;
            let tab_id = p.get("tab_id").and_then(|v| v.as_str());
            let tool_name = str_arg("tool_name")?;
            let arguments = p.get("arguments").cloned().unwrap_or_else(|| json!({}));
            Ok(rt
                .page_webmcp_call(&avatar_id, tab_id, &tool_name, arguments)
                .await?)
        }
        "page.time_pump" => {
            let avatar_id = avatar_id_arg()?;
            let tab_id = p.get("tab_id").and_then(|v| v.as_str());
            let dt_ms = p.get("dt_ms").and_then(|v| v.as_f64()).unwrap_or(16.0);
            let frames = p.get("frames").and_then(|v| v.as_u64()).unwrap_or(1);
            let reseed = p.get("reseed").and_then(|v| v.as_u64()).map(|v| v as u32);
            Ok(rt
                .page_time_pump(&avatar_id, tab_id, dt_ms, frames, reseed)
                .await?)
        }
        "tab.activate" => {
            let avatar_id = avatar_id_arg()?;
            let tab_id = str_arg("tab_id")?;
            let result = rt.activate_tab(&avatar_id, &tab_id).await?;
            Ok(json!({
                "ok": true,
                "avatar_id": avatar_id,
                "tab_id": tab_id,
                "result": result
            }))
        }
        "agent.scroll_wheel" => {
            let avatar_id = avatar_id_arg()?;
            let tab_id = p.get("tab_id").and_then(|v| v.as_str());
            let x = p.get("x").and_then(|v| v.as_f64()).unwrap_or(100.0);
            let y = p.get("y").and_then(|v| v.as_f64()).unwrap_or(100.0);
            let delta_x = p.get("delta_x").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let delta_y = p.get("delta_y").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let smooth = p.get("smooth").and_then(|v| v.as_bool()).unwrap_or(true);
            rt.agent_scroll_wheel(&avatar_id, tab_id, x, y, delta_x, delta_y, smooth)
                .await?;
            Ok(json!({
                "ok": true,
                "x": x,
                "y": y,
                "delta_x": delta_x,
                "delta_y": delta_y,
                "smooth": smooth
            }))
        }
        "snapshot.visual_diff" => {
            let avatar_id = p
                .get("avatar_id")
                .or_else(|| p.get("id"))
                .and_then(|v| v.as_str());
            let image_a = str_arg("image_a_base64")?;
            let image_b = str_arg("image_b_base64")?;
            Ok(serde_json::to_value(
                rt.snapshot_visual_diff(avatar_id, &image_a, &image_b)
                    .await?,
            )?)
        }
        "debug.toggle_inpage_devtools" => {
            let avatar_id = avatar_id_arg()?;
            let tab_id = p.get("tab_id").and_then(|v| v.as_str());
            let enable = p.get("enable").and_then(|v| v.as_bool());
            let persist = p.get("persist").and_then(|v| v.as_bool()).unwrap_or(false);
            Ok(rt
                .toggle_inpage_devtools(&avatar_id, tab_id, enable, persist)
                .await?)
        }
        "proxy.set_resource_block" => {
            let avatar_id = avatar_id_arg()?;
            let blocked_resource_types: Vec<String> = serde_json::from_value(
                p.get("blocked_resource_types")
                    .cloned()
                    .unwrap_or_else(|| json!([])),
            )?;
            let count = blocked_resource_types.len();
            let live_applied = rt
                .set_proxy_resource_block(&avatar_id, blocked_resource_types.clone())
                .await?;
            Ok(json!({
                "ok": true,
                "avatar_id": avatar_id,
                "blocked_resource_types": blocked_resource_types,
                "count": count,
                "live_applied": live_applied
            }))
        }
        "proxy.set_ssrf_guard" => {
            let avatar_id = avatar_id_arg()?;
            let block_private_networks = p
                .get("block_private_networks")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let blocked_cidrs: Option<Vec<String>> = match p.get("blocked_cidrs") {
                Some(v) if !v.is_null() => Some(serde_json::from_value(v.clone())?),
                _ => None,
            };
            let (effective_cidrs, live_applied) = rt
                .set_proxy_ssrf_guard(&avatar_id, block_private_networks, blocked_cidrs)
                .await?;
            Ok(json!({
                "ok": true,
                "avatar_id": avatar_id,
                "block_private_networks": block_private_networks,
                "blocked_cidrs": effective_cidrs,
                "live_applied": live_applied
            }))
        }

        // ─── Agent Session Recorder & Deterministic Script Replay ───────
        "script.record_start" => {
            let avatar_id = p
                .get("avatar_id")
                .or_else(|| p.get("id"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let name = p.get("name").and_then(|v| v.as_str()).map(|s| s.to_string());
            let description = p
                .get("description")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            Ok(rt.script_record_start(avatar_id, name, description).await?)
        }
        "script.record_stop" => {
            let save = p.get("save").and_then(|v| v.as_bool()).unwrap_or(true);
            let name = p.get("name").and_then(|v| v.as_str()).map(|s| s.to_string());
            let description = p
                .get("description")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            Ok(rt.script_record_stop(save, name, description).await?)
        }
        "script.list" => Ok(rt.script_list().await?),
        "script.delete" => {
            let id = str_arg("id")?;
            let deleted = rt.script_delete(&id)?;
            Ok(json!({ "ok": true, "deleted": deleted, "id": id }))
        }
        "script.export" => {
            let id = str_arg("id")?;
            let format = p.get("format").and_then(|v| v.as_str()).unwrap_or("js");
            let port_override = p
                .get("pumen_port")
                .and_then(|v| v.as_u64())
                .map(|v| v as u16);
            Ok(rt.script_export(&id, format, port_override)?)
        }
        "script.run" => {
            let id = str_arg("id")?;
            let override_avatar_id = p
                .get("avatar_id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string());
            let read_only = p
                .get("read_only")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let stop_on_error = p
                .get("stop_on_error")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);

            let script = rt
                .store
                .get_script(&id)?
                .ok_or_else(|| AvkError::NotFound(format!("recorded script {id}")))?;

            for (idx, step) in script.steps.iter().enumerate() {
                let cmd_low = step.command.trim().to_ascii_lowercase();
                if cmd_low == "script.run" || cmd_low.starts_with("script.record_") {
                    return Err(RouteErr::Err(AvkError::SecurityBlocked(format!(
                        "script step #{idx} cannot recursively invoke '{}'",
                        step.command
                    ))));
                }
                if read_only && !avk_core::scripts::is_step_read_only_safe(&step.command) {
                    return Err(RouteErr::Err(AvkError::PermissionDenied(format!(
                        "read_only script replay rejected mutating step #{idx}: '{}'",
                        step.command
                    ))));
                }
            }

            let total_steps = script.steps.len();
            let mut results = Vec::with_capacity(total_steps);
            let mut all_ok = true;

            for (idx, step) in script.steps.iter().enumerate() {
                let mut resolved_params = avk_core::scripts::resolve_avk_env_placeholders(
                    &step.params,
                    &|key| std::env::var(key).ok(),
                );
                if let Some(ref aid) = override_avatar_id {
                    if let Some(obj) = resolved_params.as_object_mut() {
                        obj.insert("avatar_id".into(), Value::String(aid.clone()));
                    }
                }
                let step_resp = Box::pin(execute_pumen_inner(
                    rt,
                    PumenRequest {
                        command: step.command.clone(),
                        params: resolved_params,
                    },
                    granted,
                    false,
                ))
                .await;
                let step_ok = step_resp.ok;
                results.push(json!({
                    "index": idx,
                    "command": step.command,
                    "ok": step_ok,
                    "data": step_resp.data,
                    "error": step_resp.error
                }));
                if !step_ok {
                    all_ok = false;
                    if stop_on_error {
                        break;
                    }
                }
            }

            Ok(json!({
                "id": script.id,
                "name": script.name,
                "total_steps": total_steps,
                "executed_steps": results.len(),
                "ok": all_ok,
                "read_only": read_only,
                "results": results
            }))
        }

        // ─── CDP Gateway Discovery, Offline System Doctor & Env Key Names ─
        "gateway.endpoints" => {
            let avatar_id = p
                .get("avatar_id")
                .or_else(|| p.get("id"))
                .and_then(|v| v.as_str());
            Ok(rt.gateway_endpoints(avatar_id).await)
        }
        "system.doctor" => Ok(serde_json::to_value(rt.collect_doctor_report().await)?),
        "system.env_keys" => Ok(rt.list_env_keys()),

        _ => Err(RouteErr::NotHandled),
    }
}

async fn dispatch_route_a_and_bidi(
    rt: &Arc<AvalokiteRuntime>,
    cmd: &str,
    p: &Value,
) -> std::result::Result<Value, RouteErr> {
    let str_arg = |key: &str| p_str(p, key);
    let avatar_id_arg = || p_avatar_id(p);

    match cmd {
        // ─── Semantic Accessibility Tree & Page State ───────────────────
        "page.semantic_tree" => {
            let avatar_id = avatar_id_arg()?;
            let tab_id = p.get("tab_id").and_then(|v| v.as_str());
            let max_bytes = p
                .get("max_bytes")
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as usize;
            let include_urls = p
                .get("include_urls")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            Ok(serde_json::to_value(
                rt.page_semantic_tree(&avatar_id, tab_id, max_bytes, include_urls)
                    .await?,
            )?)
        }
        "page.state" => {
            let avatar_id = avatar_id_arg()?;
            let tab_id = p.get("tab_id").and_then(|v| v.as_str());
            Ok(rt.page_state(&avatar_id, tab_id).await?)
        }

        // ─── Pure-Rust Fast Fetch Engine ("轻羽法相") ───────────────────
        "fast.fetch" => Ok(serde_json::to_value(rt.fast_fetch(p.clone()).await?)?),
        "fast.session_list" => Ok(rt.fast_session_list().await),
        "fast.session_clear" => {
            let session_id = p.get("session_id").and_then(|v| v.as_str());
            Ok(rt.fast_session_clear(session_id).await)
        }

        // ─── Proxy EasyList Adblock & Per-Host Rate Limit ───────────────
        "proxy.set_easylist" => {
            let avatar_id = avatar_id_arg()?;
            let enabled = p.get("enabled").and_then(|v| v.as_bool()).unwrap_or(false);
            let rules: Option<Vec<String>> = match p
                .get("rules")
                .or_else(|| p.get("easylist_rules"))
            {
                Some(v) if !v.is_null() => Some(serde_json::from_value(v.clone())?),
                _ => None,
            };
            let use_builtin_trackers = p
                .get("use_builtin_trackers")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            Ok(rt
                .set_proxy_easylist(&avatar_id, enabled, rules, use_builtin_trackers)
                .await?)
        }
        "proxy.set_rate_limit" => {
            let avatar_id = avatar_id_arg()?;
            let host_rate_limit_ms = p
                .get("host_rate_limit_ms")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let host_rate_limit_burst = p
                .get("host_rate_limit_burst")
                .and_then(|v| v.as_u64())
                .map(|v| v.min(u32::MAX as u64) as u32)
                .unwrap_or(if host_rate_limit_ms > 0 { 1 } else { 0 });
            Ok(rt
                .set_proxy_rate_limit(&avatar_id, host_rate_limit_ms, host_rate_limit_burst)
                .await?)
        }

        // ─── Native Gecko / Firefox WebDriver BiDi ──────────────────────
        "bidi.status" => {
            let avatar_id = avatar_id_arg()?;
            Ok(rt.bidi_status(&avatar_id).await?)
        }
        "bidi.raw" => {
            let avatar_id = avatar_id_arg()?;
            let method = str_arg("method")?;
            let params = p.get("params").cloned().unwrap_or_else(|| json!({}));
            Ok(rt.bidi_raw(&avatar_id, &method, params).await?)
        }

        _ => Err(RouteErr::NotHandled),
    }
}

/// Start the Pumen Loopback HTTP Server bound strictly to `127.0.0.1:<port>`.
pub async fn start_pumen_http_server(
    rt: Arc<AvalokiteRuntime>,
    port: u16,
    granted: PermissionTier,
) -> Result<(u16, tokio::task::JoinHandle<()>)> {
    let listener = TcpListener::bind(("127.0.0.1", port)).await?;
    let actual_port = listener.local_addr()?.port();
    rt.pumen_port.store(actual_port, Ordering::Relaxed);
    let handle = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let rt_c = rt.clone();
            tokio::spawn(async move {
                let _ = handle_http_conn(stream, rt_c, granted).await;
            });
        }
    });
    Ok((actual_port, handle))
}

/// Strictly approve ONLY local loopback / Tauri webview origins for CORS.
pub(crate) fn is_approved_loopback_origin(origin: &str) -> bool {
    let low = origin.trim().to_ascii_lowercase();
    if low == "http://tauri.localhost"
        || low == "https://tauri.localhost"
        || low == "tauri://localhost"
    {
        return true;
    }
    let Some(rest) = low.strip_prefix("http://") else {
        return false;
    };
    crate::gateway::parse_loopback_authority(rest).is_some()
}

async fn handle_http_conn(
    mut stream: TcpStream,
    rt: Arc<AvalokiteRuntime>,
    granted: PermissionTier,
) -> Result<()> {
    let mut raw = Vec::with_capacity(4096);
    let mut tmp = [0u8; 4096];
    let header_end;
    loop {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            return Ok(());
        }
        raw.extend_from_slice(&tmp[..n]);
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos;
            break;
        }
        if raw.len() > 256 * 1024 {
            return Ok(());
        }
    }

    let head = String::from_utf8_lossy(&raw[..header_end]).to_string();
    let mut lines = head.split("\r\n");
    let first = lines.next().unwrap_or("");
    let parts: Vec<&str> = first.split_whitespace().collect();
    if parts.len() < 2 {
        return Ok(());
    }
    let method = parts[0];
    let path = parts[1];

    // Enforce Content-Length read for body + Host/Origin/Upgrade loopback security checks
    let mut content_len = 0usize;
    let mut req_host = String::new();
    let mut host_ok = false;
    let mut req_origin: Option<String> = None;
    let mut is_ws_upgrade = false;
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            let key = k.trim();
            let val = v.trim();
            if key.eq_ignore_ascii_case("Content-Length") {
                content_len = val.parse().unwrap_or(0);
            } else if key.eq_ignore_ascii_case("Host") {
                if !req_host.is_empty() {
                    host_ok = false;
                } else {
                    req_host = val.to_string();
                    host_ok = is_loopback_host_header(val);
                }
            } else if key.eq_ignore_ascii_case("Origin") {
                match req_origin {
                    None => req_origin = Some(val.to_string()),
                    Some(ref mut prev) => {
                        prev.push(',');
                        prev.push_str(val);
                    }
                }
            } else if key.eq_ignore_ascii_case("Upgrade")
                && val.to_ascii_lowercase().contains("websocket")
            {
                is_ws_upgrade = true;
            }
        }
    }

    if !host_ok {
        let resp = "HTTP/1.1 403 Forbidden\r\nContent-Length: 19\r\nConnection: close\r\n\r\nLoopback Host Only\n";
        let _ = stream.write_all(resp.as_bytes()).await;
        return Ok(());
    }

    // Route single-port CDP reverse-proxy gateway (/cdp/<avatar_id>/...) before generic HTTP body parsing
    if path.starts_with("/cdp/") {
        return handle_cdp_gateway_request(
            stream,
            rt,
            raw,
            method,
            path,
            &req_host,
            req_origin.as_deref(),
            is_ws_upgrade,
        )
        .await;
    }

    let approved_origin = match req_origin.as_deref() {
        None => None,
        Some(orig) if is_approved_loopback_origin(orig) => Some(orig),
        Some(_) => {
            let resp = "HTTP/1.1 403 Forbidden\r\nContent-Length: 17\r\nConnection: close\r\n\r\nUntrusted Origin\n";
            let _ = stream.write_all(resp.as_bytes()).await;
            return Ok(());
        }
    };

    if method == "OPTIONS" {
        let cors = approved_origin
            .map(|o| {
                format!(
                    "Access-Control-Allow-Origin: {o}\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type\r\nAccess-Control-Max-Age: 600\r\nVary: Origin\r\n"
                )
            })
            .unwrap_or_default();
        let resp = format!("HTTP/1.1 204 No Content\r\n{cors}Content-Length: 0\r\nConnection: close\r\n\r\n");
        let _ = stream.write_all(resp.as_bytes()).await;
        return Ok(());
    }

    let mut body = raw[header_end + 4..].to_vec();
    while body.len() < content_len && body.len() < 16 * 1024 * 1024 {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
    }
    body.truncate(content_len);

    if method == "GET" && (path == "/health" || path == "/ping") {
        let res = execute_pumen(
            &rt,
            PumenRequest {
                command: "ping".into(),
                params: json!({}),
            },
            PermissionTier::ReadOnly,
        )
        .await;
        write_json_resp(&mut stream, 200, &res, approved_origin).await?;
        return Ok(());
    }

    if method == "POST" && path == "/pumen" {
        let req: PumenRequest = match serde_json::from_slice(&body) {
            Ok(r) => r,
            Err(e) => {
                write_json_resp(
                    &mut stream,
                    400,
                    &PumenResponse::err(e.to_string()),
                    approved_origin,
                )
                .await?;
                return Ok(());
            }
        };
        let res = execute_pumen(&rt, req, granted).await;
        write_json_resp(&mut stream, if res.ok { 200 } else { 400 }, &res, approved_origin).await?;
        return Ok(());
    }

    write_json_resp(&mut stream, 404, &PumenResponse::err("not found"), approved_origin).await?;
    Ok(())
}

async fn write_json_resp<T: serde::Serialize>(
    stream: &mut TcpStream,
    status: u16,
    body: &T,
    cors_origin: Option<&str>,
) -> Result<()> {
    let bytes = serde_json::to_vec(body)?;
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        _ => "Not Found",
    };
    let cors = cors_origin
        .map(|o| format!("Access-Control-Allow-Origin: {o}\r\nVary: Origin\r\n"))
        .unwrap_or_default();
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json; charset=utf-8\r\n{cors}Content-Length: {}\r\nConnection: close\r\n\r\n",
        bytes.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(&bytes).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn required_tier_covers_new_wave3_commands() {
        assert!(is_approved_loopback_origin("http://127.0.0.1:8080"));
        assert!(is_approved_loopback_origin("http://localhost:5173"));
        assert!(is_approved_loopback_origin("http://tauri.localhost"));
        assert!(!is_approved_loopback_origin("https://evil.example.com"));
        assert!(!is_approved_loopback_origin("http://127.0.0.1.evil.com"));
        assert!(!is_approved_loopback_origin("null"));
        for cmd in [
            "prefs.get",
            "home.deconstruct",
            "storage.cache_list",
            "storage.indexeddb_list",
            "network.export_har",
            "page.pdf",
            "page.wait_for",
            "debug.metrics",
            "takeover.probe_binary",
            "recipe.mobile_ua_presets",
        ] {
            assert_eq!(
                required_tier(cmd),
                PermissionTier::ReadOnly,
                "expected ReadOnly for {cmd}"
            );
        }

        assert_eq!(
            required_tier("debug.extract_strings"),
            PermissionTier::FullAdmin
        );

        for cmd in [
            "prefs.set",
            "home.transplant",
            "avatar.batch_clone",
            "avatar.batch_launch",
            "avatar.batch_stop",
            "avatar.batch_apply_library",
            "storage.cache_put",
            "storage.cache_delete",
            "page.scroll",
            "page.emulate_media",
            "page.set_download_dir",
            "proxy.set_host_overrides",
            "proxy.set_blocked_hosts",
            "proxy.set_latency",
            "proxy.traffic_clear",
            "extension.install_archive",
            "storage.clear_browsing_data",
            "takeover.live_probe",
            "recipe.upsert",
            "recipe.delete",
        ] {
            assert_eq!(
                required_tier(cmd),
                PermissionTier::Manage,
                "expected Manage for {cmd}"
            );
        }
    }

    #[tokio::test]
    async fn avatar_id_and_id_both_work_across_avatar_scoped_pumen_commands() {
        let base = std::env::temp_dir().join(format!(
            "avk-bus-alias-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let rt = AvalokiteRuntime::open(base.join("data"), base.join("kernels"), None).unwrap();

        let created = execute_pumen(
            &rt,
            PumenRequest {
                command: "preset.create".into(),
                params: json!({ "name": "Alias-Test", "preset": "headless" }),
            },
            PermissionTier::FullAdmin,
        )
        .await;
        assert!(created.ok, "{created:?}");
        let aid = created.data.unwrap()["id"].as_str().unwrap().to_string();

        // 1. avatar.get works with BOTH `id` and `avatar_id`
        let get_by_id = execute_pumen(
            &rt,
            PumenRequest {
                command: "avatar.get".into(),
                params: json!({ "id": aid }),
            },
            PermissionTier::ReadOnly,
        )
        .await;
        assert!(get_by_id.ok, "{get_by_id:?}");

        let get_by_avatar_id = execute_pumen(
            &rt,
            PumenRequest {
                command: "avatar.get".into(),
                params: json!({ "avatar_id": aid }),
            },
            PermissionTier::ReadOnly,
        )
        .await;
        assert!(get_by_avatar_id.ok, "{get_by_avatar_id:?}");
        assert_eq!(get_by_id.data, get_by_avatar_id.data);

        // 2. avatar.launch resolves BOTH `id` and `avatar_id` (reaches executable/not-found rather than missing param!)
        for param_key in ["id", "avatar_id"] {
            let mut p = serde_json::Map::new();
            p.insert(param_key.into(), json!("missing-avatar-id"));
            let res = execute_pumen(
                &rt,
                PumenRequest {
                    command: "avatar.launch".into(),
                    params: Value::Object(p),
                },
                PermissionTier::Manage,
            )
            .await;
            assert!(!res.ok);
            let err = res.error.unwrap_or_default();
            assert!(
                !err.contains("missing string param"),
                "avatar.launch rejected '{param_key}': {err}"
            );
            assert!(err.contains("missing-avatar-id"), "unexpected error: {err}");
        }

        // 3. debug.eval resolves BOTH `id` and `avatar_id` (reaches 'not running', not missing param!)
        for param_key in ["id", "avatar_id"] {
            let mut p = serde_json::Map::new();
            p.insert(param_key.into(), json!(aid));
            p.insert("expression".into(), json!("1 + 1"));
            let res = execute_pumen(
                &rt,
                PumenRequest {
                    command: "debug.eval".into(),
                    params: Value::Object(p),
                },
                PermissionTier::FullAdmin,
            )
            .await;
            assert!(!res.ok);
            let err = res.error.unwrap_or_default();
            assert!(
                !err.contains("missing string param"),
                "debug.eval rejected '{param_key}': {err}"
            );
            assert!(err.contains("not running"), "unexpected error: {err}");
        }

        // 4. proxy.rules_set works with `avatar_id`
        let set_rules = execute_pumen(
            &rt,
            PumenRequest {
                command: "proxy.rules_set".into(),
                params: json!({
                    "avatar_id": aid,
                    "rules": [{
                        "id": "rw-alias",
                        "name": "Alias Rule",
                        "enabled": true,
                        "url_pattern": "https://example.com/*"
                    }]
                }),
            },
            PermissionTier::Manage,
        )
        .await;
        assert!(set_rules.ok, "{set_rules:?}");

        // 5. Universal takeover & recipe Pumen commands (wrapped & unwrapped recipe.upsert, delete, mobile_ua_presets, probe_binary)
        let presets = execute_pumen(
            &rt,
            PumenRequest {
                command: "recipe.mobile_ua_presets".into(),
                params: json!({}),
            },
            PermissionTier::ReadOnly,
        )
        .await;
        assert!(presets.ok && presets.data.unwrap().as_array().unwrap().len() >= 4);

        let wrapped = execute_pumen(
            &rt,
            PumenRequest {
                command: "recipe.upsert".into(),
                params: json!({
                    "recipe": {
                        "id": "custom:bus-test",
                        "name": "Bus Test Browser",
                        "kernel_kind": "external_chromium"
                    }
                }),
            },
            PermissionTier::Manage,
        )
        .await;
        assert!(wrapped.ok, "{wrapped:?}");

        let del = execute_pumen(
            &rt,
            PumenRequest {
                command: "recipe.delete".into(),
                params: json!({ "id": "custom:bus-test" }),
            },
            PermissionTier::Manage,
        )
        .await;
        assert!(del.ok, "{del:?}");

        let _ = avk_win::send_to_recycle_bin(&base);
    }

    #[test]
    fn required_tier_covers_all_22_new_and_3_upgraded_pumen_commands() {
        for cmd in [
            "page.markdown",
            "page.structured_data",
            "page.webmcp_list",
            "snapshot.visual_diff",
            "script.list",
            "script.export",
            "gateway.endpoints",
            "system.doctor",
            "system.env_keys",
            // Upgraded ReadOnly commands
            "page.wait_for",
            "debug.screenshot",
        ] {
            assert_eq!(
                required_tier(cmd),
                PermissionTier::ReadOnly,
                "expected ReadOnly for {cmd}"
            );
        }

        for cmd in [
            "page.mirror_capture",
            "page.handle_dialog",
            "page.webmcp_call",
            "page.time_pump",
            "tab.activate",
            "agent.scroll_wheel",
            "debug.toggle_inpage_devtools",
            "proxy.set_resource_block",
            "proxy.set_ssrf_guard",
            "script.record_start",
            "script.record_stop",
            "script.delete",
            "script.run",
            // Upgraded Manage command
            "agent.act",
        ] {
            assert_eq!(
                required_tier(cmd),
                PermissionTier::Manage,
                "expected Manage for {cmd}"
            );
        }
    }

    #[tokio::test]
    async fn script_recording_secret_scrubbing_export_and_replay_with_read_only_gate() {
        const SECRET_KEY: &str = "AVK_MT142_REC_SECRET";
        const SECRET_VAL: &str = "tok-super-secret-998877";
        std::env::set_var(SECRET_KEY, SECRET_VAL);

        let base = std::env::temp_dir().join(format!(
            "avk-bus-script-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let rt = AvalokiteRuntime::open(base.join("data"), base.join("kernels"), None).unwrap();

        let av1 = rt
            .create_from_preset("Recorder Avatar 1", PresetKind::Headless)
            .unwrap();
        let av2 = rt
            .create_from_preset("Recorder Avatar 2", PresetKind::Headless)
            .unwrap();

        // 1. Start recording
        let started = execute_pumen(
            &rt,
            PumenRequest {
                command: "script.record_start".into(),
                params: json!({
                    "name": "Mixed Workflow",
                    "description": "Tests secret scrubbing and read_only gate"
                }),
            },
            PermissionTier::Manage,
        )
        .await;
        assert!(started.ok, "{started:?}");
        assert_eq!(started.data.as_ref().unwrap()["recording"], true);

        // 2. Commands on the skip list must NOT be recorded
        for skip_cmd in [
            "ping",
            "runtime.states",
            "route.pending_list",
            "journal.list",
            "gateway.endpoints",
            "system.env_keys",
            "script.list",
        ] {
            let res = execute_pumen(
                &rt,
                PumenRequest {
                    command: skip_cmd.into(),
                    params: json!({}),
                },
                PermissionTier::ReadOnly,
            )
            .await;
            assert!(res.ok, "{skip_cmd}: {res:?}");
        }
        let list_mid = execute_pumen(
            &rt,
            PumenRequest {
                command: "script.list".into(),
                params: json!({}),
            },
            PermissionTier::ReadOnly,
        )
        .await;
        assert_eq!(list_mid.data.as_ref().unwrap()["recording"], true);
        assert_eq!(list_mid.data.as_ref().unwrap()["active_steps"], 0);

        // 3. Execute a read-only step + a mutating step carrying SECRET_VAL
        let get_res = execute_pumen(
            &rt,
            PumenRequest {
                command: "avatar.get".into(),
                params: json!({ "avatar_id": av1.id }),
            },
            PermissionTier::ReadOnly,
        )
        .await;
        assert!(get_res.ok, "{get_res:?}");

        let bm_res = execute_pumen(
            &rt,
            PumenRequest {
                command: "bookmark.add".into(),
                params: json!({
                    "avatar_id": av1.id,
                    "folder": "bookmark_bar",
                    "name": SECRET_VAL,
                    "url": format!("https://example.test/auth?k={SECRET_VAL}")
                }),
            },
            PermissionTier::Manage,
        )
        .await;
        assert!(bm_res.ok, "{bm_res:?}");

        // 4. Stop & save recording -> verify secret was reverse-scrubbed to $AVK_MT142_REC_SECRET
        let stopped = execute_pumen(
            &rt,
            PumenRequest {
                command: "script.record_stop".into(),
                params: json!({ "save": true }),
            },
            PermissionTier::Manage,
        )
        .await;
        assert!(stopped.ok, "{stopped:?}");
        let stop_data = stopped.data.unwrap();
        assert_eq!(stop_data["recording"], false);
        assert_eq!(stop_data["saved"], true);
        let script_val = &stop_data["script"];
        let script_id = script_val["id"].as_str().unwrap().to_string();
        assert_eq!(script_val["read_only_safe"], false);
        assert_eq!(script_val["steps"].as_array().unwrap().len(), 2);
        assert_eq!(script_val["steps"][1]["params"]["name"], "$AVK_MT142_REC_SECRET");
        assert_eq!(
            script_val["steps"][1]["params"]["url"],
            "https://example.test/auth?k=${AVK_MT142_REC_SECRET}"
        );
        let serialized_script = serde_json::to_string(script_val).unwrap();
        assert!(
            !serialized_script.contains(SECRET_VAL),
            "plaintext secret leaked into recorded script: {serialized_script}"
        );

        // 5. Export as JS, Python, and JSON
        for (fmt, expected_snippet) in [
            ("js", "process.env"),
            ("python", "os.environ"),
            ("json", "AVK_MT142_REC_SECRET"),
        ] {
            let exported = execute_pumen(
                &rt,
                PumenRequest {
                    command: "script.export".into(),
                    params: json!({ "id": script_id, "format": fmt, "pumen_port": 19991 }),
                },
                PermissionTier::ReadOnly,
            )
            .await;
            assert!(exported.ok, "export {fmt}: {exported:?}");
            let content = exported.data.as_ref().unwrap()["content"].as_str().unwrap();
            assert!(content.contains(expected_snippet), "format={fmt}");
            assert!(content.contains("AVK_MT142_REC_SECRET"), "format={fmt}");
            assert!(
                !content.contains(SECRET_VAL),
                "plaintext secret leaked into {fmt} export"
            );
        }

        // 6. script.run with read_only: true MUST reject mutating script before executing
        let ro_blocked = execute_pumen(
            &rt,
            PumenRequest {
                command: "script.run".into(),
                params: json!({
                    "id": script_id,
                    "avatar_id": av2.id,
                    "read_only": true
                }),
            },
            PermissionTier::Manage,
        )
        .await;
        assert!(!ro_blocked.ok);
        assert!(
            ro_blocked
                .error
                .as_deref()
                .unwrap_or("")
                .contains("read_only"),
            "unexpected error: {ro_blocked:?}"
        );

        // 7. script.run with read_only: false resolves $AVK_* placeholders and overrides avatar_id -> av2
        let replayed = execute_pumen(
            &rt,
            PumenRequest {
                command: "script.run".into(),
                params: json!({
                    "id": script_id,
                    "avatar_id": av2.id,
                    "read_only": false
                }),
            },
            PermissionTier::Manage,
        )
        .await;
        assert!(replayed.ok, "{replayed:?}");
        let rep_data = replayed.data.unwrap();
        assert_eq!(rep_data["ok"], true);
        assert_eq!(rep_data["executed_steps"], 2);
        let av2_bms = rt.list_bookmarks(&av2.id).unwrap();
        assert!(
            av2_bms.iter().any(|b| b.name == SECRET_VAL
                && b.url == format!("https://example.test/auth?k={SECRET_VAL}")),
            "expected resolved bookmark on av2, got {av2_bms:?}"
        );

        // 8. Record a pure read-only script and verify read_only: true replay succeeds
        let s2 = execute_pumen(
            &rt,
            PumenRequest {
                command: "script.record_start".into(),
                params: json!({ "name": "ReadOnly Script" }),
            },
            PermissionTier::Manage,
        )
        .await;
        assert!(s2.ok);
        let _ = execute_pumen(
            &rt,
            PumenRequest {
                command: "avatar.get".into(),
                params: json!({ "avatar_id": av1.id }),
            },
            PermissionTier::ReadOnly,
        )
        .await;
        let stop2 = execute_pumen(
            &rt,
            PumenRequest {
                command: "script.record_stop".into(),
                params: json!({ "save": true }),
            },
            PermissionTier::Manage,
        )
        .await;
        assert!(stop2.ok);
        let ro_script = stop2.data.unwrap()["script"].clone();
        assert_eq!(ro_script["read_only_safe"], true);
        let ro_id = ro_script["id"].as_str().unwrap().to_string();

        let ro_run = execute_pumen(
            &rt,
            PumenRequest {
                command: "script.run".into(),
                params: json!({ "id": ro_id, "avatar_id": av2.id, "read_only": true }),
            },
            PermissionTier::Manage,
        )
        .await;
        assert!(ro_run.ok, "{ro_run:?}");
        assert_eq!(ro_run.data.as_ref().unwrap()["ok"], true);
        assert_eq!(ro_run.data.as_ref().unwrap()["read_only"], true);

        // 9. Delete scripts cleanly
        let del = execute_pumen(
            &rt,
            PumenRequest {
                command: "script.delete".into(),
                params: json!({ "id": script_id }),
            },
            PermissionTier::Manage,
        )
        .await;
        assert!(del.ok);
        assert_eq!(del.data.as_ref().unwrap()["deleted"], true);

        std::env::remove_var(SECRET_KEY);
        let _ = avk_win::send_to_recycle_bin(&base);
    }

    #[tokio::test]
    async fn system_doctor_env_keys_and_gateway_endpoints_work_offline() {
        const ENV_KEY: &str = "AVK_MT142_DOCTOR_KEY";
        const ENV_VAL: &str = "never-expose-this-value-777";
        std::env::set_var(ENV_KEY, ENV_VAL);

        let base = std::env::temp_dir().join(format!(
            "avk-bus-sys-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let rt = AvalokiteRuntime::open(base.join("data"), base.join("kernels"), None).unwrap();
        rt.pumen_port.store(18765, Ordering::Relaxed);
        let _ = rt
            .insert_test_live_instance("av-gw-ep", Some(45123), true, 60)
            .await;
        let _ = rt
            .insert_test_live_instance("av-gw-off", Some(45124), false, 60)
            .await;

        // 1. system.doctor (ReadOnly, 100% offline)
        let doc_res = execute_pumen(
            &rt,
            PumenRequest {
                command: "system.doctor".into(),
                params: json!({}),
            },
            PermissionTier::ReadOnly,
        )
        .await;
        assert!(doc_res.ok, "{doc_res:?}");
        let doc = doc_res.data.unwrap();
        assert_eq!(doc["ok"], true);
        assert_eq!(doc["version"], APP_VERSION);
        let checks = doc["checks"].as_array().unwrap();
        for required_id in [
            "kernels.playwright",
            "kernels.system_browsers",
            "store.sqlite",
            "runtime.hook_dll",
            "runtime.pumen_port",
        ] {
            assert!(
                checks.iter().any(|c| c["id"] == required_id),
                "missing doctor check {required_id} in {checks:?}"
            );
        }

        // 2. system.env_keys (ReadOnly, names ONLY, never values!)
        let env_res = execute_pumen(
            &rt,
            PumenRequest {
                command: "system.env_keys".into(),
                params: json!({}),
            },
            PermissionTier::ReadOnly,
        )
        .await;
        assert!(env_res.ok, "{env_res:?}");
        let env_data = env_res.data.unwrap();
        assert_eq!(env_data["prefix"], "AVK_");
        let keys = env_data["keys"].as_array().unwrap();
        assert!(keys.iter().any(|k| k == ENV_KEY));
        let env_json = serde_json::to_string(&env_data).unwrap();
        assert!(
            !env_json.contains(ENV_VAL),
            "system.env_keys must NEVER expose env var values!"
        );

        // 3. gateway.endpoints (ReadOnly)
        let gw_res = execute_pumen(
            &rt,
            PumenRequest {
                command: "gateway.endpoints".into(),
                params: json!({}),
            },
            PermissionTier::ReadOnly,
        )
        .await;
        assert!(gw_res.ok, "{gw_res:?}");
        let gw = gw_res.data.unwrap();
        assert_eq!(gw["pumen_port"], 18765);
        assert_eq!(gw["gateway_base_url"], "http://127.0.0.1:18765");
        assert_eq!(gw["cswsh_origin_guard"], true);
        assert_eq!(gw["ws_heartbeat_secs"], 30);
        let eps = gw["endpoints"].as_array().unwrap();
        assert_eq!(eps.len(), 1);
        assert_eq!(eps[0]["avatar_id"], "av-gw-ep");
        assert_eq!(
            eps[0]["version_url"],
            "http://127.0.0.1:18765/cdp/av-gw-ep/json/version"
        );
        assert_eq!(
            eps[0]["ws_base_url"],
            "ws://127.0.0.1:18765/cdp/av-gw-ep/devtools"
        );

        let _ = rt.stop_all_avatars().await;
        std::env::remove_var(ENV_KEY);
        let _ = avk_win::send_to_recycle_bin(&base);
    }

    #[tokio::test]
    async fn proxy_resource_block_ssrf_guard_and_inpage_devtools_persist_and_hot_reload() {
        let base = std::env::temp_dir().join(format!(
            "avk-bus-proxy-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let rt = AvalokiteRuntime::open(base.join("data"), base.join("kernels"), None).unwrap();
        let av = rt
            .create_from_preset("Proxy Guard Test", PresetKind::Headless)
            .unwrap();

        // 1. proxy.set_resource_block persists cleanly (also accepts `id` alias)
        let rb = execute_pumen(
            &rt,
            PumenRequest {
                command: "proxy.set_resource_block".into(),
                params: json!({
                    "id": av.id,
                    "blocked_resource_types": ["image", "font", "beacon"]
                }),
            },
            PermissionTier::Manage,
        )
        .await;
        assert!(rb.ok, "{rb:?}");
        assert_eq!(rb.data.as_ref().unwrap()["count"], 3);
        let reloaded = rt.store.get_avatar(&av.id).unwrap();
        assert_eq!(
            reloaded.network.blocked_resource_types,
            vec!["image", "font", "beacon"]
        );

        // 2. proxy.set_ssrf_guard persists block_private_networks & blocked_cidrs
        let ssrf = execute_pumen(
            &rt,
            PumenRequest {
                command: "proxy.set_ssrf_guard".into(),
                params: json!({
                    "avatar_id": av.id,
                    "block_private_networks": true,
                    "blocked_cidrs": ["10.0.0.0/8", "192.168.0.0/16"]
                }),
            },
            PermissionTier::Manage,
        )
        .await;
        assert!(ssrf.ok, "{ssrf:?}");
        let reloaded2 = rt.store.get_avatar(&av.id).unwrap();
        assert!(reloaded2.network.block_private_networks);
        assert_eq!(
            reloaded2.network.blocked_cidrs,
            vec!["10.0.0.0/8", "192.168.0.0/16"]
        );

        // 3. debug.toggle_inpage_devtools persists when persist=true
        let dt_on = execute_pumen(
            &rt,
            PumenRequest {
                command: "debug.toggle_inpage_devtools".into(),
                params: json!({
                    "avatar_id": av.id,
                    "enable": true,
                    "persist": true
                }),
            },
            PermissionTier::Manage,
        )
        .await;
        assert!(dt_on.ok, "{dt_on:?}");
        assert_eq!(dt_on.data.as_ref().unwrap()["enabled"], true);
        assert!(rt.store.get_avatar(&av.id).unwrap().extensions.inpage_devtools);

        let dt_toggle = execute_pumen(
            &rt,
            PumenRequest {
                command: "debug.toggle_inpage_devtools".into(),
                params: json!({
                    "id": av.id,
                    "persist": true
                }),
            },
            PermissionTier::Manage,
        )
        .await;
        assert!(dt_toggle.ok, "{dt_toggle:?}");
        assert_eq!(dt_toggle.data.as_ref().unwrap()["enabled"], false);
        assert!(!rt.store.get_avatar(&av.id).unwrap().extensions.inpage_devtools);

        let _ = avk_win::send_to_recycle_bin(&base);
    }

    #[tokio::test]
    async fn mock_cdp_roundtrip_for_new_and_upgraded_page_tab_agent_snapshot_commands() {
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::Message;

        // Spin up a local mock CDP HTTP+WS server handling all new & upgraded CDP calls
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mock_port = listener.local_addr().unwrap().port();
        let mock_srv = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut raw = Vec::with_capacity(2048);
                    let mut tmp = [0u8; 2048];
                    let header_end = loop {
                        let Ok(n) = sock.read(&mut tmp).await else { return };
                        if n == 0 {
                            return;
                        }
                        raw.extend_from_slice(&tmp[..n]);
                        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            break pos;
                        }
                    };
                    let head = String::from_utf8_lossy(&raw[..header_end]).to_string();
                    let path = head
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let is_ws = head.to_ascii_lowercase().contains("upgrade: websocket");

                    if is_ws {
                        // Reuse a minimal prefixed reader via duplex pipe
                        let (mut client_side, server_side) = tokio::io::duplex(64 * 1024);
                        let initial = raw;
                        tokio::spawn(async move {
                            let _ = client_side.write_all(&initial).await;
                            let _ = tokio::io::copy_bidirectional(&mut client_side, &mut sock).await;
                        });
                        let Ok(mut ws) = tokio_tungstenite::accept_async(server_side).await else {
                            return;
                        };
                        while let Some(Ok(msg)) = ws.next().await {
                            let Message::Text(txt) = msg else { continue };
                            let req: Value = serde_json::from_str(&txt).unwrap();
                            let id = req["id"].as_u64().unwrap();
                            let method = req["method"].as_str().unwrap_or("");
                            let params = &req["params"];
                            let resp = match method {
                                "Page.getLayoutMetrics" => json!({
                                    "id": id,
                                    "result": {
                                        "cssLayoutViewport": { "width": 1280.0, "height": 800.0 },
                                        "cssContentSize": { "width": 1280.0, "height": 800.0 }
                                    }
                                }),
                                "Page.captureScreenshot" => json!({
                                    "id": id,
                                    "result": { "data": "iVBORw0KGgo=" }
                                }),
                                "Page.getNavigationHistory" => json!({
                                    "id": id,
                                    "result": {
                                        "currentIndex": 1,
                                        "entries": [
                                            { "id": 10, "url": "https://prev.test/" },
                                            { "id": 11, "url": "https://curr.test/" }
                                        ]
                                    }
                                }),
                                "Page.getResourceTree" => json!({
                                    "id": id,
                                    "result": {
                                        "frameTree": {
                                            "frame": { "id": "F1", "url": "https://mock.test/" },
                                            "resources": []
                                        }
                                    }
                                }),
                                "Page.captureSnapshot" => json!({
                                    "id": id,
                                    "result": { "data": "From: <Avalokite>\r\n\r\n<html></html>" }
                                }),
                                "Runtime.evaluate" => {
                                    let expr = params["expression"].as_str().unwrap_or("");
                                    let val = if expr.contains("alternate_markdown_url") {
                                        json!({
                                            "url": "https://mock.test/",
                                            "title": "Mock Page",
                                            "strip_mode": "clutter",
                                            "alternate_markdown_url": null,
                                            "markdown": "# Hello Avalokite"
                                        })
                                    } else if expr.contains("json_ld: jsonLd") {
                                        json!({
                                            "url": "https://mock.test/",
                                            "title": "Mock Page",
                                            "lang": "en",
                                            "json_ld": [],
                                            "microdata": [],
                                            "open_graph": { "og:title": "Mock Page" },
                                            "twitter_card": {},
                                            "meta": {},
                                            "links": {},
                                            "alternates": []
                                        })
                                    } else if expr.contains("__avkWaitTracker") {
                                        json!({
                                            "matched": true,
                                            "reason": "ok",
                                            "url": "https://mock.test/",
                                            "title": "Mock Page"
                                        })
                                    } else if expr.contains("__avkPump") {
                                        json!({
                                            "frozen": true,
                                            "now_ms": 1700000000032i64,
                                            "perf_now": 32.0,
                                            "frames_pumped": 2,
                                            "reseeded": 99
                                        })
                                    } else if expr.contains("toolArgs") {
                                        json!({
                                            "supported": true,
                                            "ok": true,
                                            "tool": "ping_tool",
                                            "result": { "pong": true }
                                        })
                                    } else if expr.contains("navigator.modelContext") {
                                        json!({
                                            "supported": true,
                                            "url": "https://mock.test/",
                                            "tools": [{ "name": "ping_tool", "description": "Ping" }]
                                        })
                                    } else if expr.contains("documentElement.outerHTML") {
                                        json!({
                                            "url": "https://mock.test/",
                                            "title": "Mock Page",
                                            "html": "<html><body>Mirror</body></html>"
                                        })
                                    } else if expr.contains("getImageData") {
                                        let cells = (64 * 40) as usize;
                                        let mut grid = Vec::with_capacity(cells * 4);
                                        for i in 0..cells {
                                            grid.extend_from_slice(&[(i % 251) as u8, 80, 120, 255]);
                                        }
                                        json!({
                                            "widthA": 64,
                                            "heightA": 40,
                                            "widthB": 64,
                                            "heightB": 40,
                                            "gridA": grid,
                                            "gridB": grid
                                        })
                                    } else {
                                        json!({})
                                    };
                                    json!({ "id": id, "result": { "result": { "value": val } } })
                                }
                                _ => json!({ "id": id, "result": {} }),
                            };
                            if ws.send(Message::Text(resp.to_string().into())).await.is_err() {
                                break;
                            }
                        }
                        return;
                    }

                    let body = if path == "/json/list" {
                        json!([{
                            "id": "TAB1",
                            "type": "page",
                            "title": "Mock Page",
                            "url": "https://mock.test/",
                            "webSocketDebuggerUrl": format!("ws://127.0.0.1:{mock_port}/devtools/page/TAB1")
                        }])
                        .to_string()
                    } else if path.starts_with("/json/activate/") {
                        "Target activated".to_string()
                    } else {
                        "{}".to_string()
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });

        let base = std::env::temp_dir().join(format!(
            "avk-bus-cdp-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let rt = AvalokiteRuntime::open(base.join("data"), base.join("kernels"), None).unwrap();
        let _ = rt
            .insert_test_live_instance("av-cdp-mock", Some(mock_port), true, 0)
            .await;

        // 1. page.markdown
        let md = execute_pumen(
            &rt,
            PumenRequest {
                command: "page.markdown".into(),
                params: json!({ "avatar_id": "av-cdp-mock" }),
            },
            PermissionTier::ReadOnly,
        )
        .await;
        assert!(md.ok, "{md:?}");
        assert_eq!(md.data.unwrap()["markdown"], "# Hello Avalokite");

        // 2. page.structured_data
        let sd = execute_pumen(
            &rt,
            PumenRequest {
                command: "page.structured_data".into(),
                params: json!({ "id": "av-cdp-mock" }),
            },
            PermissionTier::ReadOnly,
        )
        .await;
        assert!(sd.ok, "{sd:?}");
        assert_eq!(sd.data.unwrap()["open_graph"]["og:title"], "Mock Page");

        // 3. page.mirror_capture (default out_dir under data_root/mirrors)
        let mir = execute_pumen(
            &rt,
            PumenRequest {
                command: "page.mirror_capture".into(),
                params: json!({ "avatar_id": "av-cdp-mock", "max_assets": 10 }),
            },
            PermissionTier::Manage,
        )
        .await;
        assert!(mir.ok, "{mir:?}");
        let mir_data = mir.data.unwrap();
        assert!(PathBuf::from(mir_data["html_path"].as_str().unwrap()).is_file());

        // 4. page.handle_dialog
        let dlg = execute_pumen(
            &rt,
            PumenRequest {
                command: "page.handle_dialog".into(),
                params: json!({ "avatar_id": "av-cdp-mock", "accept": true, "arm_upcoming": true }),
            },
            PermissionTier::Manage,
        )
        .await;
        assert!(dlg.ok, "{dlg:?}");
        assert_eq!(dlg.data.unwrap()["armed_upcoming"], true);

        // 5. page.webmcp_list & page.webmcp_call
        let wlist = execute_pumen(
            &rt,
            PumenRequest {
                command: "page.webmcp_list".into(),
                params: json!({ "avatar_id": "av-cdp-mock" }),
            },
            PermissionTier::ReadOnly,
        )
        .await;
        assert!(wlist.ok, "{wlist:?}");
        assert_eq!(wlist.data.unwrap()["tools"][0]["name"], "ping_tool");

        let wcall = execute_pumen(
            &rt,
            PumenRequest {
                command: "page.webmcp_call".into(),
                params: json!({ "avatar_id": "av-cdp-mock", "tool_name": "ping_tool", "arguments": {} }),
            },
            PermissionTier::Manage,
        )
        .await;
        assert!(wcall.ok, "{wcall:?}");
        assert_eq!(wcall.data.unwrap()["result"]["pong"], true);

        // 6. page.time_pump
        let pump = execute_pumen(
            &rt,
            PumenRequest {
                command: "page.time_pump".into(),
                params: json!({ "avatar_id": "av-cdp-mock", "dt_ms": 16, "frames": 2, "reseed": 99 }),
            },
            PermissionTier::Manage,
        )
        .await;
        assert!(pump.ok, "{pump:?}");
        let pd = pump.data.unwrap();
        assert_eq!(pd["frozen"], true);
        assert_eq!(pd["frames_pumped"], 2);
        assert_eq!(pd["reseeded"], 99);

        // 7. tab.activate
        let act_tab = execute_pumen(
            &rt,
            PumenRequest {
                command: "tab.activate".into(),
                params: json!({ "avatar_id": "av-cdp-mock", "tab_id": "TAB1" }),
            },
            PermissionTier::Manage,
        )
        .await;
        assert!(act_tab.ok, "{act_tab:?}");

        // 8. agent.scroll_wheel
        let wheel = execute_pumen(
            &rt,
            PumenRequest {
                command: "agent.scroll_wheel".into(),
                params: json!({ "avatar_id": "av-cdp-mock", "delta_y": 100.0, "smooth": false }),
            },
            PermissionTier::Manage,
        )
        .await;
        assert!(wheel.ok, "{wheel:?}");

        // 9. Upgraded agent.act (optional target for `back`)
        let back = execute_pumen(
            &rt,
            PumenRequest {
                command: "agent.act".into(),
                params: json!({ "avatar_id": "av-cdp-mock", "action": "back" }),
            },
            PermissionTier::Manage,
        )
        .await;
        assert!(back.ok, "{back:?}");
        assert_eq!(back.data.unwrap()["navigated"], true);

        // 10. Upgraded page.wait_for (wait_until: "settled")
        let wf = execute_pumen(
            &rt,
            PumenRequest {
                command: "page.wait_for".into(),
                params: json!({ "avatar_id": "av-cdp-mock", "wait_until": "settled", "timeout_ms": 1000 }),
            },
            PermissionTier::ReadOnly,
        )
        .await;
        assert!(wf.ok, "{wf:?}");
        assert_eq!(wf.data.unwrap()["wait_until"], "settled");

        // 11. Upgraded debug.screenshot (returns byte_len & fallback_used)
        let shot = execute_pumen(
            &rt,
            PumenRequest {
                command: "debug.screenshot".into(),
                params: json!({ "avatar_id": "av-cdp-mock", "format": "png", "auto_jpeg_fallback": true }),
            },
            PermissionTier::ReadOnly,
        )
        .await;
        assert!(shot.ok, "{shot:?}");
        let sd_shot = shot.data.unwrap();
        assert_eq!(sd_shot["format"], "png");
        assert!(sd_shot["byte_len"].as_u64().unwrap() > 0);
        assert_eq!(sd_shot["fallback_used"], false);

        // 12. snapshot.visual_diff (with omitted avatar_id -> auto-picks first running CDP avatar!)
        let vdiff = execute_pumen(
            &rt,
            PumenRequest {
                command: "snapshot.visual_diff".into(),
                params: json!({
                    "image_a_base64": "iVBORw0KGgo=",
                    "image_b_base64": "iVBORw0KGgo="
                }),
            },
            PermissionTier::ReadOnly,
        )
        .await;
        assert!(vdiff.ok, "{vdiff:?}");
        assert_eq!(vdiff.data.unwrap()["identical"], true);

        let _ = rt.stop_all_avatars().await;
        mock_srv.abort();
        let _ = avk_win::send_to_recycle_bin(&base);
    }

    #[tokio::test]
    async fn required_tier_and_avatar_id_aliases_for_route_a_and_bidi_commands() {
        for cmd in [
            "page.semantic_tree",
            "page.state",
            "fast.session_list",
            "bidi.status",
        ] {
            assert_eq!(
                required_tier(cmd),
                PermissionTier::ReadOnly,
                "expected ReadOnly for {cmd}"
            );
        }

        for cmd in [
            "fast.fetch",
            "fast.session_clear",
            "proxy.set_easylist",
            "proxy.set_rate_limit",
        ] {
            assert_eq!(
                required_tier(cmd),
                PermissionTier::Manage,
                "expected Manage for {cmd}"
            );
        }

        assert_eq!(required_tier("bidi.raw"), PermissionTier::FullAdmin);

        let base = std::env::temp_dir().join(format!(
            "avk-bus-routea-tier-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let rt = AvalokiteRuntime::open(base.join("data"), base.join("kernels"), None).unwrap();
        let av = rt
            .create_from_preset("RouteA Alias", PresetKind::Headless)
            .unwrap();

        // Permission enforcement: ReadOnly denied Manage/FullAdmin; Manage denied FullAdmin.
        for (cmd, params) in [
            ("fast.fetch", json!({ "url": "http://127.0.0.1:9/" })),
            ("fast.session_clear", json!({})),
            ("proxy.set_easylist", json!({ "avatar_id": av.id, "enabled": true })),
            ("proxy.set_rate_limit", json!({ "avatar_id": av.id, "host_rate_limit_ms": 100 })),
            ("bidi.raw", json!({ "avatar_id": av.id, "method": "session.status" })),
        ] {
            let denied = execute_pumen(
                &rt,
                PumenRequest {
                    command: cmd.into(),
                    params,
                },
                PermissionTier::ReadOnly,
            )
            .await;
            assert!(!denied.ok, "ReadOnly must deny {cmd}");
            assert!(
                denied
                    .error
                    .as_deref()
                    .unwrap_or("")
                    .contains("permission denied"),
                "{cmd}: {denied:?}"
            );
        }

        let bidi_raw_manage = execute_pumen(
            &rt,
            PumenRequest {
                command: "bidi.raw".into(),
                params: json!({ "avatar_id": av.id, "method": "session.status" }),
            },
            PermissionTier::Manage,
        )
        .await;
        assert!(!bidi_raw_manage.ok);
        assert!(bidi_raw_manage
            .error
            .as_deref()
            .unwrap_or("")
            .contains("permission denied"));

        // Verify both `avatar_id` and `id` aliases work on every new avatar-scoped command.
        for key in ["avatar_id", "id"] {
            for (cmd, extra) in [
                ("page.semantic_tree", json!({})),
                ("page.state", json!({})),
                ("bidi.raw", json!({ "method": "session.status" })),
            ] {
                let mut map = extra.as_object().cloned().unwrap_or_default();
                map.insert(key.into(), json!(av.id));
                let res = execute_pumen(
                    &rt,
                    PumenRequest {
                        command: cmd.into(),
                        params: Value::Object(map),
                    },
                    PermissionTier::FullAdmin,
                )
                .await;
                assert!(!res.ok);
                let err = res.error.unwrap_or_default();
                assert!(
                    !err.contains("missing string param"),
                    "{cmd} rejected '{key}' alias: {err}"
                );
                assert!(err.contains("not running"), "{cmd} ({key}): {err}");
            }

            let mut st_map = serde_json::Map::new();
            st_map.insert(key.into(), json!(av.id));
            let st_res = execute_pumen(
                &rt,
                PumenRequest {
                    command: "bidi.status".into(),
                    params: Value::Object(st_map),
                },
                PermissionTier::ReadOnly,
            )
            .await;
            assert!(st_res.ok, "bidi.status ({key}): {st_res:?}");
            let st = st_res.data.unwrap();
            assert_eq!(st["avatar_id"], av.id);
            assert_eq!(st["connected"], false);
            assert_eq!(st["protocol"], "none");
        }

        let _ = avk_win::send_to_recycle_bin(&base);
    }

    #[tokio::test]
    async fn fast_fetch_session_lifecycle_ssrf_guard_and_easylist_via_pumen() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut raw = Vec::with_capacity(2048);
                    let mut tmp = [0u8; 2048];
                    let header_end = loop {
                        let Ok(n) = sock.read(&mut tmp).await else { return };
                        if n == 0 {
                            return;
                        }
                        raw.extend_from_slice(&tmp[..n]);
                        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            break pos;
                        }
                    };
                    let head = String::from_utf8_lossy(&raw[..header_end]).to_string();
                    let path = head
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let cookie_hdr = head
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            k.trim().eq_ignore_ascii_case("Cookie").then(|| v.trim().to_string())
                        })
                        .unwrap_or_default();

                    let resp = if path == "/page" {
                        let body = "<html><head><title>Fast Wing</title></head><body><main><h1>Avalokite Fast Fetch</h1><p>Zero browser overhead.</p></main></body></html>";
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nSet-Cookie: avk_sid=lotus99; Path=/\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        )
                    } else if path == "/echo-cookie" {
                        let body = format!(
                            "<html><head><title>Cookie Echo</title></head><body><p>COOKIE:{cookie_hdr}</p></body></html>"
                        );
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        )
                    } else {
                        let body = "# Negotiated Markdown\n\nDirect server markdown.";
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/markdown; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        )
                    };
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });

        let base = std::env::temp_dir().join(format!(
            "avk-bus-fast-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let rt = AvalokiteRuntime::open(base.join("data"), base.join("kernels"), None).unwrap();

        // 1. Default block_private_networks=true rejects loopback SSRF cleanly.
        let ssrf_blocked = execute_pumen(
            &rt,
            PumenRequest {
                command: "fast.fetch".into(),
                params: json!({ "url": format!("http://127.0.0.1:{port}/page") }),
            },
            PermissionTier::Manage,
        )
        .await;
        assert!(!ssrf_blocked.ok, "default SSRF guard must block 127.0.0.1");
        let ssrf_err = ssrf_blocked.error.unwrap_or_default().to_ascii_lowercase();
        assert!(
            ssrf_err.contains("ssrf") || ssrf_err.contains("private") || ssrf_err.contains("blocked"),
            "unexpected SSRF error: {ssrf_err}"
        );

        // 2. Explicit block_private_networks=false fetches local page and stores session cookie.
        let fetched = execute_pumen(
            &rt,
            PumenRequest {
                command: "fast.fetch".into(),
                params: json!({
                    "url": format!("http://127.0.0.1:{port}/page"),
                    "block_private_networks": false,
                    "session_id": "wing-sess-1"
                }),
            },
            PermissionTier::Manage,
        )
        .await;
        assert!(fetched.ok, "{fetched:?}");
        let fdata = fetched.data.unwrap();
        assert_eq!(fdata["status"], 200);
        assert_eq!(fdata["title"], "Fast Wing");
        assert_eq!(fdata["cookies_stored"], 1);
        assert!(fdata["markdown"]
            .as_str()
            .unwrap()
            .contains("Avalokite Fast Fetch"));

        // 3. Reusing session_id sends the stored cookie automatically.
        let echo = execute_pumen(
            &rt,
            PumenRequest {
                command: "fast.fetch".into(),
                params: json!({
                    "url": format!("http://127.0.0.1:{port}/echo-cookie"),
                    "block_private_networks": false,
                    "session_id": "wing-sess-1"
                }),
            },
            PermissionTier::Manage,
        )
        .await;
        assert!(echo.ok, "{echo:?}");
        assert!(echo.data.unwrap()["markdown"]
            .as_str()
            .unwrap()
            .contains("COOKIE:avk_sid=lotus99"));

        // 4. easylist_enabled=true merges builtin_tracker_rules() and blocks tracker URLs before dialing.
        let tracker_blocked = execute_pumen(
            &rt,
            PumenRequest {
                command: "fast.fetch".into(),
                params: json!({
                    "url": "http://doubleclick.net/beacon.js",
                    "easylist_enabled": true
                }),
            },
            PermissionTier::Manage,
        )
        .await;
        assert!(!tracker_blocked.ok);
        assert!(
            tracker_blocked
                .error
                .as_deref()
                .unwrap_or("")
                .to_ascii_lowercase()
                .contains("easylist"),
            "expected EasyList block, got {tracker_blocked:?}"
        );

        // 5. fast.session_list reports wing-sess-1 with 1 cookie.
        let slist = execute_pumen(
            &rt,
            PumenRequest {
                command: "fast.session_list".into(),
                params: json!({}),
            },
            PermissionTier::ReadOnly,
        )
        .await;
        assert!(slist.ok, "{slist:?}");
        let sessions = slist.data.unwrap()["sessions"].as_array().cloned().unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0]["session_id"], "wing-sess-1");
        assert_eq!(sessions[0]["cookie_count"], 1);

        // 6. fast.session_clear removes wing-sess-1 cleanly.
        let sclear = execute_pumen(
            &rt,
            PumenRequest {
                command: "fast.session_clear".into(),
                params: json!({ "session_id": "wing-sess-1" }),
            },
            PermissionTier::Manage,
        )
        .await;
        assert!(sclear.ok, "{sclear:?}");
        assert_eq!(sclear.data.unwrap()["cleared"], 1);

        let slist_after = execute_pumen(
            &rt,
            PumenRequest {
                command: "fast.session_list".into(),
                params: json!({}),
            },
            PermissionTier::ReadOnly,
        )
        .await;
        assert!(slist_after.ok);
        assert!(slist_after.data.unwrap()["sessions"]
            .as_array()
            .unwrap()
            .is_empty());

        srv.abort();
        let _ = avk_win::send_to_recycle_bin(&base);
    }

    #[tokio::test]
    async fn proxy_easylist_and_rate_limit_persist_and_hot_reload_live_proxy() {
        // Local mock target HTTP server
        let target_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target_port = target_listener.local_addr().unwrap().port();
        let target_srv = tokio::spawn(async move {
            while let Ok((mut sock, _)) = target_listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 1024];
                    let _ = sock.read(&mut buf).await;
                    let resp = "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });

        let base = std::env::temp_dir().join(format!(
            "avk-bus-easylist-rl-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let rt = AvalokiteRuntime::open(base.join("data"), base.join("kernels"), None).unwrap();
        let av = rt
            .create_from_preset("EasyList RL Avatar", PresetKind::Headless)
            .unwrap();

        let px = avk_proxy::AvatarProxyHandle::start(avk_proxy::ProxyConfig::default())
            .await
            .unwrap();
        let px_port = px.port;
        rt.insert_test_live_instance_with_proxy(&av.id, px).await;

        async fn proxy_get_status(proxy_port: u16, target_url: &str, host_hdr: &str) -> String {
            let mut s = TcpStream::connect(("127.0.0.1", proxy_port)).await.unwrap();
            let req = format!(
                "GET {target_url} HTTP/1.1\r\nHost: {host_hdr}\r\nConnection: close\r\n\r\n"
            );
            s.write_all(req.as_bytes()).await.unwrap();
            let mut out = Vec::new();
            let _ = s.read_to_end(&mut out).await;
            String::from_utf8_lossy(&out)
                .lines()
                .next()
                .unwrap_or("")
                .to_string()
        }

        // 1. Hot-reload EasyList (custom rule + builtin trackers) via `id` alias.
        let el_on = execute_pumen(
            &rt,
            PumenRequest {
                command: "proxy.set_easylist".into(),
                params: json!({
                    "id": av.id,
                    "enabled": true,
                    "rules": ["||ads.avk-local.invalid^"],
                    "use_builtin_trackers": true
                }),
            },
            PermissionTier::Manage,
        )
        .await;
        assert!(el_on.ok, "{el_on:?}");
        let el_data = el_on.data.unwrap();
        assert_eq!(el_data["avatar_id"], av.id);
        assert_eq!(el_data["enabled"], true);
        assert_eq!(el_data["live_applied"], true);
        assert!(
            el_data["rule_count"].as_u64().unwrap() >= 26,
            "expected builtin + custom rules, got {el_data:?}"
        );

        let persisted = rt.store.get_avatar(&av.id).unwrap();
        assert!(persisted.network.easylist_enabled);
        assert_eq!(
            persisted.network.easylist_rules,
            vec!["||ads.avk-local.invalid^"]
        );

        // Live proxy immediately blocks both custom rule and builtin tracker domain.
        let st_custom = proxy_get_status(
            px_port,
            "http://ads.avk-local.invalid/banner.js",
            "ads.avk-local.invalid",
        )
        .await;
        assert!(st_custom.contains("403"), "expected 403 block, got {st_custom}");
        let st_builtin = proxy_get_status(
            px_port,
            "http://doubleclick.net/pixel.gif",
            "doubleclick.net",
        )
        .await;
        assert!(st_builtin.contains("403"), "expected 403 block, got {st_builtin}");

        // Disable EasyList cleanly.
        let el_off = execute_pumen(
            &rt,
            PumenRequest {
                command: "proxy.set_easylist".into(),
                params: json!({
                    "avatar_id": av.id,
                    "enabled": false
                }),
            },
            PermissionTier::Manage,
        )
        .await;
        assert!(el_off.ok, "{el_off:?}");
        assert_eq!(el_off.data.as_ref().unwrap()["rule_count"], 0);
        assert!(!rt.store.get_avatar(&av.id).unwrap().network.easylist_enabled);

        // 2. Hot-reload per-host rate limit and verify persistence + pacing.
        let rl = execute_pumen(
            &rt,
            PumenRequest {
                command: "proxy.set_rate_limit".into(),
                params: json!({
                    "avatar_id": av.id,
                    "host_rate_limit_ms": 80,
                    "host_rate_limit_burst": 2
                }),
            },
            PermissionTier::Manage,
        )
        .await;
        assert!(rl.ok, "{rl:?}");
        let rl_data = rl.data.unwrap();
        assert_eq!(rl_data["avatar_id"], av.id);
        assert_eq!(rl_data["host_rate_limit_ms"], 80);
        assert_eq!(rl_data["host_rate_limit_burst"], 2);
        assert_eq!(rl_data["live_applied"], true);

        let persisted_rl = rt.store.get_avatar(&av.id).unwrap();
        assert_eq!(persisted_rl.network.host_rate_limit_ms, 80);
        assert_eq!(persisted_rl.network.host_rate_limit_burst, 2);

        let target_url = format!("http://127.0.0.1:{target_port}/ok");
        let host_hdr = format!("127.0.0.1:{target_port}");
        let started = std::time::Instant::now();
        for _ in 0..3 {
            let st = proxy_get_status(px_port, &target_url, &host_hdr).await;
            assert!(st.contains("200"), "expected 200 OK, got {st}");
        }
        assert!(
            started.elapsed() >= std::time::Duration::from_millis(55),
            "3rd request beyond burst=2 should be rate-limited; elapsed={:?}",
            started.elapsed()
        );

        let _ = rt.stop_all_avatars().await;
        target_srv.abort();
        let _ = avk_win::send_to_recycle_bin(&base);
    }

    #[tokio::test]
    async fn mock_bidi_session_roundtrip_and_gateway_protocol_via_pumen() {
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::Message;

        fn to_bidi_remote(v: &Value) -> Value {
            match v {
                Value::Null => json!({ "type": "null" }),
                Value::Bool(b) => json!({ "type": "boolean", "value": b }),
                Value::Number(n) => json!({ "type": "number", "value": n }),
                Value::String(s) => json!({ "type": "string", "value": s }),
                Value::Array(arr) => json!({
                    "type": "array",
                    "value": arr.iter().map(to_bidi_remote).collect::<Vec<_>>()
                }),
                Value::Object(map) => {
                    let pairs: Vec<Value> = map
                        .iter()
                        .map(|(k, val)| json!([k, to_bidi_remote(val)]))
                        .collect();
                    json!({ "type": "object", "value": pairs })
                }
            }
        }

        // Mock Firefox WebDriver BiDi WebSocket server at ws://127.0.0.1:<port>/session
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let bidi_port = listener.local_addr().unwrap().port();
        let cookies_state: Arc<tokio::sync::Mutex<Vec<Value>>> = Arc::new(tokio::sync::Mutex::new(
            vec![json!({
                "name": "ff_tok",
                "value": { "type": "string", "value": "gecko-v1" },
                "domain": "firefox.test",
                "path": "/",
                "httpOnly": true,
                "secure": true,
                "sameSite": "lax"
            })],
        ));
        let cookies_srv = cookies_state.clone();
        let bidi_srv = tokio::spawn(async move {
            while let Ok((sock, _)) = listener.accept().await {
                let cookies_ref = cookies_srv.clone();
                tokio::spawn(async move {
                    let Ok(mut ws) = tokio_tungstenite::accept_async(sock).await else {
                        return;
                    };
                    while let Some(Ok(msg)) = ws.next().await {
                        let Message::Text(txt) = msg else { continue };
                        let req: Value = serde_json::from_str(&txt).unwrap();
                        let id = req["id"].as_u64().unwrap();
                        let method = req["method"].as_str().unwrap_or("");
                        let params = &req["params"];
                        let result = match method {
                            "session.new" => json!({
                                "sessionId": "gecko-bidi-001",
                                "capabilities": {
                                    "browserName": "firefox",
                                    "browserVersion": "136.0.1"
                                }
                            }),
                            "session.status" => json!({ "ready": true, "message": "bidi ok" }),
                            "session.end" => json!({}),
                            "browsingContext.getTree" => json!({
                                "contexts": [{
                                    "context": "FF-CTX-1",
                                    "url": "https://firefox.test/home"
                                }]
                            }),
                            "browsingContext.create" => json!({ "context": "FF-CTX-2" }),
                            "browsingContext.navigate" => json!({
                                "navigation": "nav-42",
                                "url": params["url"].as_str().unwrap_or("about:blank")
                            }),
                            "browsingContext.activate"
                            | "browsingContext.close"
                            | "browsingContext.handleUserPrompt" => json!({}),
                            "browsingContext.captureScreenshot" => json!({ "data": "iVBORw0KGgo=" }),
                            "storage.getCookies" => {
                                let list = cookies_ref.lock().await.clone();
                                json!({ "cookies": list })
                            }
                            "storage.setCookie" => {
                                if let Some(c) = params.get("cookie") {
                                    cookies_ref.lock().await.push(c.clone());
                                }
                                json!({ "partitionKey": {} })
                            }
                            "storage.deleteCookies" => {
                                let name = params
                                    .pointer("/filter/name")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("");
                                cookies_ref
                                    .lock()
                                    .await
                                    .retain(|c| c.get("name").and_then(|v| v.as_str()) != Some(name));
                                json!({ "partitionKey": {} })
                            }
                            "script.evaluate" => {
                                let expr = params["expression"].as_str().unwrap_or("");
                                let val = if expr.contains("document.title")
                                    && expr.contains("ready_state")
                                {
                                    json!({
                                        "url": "https://firefox.test/home",
                                        "title": "Firefox BiDi Home",
                                        "http_status": 200,
                                        "ready_state": "complete"
                                    })
                                } else if expr.contains("alternate_markdown_url") {
                                    json!({
                                        "url": "https://firefox.test/home",
                                        "title": "Firefox BiDi Home",
                                        "strip_mode": "clutter",
                                        "alternate_markdown_url": null,
                                        "markdown": "# Firefox BiDi Markdown"
                                    })
                                } else if expr.contains("json_ld: jsonLd") {
                                    json!({
                                        "url": "https://firefox.test/home",
                                        "title": "Firefox BiDi Home",
                                        "lang": "en",
                                        "json_ld": [],
                                        "microdata": [],
                                        "open_graph": { "og:title": "Firefox BiDi Home" },
                                        "twitter_card": {},
                                        "meta": {},
                                        "links": {},
                                        "alternates": []
                                    })
                                } else if expr.contains("localStorage.length") {
                                    json!({
                                        "origin": "https://firefox.test",
                                        "local_storage": { "theme": "lotus" },
                                        "session_storage": {}
                                    })
                                } else if expr.contains("scroll_x") {
                                    json!({
                                        "title": "Firefox BiDi Home",
                                        "scroll_x": 0.0,
                                        "scroll_y": 120.0
                                    })
                                } else if expr.contains("document.title") {
                                    json!("Firefox BiDi Home")
                                } else if expr == "21 * 2" {
                                    json!(42)
                                } else {
                                    json!(true)
                                };
                                json!({ "type": "success", "result": to_bidi_remote(&val) })
                            }
                            _ => json!({}),
                        };
                        let resp = json!({
                            "type": "success",
                            "id": id,
                            "result": result
                        });
                        if ws.send(Message::Text(resp.to_string().into())).await.is_err() {
                            break;
                        }
                    }
                });
            }
        });

        let base = std::env::temp_dir().join(format!(
            "avk-bus-bidi-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let rt = AvalokiteRuntime::open(base.join("data"), base.join("kernels"), None).unwrap();
        rt.pumen_port.store(18777, Ordering::Relaxed);

        let mut ff_profile = AvatarProfile::default();
        ff_profile.name = "Firefox BiDi Avatar".into();
        ff_profile.kernel.kind = KernelKind::Gecko;
        ff_profile.home.data_dir = base.join("ff_home").to_string_lossy().to_string();
        let ff_av = rt.store.upsert_avatar(ff_profile).unwrap();

        let bidi = avk_cdp::wait_for_bidi(bidi_port, std::time::Duration::from_secs(3))
            .await
            .unwrap();
        rt.insert_test_bidi_live_instance(&ff_av.id, bidi, true).await;

        // 1. bidi.status reports connected webdriver_bidi metadata
        let st = execute_pumen(
            &rt,
            PumenRequest {
                command: "bidi.status".into(),
                params: json!({ "avatar_id": ff_av.id }),
            },
            PermissionTier::ReadOnly,
        )
        .await;
        assert!(st.ok, "{st:?}");
        let st_data = st.data.unwrap();
        assert_eq!(st_data["connected"], true);
        assert_eq!(st_data["protocol"], "webdriver_bidi");
        assert_eq!(st_data["port"], bidi_port);
        assert_eq!(st_data["session_id"], "gecko-bidi-001");
        assert_eq!(st_data["browser_name"], "firefox");
        assert_eq!(st_data["browser_version"], "136.0.1");
        assert_eq!(st_data["context_count"], 1);

        // 2. gateway.endpoints reports protocol="webdriver_bidi"
        let gw = execute_pumen(
            &rt,
            PumenRequest {
                command: "gateway.endpoints".into(),
                params: json!({ "avatar_id": ff_av.id }),
            },
            PermissionTier::ReadOnly,
        )
        .await;
        assert!(gw.ok, "{gw:?}");
        let ep0 = &gw.data.unwrap()["endpoints"][0];
        assert_eq!(ep0["protocol"], "webdriver_bidi");
        assert_eq!(
            ep0["gateway_bidi_ws_url"],
            format!("ws://127.0.0.1:18777/cdp/{}/session", ff_av.id)
        );

        // 3. tab.list transparently routed via BiDi
        let tabs = execute_pumen(
            &rt,
            PumenRequest {
                command: "tab.list".into(),
                params: json!({ "avatar_id": ff_av.id }),
            },
            PermissionTier::ReadOnly,
        )
        .await;
        assert!(tabs.ok, "{tabs:?}");
        let tab_arr = tabs.data.unwrap();
        assert_eq!(tab_arr[0]["id"], "FF-CTX-1");
        assert_eq!(tab_arr[0]["title"], "Firefox BiDi Home");

        // 4. debug.eval transparently routed via BiDi (same `{ value }` envelope)
        let ev = execute_pumen(
            &rt,
            PumenRequest {
                command: "debug.eval".into(),
                params: json!({ "avatar_id": ff_av.id, "expression": "21 * 2" }),
            },
            PermissionTier::FullAdmin,
        )
        .await;
        assert!(ev.ok, "{ev:?}");
        assert_eq!(ev.data.unwrap()["value"], 42);

        // 5. cookie.list + cookie.set + cookie.delete via BiDi
        let clist = execute_pumen(
            &rt,
            PumenRequest {
                command: "cookie.list".into(),
                params: json!({ "avatar_id": ff_av.id }),
            },
            PermissionTier::ReadOnly,
        )
        .await;
        assert!(clist.ok, "{clist:?}");
        assert_eq!(clist.data.unwrap()[0]["name"], "ff_tok");

        let cset = execute_pumen(
            &rt,
            PumenRequest {
                command: "cookie.set".into(),
                params: json!({
                    "avatar_id": ff_av.id,
                    "cookie": { "name": "added_c", "value": "val1", "domain": "firefox.test" }
                }),
            },
            PermissionTier::Manage,
        )
        .await;
        assert!(cset.ok, "{cset:?}");
        assert_eq!(cset.data.unwrap()["injected"], 1);

        // 6. page.state, page.markdown, debug.screenshot, page.handle_dialog via BiDi
        let ps = execute_pumen(
            &rt,
            PumenRequest {
                command: "page.state".into(),
                params: json!({ "avatar_id": ff_av.id }),
            },
            PermissionTier::ReadOnly,
        )
        .await;
        assert!(ps.ok, "{ps:?}");
        let ps_data = ps.data.unwrap();
        assert_eq!(ps_data["url"], "https://firefox.test/home");
        assert_eq!(ps_data["http_status"], 200);
        assert_eq!(ps_data["ready_state"], "complete");

        let md = execute_pumen(
            &rt,
            PumenRequest {
                command: "page.markdown".into(),
                params: json!({ "avatar_id": ff_av.id }),
            },
            PermissionTier::ReadOnly,
        )
        .await;
        assert!(md.ok, "{md:?}");
        assert_eq!(md.data.unwrap()["markdown"], "# Firefox BiDi Markdown");

        let shot = execute_pumen(
            &rt,
            PumenRequest {
                command: "debug.screenshot".into(),
                params: json!({ "avatar_id": ff_av.id }),
            },
            PermissionTier::ReadOnly,
        )
        .await;
        assert!(shot.ok, "{shot:?}");
        let shot_data = shot.data.unwrap();
        assert_eq!(shot_data["format"], "png");
        assert_eq!(shot_data["fallback_used"], false);
        assert!(shot_data["byte_len"].as_u64().unwrap() > 0);

        let dlg = execute_pumen(
            &rt,
            PumenRequest {
                command: "page.handle_dialog".into(),
                params: json!({ "avatar_id": ff_av.id, "accept": true, "prompt_text": "yes" }),
            },
            PermissionTier::Manage,
        )
        .await;
        assert!(dlg.ok, "{dlg:?}");
        assert_eq!(dlg.data.unwrap()["ok"], true);

        // 7. bidi.raw (FullAdmin)
        let raw = execute_pumen(
            &rt,
            PumenRequest {
                command: "bidi.raw".into(),
                params: json!({ "avatar_id": ff_av.id, "method": "session.status", "params": {} }),
            },
            PermissionTier::FullAdmin,
        )
        .await;
        assert!(raw.ok, "{raw:?}");
        assert_eq!(raw.data.unwrap()["ready"], true);

        // 8. snapshot.freeze + snapshot.restore via BiDi (Full Firefox semantic freeze/thaw!)
        let snap = execute_pumen(
            &rt,
            PumenRequest {
                command: "snapshot.freeze".into(),
                params: json!({
                    "avatar_id": ff_av.id,
                    "name": "Firefox Semantic Freeze",
                    "include_files": false
                }),
            },
            PermissionTier::Manage,
        )
        .await;
        assert!(snap.ok, "{snap:?}");
        let snap_data = snap.data.unwrap();
        assert_eq!(snap_data["tab_count"], 1);
        assert!(snap_data["cookie_count"].as_u64().unwrap() >= 1);
        let snap_id = snap_data["id"].as_str().unwrap().to_string();

        let restored = execute_pumen(
            &rt,
            PumenRequest {
                command: "snapshot.restore".into(),
                params: json!({ "snapshot_id": snap_id }),
            },
            PermissionTier::Manage,
        )
        .await;
        assert!(restored.ok, "{restored:?}");
        let rest_data = restored.data.unwrap();
        assert_eq!(rest_data["cdp"]["tabs_opened"], 1);
        assert!(rest_data["cdp"]["cookies_restored"].as_u64().unwrap() >= 1);

        let _ = rt.stop_all_avatars().await;
        bidi_srv.abort();
        let _ = avk_win::send_to_recycle_bin(&base);
    }

    #[tokio::test]
    async fn mock_cdp_semantic_tree_page_state_and_markdown_content_negotiation() {
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::Message;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mock_port = listener.local_addr().unwrap().port();
        let mock_srv = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut raw = Vec::with_capacity(2048);
                    let mut tmp = [0u8; 2048];
                    let header_end = loop {
                        let Ok(n) = sock.read(&mut tmp).await else { return };
                        if n == 0 {
                            return;
                        }
                        raw.extend_from_slice(&tmp[..n]);
                        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            break pos;
                        }
                    };
                    let head = String::from_utf8_lossy(&raw[..header_end]).to_string();
                    let path = head
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let is_ws = head.to_ascii_lowercase().contains("upgrade: websocket");

                    if is_ws {
                        let (mut client_side, server_side) = tokio::io::duplex(64 * 1024);
                        let initial = raw;
                        tokio::spawn(async move {
                            let _ = client_side.write_all(&initial).await;
                            let _ = tokio::io::copy_bidirectional(&mut client_side, &mut sock).await;
                        });
                        let Ok(mut ws) = tokio_tungstenite::accept_async(server_side).await else {
                            return;
                        };
                        while let Some(Ok(msg)) = ws.next().await {
                            let Message::Text(txt) = msg else { continue };
                            let req: Value = serde_json::from_str(&txt).unwrap();
                            let id = req["id"].as_u64().unwrap();
                            let method = req["method"].as_str().unwrap_or("");
                            let params = &req["params"];
                            let resp = match method {
                                "Accessibility.getFullAXTree" => json!({
                                    "id": id,
                                    "result": {
                                        "nodes": [
                                            {
                                                "nodeId": "1",
                                                "role": { "value": "RootWebArea" },
                                                "name": { "value": "Avalokite Docs" },
                                                "childIds": ["2", "3"]
                                            },
                                            {
                                                "nodeId": "2",
                                                "role": { "value": "heading" },
                                                "name": { "value": "Overview" },
                                                "properties": [{ "name": "level", "value": { "value": 1 } }],
                                                "childIds": []
                                            },
                                            {
                                                "nodeId": "3",
                                                "role": { "value": "link" },
                                                "name": { "value": "API Reference" },
                                                "backendDOMNodeId": 77,
                                                "properties": [{ "name": "url", "value": { "value": "https://docs.test/api" } }],
                                                "childIds": []
                                            }
                                        ]
                                    }
                                }),
                                "Runtime.evaluate" => {
                                    let expr = params["expression"].as_str().unwrap_or("");
                                    let val = if expr.contains("text/markdown, text/x-markdown") {
                                        json!({
                                            "ok": true,
                                            "source": "content_negotiation",
                                            "url": "https://docs.test/",
                                            "title": "Avalokite Docs",
                                            "alternate_markdown_url": null,
                                            "markdown": "# Negotiated Docs"
                                        })
                                    } else if expr.contains("ready_state") {
                                        json!({
                                            "url": "https://docs.test/",
                                            "title": "Avalokite Docs",
                                            "http_status": 200,
                                            "ready_state": "complete"
                                        })
                                    } else {
                                        json!({})
                                    };
                                    json!({ "id": id, "result": { "result": { "value": val } } })
                                }
                                _ => json!({ "id": id, "result": {} }),
                            };
                            if ws.send(Message::Text(resp.to_string().into())).await.is_err() {
                                break;
                            }
                        }
                        return;
                    }

                    let body = if path == "/json/list" {
                        json!([{
                            "id": "T1",
                            "type": "page",
                            "title": "Avalokite Docs",
                            "url": "https://docs.test/",
                            "webSocketDebuggerUrl": format!("ws://127.0.0.1:{mock_port}/devtools/page/T1")
                        }])
                        .to_string()
                    } else {
                        "{}".to_string()
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });

        let base = std::env::temp_dir().join(format!(
            "avk-bus-axtree-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let rt = AvalokiteRuntime::open(base.join("data"), base.join("kernels"), None).unwrap();
        let _ = rt
            .insert_test_live_instance("av-ax-mock", Some(mock_port), true, 0)
            .await;

        // 1. page.semantic_tree
        let tree_res = execute_pumen(
            &rt,
            PumenRequest {
                command: "page.semantic_tree".into(),
                params: json!({
                    "avatar_id": "av-ax-mock",
                    "max_bytes": 4096,
                    "include_urls": true
                }),
            },
            PermissionTier::ReadOnly,
        )
        .await;
        assert!(tree_res.ok, "{tree_res:?}");
        let td = tree_res.data.unwrap();
        assert_eq!(td["url"], "https://docs.test/");
        assert_eq!(td["http_status"], 200);
        assert_eq!(td["interactive_count"], 1);
        assert!(td["tree"].as_str().unwrap().contains("[i ax1] link \"API Reference\" (https://docs.test/api)"));

        // 2. page.state on CDP
        let st_res = execute_pumen(
            &rt,
            PumenRequest {
                command: "page.state".into(),
                params: json!({ "id": "av-ax-mock" }),
            },
            PermissionTier::ReadOnly,
        )
        .await;
        assert!(st_res.ok, "{st_res:?}");
        let st = st_res.data.unwrap();
        assert_eq!(st["url"], "https://docs.test/");
        assert_eq!(st["title"], "Avalokite Docs");
        assert_eq!(st["http_status"], 200);
        assert_eq!(st["ready_state"], "complete");

        // 3. page.markdown with prefer_content_negotiation: true
        let md_res = execute_pumen(
            &rt,
            PumenRequest {
                command: "page.markdown".into(),
                params: json!({
                    "avatar_id": "av-ax-mock",
                    "prefer_content_negotiation": true
                }),
            },
            PermissionTier::ReadOnly,
        )
        .await;
        assert!(md_res.ok, "{md_res:?}");
        let md = md_res.data.unwrap();
        assert_eq!(md["source"], "content_negotiation");
        assert_eq!(md["markdown"], "# Negotiated Docs");

        // 4. bidi.status on a CDP avatar reports protocol="cdp"
        let bs = execute_pumen(
            &rt,
            PumenRequest {
                command: "bidi.status".into(),
                params: json!({ "avatar_id": "av-ax-mock" }),
            },
            PermissionTier::ReadOnly,
        )
        .await;
        assert!(bs.ok, "{bs:?}");
        let bsd = bs.data.unwrap();
        assert_eq!(bsd["protocol"], "cdp");
        assert_eq!(bsd["connected"], true);
        assert_eq!(bsd["port"], mock_port);
        assert_eq!(bsd["context_count"], 1);

        let _ = rt.stop_all_avatars().await;
        mock_srv.abort();
        let _ = avk_win::send_to_recycle_bin(&base);
    }
}
