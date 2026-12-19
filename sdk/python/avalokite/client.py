"""Zero-dependency Python client for the Avalokite (观世音) loopback Pumen HTTP bus."""

from __future__ import annotations

from dataclasses import dataclass, field
import json
from typing import Any, Dict, List, Optional, Sequence, Union
import urllib.error
import urllib.parse
import urllib.request

SDK_VERSION = "0.0.2"
DEFAULT_PUMEN_URL = "http://127.0.0.1:17890"


@dataclass
class PumenEnvelope:
    """Typed representation of a Pumen RPC response envelope."""

    ok: bool
    data: Any = None
    error: Optional[str] = None
    status: int = 200


class AvalokiteError(RuntimeError):
    """Raised when a Pumen RPC call fails at transport or hypervisor level."""

    def __init__(
        self,
        message: str,
        *,
        command: Optional[str] = None,
        status: Optional[int] = None,
        response: Any = None,
    ) -> None:
        super().__init__(message)
        self.command = command
        self.status = status
        self.response = response


def _compact(mapping: Dict[str, Any]) -> Dict[str, Any]:
    return {k: v for k, v in mapping.items() if v is not None}


@dataclass
class AvalokiteClient:
    """Client for the Avalokite loopback Pumen HTTP command server (`POST /pumen`)."""

    base_url: str = DEFAULT_PUMEN_URL
    timeout: float = 30.0
    endpoint: str = field(init=False)

    def __post_init__(self) -> None:
        cleaned = self.base_url.strip().rstrip("/")
        if cleaned.endswith("/pumen"):
            cleaned = cleaned[: -len("/pumen")]
        self.base_url = cleaned or DEFAULT_PUMEN_URL
        self.endpoint = f"{self.base_url}/pumen"

    def call_raw(self, command: str, params: Optional[Dict[str, Any]] = None) -> PumenEnvelope:
        """Send a Pumen command and return the parsed `PumenEnvelope` without raising on ok=False."""
        payload = json.dumps({"command": command, "params": params or {}}).encode("utf-8")
        req = urllib.request.Request(
            self.endpoint,
            data=payload,
            headers={"Content-Type": "application/json"},
            method="POST",
        )
        status = 200
        try:
            with urllib.request.urlopen(req, timeout=self.timeout) as resp:
                status = getattr(resp, "status", 200)
                raw_bytes = resp.read()
        except urllib.error.HTTPError as exc:
            status = exc.code
            raw_bytes = exc.read() if exc.fp is not None else b""
        except urllib.error.URLError as exc:
            raise AvalokiteError(
                f"Failed to reach Avalokite Pumen endpoint {self.endpoint}: {exc.reason}",
                command=command,
            ) from exc

        text = raw_bytes.decode("utf-8", errors="replace")
        try:
            parsed = json.loads(text) if text else None
        except json.JSONDecodeError as exc:
            raise AvalokiteError(
                f"Invalid JSON from Pumen endpoint (HTTP {status}): {text[:200]}",
                command=command,
                status=status,
            ) from exc

        if not isinstance(parsed, dict):
            raise AvalokiteError(
                f"Unexpected Pumen response shape (HTTP {status})",
                command=command,
                status=status,
                response=parsed,
            )

        return PumenEnvelope(
            ok=bool(parsed.get("ok")),
            data=parsed.get("data"),
            error=parsed.get("error"),
            status=status,
        )

    def call(self, command: str, params: Optional[Dict[str, Any]] = None) -> Any:
        """Execute any Pumen command and return its `data` field, raising `AvalokiteError` on failure."""
        env = self.call_raw(command, params)
        if not env.ok:
            raise AvalokiteError(
                env.error or f"Pumen command '{command}' failed (HTTP {env.status})",
                command=command,
                status=env.status,
                response={"ok": env.ok, "data": env.data, "error": env.error},
            )
        return env.data

    # ─── Health & Playwright CDP Helper ────────────────────────────────────

    def ping(self) -> Dict[str, Any]:
        return self.call("ping")

    def runtime_states(self) -> List[Dict[str, Any]]:
        return self.call("runtime.states")

    def cdp_endpoint(self, avatar_id: str, *, prefer_ws: bool = False) -> str:
        """Return a Playwright-ready CDP endpoint for `chromium.connect_over_cdp(...)`."""
        states = self.runtime_states()
        match = next(
            (s for s in states if isinstance(s, dict) and s.get("avatar_id") == avatar_id and s.get("running")),
            None,
        )
        if match is None:
            raise AvalokiteError(f"Avatar '{avatar_id}' is not running", command="runtime.states")
        if prefer_ws and match.get("cdp_ws_url"):
            return str(match["cdp_ws_url"])
        if match.get("cdp_port"):
            return f"http://127.0.0.1:{match['cdp_port']}"
        if match.get("cdp_ws_url"):
            return str(match["cdp_ws_url"])
        raise AvalokiteError(
            f"Avatar '{avatar_id}' has no active CDP endpoint",
            command="runtime.states",
        )

    def gateway_cdp_url(self, avatar_id: str) -> str:
        """Return the single-port loopback CDP Gateway HTTP base URL for an avatar."""
        encoded = urllib.parse.quote(avatar_id, safe="")
        return f"{self.base_url}/cdp/{encoded}"

    # ─── Avatars & Official Presets ────────────────────────────────────────

    def avatar_list(self) -> Dict[str, Any]:
        return self.call("avatar.list")

    def avatar_get(self, avatar_id: str) -> Dict[str, Any]:
        return self.call("avatar.get", {"id": avatar_id})

    def avatar_upsert(self, profile: Dict[str, Any]) -> Dict[str, Any]:
        return self.call("avatar.upsert", {"profile": profile})

    def avatar_delete(self, avatar_id: str, *, delete_data_dir: bool = True) -> Dict[str, Any]:
        return self.call("avatar.delete", {"id": avatar_id, "delete_data_dir": delete_data_dir})

    def avatar_clone(
        self,
        avatar_id: str,
        *,
        name: Optional[str] = None,
        copy_home_files: bool = True,
    ) -> Dict[str, Any]:
        return self.call(
            "avatar.clone",
            _compact({"id": avatar_id, "name": name, "copy_home_files": copy_home_files}),
        )

    def avatar_batch_create(
        self,
        prefix: str,
        *,
        count: int = 2,
        preset: str = "bare_chromium",
        dojo: Optional[str] = None,
    ) -> List[Dict[str, Any]]:
        return self.call(
            "avatar.batch_create",
            _compact({"prefix": prefix, "count": count, "preset": preset, "dojo": dojo}),
        )

    def avatar_swap_components(
        self,
        target_id: str,
        source_id: str,
        components: Sequence[str],
    ) -> Dict[str, Any]:
        return self.call(
            "avatar.swap_components",
            {"target_id": target_id, "source_id": source_id, "components": list(components)},
        )

    def avatar_launch(self, avatar_id: str) -> Dict[str, Any]:
        return self.call("avatar.launch", {"id": avatar_id})

    def avatar_stop(self, avatar_id: str) -> Dict[str, Any]:
        return self.call("avatar.stop", {"id": avatar_id})

    def avatar_stop_all(self) -> Dict[str, Any]:
        return self.call("avatar.stop_all")

    def preset_list(self) -> List[Dict[str, Any]]:
        return self.call("preset.list")

    def preset_create(self, name: str, preset: str) -> Dict[str, Any]:
        return self.call("preset.create", {"name": name, "preset": preset})

    # ─── Kernels & Browser Takeover ────────────────────────────────────────

    def kernel_list(self) -> List[Dict[str, Any]]:
        return self.call("kernel.list")

    def kernel_matrix(self) -> List[Dict[str, Any]]:
        return self.call("kernel.matrix")

    def kernel_install_hint(self, target: str = "all") -> Dict[str, Any]:
        return self.call("kernel.install_hint", {"target": target})

    def kernel_install_start(
        self,
        target: str = "chromium",
        *,
        proxy_url: Optional[str] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "kernel.install_start",
            _compact({"target": target, "proxy_url": proxy_url}),
        )

    def kernel_install_status(self, *, task_id: Optional[str] = None) -> Dict[str, Any]:
        return self.call("kernel.install_status", _compact({"task_id": task_id}))

    def kernel_register(self, record: Dict[str, Any]) -> Dict[str, Any]:
        return self.call("kernel.register", record)

    def recipe_list(self) -> List[Dict[str, Any]]:
        return self.call("recipe.list")

    def recipe_upsert(self, recipe: Dict[str, Any]) -> Dict[str, Any]:
        return self.call("recipe.upsert", {"recipe": recipe})

    def recipe_delete(self, recipe_id: str) -> Dict[str, Any]:
        return self.call("recipe.delete", {"id": recipe_id})

    def recipe_mobile_ua_presets(self) -> List[Dict[str, Any]]:
        return self.call("recipe.mobile_ua_presets")

    def takeover_inspect(self, directory: str) -> Dict[str, Any]:
        return self.call("takeover.inspect", {"dir": directory})

    def takeover_discover_profiles(self) -> List[Dict[str, Any]]:
        return self.call("takeover.discover_profiles")

    def takeover_probe_binary(self, path: str) -> Dict[str, Any]:
        return self.call("takeover.probe_binary", {"path": path})

    def takeover_live_probe(
        self,
        executable_path: str,
        *,
        isolate_env_dirs: Optional[bool] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "takeover.live_probe",
            _compact(
                {
                    "executable_path": executable_path,
                    "isolate_env_dirs": isolate_env_dirs,
                }
            ),
        )

    def takeover_create(
        self,
        name: str,
        executable_path: str,
        recipe_id: str,
        *,
        source_profile_dir: Optional[str] = None,
        copy_components: Optional[Sequence[str]] = None,
        mobile_emulation: bool = False,
    ) -> Dict[str, Any]:
        return self.call(
            "takeover.create",
            _compact(
                {
                    "name": name,
                    "executable_path": executable_path,
                    "recipe_id": recipe_id,
                    "source_profile_dir": source_profile_dir,
                    "copy_components": list(copy_components or []),
                    "mobile_emulation": mobile_emulation,
                }
            ),
        )

    # ─── Tabs, Cookies, Storage, Cache ─────────────────────────────────────

    def tab_list(self, avatar_id: str) -> List[Dict[str, Any]]:
        return self.call("tab.list", {"id": avatar_id})

    def tab_open(self, avatar_id: str, url: str) -> Dict[str, Any]:
        return self.call("tab.open", {"id": avatar_id, "url": url})

    def tab_close(self, avatar_id: str, tab_id: str) -> Dict[str, Any]:
        return self.call("tab.close", {"id": avatar_id, "tab_id": tab_id})

    def tab_navigate(
        self,
        avatar_id: str,
        url: str,
        *,
        tab_id: Optional[str] = None,
    ) -> Any:
        return self.call("tab.navigate", _compact({"id": avatar_id, "url": url, "tab_id": tab_id}))

    def tab_activate(self, avatar_id: str, tab_id: str) -> Dict[str, Any]:
        return self.call("tab.activate", {"avatar_id": avatar_id, "tab_id": tab_id})

    def cookie_list(self, avatar_id: str) -> List[Dict[str, Any]]:
        return self.call("cookie.list", {"id": avatar_id})

    def cookie_set(
        self,
        avatar_id: str,
        cookie_or_cookies: Union[Dict[str, Any], Sequence[Dict[str, Any]]],
    ) -> Dict[str, Any]:
        if isinstance(cookie_or_cookies, dict):
            return self.call("cookie.set", {"id": avatar_id, "cookie": cookie_or_cookies})
        return self.call("cookie.set", {"id": avatar_id, "cookies": list(cookie_or_cookies)})

    def cookie_delete(
        self,
        avatar_id: str,
        name: str,
        *,
        domain: Optional[str] = None,
        url: Optional[str] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "cookie.delete",
            _compact({"id": avatar_id, "name": name, "domain": domain, "url": url}),
        )

    def cookie_export_netscape(self, avatar_id: str) -> Dict[str, Any]:
        return self.call("cookie.export_netscape", {"id": avatar_id})

    def cookie_import_netscape(self, avatar_id: str, text: str) -> Dict[str, Any]:
        return self.call("cookie.import_netscape", {"id": avatar_id, "text": text})

    def bookmark_list(self, avatar_id: str) -> List[Dict[str, Any]]:
        return self.call("bookmark.list", {"id": avatar_id})

    def bookmark_add(
        self,
        avatar_id: str,
        name: str,
        url: str,
        *,
        folder: Optional[str] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "bookmark.add",
            _compact({"id": avatar_id, "folder": folder, "name": name, "url": url}),
        )

    def bookmark_delete(self, avatar_id: str, url: str) -> Dict[str, Any]:
        return self.call("bookmark.delete", {"id": avatar_id, "url": url})

    def bookmark_merge(self, avatar_id: str, source_dir: str) -> Dict[str, Any]:
        return self.call("bookmark.merge", {"id": avatar_id, "source_dir": source_dir})

    def bookmark_export_html(self, avatar_id: str) -> Dict[str, Any]:
        return self.call("bookmark.export_html", {"id": avatar_id})

    def bookmark_import_html(self, avatar_id: str, html: str) -> Dict[str, Any]:
        return self.call("bookmark.import_html", {"id": avatar_id, "html": html})

    def history_list(
        self,
        avatar_id: str,
        *,
        query: Optional[str] = None,
        limit: Optional[int] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "history.list",
            _compact({"id": avatar_id, "query": query, "limit": limit}),
        )

    def extension_list(self, avatar_id: str) -> List[Dict[str, Any]]:
        return self.call("extension.list", {"id": avatar_id})

    def extension_inspect_dir(self, directory: str) -> Dict[str, Any]:
        return self.call("extension.inspect_dir", {"dir": directory})

    def install_extension_archive(self, avatar_id: str, archive_path: str) -> Dict[str, Any]:
        return self.call(
            "extension.install_archive",
            {"avatar_id": avatar_id, "archive_path": archive_path},
        )

    def library_list(self, *, kind: Optional[str] = None) -> List[Dict[str, Any]]:
        return self.call("library.list", _compact({"kind": kind}))

    def library_upsert(self, template: Dict[str, Any]) -> Dict[str, Any]:
        return self.call("library.upsert", {"template": template})

    def library_delete(self, template_id: str) -> Dict[str, Any]:
        return self.call("library.delete", {"id": template_id})

    def library_apply(self, avatar_id: str, template_id: str) -> Dict[str, Any]:
        return self.call("library.apply", {"avatar_id": avatar_id, "template_id": template_id})

    def identity_verify(
        self,
        avatar_id: str,
        *,
        tab_id: Optional[str] = None,
    ) -> Dict[str, Any]:
        return self.call("identity.verify", _compact({"id": avatar_id, "tab_id": tab_id}))

    def cache_clear(self, avatar_id: str) -> Dict[str, Any]:
        return self.call("cache.clear", {"id": avatar_id})

    def storage_get(self, avatar_id: str, *, tab_id: Optional[str] = None) -> Dict[str, Any]:
        return self.call("storage.get", _compact({"id": avatar_id, "tab_id": tab_id}))

    def storage_set(
        self,
        avatar_id: str,
        key: str,
        value: str,
        *,
        kind: str = "local",
        tab_id: Optional[str] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "storage.set",
            _compact({"id": avatar_id, "key": key, "value": value, "kind": kind, "tab_id": tab_id}),
        )

    def clear_browsing_data(
        self,
        avatar_id: str,
        *,
        clear_cookies: bool = True,
        clear_cache: bool = True,
        clear_storage: bool = False,
        origin: Optional[str] = None,
        tab_id: Optional[str] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "storage.clear_browsing_data",
            _compact(
                {
                    "avatar_id": avatar_id,
                    "clear_cookies": clear_cookies,
                    "clear_cache": clear_cache,
                    "clear_storage": clear_storage,
                    "origin": origin,
                    "tab_id": tab_id,
                }
            ),
        )

    # ─── Agent Visual/Input & DOM Editing ──────────────────────────────────

    def screenshot(
        self,
        avatar_id: str,
        *,
        fmt: str = "png",
        quality: Optional[int] = None,
        full_page: bool = False,
        auto_jpeg_fallback: Optional[bool] = None,
        tab_id: Optional[str] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "debug.screenshot",
            _compact(
                {
                    "id": avatar_id,
                    "format": fmt,
                    "quality": quality,
                    "full_page": full_page,
                    "auto_jpeg_fallback": auto_jpeg_fallback,
                    "tab_id": tab_id,
                }
            ),
        )

    def agent_click(
        self,
        avatar_id: str,
        x: float,
        y: float,
        *,
        button: str = "left",
        tab_id: Optional[str] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "agent.click",
            _compact({"id": avatar_id, "x": x, "y": y, "button": button, "tab_id": tab_id}),
        )

    def agent_type(
        self,
        avatar_id: str,
        text: str,
        *,
        tab_id: Optional[str] = None,
    ) -> Dict[str, Any]:
        return self.call("agent.type", _compact({"id": avatar_id, "text": text, "tab_id": tab_id}))

    def agent_key(
        self,
        avatar_id: str,
        key: str,
        *,
        tab_id: Optional[str] = None,
    ) -> Dict[str, Any]:
        return self.call("agent.key", _compact({"id": avatar_id, "key": key, "tab_id": tab_id}))

    def agent_dom_snapshot(
        self,
        avatar_id: str,
        *,
        tab_id: Optional[str] = None,
        max_nodes: Optional[int] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "agent.dom_snapshot",
            _compact({"id": avatar_id, "tab_id": tab_id, "max_nodes": max_nodes}),
        )

    def agent_act(
        self,
        avatar_id: str,
        target: Optional[str],
        action: str,
        *,
        text: Optional[str] = None,
        value: Optional[str] = None,
        files: Optional[Sequence[str]] = None,
        smooth: Optional[bool] = None,
        wait_actionable: Optional[bool] = None,
        timeout_ms: Optional[int] = None,
        tab_id: Optional[str] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "agent.act",
            _compact(
                {
                    "id": avatar_id,
                    "target": target,
                    "action": action,
                    "text": text,
                    "value": value,
                    "files": list(files) if files is not None else None,
                    "smooth": smooth,
                    "wait_actionable": wait_actionable,
                    "timeout_ms": timeout_ms,
                    "tab_id": tab_id,
                }
            ),
        )

    def agent_scroll_wheel(
        self,
        avatar_id: str,
        *,
        x: Optional[float] = None,
        y: Optional[float] = None,
        delta_x: Optional[float] = None,
        delta_y: Optional[float] = None,
        smooth: Optional[bool] = None,
        tab_id: Optional[str] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "agent.scroll_wheel",
            _compact(
                {
                    "avatar_id": avatar_id,
                    "x": x,
                    "y": y,
                    "delta_x": delta_x,
                    "delta_y": delta_y,
                    "smooth": smooth,
                    "tab_id": tab_id,
                }
            ),
        )

    def eval_js(
        self,
        avatar_id: str,
        expression: str,
        *,
        tab_id: Optional[str] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "debug.eval",
            _compact({"id": avatar_id, "expression": expression, "tab_id": tab_id}),
        )

    def cdp_raw(
        self,
        avatar_id: str,
        method: str,
        params: Optional[Dict[str, Any]] = None,
        *,
        tab_id: Optional[str] = None,
    ) -> Any:
        return self.call(
            "debug.cdp_raw",
            _compact({"id": avatar_id, "method": method, "params": params or {}, "tab_id": tab_id}),
        )

    def replace_page(
        self,
        avatar_id: str,
        html: str,
        *,
        tab_id: Optional[str] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "debug.replace_page",
            _compact({"id": avatar_id, "html": html, "tab_id": tab_id}),
        )

    # ─── Per-Avatar Local Micro-Proxy ──────────────────────────────────────

    def proxy_seclusion(self, avatar_id: str, offline: bool) -> Dict[str, Any]:
        return self.call("proxy.seclusion", {"id": avatar_id, "offline": bool(offline)})

    def proxy_rules_set(self, avatar_id: str, rules: Sequence[Dict[str, Any]]) -> Dict[str, Any]:
        return self.call("proxy.rules_set", {"id": avatar_id, "rules": list(rules)})

    def proxy_traffic(self, avatar_id: str, *, limit: int = 50) -> List[Dict[str, Any]]:
        return self.call("proxy.traffic", {"id": avatar_id, "limit": limit})

    # ─── Snapshots & Fajuan Packaging ──────────────────────────────────────

    def snapshot_freeze(
        self,
        avatar_id: str,
        *,
        name: str = "快速冻结快照",
        include_files: bool = True,
        notes: str = "",
    ) -> Dict[str, Any]:
        return self.call(
            "snapshot.freeze",
            {"id": avatar_id, "name": name, "include_files": include_files, "notes": notes},
        )

    def snapshot_list(self, *, avatar_id: Optional[str] = None) -> List[Dict[str, Any]]:
        return self.call("snapshot.list", _compact({"avatar_id": avatar_id}))

    def snapshot_restore(self, snapshot_id: str) -> Dict[str, Any]:
        return self.call("snapshot.restore", {"snapshot_id": snapshot_id})

    def snapshot_delete(self, snapshot_id: str) -> Dict[str, Any]:
        return self.call("snapshot.delete", {"snapshot_id": snapshot_id})

    def snapshot_diff(self, snapshot_a: str, snapshot_b: str) -> Dict[str, Any]:
        return self.call("snapshot.diff", {"snapshot_a": snapshot_a, "snapshot_b": snapshot_b})

    def snapshot_hot_freeze(
        self,
        avatar_id: str,
        *,
        name: Optional[str] = None,
        include_files: Optional[bool] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "snapshot.hot_freeze",
            _compact({"id": avatar_id, "name": name, "include_files": include_files}),
        )

    def snapshot_hot_thaw(
        self,
        avatar_id: str,
        *,
        snapshot_id: Optional[str] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "snapshot.hot_thaw",
            _compact({"id": avatar_id, "snapshot_id": snapshot_id}),
        )

    def pack_export(
        self,
        avatar_id: str,
        out_path: str,
        *,
        components: Optional[Sequence[str]] = None,
        include_home_files: bool = True,
        password: Optional[str] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "pack.export",
            _compact(
                {
                    "id": avatar_id,
                    "out_path": out_path,
                    "components": list(components or []),
                    "include_home_files": include_home_files,
                    "password": password,
                }
            ),
        )

    def pack_import(
        self,
        pack_path: str,
        *,
        password: Optional[str] = None,
        into_avatar_id: Optional[str] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "pack.import",
            _compact(
                {
                    "pack_path": pack_path,
                    "password": password,
                    "into_avatar_id": into_avatar_id,
                }
            ),
        )

    # ─── Protocol Routing, Windows, Schedules, Journal ─────────────────────

    def route_list(self) -> List[Dict[str, Any]]:
        return self.call("route.list")

    def route_upsert(self, rule: Dict[str, Any]) -> Dict[str, Any]:
        return self.call("route.upsert", rule)

    def route_delete(self, rule_id: str) -> Dict[str, Any]:
        return self.call("route.delete", {"id": rule_id})

    def dispatch_url(self, url: str, *, avatar_id: Optional[str] = None) -> Dict[str, Any]:
        return self.call("route.dispatch", _compact({"url": url, "avatar_id": avatar_id}))

    def route_pending_list(self) -> List[Dict[str, Any]]:
        return self.call("route.pending_list")

    def route_resolve_pending(
        self,
        pending_id: str,
        *,
        avatar_id: Optional[str] = None,
        remember_host_rule: bool = False,
        dismiss: bool = False,
    ) -> Dict[str, Any]:
        return self.call(
            "route.resolve_pending",
            _compact(
                {
                    "pending_id": pending_id,
                    "avatar_id": avatar_id,
                    "remember_host_rule": remember_host_rule,
                    "dismiss": dismiss,
                }
            ),
        )

    def protocol_status(self, scheme: str) -> Dict[str, Any]:
        return self.call("protocol.status", {"scheme": scheme})

    def protocol_register(self, scheme: str, *, cli_path: Optional[str] = None) -> Dict[str, Any]:
        return self.call("protocol.register", _compact({"scheme": scheme, "cli_path": cli_path}))

    def protocol_unregister(self, scheme: str) -> Dict[str, Any]:
        return self.call("protocol.unregister", {"scheme": scheme})

    def window_list(self) -> List[Dict[str, Any]]:
        return self.call("window.list")

    def window_arrange(
        self,
        mode: str = "tile",
        *,
        avatar_ids: Optional[Sequence[str]] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "window.arrange",
            _compact({"mode": mode, "avatar_ids": list(avatar_ids) if avatar_ids else None}),
        )

    def schedule_list(self) -> List[Dict[str, Any]]:
        return self.call("schedule.list")

    def schedule_upsert(self, rule: Dict[str, Any]) -> Dict[str, Any]:
        return self.call("schedule.upsert", rule)

    def schedule_delete(self, rule_id: str) -> Dict[str, Any]:
        return self.call("schedule.delete", {"id": rule_id})

    def journal_list(self, *, limit: int = 100) -> List[Dict[str, Any]]:
        return self.call("journal.list", {"limit": limit})

    # ─── Low-Level Process & Memory Inspection ─────────────────────────────

    def debug_procs(self, avatar_id: str) -> List[Dict[str, Any]]:
        return self.call("debug.procs", {"id": avatar_id})

    def debug_suspend(self, avatar_id: str) -> Dict[str, Any]:
        return self.call("debug.suspend", {"id": avatar_id})

    def debug_resume(self, avatar_id: str) -> Dict[str, Any]:
        return self.call("debug.resume", {"id": avatar_id})

    def debug_modules(
        self,
        avatar_id: str,
        *,
        pid: Optional[int] = None,
    ) -> List[Dict[str, Any]]:
        return self.call("debug.modules", _compact({"id": avatar_id, "pid": pid}))

    def debug_memory_map(
        self,
        avatar_id: str,
        *,
        pid: Optional[int] = None,
        limit: int = 64,
    ) -> List[Dict[str, Any]]:
        return self.call(
            "debug.memory_map",
            _compact({"id": avatar_id, "pid": pid, "limit": limit}),
        )

    def debug_read_memory(
        self,
        avatar_id: str,
        address: Union[str, int],
        *,
        pid: Optional[int] = None,
        size: int = 256,
    ) -> Dict[str, Any]:
        return self.call(
            "debug.read_memory",
            _compact({"id": avatar_id, "address": address, "pid": pid, "size": size}),
        )

    def debug_search_memory(
        self,
        avatar_id: str,
        query: str,
        *,
        pid: Optional[int] = None,
        hex_mode: bool = False,
        max_matches: int = 32,
    ) -> List[Dict[str, Any]]:
        return self.call(
            "debug.search_memory",
            _compact(
                {
                    "id": avatar_id,
                    "pid": pid,
                    "query": query,
                    "hex_mode": hex_mode,
                    "max_matches": max_matches,
                }
            ),
        )

    def debug_metrics(self, avatar_id: str) -> Dict[str, Any]:
        return self.call("debug.metrics", {"avatar_id": avatar_id})

    def debug_extract_strings(
        self,
        avatar_id: str,
        *,
        pid: Optional[int] = None,
        min_len: int = 6,
        max_results: int = 100,
    ) -> List[Dict[str, Any]]:
        return self.call(
            "debug.extract_strings",
            _compact(
                {
                    "avatar_id": avatar_id,
                    "pid": pid,
                    "min_len": min_len,
                    "max_results": max_results,
                }
            ),
        )

    # ─── Offline Preferences Surgery & Home Deconstruction / Transplant ────

    def prefs_get(
        self,
        avatar_id: str,
        *,
        dot_path: Optional[str] = None,
    ) -> Dict[str, Any]:
        return self.call("prefs.get", _compact({"avatar_id": avatar_id, "dot_path": dot_path}))

    def prefs_set(self, avatar_id: str, patch: Dict[str, Any]) -> Dict[str, Any]:
        return self.call("prefs.set", {"avatar_id": avatar_id, "patch": patch})

    def home_deconstruct(
        self,
        *,
        avatar_id: Optional[str] = None,
        source_dir: Optional[str] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "home.deconstruct",
            _compact({"avatar_id": avatar_id, "source_dir": source_dir}),
        )

    def home_transplant(
        self,
        target_avatar_id: str,
        slices: Sequence[str],
        *,
        source_avatar_id: Optional[str] = None,
        source_dir: Optional[str] = None,
        force: Optional[bool] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "home.transplant",
            _compact(
                {
                    "source_avatar_id": source_avatar_id,
                    "source_dir": source_dir,
                    "target_avatar_id": target_avatar_id,
                    "slices": list(slices),
                    "force": force,
                }
            ),
        )

    # ─── Batch Avatar Orchestration ────────────────────────────────────────

    def avatar_batch_clone(
        self,
        source_avatar_id: str,
        count: int,
        *,
        name_prefix: Optional[str] = None,
        copy_data: bool = True,
    ) -> List[Dict[str, Any]]:
        return self.call(
            "avatar.batch_clone",
            _compact(
                {
                    "source_avatar_id": source_avatar_id,
                    "count": count,
                    "name_prefix": name_prefix,
                    "copy_data": copy_data,
                }
            ),
        )

    def avatar_batch_launch(self, avatar_ids: Sequence[str]) -> Dict[str, Any]:
        return self.call("avatar.batch_launch", {"avatar_ids": list(avatar_ids)})

    def avatar_batch_stop(self, avatar_ids: Sequence[str]) -> Dict[str, Any]:
        return self.call("avatar.batch_stop", {"avatar_ids": list(avatar_ids)})

    def avatar_batch_apply_library(
        self,
        avatar_ids: Sequence[str],
        template_id: str,
    ) -> Dict[str, Any]:
        return self.call(
            "avatar.batch_apply_library",
            {"avatar_ids": list(avatar_ids), "template_id": template_id},
        )

    # ─── Live Cache Storage, IndexedDB, HAR & Page Super-Controls ──────────

    def storage_cache_list(
        self,
        avatar_id: str,
        *,
        origin: Optional[str] = None,
        tab_id: Optional[str] = None,
    ) -> List[Dict[str, Any]]:
        return self.call(
            "storage.cache_list",
            _compact({"avatar_id": avatar_id, "origin": origin, "tab_id": tab_id}),
        )

    def storage_cache_put(
        self,
        avatar_id: str,
        cache_name: str,
        url: str,
        body: str,
        *,
        status: int = 200,
        content_type: str = "text/plain; charset=utf-8",
        tab_id: Optional[str] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "storage.cache_put",
            _compact(
                {
                    "avatar_id": avatar_id,
                    "cache_name": cache_name,
                    "url": url,
                    "status": status,
                    "content_type": content_type,
                    "body": body,
                    "tab_id": tab_id,
                }
            ),
        )

    def storage_cache_delete(
        self,
        avatar_id: str,
        cache_name: str,
        url: str,
        *,
        tab_id: Optional[str] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "storage.cache_delete",
            _compact(
                {
                    "avatar_id": avatar_id,
                    "cache_name": cache_name,
                    "url": url,
                    "tab_id": tab_id,
                }
            ),
        )

    def storage_indexeddb_list(
        self,
        avatar_id: str,
        *,
        origin: Optional[str] = None,
        tab_id: Optional[str] = None,
    ) -> List[Dict[str, Any]]:
        return self.call(
            "storage.indexeddb_list",
            _compact({"avatar_id": avatar_id, "origin": origin, "tab_id": tab_id}),
        )

    def network_export_har(
        self,
        avatar_id: str,
        *,
        tab_id: Optional[str] = None,
    ) -> Dict[str, Any]:
        return self.call("network.export_har", _compact({"avatar_id": avatar_id, "tab_id": tab_id}))

    def page_pdf(
        self,
        avatar_id: str,
        *,
        landscape: bool = False,
        print_background: bool = True,
        tab_id: Optional[str] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "page.pdf",
            _compact(
                {
                    "avatar_id": avatar_id,
                    "landscape": landscape,
                    "print_background": print_background,
                    "tab_id": tab_id,
                }
            ),
        )

    def page_wait_for(
        self,
        avatar_id: str,
        *,
        wait_until: Optional[str] = None,
        selector: Optional[str] = None,
        text: Optional[str] = None,
        url_contains: Optional[str] = None,
        wait_script: Optional[str] = None,
        timeout_ms: int = 5000,
        tab_id: Optional[str] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "page.wait_for",
            _compact(
                {
                    "avatar_id": avatar_id,
                    "wait_until": wait_until,
                    "selector": selector,
                    "text": text,
                    "url_contains": url_contains,
                    "wait_script": wait_script,
                    "timeout_ms": timeout_ms,
                    "tab_id": tab_id,
                }
            ),
        )

    def page_scroll(
        self,
        avatar_id: str,
        *,
        x: Optional[float] = None,
        y: Optional[float] = None,
        delta_x: Optional[float] = None,
        delta_y: Optional[float] = None,
        selector: Optional[str] = None,
        tab_id: Optional[str] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "page.scroll",
            _compact(
                {
                    "avatar_id": avatar_id,
                    "x": x,
                    "y": y,
                    "delta_x": delta_x,
                    "delta_y": delta_y,
                    "selector": selector,
                    "tab_id": tab_id,
                }
            ),
        )

    def page_emulate_media(
        self,
        avatar_id: str,
        *,
        media: Optional[str] = None,
        color_scheme: Optional[str] = None,
        reduced_motion: Optional[str] = None,
        tab_id: Optional[str] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "page.emulate_media",
            _compact(
                {
                    "avatar_id": avatar_id,
                    "media": media,
                    "color_scheme": color_scheme,
                    "reduced_motion": reduced_motion,
                    "tab_id": tab_id,
                }
            ),
        )

    def page_set_download_dir(self, avatar_id: str, download_path: str) -> Dict[str, Any]:
        return self.call(
            "page.set_download_dir",
            {"avatar_id": avatar_id, "download_path": download_path},
        )

    # ─── Per-Avatar Virtual Hosts, Host Blocklist, Latency & Traffic Clear ─

    def proxy_set_host_overrides(
        self,
        avatar_id: str,
        host_overrides: Dict[str, str],
    ) -> Dict[str, Any]:
        return self.call(
            "proxy.set_host_overrides",
            {"avatar_id": avatar_id, "host_overrides": dict(host_overrides)},
        )

    def proxy_set_blocked_hosts(
        self,
        avatar_id: str,
        blocked_hosts: Sequence[str],
    ) -> Dict[str, Any]:
        return self.call(
            "proxy.set_blocked_hosts",
            {"avatar_id": avatar_id, "blocked_hosts": list(blocked_hosts)},
        )

    def proxy_set_latency(self, avatar_id: str, latency_ms: int) -> Dict[str, Any]:
        return self.call(
            "proxy.set_latency",
            {"avatar_id": avatar_id, "latency_ms": int(latency_ms)},
        )

    def proxy_traffic_clear(self, avatar_id: str) -> Dict[str, Any]:
        return self.call("proxy.traffic_clear", {"avatar_id": avatar_id})

    def proxy_set_resource_block(
        self,
        avatar_id: str,
        blocked_resource_types: Sequence[str],
    ) -> Dict[str, Any]:
        return self.call(
            "proxy.set_resource_block",
            {
                "avatar_id": avatar_id,
                "blocked_resource_types": list(blocked_resource_types),
            },
        )

    def proxy_set_ssrf_guard(
        self,
        avatar_id: str,
        block_private_networks: bool,
        *,
        blocked_cidrs: Optional[Sequence[str]] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "proxy.set_ssrf_guard",
            _compact(
                {
                    "avatar_id": avatar_id,
                    "block_private_networks": bool(block_private_networks),
                    "blocked_cidrs": list(blocked_cidrs) if blocked_cidrs is not None else None,
                }
            ),
        )

    def proxy_set_easylist(
        self,
        avatar_id: str,
        enabled: bool,
        *,
        rules: Optional[Sequence[str]] = None,
        use_builtin_trackers: Optional[bool] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "proxy.set_easylist",
            _compact(
                {
                    "avatar_id": avatar_id,
                    "enabled": bool(enabled),
                    "rules": list(rules) if rules is not None else None,
                    "use_builtin_trackers": use_builtin_trackers,
                }
            ),
        )

    def proxy_set_rate_limit(
        self,
        avatar_id: str,
        host_rate_limit_ms: int,
        *,
        host_rate_limit_burst: Optional[int] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "proxy.set_rate_limit",
            _compact(
                {
                    "avatar_id": avatar_id,
                    "host_rate_limit_ms": int(host_rate_limit_ms),
                    "host_rate_limit_burst": (
                        int(host_rate_limit_burst) if host_rate_limit_burst is not None else None
                    ),
                }
            ),
        )

    # ─── AI Extraction, Forensic Mirror, WebMCP, Dialogs, Time Freeze & Visual Diff

    def page_markdown(
        self,
        avatar_id: str,
        *,
        strip_mode: Optional[str] = None,
        selector: Optional[str] = None,
        max_bytes: Optional[int] = None,
        include_frames: Optional[bool] = None,
        prefer_content_negotiation: Optional[bool] = None,
        tab_id: Optional[str] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "page.markdown",
            _compact(
                {
                    "avatar_id": avatar_id,
                    "strip_mode": strip_mode,
                    "selector": selector,
                    "max_bytes": max_bytes,
                    "include_frames": include_frames,
                    "prefer_content_negotiation": prefer_content_negotiation,
                    "tab_id": tab_id,
                }
            ),
        )

    def page_semantic_tree(
        self,
        avatar_id: str,
        *,
        max_bytes: Optional[int] = None,
        include_urls: Optional[bool] = None,
        tab_id: Optional[str] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "page.semantic_tree",
            _compact(
                {
                    "avatar_id": avatar_id,
                    "max_bytes": max_bytes,
                    "include_urls": include_urls,
                    "tab_id": tab_id,
                }
            ),
        )

    def page_state(
        self,
        avatar_id: str,
        *,
        tab_id: Optional[str] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "page.state",
            _compact({"avatar_id": avatar_id, "tab_id": tab_id}),
        )

    def page_structured_data(
        self,
        avatar_id: str,
        *,
        tab_id: Optional[str] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "page.structured_data",
            _compact({"avatar_id": avatar_id, "tab_id": tab_id}),
        )

    def page_mirror_capture(
        self,
        avatar_id: str,
        *,
        out_dir: Optional[str] = None,
        max_assets: Optional[int] = None,
        tab_id: Optional[str] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "page.mirror_capture",
            _compact(
                {
                    "avatar_id": avatar_id,
                    "out_dir": out_dir,
                    "max_assets": max_assets,
                    "tab_id": tab_id,
                }
            ),
        )

    def page_handle_dialog(
        self,
        avatar_id: str,
        *,
        accept: Optional[bool] = None,
        prompt_text: Optional[str] = None,
        arm_upcoming: Optional[bool] = None,
        tab_id: Optional[str] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "page.handle_dialog",
            _compact(
                {
                    "avatar_id": avatar_id,
                    "accept": accept,
                    "prompt_text": prompt_text,
                    "arm_upcoming": arm_upcoming,
                    "tab_id": tab_id,
                }
            ),
        )

    def page_webmcp_list(
        self,
        avatar_id: str,
        *,
        tab_id: Optional[str] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "page.webmcp_list",
            _compact({"avatar_id": avatar_id, "tab_id": tab_id}),
        )

    def page_webmcp_call(
        self,
        avatar_id: str,
        tool_name: str,
        arguments: Optional[Dict[str, Any]] = None,
        *,
        tab_id: Optional[str] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "page.webmcp_call",
            _compact(
                {
                    "avatar_id": avatar_id,
                    "tool_name": tool_name,
                    "arguments": arguments if arguments is not None else {},
                    "tab_id": tab_id,
                }
            ),
        )

    def page_time_pump(
        self,
        avatar_id: str,
        *,
        dt_ms: Optional[float] = None,
        frames: Optional[int] = None,
        reseed: Optional[int] = None,
        tab_id: Optional[str] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "page.time_pump",
            _compact(
                {
                    "avatar_id": avatar_id,
                    "dt_ms": dt_ms,
                    "frames": frames,
                    "reseed": reseed,
                    "tab_id": tab_id,
                }
            ),
        )

    def snapshot_visual_diff(
        self,
        image_a_base64: str,
        image_b_base64: str,
        *,
        avatar_id: Optional[str] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "snapshot.visual_diff",
            _compact(
                {
                    "avatar_id": avatar_id,
                    "image_a_base64": image_a_base64,
                    "image_b_base64": image_b_base64,
                }
            ),
        )

    def debug_toggle_inpage_devtools(
        self,
        avatar_id: str,
        *,
        enable: Optional[bool] = None,
        persist: Optional[bool] = None,
        tab_id: Optional[str] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "debug.toggle_inpage_devtools",
            _compact(
                {
                    "avatar_id": avatar_id,
                    "enable": enable,
                    "persist": persist,
                    "tab_id": tab_id,
                }
            ),
        )

    # ─── Action Recorder, Deterministic Replay, CDP Gateway & System Doctor ─

    def script_record_start(
        self,
        *,
        avatar_id: Optional[str] = None,
        name: Optional[str] = None,
        description: Optional[str] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "script.record_start",
            _compact({"avatar_id": avatar_id, "name": name, "description": description}),
        )

    def script_record_stop(
        self,
        *,
        save: Optional[bool] = None,
        name: Optional[str] = None,
        description: Optional[str] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "script.record_stop",
            _compact({"save": save, "name": name, "description": description}),
        )

    def script_list(self) -> Dict[str, Any]:
        return self.call("script.list")

    def script_delete(self, script_id: str) -> Dict[str, Any]:
        return self.call("script.delete", {"id": script_id})

    def script_export(
        self,
        script_id: str,
        *,
        fmt: Optional[str] = None,
        pumen_port: Optional[int] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "script.export",
            _compact({"id": script_id, "format": fmt, "pumen_port": pumen_port}),
        )

    def script_run(
        self,
        script_id: str,
        *,
        avatar_id: Optional[str] = None,
        read_only: Optional[bool] = None,
        stop_on_error: Optional[bool] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "script.run",
            _compact(
                {
                    "id": script_id,
                    "avatar_id": avatar_id,
                    "read_only": read_only,
                    "stop_on_error": stop_on_error,
                }
            ),
        )

    def gateway_endpoints(self, *, avatar_id: Optional[str] = None) -> Dict[str, Any]:
        return self.call("gateway.endpoints", _compact({"avatar_id": avatar_id}))

    def system_doctor(self) -> Dict[str, Any]:
        return self.call("system.doctor")

    def system_env_keys(self) -> Dict[str, Any]:
        return self.call("system.env_keys")

    # ─── Fast Browserless Fetch & WebDriver BiDi ───────────────────────────

    def fast_fetch(
        self,
        url: str,
        *,
        mode: Optional[str] = None,
        strip_mode: Optional[str] = None,
        max_bytes: Optional[int] = None,
        prefer_markdown: Optional[bool] = None,
        user_agent: Optional[str] = None,
        headers: Optional[Dict[str, str]] = None,
        proxy_url: Optional[str] = None,
        block_private_networks: Optional[bool] = None,
        blocked_cidrs: Optional[Sequence[str]] = None,
        easylist_enabled: Optional[bool] = None,
        easylist_rules: Optional[Sequence[str]] = None,
        session_id: Optional[str] = None,
        rate_limit_ms: Optional[int] = None,
        insecure_tls: Optional[bool] = None,
        timeout_ms: Optional[int] = None,
    ) -> Dict[str, Any]:
        return self.call(
            "fast.fetch",
            _compact(
                {
                    "url": url,
                    "mode": mode,
                    "strip_mode": strip_mode,
                    "max_bytes": max_bytes,
                    "prefer_markdown": prefer_markdown,
                    "user_agent": user_agent,
                    "headers": dict(headers) if headers is not None else None,
                    "proxy_url": proxy_url,
                    "block_private_networks": block_private_networks,
                    "blocked_cidrs": list(blocked_cidrs) if blocked_cidrs is not None else None,
                    "easylist_enabled": easylist_enabled,
                    "easylist_rules": list(easylist_rules) if easylist_rules is not None else None,
                    "session_id": session_id,
                    "rate_limit_ms": rate_limit_ms,
                    "insecure_tls": insecure_tls,
                    "timeout_ms": timeout_ms,
                }
            ),
        )

    def fast_session_list(self) -> Dict[str, Any]:
        return self.call("fast.session_list")

    def fast_session_clear(self, *, session_id: Optional[str] = None) -> Dict[str, Any]:
        return self.call("fast.session_clear", _compact({"session_id": session_id}))

    def bidi_status(self, avatar_id: str) -> Dict[str, Any]:
        return self.call("bidi.status", {"avatar_id": avatar_id})

    def bidi_raw(
        self,
        avatar_id: str,
        method: str,
        params: Optional[Dict[str, Any]] = None,
    ) -> Any:
        return self.call(
            "bidi.raw",
            _compact({"avatar_id": avatar_id, "method": method, "params": params}),
        )
