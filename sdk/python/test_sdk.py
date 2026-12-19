"""Self-contained unittest suite for the Avalokite Python SDK (stub + optional live mode)."""

from __future__ import annotations

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
import sys
import threading
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from avalokite import AvalokiteClient, AvalokiteError, SDK_VERSION


class AvalokiteStubSdkTests(unittest.TestCase):
    def setUp(self) -> None:
        self.recorded: list[dict] = []
        recorded = self.recorded

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, fmt: str, *args: object) -> None:
                return

            def do_POST(self) -> None:
                if self.path != "/pumen":
                    self._send_json(404, {"ok": False, "error": "not found"})
                    return
                length = int(self.headers.get("Content-Length", "0"))
                raw = self.rfile.read(length)
                env = json.loads(raw.decode("utf-8"))
                recorded.append(env)

                cmd = env.get("command")
                if cmd == "force.error":
                    self._send_json(400, {"ok": False, "error": "permission denied: test"})
                    return
                if cmd == "ping":
                    self._send_json(
                        200,
                        {
                            "ok": True,
                            "data": {
                                "app": "Avalokite",
                                "name_zh": "观世音",
                                "version": SDK_VERSION,
                            },
                        },
                    )
                    return
                if cmd == "runtime.states":
                    self._send_json(
                        200,
                        {
                            "ok": True,
                            "data": [
                                {
                                    "avatar_id": "av-py-1",
                                    "running": True,
                                    "suspended": False,
                                    "pid": 5150,
                                    "cdp_port": 9333,
                                    "cdp_ws_url": "ws://127.0.0.1:9333/devtools/browser/py",
                                }
                            ],
                        },
                    )
                    return

                self._send_json(
                    200,
                    {
                        "ok": True,
                        "data": {
                            "echoed_command": cmd,
                            "echoed_params": env.get("params", {}),
                        },
                    },
                )

            def _send_json(self, status: int, body: dict) -> None:
                raw = json.dumps(body).encode("utf-8")
                self.send_response(status)
                self.send_header("Content-Type", "application/json; charset=utf-8")
                self.send_header("Content-Length", str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        host, port = self.server.server_address
        self.client = AvalokiteClient(base_url=f"http://{host}:{port}")

    def tearDown(self) -> None:
        self.server.shutdown()
        self.server.server_close()

    def _find_call(self, command: str) -> dict:
        for item in self.recorded:
            if item.get("command") == command:
                return item
        self.fail(f"Expected Pumen call '{command}' was not recorded")

    def test_full_method_envelopes_and_cdp_helper(self) -> None:
        c = self.client

        ping = c.ping()
        self.assertEqual(ping["app"], "Avalokite")
        self.assertEqual(ping["version"], SDK_VERSION)

        # CDP endpoint helper for Playwright connect_over_cdp
        self.assertEqual(c.cdp_endpoint("av-py-1"), "http://127.0.0.1:9333")
        self.assertEqual(
            c.cdp_endpoint("av-py-1", prefer_ws=True),
            "ws://127.0.0.1:9333/devtools/browser/py",
        )
        with self.assertRaises(AvalokiteError):
            c.cdp_endpoint("not-running-id")
        self.assertEqual(c.gateway_cdp_url("av-py-1"), f"{c.base_url}/cdp/av-py-1")

        # Avatars & Presets
        c.avatar_list()
        c.preset_list()
        c.preset_create("Agent-PY", "agent_headed")
        c.avatar_launch("av-py-1")
        c.avatar_stop("av-py-1")
        c.avatar_clone("av-py-1", name="Clone-PY", copy_home_files=False)

        # Tabs, Cookies, Storage
        c.tab_list("av-py-1")
        c.tab_open("av-py-1", "https://example.com")
        c.tab_navigate("av-py-1", "https://example.org", tab_id="t-1")
        c.cookie_list("av-py-1")
        c.cookie_set("av-py-1", {"name": "sid", "value": "xyz", "domain": ".example.com"})
        c.cookie_set("av-py-1", [{"name": "a", "value": "b", "domain": ".example.com"}])
        c.storage_get("av-py-1")
        c.storage_set("av-py-1", "k", "v", kind="session")

        # Visual / Agent / JS / Page replace
        c.screenshot("av-py-1", fmt="png", full_page=True)
        c.agent_click("av-py-1", 40, 80, button="left")
        c.agent_type("av-py-1", "avalokite")
        c.agent_key("av-py-1", "Enter")
        c.eval_js("av-py-1", "1 + 1")
        c.replace_page("av-py-1", "<h1>OK</h1>")

        # Proxy, Snapshots, Pack, Takeover, Dispatch, Debug
        c.proxy_seclusion("av-py-1", True)
        c.proxy_rules_set("av-py-1", [{"name": "rule-1", "url_pattern": "*"}])
        c.proxy_traffic("av-py-1", limit=20)
        c.snapshot_freeze("av-py-1", name="py-snap", include_files=False)
        c.snapshot_restore("snap-1")
        c.pack_export("av-py-1", "export.avpack", password="pw")
        c.pack_import("export.avpack", password="pw", into_avatar_id="av-py-2")
        c.takeover_inspect(r"C:\Temp\Profile")
        c.takeover_create(
            "Edge-PY",
            r"C:\Edge\msedge.exe",
            "edge-installed",
            mobile_emulation=True,
        )
        c.dispatch_url("https://example.org/s/demo", avatar_id="av-py-1")
        c.debug_procs("av-py-1")
        c.debug_suspend("av-py-1")
        c.debug_resume("av-py-1")
        c.debug_modules("av-py-1", pid=5150)
        c.debug_memory_map("av-py-1", pid=5150, limit=32)
        c.debug_search_memory("av-py-1", "AVK", pid=5150, hex_mode=False, max_matches=16)

        # Wave 2 deep hypervisor methods
        c.bookmark_list("av-py-1")
        c.bookmark_add("av-py-1", "Rust", "https://www.rust-lang.org/", folder="bookmark_bar/Dev")
        c.bookmark_delete("av-py-1", "https://www.rust-lang.org/")
        c.bookmark_merge("av-py-1", r"C:\Temp\OtherProfile")
        c.bookmark_export_html("av-py-1")
        c.bookmark_import_html("av-py-1", "<!DOCTYPE NETSCAPE-Bookmark-file-1>")
        c.history_list("av-py-1", query="example", limit=50)
        c.extension_list("av-py-1")
        c.extension_inspect_dir(r"C:\Temp\Ext")
        c.cookie_export_netscape("av-py-1")
        c.cookie_import_netscape("av-py-1", ".example.com\tTRUE\t/\tFALSE\t0\tk\tv\n")
        c.library_list(kind="identity")
        c.library_upsert({"id": "tpl:custom:py", "kind": "identity", "name": "Py", "payload": {}})
        c.library_delete("tpl:custom:py")
        c.library_apply("av-py-1", "tpl:id:win11-chrome")
        c.kernel_install_start("chromium", proxy_url="http://127.0.0.1:10808")
        c.kernel_install_status(task_id="task-py")
        c.takeover_discover_profiles()
        c.identity_verify("av-py-1")
        c.agent_dom_snapshot("av-py-1", max_nodes=80)
        c.agent_act("av-py-1", "e1", "type", text="hello")
        c.snapshot_diff("snap-a", "snap-b")
        c.snapshot_hot_freeze("av-py-1", name="hot-py", include_files=False)
        c.snapshot_hot_thaw("av-py-1", snapshot_id="snap-1")
        c.route_pending_list()
        c.route_resolve_pending("pend-1", avatar_id="av-py-1", remember_host_rule=True)

        # Wave 3 deep hypervisor methods (24 new Pumen commands)
        c.prefs_get("av-py-1", dot_path="browser.show_home_button")
        c.prefs_set("av-py-1", {"homepage": "https://avalokite.local/", "do_not_track": True})
        c.home_deconstruct(avatar_id="av-py-1")
        c.home_transplant("av-py-2", ["bookmarks", "preferences"], source_avatar_id="av-py-1")
        c.avatar_batch_clone("av-py-1", 2, name_prefix="BatchPY", copy_data=True)
        c.avatar_batch_launch(["av-py-1", "av-py-2"])
        c.avatar_batch_stop(["av-py-1", "av-py-2"])
        c.avatar_batch_apply_library(["av-py-1", "av-py-2"], "tpl:rewrite:disable-cache")
        c.storage_cache_list("av-py-1", origin="http://127.0.0.1:8080")
        c.storage_cache_put(
            "av-py-1",
            "c1",
            "http://127.0.0.1:8080/a",
            '{"ok":true}',
            status=200,
            content_type="application/json",
        )
        c.storage_cache_delete("av-py-1", "c1", "http://127.0.0.1:8080/a")
        c.storage_indexeddb_list("av-py-1", origin="http://127.0.0.1:8080")
        c.network_export_har("av-py-1")
        c.page_pdf("av-py-1", landscape=True, print_background=True)
        c.page_wait_for("av-py-1", selector="#ready", text="OK", timeout_ms=3000)
        c.page_scroll("av-py-1", y=400)
        c.page_emulate_media("av-py-1", media="print", color_scheme="dark", reduced_motion="reduce")
        c.page_set_download_dir("av-py-1", r"C:\Temp\Downloads")
        c.proxy_set_host_overrides("av-py-1", {"virtual.avk.local": "127.0.0.1:9000"})
        c.proxy_set_blocked_hosts("av-py-1", ["*.ads.invalid"])
        c.proxy_set_latency("av-py-1", 150)
        c.proxy_traffic_clear("av-py-1")
        c.debug_metrics("av-py-1")
        c.debug_extract_strings("av-py-1", pid=5150, min_len=8, max_results=50)

        # CRX/ZIP extension archive install + granular browsing data clear
        c.install_extension_archive("av-py-1", r"C:\Temp\demo.crx")
        c.clear_browsing_data(
            "av-py-1",
            clear_cookies=True,
            clear_cache=True,
            clear_storage=True,
            origin="http://127.0.0.1:8080",
        )

        # Universal browser takeover prober + custom recipe CRUD + mobile UA presets
        c.takeover_probe_binary(r"C:\Browsers\360se.exe")
        c.takeover_live_probe(r"C:\Browsers\chrome.exe", isolate_env_dirs=True)
        c.recipe_upsert(
            {
                "id": "custom:py-browser",
                "name": "Py Portable Browser",
                "kernel_kind": "external_chromium",
            }
        )
        c.recipe_delete("custom:py-browser")
        c.recipe_mobile_ua_presets()

        # Wave 4 methods (22 new Pumen commands)
        c.page_markdown(
            "av-py-1",
            strip_mode="clutter",
            selector="main",
            max_bytes=16384,
            include_frames=True,
            prefer_content_negotiation=True,
        )
        c.page_structured_data("av-py-1")
        c.page_mirror_capture("av-py-1", out_dir=r"C:\Temp\mirror", max_assets=32)
        c.page_handle_dialog("av-py-1", accept=True, prompt_text="ok", arm_upcoming=True)
        c.page_webmcp_list("av-py-1")
        c.page_webmcp_call("av-py-1", "search", {"q": "avalokite"})
        c.page_time_pump("av-py-1", dt_ms=16, frames=3, reseed=7)
        c.tab_activate("av-py-1", "t-2")
        c.agent_scroll_wheel("av-py-1", x=200, y=200, delta_y=300, smooth=True)
        c.snapshot_visual_diff("QUFB", "QkJC", avatar_id="av-py-1")
        c.debug_toggle_inpage_devtools("av-py-1", enable=True, persist=True)
        c.proxy_set_resource_block("av-py-1", ["image", "font"])
        c.proxy_set_ssrf_guard("av-py-1", True, blocked_cidrs=["10.0.0.0/8"])
        c.script_record_start(avatar_id="av-py-1", name="demo", description="desc")
        c.script_record_stop(save=True, name="demo")
        c.script_list()
        c.script_delete("scr-1")
        c.script_export("scr-1", fmt="python", pumen_port=17890)
        c.script_run("scr-1", avatar_id="av-py-1", read_only=True, stop_on_error=True)
        c.gateway_endpoints(avatar_id="av-py-1")
        c.system_doctor()
        c.system_env_keys()

        # Route-A methods (9 new Pumen commands)
        c.page_semantic_tree("av-py-1", max_bytes=16384, include_urls=True, tab_id="t-1")
        c.page_state("av-py-1", tab_id="t-1")
        c.fast_fetch(
            "https://example.org/article",
            mode="markdown",
            strip_mode="clutter",
            max_bytes=32768,
            prefer_markdown=True,
            user_agent="AvalokiteBot/0.0.2",
            headers={"Accept": "text/markdown"},
            proxy_url="http://127.0.0.1:8080",
            block_private_networks=True,
            blocked_cidrs=["10.0.0.0/8"],
            easylist_enabled=True,
            easylist_rules=["||ads.example.org^"],
            session_id="sess-py",
            rate_limit_ms=200,
            insecure_tls=False,
            timeout_ms=8000,
        )
        c.fast_session_list()
        c.fast_session_clear(session_id="sess-py")
        c.proxy_set_easylist(
            "av-py-1",
            True,
            rules=["||ads.example.org^"],
            use_builtin_trackers=True,
        )
        c.proxy_set_rate_limit("av-py-1", 250, host_rate_limit_burst=4)
        c.bidi_status("av-py-1")
        c.bidi_raw("av-py-1", "browsingContext.getTree", {"maxDepth": 2})

        self.assertEqual(
            self._find_call("preset.create")["params"],
            {"name": "Agent-PY", "preset": "agent_headed"},
        )
        self.assertEqual(
            self._find_call("agent.click")["params"],
            {"id": "av-py-1", "x": 40, "y": 80, "button": "left"},
        )
        self.assertEqual(
            self._find_call("proxy.seclusion")["params"],
            {"id": "av-py-1", "offline": True},
        )
        self.assertEqual(
            self._find_call("debug.memory_map")["params"],
            {"id": "av-py-1", "pid": 5150, "limit": 32},
        )
        self.assertEqual(
            self._find_call("debug.search_memory")["params"],
            {
                "id": "av-py-1",
                "pid": 5150,
                "query": "AVK",
                "hex_mode": False,
                "max_matches": 16,
            },
        )
        self.assertEqual(
            self._find_call("library.apply")["params"],
            {"avatar_id": "av-py-1", "template_id": "tpl:id:win11-chrome"},
        )
        self.assertEqual(
            self._find_call("agent.act")["params"],
            {"id": "av-py-1", "target": "e1", "action": "type", "text": "hello"},
        )
        self.assertEqual(
            self._find_call("route.resolve_pending")["params"],
            {
                "pending_id": "pend-1",
                "avatar_id": "av-py-1",
                "remember_host_rule": True,
                "dismiss": False,
            },
        )
        self.assertEqual(
            self._find_call("takeover.create")["params"],
            {
                "name": "Edge-PY",
                "executable_path": r"C:\Edge\msedge.exe",
                "recipe_id": "edge-installed",
                "copy_components": [],
                "mobile_emulation": True,
            },
        )
        self.assertEqual(
            self._find_call("prefs.get")["params"],
            {"avatar_id": "av-py-1", "dot_path": "browser.show_home_button"},
        )
        self.assertEqual(
            self._find_call("home.transplant")["params"],
            {
                "source_avatar_id": "av-py-1",
                "target_avatar_id": "av-py-2",
                "slices": ["bookmarks", "preferences"],
            },
        )
        self.assertEqual(
            self._find_call("avatar.batch_clone")["params"],
            {
                "source_avatar_id": "av-py-1",
                "count": 2,
                "name_prefix": "BatchPY",
                "copy_data": True,
            },
        )
        self.assertEqual(
            self._find_call("storage.cache_put")["params"],
            {
                "avatar_id": "av-py-1",
                "cache_name": "c1",
                "url": "http://127.0.0.1:8080/a",
                "status": 200,
                "content_type": "application/json",
                "body": '{"ok":true}',
            },
        )
        self.assertEqual(
            self._find_call("page.pdf")["params"],
            {"avatar_id": "av-py-1", "landscape": True, "print_background": True},
        )
        self.assertEqual(
            self._find_call("proxy.set_host_overrides")["params"],
            {
                "avatar_id": "av-py-1",
                "host_overrides": {"virtual.avk.local": "127.0.0.1:9000"},
            },
        )
        self.assertEqual(
            self._find_call("debug.extract_strings")["params"],
            {"avatar_id": "av-py-1", "pid": 5150, "min_len": 8, "max_results": 50},
        )
        self.assertEqual(
            self._find_call("extension.install_archive")["params"],
            {"avatar_id": "av-py-1", "archive_path": r"C:\Temp\demo.crx"},
        )
        self.assertEqual(
            self._find_call("storage.clear_browsing_data")["params"],
            {
                "avatar_id": "av-py-1",
                "clear_cookies": True,
                "clear_cache": True,
                "clear_storage": True,
                "origin": "http://127.0.0.1:8080",
            },
        )
        self.assertEqual(
            self._find_call("takeover.probe_binary")["params"],
            {"path": r"C:\Browsers\360se.exe"},
        )
        self.assertEqual(
            self._find_call("takeover.live_probe")["params"],
            {"executable_path": r"C:\Browsers\chrome.exe", "isolate_env_dirs": True},
        )
        self.assertEqual(
            self._find_call("recipe.upsert")["params"],
            {
                "recipe": {
                    "id": "custom:py-browser",
                    "name": "Py Portable Browser",
                    "kernel_kind": "external_chromium",
                }
            },
        )
        self.assertEqual(
            self._find_call("recipe.delete")["params"],
            {"id": "custom:py-browser"},
        )
        self.assertEqual(
            self._find_call("recipe.mobile_ua_presets")["params"],
            {},
        )
        self.assertEqual(
            self._find_call("page.markdown")["params"],
            {
                "avatar_id": "av-py-1",
                "strip_mode": "clutter",
                "selector": "main",
                "max_bytes": 16384,
                "include_frames": True,
                "prefer_content_negotiation": True,
            },
        )
        self.assertEqual(
            self._find_call("tab.activate")["params"],
            {"avatar_id": "av-py-1", "tab_id": "t-2"},
        )
        self.assertEqual(
            self._find_call("agent.scroll_wheel")["params"],
            {"avatar_id": "av-py-1", "x": 200, "y": 200, "delta_y": 300, "smooth": True},
        )
        self.assertEqual(
            self._find_call("snapshot.visual_diff")["params"],
            {"avatar_id": "av-py-1", "image_a_base64": "QUFB", "image_b_base64": "QkJC"},
        )
        self.assertEqual(
            self._find_call("proxy.set_resource_block")["params"],
            {"avatar_id": "av-py-1", "blocked_resource_types": ["image", "font"]},
        )
        self.assertEqual(
            self._find_call("proxy.set_ssrf_guard")["params"],
            {
                "avatar_id": "av-py-1",
                "block_private_networks": True,
                "blocked_cidrs": ["10.0.0.0/8"],
            },
        )
        self.assertEqual(
            self._find_call("script.export")["params"],
            {"id": "scr-1", "format": "python", "pumen_port": 17890},
        )
        self.assertEqual(
            self._find_call("script.run")["params"],
            {"id": "scr-1", "avatar_id": "av-py-1", "read_only": True, "stop_on_error": True},
        )
        self.assertEqual(
            self._find_call("gateway.endpoints")["params"],
            {"avatar_id": "av-py-1"},
        )
        self.assertEqual(self._find_call("system.doctor")["params"], {})
        self.assertEqual(self._find_call("system.env_keys")["params"], {})
        self.assertEqual(
            self._find_call("page.semantic_tree")["params"],
            {
                "avatar_id": "av-py-1",
                "max_bytes": 16384,
                "include_urls": True,
                "tab_id": "t-1",
            },
        )
        self.assertEqual(
            self._find_call("page.state")["params"],
            {"avatar_id": "av-py-1", "tab_id": "t-1"},
        )
        self.assertEqual(
            self._find_call("fast.fetch")["params"],
            {
                "url": "https://example.org/article",
                "mode": "markdown",
                "strip_mode": "clutter",
                "max_bytes": 32768,
                "prefer_markdown": True,
                "user_agent": "AvalokiteBot/0.0.2",
                "headers": {"Accept": "text/markdown"},
                "proxy_url": "http://127.0.0.1:8080",
                "block_private_networks": True,
                "blocked_cidrs": ["10.0.0.0/8"],
                "easylist_enabled": True,
                "easylist_rules": ["||ads.example.org^"],
                "session_id": "sess-py",
                "rate_limit_ms": 200,
                "insecure_tls": False,
                "timeout_ms": 8000,
            },
        )
        self.assertEqual(self._find_call("fast.session_list")["params"], {})
        self.assertEqual(
            self._find_call("fast.session_clear")["params"],
            {"session_id": "sess-py"},
        )
        self.assertEqual(
            self._find_call("proxy.set_easylist")["params"],
            {
                "avatar_id": "av-py-1",
                "enabled": True,
                "rules": ["||ads.example.org^"],
                "use_builtin_trackers": True,
            },
        )
        self.assertEqual(
            self._find_call("proxy.set_rate_limit")["params"],
            {
                "avatar_id": "av-py-1",
                "host_rate_limit_ms": 250,
                "host_rate_limit_burst": 4,
            },
        )
        self.assertEqual(
            self._find_call("bidi.status")["params"],
            {"avatar_id": "av-py-1"},
        )
        self.assertEqual(
            self._find_call("bidi.raw")["params"],
            {
                "avatar_id": "av-py-1",
                "method": "browsingContext.getTree",
                "params": {"maxDepth": 2},
            },
        )

    def test_error_handling(self) -> None:
        with self.assertRaises(AvalokiteError) as ctx:
            self.client.call("force.error")
        self.assertEqual(ctx.exception.status, 400)
        self.assertEqual(ctx.exception.command, "force.error")
        self.assertIn("permission denied", str(ctx.exception))


class AvalokiteLiveSdkTests(unittest.TestCase):
    @unittest.skipUnless(os.environ.get("AVK_LIVE_URL"), "AVK_LIVE_URL not set")
    def test_live_daemon_roundtrip(self) -> None:
        live_url = os.environ["AVK_LIVE_URL"]
        client = AvalokiteClient(base_url=live_url)
        ping = client.ping()
        self.assertEqual(ping["app"], "Avalokite")
        presets = client.preset_list()
        self.assertEqual(len(presets), 4)

        created = client.preset_create("PY-SDK-Smoke", "headless")
        avatar_id = created["id"]
        try:
            loaded = client.avatar_get(avatar_id)
            self.assertEqual(loaded["id"], avatar_id)
        finally:
            client.avatar_delete(avatar_id, delete_data_dir=True)


if __name__ == "__main__":
    unittest.main(verbosity=2)
