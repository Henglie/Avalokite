use crate::error::{AvkError, Result};
use crate::library::builtin_component_templates;
use crate::model::*;
use crate::recipes::builtin_recipes;
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const CURRENT_SCHEMA_VERSION: i32 = 4;

pub struct AvkStore {
    conn: Mutex<Connection>,
    db_path: PathBuf,
    profiles_root: PathBuf,
    snapshots_root: PathBuf,
}

impl AvkStore {
    pub fn open(data_root: &Path) -> Result<Self> {
        std::fs::create_dir_all(data_root)?;
        let profiles_root = data_root.join("profiles");
        let snapshots_root = data_root.join("snapshots");
        std::fs::create_dir_all(&profiles_root)?;
        std::fs::create_dir_all(&snapshots_root)?;
        let db_path = data_root.join("avalokite_v2.db");
        let conn = Connection::open(&db_path)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;",
        )?;
        let store = Self {
            conn: Mutex::new(conn),
            db_path,
            profiles_root,
            snapshots_root,
        };
        store.migrate()?;
        Ok(store)
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    pub fn profiles_root(&self) -> &Path {
        &self.profiles_root
    }

    pub fn snapshots_root(&self) -> &Path {
        &self.snapshots_root
    }

    pub fn default_avatar_data_dir(&self, avatar_id: &str) -> PathBuf {
        self.profiles_root.join(avatar_id)
    }

    fn migrate(&self) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let ver: i32 = conn.query_row("PRAGMA user_version;", [], |r| r.get(0))?;
        if ver < 1 {
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS avatars (
                    id TEXT PRIMARY KEY,
                    name TEXT NOT NULL,
                    dojo TEXT NOT NULL,
                    preset TEXT NOT NULL,
                    kernel_kind TEXT NOT NULL,
                    payload_json TEXT NOT NULL,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS snapshots (
                    id TEXT PRIMARY KEY,
                    avatar_id TEXT NOT NULL,
                    name TEXT NOT NULL,
                    created_at TEXT NOT NULL,
                    payload_json TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS protocol_routes (
                    id TEXT PRIMARY KEY,
                    priority INTEGER NOT NULL,
                    payload_json TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS custom_recipes (
                    id TEXT PRIMARY KEY,
                    payload_json TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS schedules (
                    id TEXT PRIMARY KEY,
                    avatar_id TEXT NOT NULL,
                    payload_json TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS journal (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    timestamp TEXT NOT NULL,
                    event TEXT NOT NULL,
                    avatar_id TEXT,
                    summary TEXT NOT NULL,
                    detail TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS registered_kernels (
                    id TEXT PRIMARY KEY,
                    payload_json TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS settings (
                    key TEXT PRIMARY KEY,
                    value TEXT NOT NULL
                );
                PRAGMA user_version = 1;",
            )?;
        }
        if ver < 2 {
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS component_templates (
                    id TEXT PRIMARY KEY,
                    kind TEXT NOT NULL,
                    payload_json TEXT NOT NULL
                );
                PRAGMA user_version = 2;",
            )?;
        }
        if ver < 3 {
            // Inspect existing custom_recipes columns to migrate v1/v2 `(id, payload_json)`
            // losslessly into v3 `(id, json, updated_at)` while remaining 100% idempotent.
            let mut cols: Vec<String> = Vec::new();
            {
                let mut stmt = conn.prepare("PRAGMA table_info(custom_recipes);")?;
                let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
                for c in rows {
                    cols.push(c?);
                }
            }
            if cols.is_empty() {
                conn.execute_batch(
                    "CREATE TABLE IF NOT EXISTS custom_recipes (
                        id TEXT PRIMARY KEY,
                        json TEXT NOT NULL,
                        updated_at TEXT NOT NULL
                    );",
                )?;
            } else if !cols.iter().any(|c| c == "json") && cols.iter().any(|c| c == "payload_json")
            {
                conn.execute_batch(
                    "BEGIN IMMEDIATE;
                    CREATE TABLE custom_recipes_v3_tmp (
                        id TEXT PRIMARY KEY,
                        json TEXT NOT NULL,
                        updated_at TEXT NOT NULL
                    );
                    INSERT OR REPLACE INTO custom_recipes_v3_tmp (id, json, updated_at)
                    SELECT id, payload_json, strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
                    FROM custom_recipes;
                    DROP TABLE custom_recipes;
                    ALTER TABLE custom_recipes_v3_tmp RENAME TO custom_recipes;
                    COMMIT;",
                )?;
            } else if cols.iter().any(|c| c == "json") && !cols.iter().any(|c| c == "updated_at") {
                conn.execute_batch(
                    "ALTER TABLE custom_recipes ADD COLUMN updated_at TEXT NOT NULL DEFAULT '';",
                )?;
            }

            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS pending_links (
                    id TEXT PRIMARY KEY,
                    url TEXT NOT NULL,
                    matched_rule_name TEXT NOT NULL,
                    created_at TEXT NOT NULL
                );
                PRAGMA user_version = 3;",
            )?;
        }
        if ver < 4 {
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS recorded_scripts (
                    id TEXT PRIMARY KEY,
                    name TEXT NOT NULL,
                    json TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
                PRAGMA user_version = 4;",
            )?;
        }
        let _ = CURRENT_SCHEMA_VERSION;
        Ok(())
    }

    // ─── Avatars ────────────────────────────────────────────────────────────

    pub fn upsert_avatar(&self, mut profile: AvatarProfile) -> Result<AvatarProfile> {
        if profile.id.trim().is_empty() {
            profile.id = uuid::Uuid::new_v4().to_string();
        }
        if profile.home.data_dir.trim().is_empty() {
            profile.home.data_dir = self
                .default_avatar_data_dir(&profile.id)
                .to_string_lossy()
                .to_string();
        }
        profile.updated_at = Utc::now();
        let payload = serde_json::to_string(&profile)?;
        let preset_s = serde_json::to_string(&profile.preset)?;
        let kind_s = serde_json::to_string(&profile.kernel.kind)?;

        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO avatars (id, name, dojo, preset, kernel_kind, payload_json, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                dojo = excluded.dojo,
                preset = excluded.preset,
                kernel_kind = excluded.kernel_kind,
                payload_json = excluded.payload_json,
                updated_at = excluded.updated_at",
            params![
                profile.id,
                profile.name,
                profile.dojo,
                preset_s,
                kind_s,
                payload,
                profile.created_at.to_rfc3339(),
                profile.updated_at.to_rfc3339(),
            ],
        )?;
        Ok(profile)
    }

    pub fn get_avatar(&self, id: &str) -> Result<AvatarProfile> {
        let conn = self.conn.lock().unwrap();
        let raw: Option<String> = conn
            .query_row(
                "SELECT payload_json FROM avatars WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()?;
        match raw {
            Some(s) => Ok(serde_json::from_str(&s)?),
            None => Err(AvkError::NotFound(format!("avatar {id}"))),
        }
    }

    pub fn list_avatars(&self) -> Result<Vec<AvatarProfile>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT payload_json FROM avatars ORDER BY updated_at DESC, rowid DESC",
        )?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(serde_json::from_str(&row?)?);
        }
        Ok(out)
    }

    pub fn delete_avatar(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let affected = conn.execute("DELETE FROM avatars WHERE id = ?1", params![id])?;
        if affected == 0 {
            return Err(AvkError::NotFound(format!("avatar {id}")));
        }
        conn.execute("DELETE FROM schedules WHERE avatar_id = ?1", params![id])?;
        Ok(())
    }

    // ─── Snapshots ──────────────────────────────────────────────────────────

    pub fn save_snapshot_meta(&self, meta: &SnapshotMeta) -> Result<()> {
        let payload = serde_json::to_string(meta)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO snapshots (id, avatar_id, name, created_at, payload_json)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                meta.id,
                meta.avatar_id,
                meta.name,
                meta.created_at.to_rfc3339(),
                payload
            ],
        )?;
        Ok(())
    }

    pub fn list_snapshots(&self, avatar_id: Option<&str>) -> Result<Vec<SnapshotMeta>> {
        let conn = self.conn.lock().unwrap();
        let mut out = Vec::new();
        if let Some(aid) = avatar_id {
            let mut stmt = conn.prepare(
                "SELECT payload_json FROM snapshots WHERE avatar_id = ?1 ORDER BY created_at DESC, rowid DESC",
            )?;
            let rows = stmt.query_map(params![aid], |r| r.get::<_, String>(0))?;
            for r in rows {
                out.push(serde_json::from_str(&r?)?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT payload_json FROM snapshots ORDER BY created_at DESC, rowid DESC",
            )?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            for r in rows {
                out.push(serde_json::from_str(&r?)?);
            }
        }
        Ok(out)
    }

    pub fn get_snapshot_meta(&self, snap_id: &str) -> Result<SnapshotMeta> {
        let conn = self.conn.lock().unwrap();
        let raw: Option<String> = conn
            .query_row(
                "SELECT payload_json FROM snapshots WHERE id = ?1",
                params![snap_id],
                |r| r.get(0),
            )
            .optional()?;
        match raw {
            Some(s) => Ok(serde_json::from_str(&s)?),
            None => Err(AvkError::NotFound(format!("snapshot {snap_id}"))),
        }
    }

    pub fn delete_snapshot_meta(&self, snap_id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM snapshots WHERE id = ?1", params![snap_id])?;
        Ok(())
    }

    // ─── Protocol Routes ────────────────────────────────────────────────────

    pub fn upsert_protocol_route(&self, mut route: ProtocolRouteRule) -> Result<ProtocolRouteRule> {
        if route.id.trim().is_empty() {
            route.id = uuid::Uuid::new_v4().to_string();
        }
        let payload = serde_json::to_string(&route)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO protocol_routes (id, priority, payload_json) VALUES (?1, ?2, ?3)",
            params![route.id, route.priority, payload],
        )?;
        Ok(route)
    }

    pub fn list_protocol_routes(&self) -> Result<Vec<ProtocolRouteRule>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT payload_json FROM protocol_routes ORDER BY priority ASC, rowid ASC",
        )?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(serde_json::from_str(&r?)?);
        }
        Ok(out)
    }

    pub fn delete_protocol_route(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM protocol_routes WHERE id = ?1", params![id])?;
        Ok(())
    }

    // ─── Custom Adapter Recipes ─────────────────────────────────────────────

    pub fn list_all_recipes(&self) -> Result<Vec<AdapterRecipe>> {
        let mut out = builtin_recipes();
        let custom = self.list_custom_recipes()?;
        for rec in custom {
            if let Some(slot) = out.iter_mut().find(|r| r.id == rec.id) {
                *slot = rec;
            } else {
                out.push(rec);
            }
        }
        Ok(out)
    }

    pub fn list_custom_recipes(&self) -> Result<Vec<AdapterRecipe>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT json FROM custom_recipes ORDER BY updated_at DESC, id ASC")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            let mut rec: AdapterRecipe = serde_json::from_str(&r?)?;
            rec.is_custom = true;
            if rec.category.trim().is_empty() {
                rec.category = "custom".to_string();
            }
            out.push(rec);
        }
        Ok(out)
    }

    pub fn upsert_custom_recipe(&self, mut recipe: AdapterRecipe) -> Result<AdapterRecipe> {
        if recipe.id.trim().is_empty() {
            return Err(AvkError::InvalidArg("recipe.id is required".into()));
        }
        if recipe.name.trim().is_empty() {
            return Err(AvkError::InvalidArg("recipe.name is required".into()));
        }
        recipe.is_custom = true;
        if recipe.category.trim().is_empty() {
            recipe.category = "custom".to_string();
        }
        let payload = serde_json::to_string(&recipe)?;
        let updated_at = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO custom_recipes (id, json, updated_at) VALUES (?1, ?2, ?3)",
            params![recipe.id, payload, updated_at],
        )?;
        Ok(recipe)
    }

    pub fn delete_custom_recipe(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM custom_recipes WHERE id = ?1", params![id])?;
        Ok(())
    }

    // ─── Pending External Links ─────────────────────────────────────────────

    pub fn enqueue_pending_link(&self, rec: &PendingLinkRecord) -> Result<()> {
        if rec.id.trim().is_empty() {
            return Err(AvkError::InvalidArg("pending_link.id is required".into()));
        }
        if rec.url.trim().is_empty() {
            return Err(AvkError::InvalidArg("pending_link.url is required".into()));
        }
        let created_at = rec
            .created_at
            .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO pending_links (id, url, matched_rule_name, created_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![rec.id, rec.url, rec.matched_rule_name, created_at],
        )?;
        // Keep only the 32 most recent pending links
        conn.execute(
            "DELETE FROM pending_links
             WHERE id NOT IN (
                 SELECT id FROM pending_links
                 ORDER BY created_at DESC, rowid DESC
                 LIMIT 32
             )",
            [],
        )?;
        Ok(())
    }

    pub fn list_pending_links(&self) -> Result<Vec<PendingLinkRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, url, matched_rule_name, created_at
             FROM pending_links
             ORDER BY created_at DESC, rowid DESC",
        )?;
        let rows = stmt.query_map([], |r| {
            let ts_str: String = r.get(3)?;
            let created_at = DateTime::parse_from_rfc3339(&ts_str)
                .map(|d| d.with_timezone(&Utc))
                .unwrap_or_else(|_| Utc::now());
            Ok(PendingLinkRecord {
                id: r.get(0)?,
                url: r.get(1)?,
                matched_rule_name: r.get(2)?,
                created_at,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn take_pending_link(&self, id: &str) -> Result<Option<PendingLinkRecord>> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let row: Option<(String, String, String, String)> = tx
            .query_row(
                "SELECT id, url, matched_rule_name, created_at FROM pending_links WHERE id = ?1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let taken = match row {
            Some((rid, url, matched_rule_name, ts_str)) => {
                tx.execute("DELETE FROM pending_links WHERE id = ?1", params![&rid])?;
                let created_at = DateTime::parse_from_rfc3339(&ts_str)
                    .map(|d| d.with_timezone(&Utc))
                    .unwrap_or_else(|_| Utc::now());
                Some(PendingLinkRecord {
                    id: rid,
                    url,
                    matched_rule_name,
                    created_at,
                })
            }
            None => None,
        };
        tx.commit()?;
        Ok(taken)
    }

    // ─── Registered Kernels ─────────────────────────────────────────────────

    pub fn upsert_kernel(&self, kernel: KernelRecord) -> Result<KernelRecord> {
        let payload = serde_json::to_string(&kernel)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO registered_kernels (id, payload_json) VALUES (?1, ?2)",
            params![kernel.id, payload],
        )?;
        Ok(kernel)
    }

    pub fn list_registered_kernels(&self) -> Result<Vec<KernelRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt =
            conn.prepare("SELECT payload_json FROM registered_kernels ORDER BY id ASC")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(serde_json::from_str(&r?)?);
        }
        Ok(out)
    }

    pub fn delete_registered_kernel(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM registered_kernels WHERE id = ?1",
            params![id],
        )?;
        Ok(())
    }

    // ─── Schedules (轮回) ───────────────────────────────────────────────────

    pub fn upsert_schedule(&self, mut rule: ScheduleRule) -> Result<ScheduleRule> {
        if rule.id.trim().is_empty() {
            rule.id = uuid::Uuid::new_v4().to_string();
        }
        let payload = serde_json::to_string(&rule)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO schedules (id, avatar_id, payload_json) VALUES (?1, ?2, ?3)",
            params![rule.id, rule.avatar_id, payload],
        )?;
        Ok(rule)
    }

    pub fn list_schedules(&self) -> Result<Vec<ScheduleRule>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT payload_json FROM schedules ORDER BY rowid DESC")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(serde_json::from_str(&r?)?);
        }
        Ok(out)
    }

    pub fn delete_schedule(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM schedules WHERE id = ?1", params![id])?;
        Ok(())
    }

    // ─── Journal (行迹) ─────────────────────────────────────────────────────

    pub fn append_journal(
        &self,
        event: &str,
        avatar_id: Option<&str>,
        summary: &str,
        detail: &str,
    ) -> Result<i64> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO journal (timestamp, event, avatar_id, summary, detail) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![now, event, avatar_id, summary, detail],
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn list_journal(&self, limit: usize) -> Result<Vec<JournalEntry>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, timestamp, event, avatar_id, summary, detail
             FROM journal ORDER BY id DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], |r| {
            let ts_str: String = r.get(1)?;
            let ts = DateTime::parse_from_rfc3339(&ts_str)
                .map(|d| d.with_timezone(&Utc))
                .unwrap_or_else(|_| Utc::now());
            Ok(JournalEntry {
                id: r.get(0)?,
                timestamp: ts,
                event: r.get(2)?,
                avatar_id: r.get(3)?,
                summary: r.get(4)?,
                detail: r.get(5)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    // ─── Settings ───────────────────────────────────────────────────────────

    pub fn get_setting(&self, key: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().unwrap();
        Ok(conn
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)",
            params![key, value],
        )?;
        Ok(())
    }

    // ─── Component Library Templates (积木库) ────────────────────────────────

    pub fn list_component_templates(&self, kind: Option<&str>) -> Result<Vec<ComponentTemplate>> {
        let kind_filter = kind.map(|k| k.trim()).filter(|k| !k.is_empty());
        let mut map = std::collections::BTreeMap::new();
        for tpl in builtin_component_templates() {
            if kind_filter.is_none() || kind_filter == Some(tpl.kind.as_str()) {
                map.insert(tpl.id.clone(), tpl);
            }
        }
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT payload_json FROM component_templates ORDER BY kind ASC, id ASC",
        )?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        for r in rows {
            let tpl: ComponentTemplate = serde_json::from_str(&r?)?;
            if kind_filter.is_none() || kind_filter == Some(tpl.kind.as_str()) {
                map.insert(tpl.id.clone(), tpl);
            }
        }
        Ok(map.into_values().collect())
    }

    pub fn upsert_component_template(&self, mut tpl: ComponentTemplate) -> Result<ComponentTemplate> {
        let valid_kind = matches!(
            tpl.kind.as_str(),
            "identity" | "network" | "script" | "rewrite"
        );
        if !valid_kind {
            return Err(AvkError::InvalidArg(format!(
                "invalid component template kind '{}': expected identity|network|script|rewrite",
                tpl.kind
            )));
        }
        if tpl.id.trim().is_empty() {
            tpl.id = format!("tpl:custom:{}", uuid::Uuid::new_v4());
        }
        tpl.builtin = false;
        let payload = serde_json::to_string(&tpl)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO component_templates (id, kind, payload_json) VALUES (?1, ?2, ?3)",
            params![tpl.id, tpl.kind, payload],
        )?;
        Ok(tpl)
    }

    pub fn delete_component_template(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let affected = conn.execute("DELETE FROM component_templates WHERE id = ?1", params![id])?;
        if affected == 0
            && builtin_component_templates()
                .iter()
                .any(|t| t.id == id)
        {
            return Err(AvkError::PermissionDenied(format!(
                "cannot delete built-in component template '{id}'"
            )));
        }
        Ok(())
    }

    // ─── Recorded Agent Scripts (法印脚本) ──────────────────────────────────

    pub fn list_scripts(&self) -> Result<Vec<RecordedScript>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT json FROM recorded_scripts ORDER BY updated_at DESC, id ASC")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(serde_json::from_str(&r?)?);
        }
        Ok(out)
    }

    pub fn get_script(&self, id: &str) -> Result<Option<RecordedScript>> {
        let conn = self.conn.lock().unwrap();
        let raw: Option<String> = conn
            .query_row(
                "SELECT json FROM recorded_scripts WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()?;
        match raw {
            Some(s) => Ok(Some(serde_json::from_str(&s)?)),
            None => Ok(None),
        }
    }

    pub fn upsert_script(&self, script: &RecordedScript) -> Result<()> {
        if script.id.trim().is_empty() {
            return Err(AvkError::InvalidArg("script.id is required".into()));
        }
        if script.name.trim().is_empty() {
            return Err(AvkError::InvalidArg("script.name is required".into()));
        }
        let payload = serde_json::to_string(script)?;
        let updated_at = if script.updated_at.trim().is_empty() {
            Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
        } else {
            script.updated_at.clone()
        };
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO recorded_scripts (id, name, json, updated_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![script.id, script.name, payload, updated_at],
        )?;
        Ok(())
    }

    pub fn delete_script(&self, id: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let affected = conn.execute("DELETE FROM recorded_scripts WHERE id = ?1", params![id])?;
        Ok(affected > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn migrates_existing_schema_v1_database_to_v2_and_preserves_legacy_profiles() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("avalokite_v2.db");
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE avatars (
                    id TEXT PRIMARY KEY,
                    name TEXT NOT NULL,
                    dojo TEXT NOT NULL,
                    preset TEXT NOT NULL,
                    kernel_kind TEXT NOT NULL,
                    payload_json TEXT NOT NULL,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
                CREATE TABLE snapshots (id TEXT PRIMARY KEY, avatar_id TEXT NOT NULL, name TEXT NOT NULL, created_at TEXT NOT NULL, payload_json TEXT NOT NULL);
                CREATE TABLE protocol_routes (id TEXT PRIMARY KEY, priority INTEGER NOT NULL, payload_json TEXT NOT NULL);
                CREATE TABLE custom_recipes (id TEXT PRIMARY KEY, payload_json TEXT NOT NULL);
                CREATE TABLE schedules (id TEXT PRIMARY KEY, avatar_id TEXT NOT NULL, payload_json TEXT NOT NULL);
                CREATE TABLE journal (id INTEGER PRIMARY KEY AUTOINCREMENT, timestamp TEXT NOT NULL, event TEXT NOT NULL, avatar_id TEXT, summary TEXT NOT NULL, detail TEXT NOT NULL);
                CREATE TABLE registered_kernels (id TEXT PRIMARY KEY, payload_json TEXT NOT NULL);
                CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                PRAGMA user_version = 1;",
            )
            .unwrap();
            // Insert a legacy v1 AvatarProfile JSON omitting all newly added IdentityComponent/RewriteRule fields
            let legacy_json = r#"{
                "id": "legacy-1",
                "name": "Legacy Avatar",
                "identity": { "user_agent": "LegacyUA/1.0", "hide_webdriver": true },
                "network": { "rewrite_rules": [{ "id": "r1", "name": "OldRule", "enabled": true, "url_pattern": "*" }] }
            }"#;
            conn.execute(
                "INSERT INTO avatars (id, name, dojo, preset, kernel_kind, payload_json, created_at, updated_at)
                 VALUES ('legacy-1', 'Legacy Avatar', 'default', '\"custom\"', '\"chromium\"', ?1, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
                params![legacy_json],
            )
            .unwrap();
        }

        let store = AvkStore::open(dir.path()).unwrap();
        let loaded = store.get_avatar("legacy-1").unwrap();
        assert_eq!(loaded.identity.user_agent.as_deref(), Some("LegacyUA/1.0"));
        assert!(loaded.identity.geolocation.is_none());
        assert!(!loaded.identity.block_battery_api);
        assert_eq!(loaded.network.rewrite_rules.len(), 1);
        assert!(!loaded.network.rewrite_rules[0].disable_cache);
        assert!(loaded.network.rewrite_rules[0].remove_request_headers.is_empty());

        let mut custom = ComponentTemplate::default();
        custom.id = "tpl:custom:migrated".into();
        custom.kind = "rewrite".into();
        custom.name = "After v1->v2 Migration".into();
        store.upsert_component_template(custom).unwrap();
        assert!(store
            .list_component_templates(Some("rewrite"))
            .unwrap()
            .iter()
            .any(|t| t.id == "tpl:custom:migrated"));
    }

    #[test]
    fn migrates_existing_v1_and_v2_dbs_losslessly_to_v3_and_roundtrips_custom_recipes_and_pending_links() {
        // 1. Existing v2 DB containing a legacy custom_recipes row with `payload_json` column
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("avalokite_v2.db");
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE avatars (
                    id TEXT PRIMARY KEY,
                    name TEXT NOT NULL,
                    dojo TEXT NOT NULL,
                    preset TEXT NOT NULL,
                    kernel_kind TEXT NOT NULL,
                    payload_json TEXT NOT NULL,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
                CREATE TABLE snapshots (id TEXT PRIMARY KEY, avatar_id TEXT NOT NULL, name TEXT NOT NULL, created_at TEXT NOT NULL, payload_json TEXT NOT NULL);
                CREATE TABLE protocol_routes (id TEXT PRIMARY KEY, priority INTEGER NOT NULL, payload_json TEXT NOT NULL);
                CREATE TABLE custom_recipes (id TEXT PRIMARY KEY, payload_json TEXT NOT NULL);
                CREATE TABLE schedules (id TEXT PRIMARY KEY, avatar_id TEXT NOT NULL, payload_json TEXT NOT NULL);
                CREATE TABLE journal (id INTEGER PRIMARY KEY AUTOINCREMENT, timestamp TEXT NOT NULL, event TEXT NOT NULL, avatar_id TEXT, summary TEXT NOT NULL, detail TEXT NOT NULL);
                CREATE TABLE registered_kernels (id TEXT PRIMARY KEY, payload_json TEXT NOT NULL);
                CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                CREATE TABLE component_templates (id TEXT PRIMARY KEY, kind TEXT NOT NULL, payload_json TEXT NOT NULL);
                PRAGMA user_version = 2;",
            )
            .unwrap();
            // Insert legacy custom recipe missing `is_custom` and `category`
            let legacy_recipe = r#"{
                "id": "custom:legacy-browser",
                "name": "Legacy Portable Browser",
                "kernel_kind": "external_chromium",
                "detect_exe_names": ["legacy.exe"]
            }"#;
            conn.execute(
                "INSERT INTO custom_recipes (id, payload_json) VALUES ('custom:legacy-browser', ?1)",
                params![legacy_recipe],
            )
            .unwrap();
        }

        // Open triggers v2 -> v3 -> v4 migration
        let store = AvkStore::open(dir.path()).unwrap();
        {
            let conn = store.conn.lock().unwrap();
            let ver: i32 = conn
                .query_row("PRAGMA user_version;", [], |r| r.get(0))
                .unwrap();
            assert_eq!(ver, CURRENT_SCHEMA_VERSION);
        }

        // Verify legacy custom recipe migrated losslessly into `(id, json, updated_at)`
        let custom_list = store.list_custom_recipes().unwrap();
        assert_eq!(custom_list.len(), 1);
        assert_eq!(custom_list[0].id, "custom:legacy-browser");
        assert_eq!(custom_list[0].name, "Legacy Portable Browser");
        assert!(custom_list[0].is_custom);
        assert_eq!(custom_list[0].category, "custom");

        // Validation: empty id or name rejected
        let mut bad_id = AdapterRecipe::default();
        bad_id.name = "Has Name".into();
        assert!(store.upsert_custom_recipe(bad_id).is_err());

        let mut bad_name = AdapterRecipe::default();
        bad_name.id = "custom:no-name".into();
        assert!(store.upsert_custom_recipe(bad_name).is_err());

        // Roundtrip custom recipe upsert + list_all_recipes + delete
        let mut new_rec = AdapterRecipe::default();
        new_rec.id = "custom:my-portable".into();
        new_rec.name = "My Portable Chromium".into();
        new_rec.detect_exe_names = vec!["myport.exe".into()];
        let saved = store.upsert_custom_recipe(new_rec).unwrap();
        assert!(saved.is_custom);
        assert_eq!(saved.category, "custom");

        assert_eq!(store.list_custom_recipes().unwrap().len(), 2);
        assert!(store
            .list_all_recipes()
            .unwrap()
            .iter()
            .any(|r| r.id == "custom:my-portable" && r.is_custom));

        store.delete_custom_recipe("custom:my-portable").unwrap();
        assert_eq!(store.list_custom_recipes().unwrap().len(), 1);

        // Pending links roundtrip + 32-row retention cap + atomic take
        let base_ts = Utc::now();
        for i in 0..36i64 {
            let rec = PendingLinkRecord {
                id: format!("lnk-{i:02}"),
                url: format!("https://example.test/item/{i}"),
                matched_rule_name: "Chooser Rule".into(),
                created_at: base_ts + chrono::Duration::seconds(i),
            };
            store.enqueue_pending_link(&rec).unwrap();
        }
        let pending = store.list_pending_links().unwrap();
        assert_eq!(pending.len(), 32, "pending_links must retain at most 32 newest rows");
        assert_eq!(pending[0].id, "lnk-35");
        assert_eq!(pending[31].id, "lnk-04");

        // Atomic take returns record once, then None
        let taken = store.take_pending_link("lnk-35").unwrap();
        assert!(taken.is_some());
        assert_eq!(taken.unwrap().url, "https://example.test/item/35");
        assert!(store.take_pending_link("lnk-35").unwrap().is_none());
        assert_eq!(store.list_pending_links().unwrap().len(), 31);

        // Re-opening migrated DB is idempotent
        drop(store);
        let reopened = AvkStore::open(dir.path()).unwrap();
        assert_eq!(reopened.list_custom_recipes().unwrap().len(), 1);
        assert_eq!(reopened.list_pending_links().unwrap().len(), 31);
    }

    #[test]
    fn migrates_v3_db_to_v4_and_roundtrips_recorded_scripts() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("avalokite_v2.db");
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE avatars (
                    id TEXT PRIMARY KEY,
                    name TEXT NOT NULL,
                    dojo TEXT NOT NULL,
                    preset TEXT NOT NULL,
                    kernel_kind TEXT NOT NULL,
                    payload_json TEXT NOT NULL,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
                CREATE TABLE snapshots (id TEXT PRIMARY KEY, avatar_id TEXT NOT NULL, name TEXT NOT NULL, created_at TEXT NOT NULL, payload_json TEXT NOT NULL);
                CREATE TABLE protocol_routes (id TEXT PRIMARY KEY, priority INTEGER NOT NULL, payload_json TEXT NOT NULL);
                CREATE TABLE custom_recipes (id TEXT PRIMARY KEY, json TEXT NOT NULL, updated_at TEXT NOT NULL);
                CREATE TABLE schedules (id TEXT PRIMARY KEY, avatar_id TEXT NOT NULL, payload_json TEXT NOT NULL);
                CREATE TABLE journal (id INTEGER PRIMARY KEY AUTOINCREMENT, timestamp TEXT NOT NULL, event TEXT NOT NULL, avatar_id TEXT, summary TEXT NOT NULL, detail TEXT NOT NULL);
                CREATE TABLE registered_kernels (id TEXT PRIMARY KEY, payload_json TEXT NOT NULL);
                CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                CREATE TABLE component_templates (id TEXT PRIMARY KEY, kind TEXT NOT NULL, payload_json TEXT NOT NULL);
                CREATE TABLE pending_links (id TEXT PRIMARY KEY, url TEXT NOT NULL, matched_rule_name TEXT NOT NULL, created_at TEXT NOT NULL);
                PRAGMA user_version = 3;",
            )
            .unwrap();
            let legacy_avatar = r#"{
                "id": "v3-avatar-1",
                "name": "Existing V3 Avatar",
                "home": { "data_dir": "/tmp/v3" }
            }"#;
            conn.execute(
                "INSERT INTO avatars (id, name, dojo, preset, kernel_kind, payload_json, created_at, updated_at)
                 VALUES ('v3-avatar-1', 'Existing V3 Avatar', 'default', '\"custom\"', '\"chromium\"', ?1, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
                params![legacy_avatar],
            )
            .unwrap();
        }

        let store = AvkStore::open(dir.path()).unwrap();
        {
            let conn = store.conn.lock().unwrap();
            let ver: i32 = conn
                .query_row("PRAGMA user_version;", [], |r| r.get(0))
                .unwrap();
            assert_eq!(ver, 4);
        }

        // Existing v3 avatar is preserved and new v4 fields default safely
        let av = store.get_avatar("v3-avatar-1").unwrap();
        assert_eq!(av.name, "Existing V3 Avatar");
        assert!(av.access.cdp_gateway_enabled);
        assert_eq!(av.access.idle_timeout_secs, 0);
        assert_eq!(av.window.capture_protection, CaptureProtectionKind::None);
        assert!(!av.extensions.inpage_devtools);
        assert!(!av.identity.deterministic_freeze);
        assert!(!av.network.block_private_networks);

        // Script CRUD
        assert!(store.list_scripts().unwrap().is_empty());
        assert!(store.get_script("missing").unwrap().is_none());
        assert!(!store.delete_script("missing").unwrap());

        let mut bad = RecordedScript::default();
        bad.id = String::new();
        bad.name = "Missing ID".into();
        assert!(store.upsert_script(&bad).is_err());

        let script1 = RecordedScript {
            id: "scr-1".into(),
            name: "Checkout Monitor".into(),
            description: "Checks page readiness".into(),
            avatar_id: Some("v3-avatar-1".into()),
            steps: vec![ScriptStep {
                command: "tab.navigate".into(),
                params: serde_json::json!({"avatar_id": "v3-avatar-1", "url": "https://example.test"}),
                note: Some("open".into()),
                recorded_at: "2026-06-01T00:00:00Z".into(),
            }],
            read_only_safe: true,
            created_at: "2026-06-01T00:00:00Z".into(),
            updated_at: "2026-06-01T00:00:01Z".into(),
        };
        let script2 = RecordedScript {
            id: "scr-2".into(),
            name: "Form Submit".into(),
            description: "Clicks submit".into(),
            avatar_id: None,
            steps: vec![ScriptStep {
                command: "agent.click".into(),
                params: serde_json::json!({"x": 10, "y": 20}),
                note: None,
                recorded_at: "2026-06-02T00:00:00Z".into(),
            }],
            read_only_safe: false,
            created_at: "2026-06-02T00:00:00Z".into(),
            updated_at: "2026-06-02T00:00:01Z".into(),
        };

        store.upsert_script(&script1).unwrap();
        store.upsert_script(&script2).unwrap();

        let listed = store.list_scripts().unwrap();
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].id, "scr-2"); // newer updated_at first
        assert_eq!(listed[1].id, "scr-1");

        let loaded = store.get_script("scr-1").unwrap().unwrap();
        assert_eq!(loaded, script1);

        assert!(store.delete_script("scr-1").unwrap());
        assert!(!store.delete_script("scr-1").unwrap());
        assert!(store.get_script("scr-1").unwrap().is_none());
        assert_eq!(store.list_scripts().unwrap().len(), 1);
    }
}
