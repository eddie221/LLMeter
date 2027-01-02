use crate::auth::{
    generate_recovery_code, generate_secret, generate_temporary_password, hash_password, hash_secret,
    normalize_recovery_code, now_ts, verify_password, PasswordCheck, RECOVERY_CODE_COUNT,
};
use crate::model_runtime::TaskOwner;
use crate::types::*;
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Db {
    path: PathBuf,
    model_store_dir: PathBuf,
}

#[derive(Debug, Clone)]
pub struct AuthContext {
    pub user_id: i64,
    pub role: String,
    pub api_key_prefix: String,
}

impl Db {
    pub fn new(path: PathBuf, model_store_dir: PathBuf) -> Self {
        Self {
            path,
            model_store_dir,
        }
    }

    /// The Python venv of oMLX, which runs MLX chat models.
    pub fn omlx_env_dir(&self) -> PathBuf {
        self.mlx_env_dir().with_file_name("omlx")
    }

    /// oMLX's settings and prompt caches, one folder per loaded model.
    pub fn omlx_dir(&self) -> PathBuf {
        self.path.parent().unwrap_or_else(|| Path::new(".")).join("omlx")
    }

    /// The Python venv of mlx-vlm, which runs MLX embedding models.
    pub fn mlx_env_dir(&self) -> PathBuf {
        self.path.parent().unwrap_or_else(|| Path::new(".")).join("python-envs").join("mlx")
    }

    /// Programs LLMeter downloads when the computer lacks them (llama.cpp, Python).
    pub fn runtimes_dir(&self) -> PathBuf {
        self.path.parent().unwrap_or_else(|| Path::new(".")).join("runtimes")
    }

    /// This computer's certificate authority for HTTPS.
    pub fn tls_dir(&self) -> PathBuf {
        self.path.parent().unwrap_or_else(|| Path::new(".")).join("tls")
    }

    /// The folder that holds the database and everything else LLMeter stores.
    pub fn data_dir(&self) -> &Path {
        self.path.parent().unwrap_or_else(|| Path::new("."))
    }

    pub(crate) fn connect(&self) -> Result<Connection, String> {
        Connection::open(&self.path).map_err(|err| err.to_string())
    }

    pub fn init(&self) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|err| err.to_string())?;
        }
        fs::create_dir_all(&self.model_store_dir).map_err(|err| err.to_string())?;
        let conn = self.connect()?;
        // Holds password hashes, chat logs and provider keys: only this account may read it.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&self.path, fs::Permissions::from_mode(0o600)).map_err(|err| err.to_string())?;
        }
        conn.execute_batch(
            "
            PRAGMA foreign_keys = ON;
            CREATE TABLE IF NOT EXISTS users (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                uid TEXT NOT NULL UNIQUE,
                username TEXT NOT NULL UNIQUE,
                display_name TEXT NOT NULL,
                password_salt TEXT NOT NULL,
                password_hash TEXT NOT NULL,
                role TEXT NOT NULL CHECK(role IN ('admin', 'user')),
                enabled INTEGER NOT NULL DEFAULT 1,
                created_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS api_keys (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                label TEXT NOT NULL,
                key_prefix TEXT NOT NULL,
                secret_hash TEXT NOT NULL UNIQUE,
                enabled INTEGER NOT NULL DEFAULT 1,
                created_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS models (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT NOT NULL UNIQUE,
                path TEXT NOT NULL UNIQUE,
                size_bytes INTEGER NOT NULL,
                format TEXT NOT NULL,
                status TEXT NOT NULL,
                context_length_max INTEGER,
                created_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS request_logs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                api_key_prefix TEXT NOT NULL,
                endpoint TEXT NOT NULL,
                model TEXT,
                input_text TEXT NOT NULL,
                output_text TEXT NOT NULL,
                input_tokens INTEGER NOT NULL,
                output_tokens INTEGER NOT NULL,
                status_code INTEGER NOT NULL,
                error_message TEXT,
                created_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS settings (
                id INTEGER PRIMARY KEY CHECK(id = 1),
                host TEXT NOT NULL,
                port INTEGER NOT NULL,
                default_model TEXT,
                llama_cpp_path TEXT,
                allow_non_localhost INTEGER NOT NULL DEFAULT 0
            );
            INSERT OR IGNORE INTO settings (id, host, port, default_model, llama_cpp_path, allow_non_localhost)
            VALUES (1, '127.0.0.1', 1234, NULL, NULL, 0);
            ",
        )
        .map_err(|err| err.to_string())?;
        // Idempotent column additions for schema upgrades on existing databases
        let _ = conn.execute_batch("ALTER TABLE users ADD COLUMN uid TEXT;");
        // Anonymous system user for unauthenticated requests (disabled so it never shows in admin).
        conn.execute(
            "INSERT OR IGNORE INTO users (id, uid, username, display_name, password_salt, password_hash, role, enabled, created_at)
             VALUES (0, 'usr_anonymous', '__anonymous__', 'Anonymous', '', '', 'user', 0, 0)",
            [],
        )
        .map_err(|err| err.to_string())?;
        self.ensure_user_uids(&conn)?;
        conn.execute_batch("CREATE UNIQUE INDEX IF NOT EXISTS idx_users_uid ON users(uid);")
            .map_err(|err| err.to_string())?;
        let _ = conn.execute_batch(
            "ALTER TABLE settings ADD COLUMN require_api_key INTEGER NOT NULL DEFAULT 1;",
        );
        let _ = conn.execute_batch("ALTER TABLE models ADD COLUMN context_length_max INTEGER;");
        // LLMeter once forwarded `claude-*` models to Anthropic. The key it kept for that is
        // erased, not only ignored. Fails harmlessly when the column is already gone.
        let _ = conn.execute_batch("PRAGMA secure_delete = ON; ALTER TABLE settings DROP COLUMN anthropic_api_key;");
        let _ = conn.execute_batch("ALTER TABLE settings ADD COLUMN hf_convert_script_path TEXT;");
        let _ = conn.execute_batch("ALTER TABLE models ADD COLUMN hf_repo TEXT;");
        let _ = conn.execute_batch("ALTER TABLE models ADD COLUMN model_type TEXT;");
        let _ = conn.execute_batch("ALTER TABLE models ADD COLUMN mmproj_path TEXT;");
        let _ = conn.execute_batch("ALTER TABLE models ADD COLUMN pooling_type TEXT;");
        let _ = conn.execute_batch("ALTER TABLE settings ADD COLUMN inference_defaults TEXT;");
        let _ = conn.execute_batch("ALTER TABLE request_logs ADD COLUMN cached_tokens INTEGER;");
        let _ = conn.execute_batch("ALTER TABLE request_logs ADD COLUMN tokens_per_second REAL;");
        let _ = conn.execute_batch("ALTER TABLE settings ADD COLUMN mlx_python_path TEXT;");
        let _ = conn.execute_batch("ALTER TABLE settings ADD COLUMN max_concurrency INTEGER;");
        let _ = conn.execute_batch("ALTER TABLE settings ADD COLUMN max_queue_length INTEGER;");
        let _ = conn.execute_batch("ALTER TABLE settings ADD COLUMN queue_timeout_secs INTEGER;");
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS skills (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT NOT NULL UNIQUE,
                description TEXT NOT NULL,
                content TEXT NOT NULL,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );",
        )
        .map_err(|err| err.to_string())?;
        let _ = conn.execute_batch("ALTER TABLE users ADD COLUMN must_change_password INTEGER NOT NULL DEFAULT 0;");
        let _ = conn.execute_batch("ALTER TABLE users ADD COLUMN temp_password_expires_at INTEGER;");
        let _ = conn.execute_batch("ALTER TABLE users ADD COLUMN deleted_at INTEGER;");
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS recovery_codes (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                code_hash TEXT NOT NULL,
                used_at INTEGER,
                created_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_recovery_codes_user ON recovery_codes(user_id);
            CREATE TABLE IF NOT EXISTS auth_attempts (
                scope TEXT NOT NULL,
                subject TEXT NOT NULL,
                failures INTEGER NOT NULL,
                first_failure_at INTEGER NOT NULL,
                locked_until INTEGER,
                PRIMARY KEY (scope, subject)
            );
            CREATE TABLE IF NOT EXISTS auth_events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                user_id INTEGER,
                username TEXT NOT NULL,
                event TEXT NOT NULL,
                actor TEXT,
                source TEXT NOT NULL,
                created_at INTEGER NOT NULL
            );",
        )
        .map_err(|err| err.to_string())?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS model_prices (
                model TEXT PRIMARY KEY,
                input_per_million REAL NOT NULL,
                output_per_million REAL NOT NULL,
                updated_at INTEGER NOT NULL
            );
            -- Rows an admin hid on or deleted from the Model pricing page.
            CREATE TABLE IF NOT EXISTS model_price_rows (
                model TEXT PRIMARY KEY,
                hidden INTEGER NOT NULL DEFAULT 0,
                deleted_at INTEGER
            );",
        )
        .map_err(|err| err.to_string())?;
        // The index holds every column the usage sums read, so that checking a limit does not
        // have to read the logged prompts.
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS usage_limits (
                scope TEXT NOT NULL CHECK(scope IN ('user', 'key')),
                target_id INTEGER NOT NULL,
                requests_per_minute INTEGER,
                tokens_per_day INTEGER,
                tokens_per_month INTEGER,
                PRIMARY KEY (scope, target_id)
            );
            DROP INDEX IF EXISTS idx_request_logs_usage;
            CREATE INDEX IF NOT EXISTS idx_request_logs_cost
                ON request_logs(user_id, created_at, api_key_prefix, status_code, model, input_tokens, output_tokens);",
        )
        .map_err(|err| err.to_string())?;
        let _ = conn.execute_batch("ALTER TABLE usage_limits ADD COLUMN cost_per_day REAL;");
        let _ = conn.execute_batch("ALTER TABLE usage_limits ADD COLUMN cost_per_month REAL;");
        let _ = conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS user_provider_keys (
                user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                provider TEXT NOT NULL,
                api_key TEXT NOT NULL,
                PRIMARY KEY (user_id, provider)
            );",
        );
        Ok(())
    }

    fn ensure_user_uids(&self, conn: &Connection) -> Result<(), String> {
        let mut stmt = conn
            .prepare("SELECT id FROM users WHERE uid IS NULL OR uid = ''")
            .map_err(|err| err.to_string())?;
        let rows = stmt
            .query_map([], |row| row.get::<_, i64>(0))
            .map_err(|err| err.to_string())?;
        let ids = collect_rows(rows)?;
        for id in ids {
            let uid = if id == 0 {
                "usr_anonymous".to_string()
            } else {
                self.new_unique_user_uid(conn)?
            };
            conn.execute("UPDATE users SET uid = ?1 WHERE id = ?2", params![uid, id])
                .map_err(|err| err.to_string())?;
        }
        Ok(())
    }

    fn new_unique_user_uid(&self, conn: &Connection) -> Result<String, String> {
        for _ in 0..32 {
            let uid = generate_secret("usr_");
            let exists: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM users WHERE uid = ?1",
                    params![uid],
                    |row| row.get(0),
                )
                .map_err(|err| err.to_string())?;
            if exists == 0 {
                return Ok(uid);
            }
        }
        Err("Unable to allocate a unique user id.".into())
    }

    pub fn needs_setup(&self) -> Result<bool, String> {
        let admin_count: i64 = self
            .connect()?
            .query_row(
                "SELECT COUNT(*) FROM users WHERE id != 0 AND role = 'admin' AND enabled = 1",
                [],
                |row| row.get(0),
            )
            .map_err(|err| err.to_string())?;
        Ok(admin_count == 0)
    }

    pub fn setup_admin(&self, input: SetupAdminRequest) -> Result<UserAccount, String> {
        if !self.needs_setup()? {
            return Err("Setup is already complete.".into());
        }
        self.create_user(CreateUserRequest {
            username: input.username,
            display_name: input.display_name,
            password: input.password,
            role: "admin".into(),
        })
    }

    /// Check a username and password. Repeated failures lock the username for a while
    /// (see `LOCKOUT_*`), and a temporary password stops working after it expires. A user
    /// with `must_change_password` is returned as usual; callers must not start a session
    /// for them until they pick a new password with `change_password`.
    pub fn login(&self, input: LoginRequest) -> Result<UserAccount, String> {
        self.check_not_locked(ATTEMPT_LOGIN, &input.username)?;
        let conn = self.connect()?;
        let row = conn
            .query_row(
                "SELECT id, password_salt, password_hash, enabled, must_change_password, temp_password_expires_at FROM users WHERE username = ?1 AND id > 0",
                params![input.username],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, i64>(3)? == 1,
                        row.get::<_, i64>(4)? == 1,
                        row.get::<_, Option<i64>>(5)?,
                    ))
                },
            )
            .optional()
            .map_err(|err| err.to_string())?;
        let Some((user_id, salt, stored_hash, enabled, must_change, temp_expires_at)) = row else {
            // As slow as a real check, so the reply time does not reveal which names exist.
            let _ = hash_password(&input.password);
            self.record_failure(ATTEMPT_LOGIN, &input.username, None)?;
            return Err("Invalid username or password.".into());
        };
        match verify_password(&input.password, &salt, &stored_hash) {
            PasswordCheck::Mismatch => {
                self.record_failure(ATTEMPT_LOGIN, &input.username, Some(user_id))?;
                return Err("Invalid username or password.".into());
            }
            PasswordCheck::Match => {}
            PasswordCheck::MatchNeedsRehash => {
                // Move accounts created before Argon2 to it the first time they sign in.
                let password_hash = hash_password(&input.password)?;
                conn.execute(
                    "UPDATE users SET password_salt = '', password_hash = ?1 WHERE id = ?2",
                    params![password_hash, user_id],
                )
                .map_err(|err| err.to_string())?;
            }
        }
        if !enabled {
            return Err("This account is disabled.".into());
        }
        if must_change && temp_expires_at.is_some_and(|expires| expires <= now_ts()) {
            return Err("This temporary password has expired. Ask an admin for a new one.".into());
        }
        self.clear_failures(ATTEMPT_LOGIN, &input.username)?;
        self.get_user(user_id)
    }

    /// Every account, deleted ones included (`UserAccount::deleted`): usage views need their names.
    pub fn list_users(&self) -> Result<Vec<UserAccount>, String> {
        let conn = self.connect()?;
        let mut stmt = conn
            .prepare(&format!("SELECT {USER_COLUMNS} FROM users WHERE id > 0 ORDER BY id"))
            .map_err(|err| err.to_string())?;
        let rows = stmt.query_map([], user_from_row).map_err(|err| err.to_string())?;
        collect_rows(rows)
    }

    pub fn create_user(&self, input: CreateUserRequest) -> Result<UserAccount, String> {
        validate_role(&input.role)?;
        validate_password_strength(&input.password)?;
        let salt = String::new();
        let password_hash = hash_password(&input.password)?;
        let conn = self.connect()?;
        let uid = self.new_unique_user_uid(&conn)?;
        conn.execute(
            "INSERT INTO users (uid, username, display_name, password_salt, password_hash, role, enabled, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, ?7)",
            params![uid, input.username, input.display_name, salt, password_hash, input.role, now_ts()],
        )
        .map_err(|err| err.to_string())?;
        self.get_user(conn.last_insert_rowid())
    }

    pub fn update_user(&self, input: UpdateUserRequest) -> Result<UserAccount, String> {
        validate_role(&input.role)?;
        let conn = self.connect()?;
        if self.get_user(input.id)?.deleted {
            return Err("This user was deleted.".into());
        }
        if let Some(password) = input.password.filter(|value| !value.is_empty()) {
            validate_password_strength(&password)?;
            self.set_password(&conn, input.id, &password)?;
        }
        conn.execute(
            "UPDATE users SET username = ?1, display_name = ?2, role = ?3, enabled = ?4 WHERE id = ?5",
            params![input.username, input.display_name, input.role, bool_i64(input.enabled), input.id],
        )
        .map_err(|err| err.to_string())?;
        self.get_user(input.id)
    }

    /// Ends an account but keeps its usage and request logs, so past totals and costs stay the
    /// same. The username becomes free for a new account.
    pub fn delete_user(&self, user_id: i64) -> Result<(), String> {
        let mut conn = self.connect()?;
        let tx = conn.transaction().map_err(|err| err.to_string())?;
        tx.execute(
            "DELETE FROM usage_limits WHERE (scope = 'user' AND target_id = ?1)
                OR (scope = 'key' AND target_id IN (SELECT id FROM api_keys WHERE user_id = ?1))",
            params![user_id],
        )
        .map_err(|err| err.to_string())?;
        tx.execute("DELETE FROM api_keys WHERE user_id = ?1", params![user_id])
            .map_err(|err| err.to_string())?;
        tx.execute("DELETE FROM recovery_codes WHERE user_id = ?1", params![user_id])
            .map_err(|err| err.to_string())?;
        tx.execute("DELETE FROM user_provider_keys WHERE user_id = ?1", params![user_id])
            .map_err(|err| err.to_string())?;
        tx.execute(
            "UPDATE users SET username = username || ' (deleted ' || id || ')', display_name = display_name || ' (deleted)',
                    password_salt = '', password_hash = '', enabled = 0, deleted_at = ?2
             WHERE id = ?1 AND id > 0 AND deleted_at IS NULL",
            params![user_id, now_ts()],
        )
        .map_err(|err| err.to_string())?;
        tx.commit().map_err(|err| err.to_string())?;
        Ok(())
    }

    pub fn get_user(&self, user_id: i64) -> Result<UserAccount, String> {
        self.connect()?
            .query_row(
                &format!("SELECT {USER_COLUMNS} FROM users WHERE id = ?1"),
                params![user_id],
                user_from_row,
            )
            .map_err(|err| err.to_string())
    }

    pub fn get_user_uid(&self, user_id: i64) -> Result<String, String> {
        self.connect()?
            .query_row(
                "SELECT uid FROM users WHERE id = ?1",
                params![user_id],
                |row| row.get(0),
            )
            .map_err(|err| err.to_string())
    }

    pub fn list_api_keys(&self, user_id: Option<i64>) -> Result<Vec<ApiKeyRecord>, String> {
        let conn = self.connect()?;
        let sql = match user_id {
            Some(_) => "SELECT api_keys.id, user_id, users.username, users.display_name, label, key_prefix, api_keys.enabled, api_keys.created_at FROM api_keys LEFT JOIN users ON users.id = api_keys.user_id WHERE user_id = ?1 ORDER BY api_keys.id DESC",
            None => "SELECT api_keys.id, user_id, users.username, users.display_name, label, key_prefix, api_keys.enabled, api_keys.created_at FROM api_keys LEFT JOIN users ON users.id = api_keys.user_id ORDER BY api_keys.id DESC",
        };
        let mut stmt = conn.prepare(sql).map_err(|err| err.to_string())?;
        let map_row = |row: &rusqlite::Row<'_>| {
            Ok(ApiKeyRecord {
                id: row.get(0)?,
                user_id: row.get(1)?,
                username: row.get(2)?,
                display_name: row.get(3)?,
                label: row.get(4)?,
                key_prefix: row.get(5)?,
                enabled: row.get::<_, i64>(6)? == 1,
                created_at: row.get(7)?,
            })
        };
        let rows = if let Some(id) = user_id {
            stmt.query_map(params![id], map_row)
                .map_err(|err| err.to_string())?
        } else {
            stmt.query_map([], map_row).map_err(|err| err.to_string())?
        };
        collect_rows(rows)
    }

    pub fn create_api_key(&self, user_id: i64, label: String) -> Result<CreatedApiKey, String> {
        let secret = generate_secret("ais_");
        let secret_hash = hash_secret(&secret);
        let key_prefix = secret.chars().take(12).collect::<String>();
        let conn = self.connect()?;
        conn.execute(
            "INSERT INTO api_keys (user_id, label, key_prefix, secret_hash, enabled, created_at)
             VALUES (?1, ?2, ?3, ?4, 1, ?5)",
            params![user_id, label, key_prefix, secret_hash, now_ts()],
        )
        .map_err(|err| err.to_string())?;
        let record = self.get_api_key(conn.last_insert_rowid())?;
        Ok(CreatedApiKey { record, secret })
    }

    pub fn delete_api_key(&self, key_id: i64) -> Result<(), String> {
        let conn = self.connect()?;
        conn.execute("DELETE FROM api_keys WHERE id = ?1", params![key_id])
            .map_err(|err| err.to_string())?;
        conn.execute("DELETE FROM usage_limits WHERE scope = 'key' AND target_id = ?1", params![key_id])
            .map_err(|err| err.to_string())?;
        Ok(())
    }

    /// Every usage limit with what is used so far, or only those a request of `owner` has to
    /// respect. Days and months are the ones of this computer's time zone.
    pub fn usage_limits(&self, owner: Option<&TaskOwner>) -> Result<Vec<UsageLimit>, String> {
        self.measure_usage(owner.map(|o| o.user_id), owner.map(|o| o.source.as_str()), false)
    }

    /// What each user, or only `user_id`, has used today and this month, with or without a limit.
    /// Anonymous requests are listed for everyone once there are any this month or they have a limit.
    pub fn user_usage(&self, user_id: Option<i64>) -> Result<Vec<UserUsage>, String> {
        let users: HashMap<_, _> = self.list_users()?.into_iter().map(|u| (u.id, u)).collect();
        Ok(self
            .measure_usage(user_id, None, true)?
            .into_iter()
            .filter(|u| u.scope == "user" && u.target_id != EVERY_USER)
            .filter(|u| u.target_id != ANONYMOUS_USER || u.tokens_this_month > 0 || u.values != LimitValues::default())
            .map(|usage| {
                let user = users.get(&usage.target_id);
                UserUsage { username: user.map(|u| u.username.clone()), display_name: user.map(|u| u.display_name.clone()), usage }
            })
            .collect())
    }

    /// `unlimited_users` also measures users without a limit.
    fn measure_usage(&self, user_id: Option<i64>, source: Option<&str>, unlimited_users: bool) -> Result<Vec<UsageLimit>, String> {
        let conn = self.connect()?;
        let mut stmt = conn
            .prepare("SELECT scope, target_id, requests_per_minute, tokens_per_day, tokens_per_month, cost_per_day, cost_per_month FROM usage_limits")
            .map_err(|err| err.to_string())?;
        let rows = stmt
            .query_map([], |row| {
                let values = LimitValues {
                    requests_per_minute: row.get(2)?,
                    tokens_per_day: row.get(3)?,
                    tokens_per_month: row.get(4)?,
                    cost_per_day: row.get(5)?,
                    cost_per_month: row.get(6)?,
                };
                Ok(((row.get::<_, String>(0)?, row.get::<_, i64>(1)?), values))
            })
            .map_err(|err| err.to_string())?;
        let set: HashMap<_, _> = collect_rows(rows)?.into_iter().collect();
        if set.is_empty() && !unlimited_users {
            return Ok(Vec::new());
        }
        let everyone = set.get(&("user".to_string(), EVERY_USER)).cloned().unwrap_or_default();

        let mut stmt = conn
            .prepare(
                "SELECT 'key', id, user_id, key_prefix FROM api_keys WHERE ?1 IS NULL OR (user_id = ?1 AND key_prefix = ?2)
                 UNION ALL
                 SELECT 'user', id, id, NULL FROM users WHERE deleted_at IS NULL AND (?1 IS NULL OR id = ?1)
                 ORDER BY 1, 2",
            )
            .map_err(|err| err.to_string())?;
        let rows = stmt
            .query_map(params![user_id, source], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?, row.get::<_, i64>(2)?, row.get::<_, Option<String>>(3)?))
            })
            .map_err(|err| err.to_string())?;
        let targets = collect_rows(rows)?;

        let prices = model_prices(&conn)?;
        let mut usage = conn
            .prepare(&format!(
                "SELECT COALESCE(model, 'unknown'), created_at >= CAST(strftime('%s', 'now', 'localtime', 'start of day', 'utc') AS INTEGER) AS today,
                        SUM(input_tokens), SUM(output_tokens)
                 FROM request_logs
                 WHERE user_id = ?1 AND (?2 IS NULL OR api_key_prefix = ?2)
                   AND created_at >= CAST(strftime('%s', 'now', 'localtime', 'start of month', 'utc') AS INTEGER)
                   AND {BILLABLE}
                 GROUP BY 1, 2"
            ))
            .map_err(|err| err.to_string())?;
        let mut limits = Vec::new();
        if user_id.is_none() && everyone != LimitValues::default() {
            limits.push(UsageLimit { scope: "user".into(), target_id: EVERY_USER, values: everyone.clone(), own: everyone.clone(), tokens_today: 0, tokens_this_month: 0, cost_today: 0.0, cost_this_month: 0.0, unpriced_tokens_this_month: 0 });
        }
        for (scope, target_id, user_id, prefix) in targets {
            let own = set.get(&(scope.clone(), target_id)).cloned().unwrap_or_default();
            let base = if scope == "user" { everyone.clone() } else { LimitValues::default() };
            let values = LimitValues {
                requests_per_minute: own.requests_per_minute.or(base.requests_per_minute).filter(|n| *n > 0),
                tokens_per_day: own.tokens_per_day.or(base.tokens_per_day).filter(|n| *n > 0),
                tokens_per_month: own.tokens_per_month.or(base.tokens_per_month).filter(|n| *n > 0),
                cost_per_day: own.cost_per_day.or(base.cost_per_day).filter(|n| *n > 0.0),
                cost_per_month: own.cost_per_month.or(base.cost_per_month).filter(|n| *n > 0.0),
            };
            if own == LimitValues::default() && values == LimitValues::default() && !(unlimited_users && scope == "user") {
                continue;
            }
            let mut limit = UsageLimit { scope, target_id, values, own, tokens_today: 0, tokens_this_month: 0, cost_today: 0.0, cost_this_month: 0.0, unpriced_tokens_this_month: 0 };
            let rows = usage
                .query_map(params![user_id, prefix], |row| Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?, row.get::<_, i64>(2)?, row.get::<_, i64>(3)?)))
                .map_err(|err| err.to_string())?;
            for (model, today, input, output) in collect_rows(rows)? {
                let price = prices.get(price_key(&model));
                let cost = price.map_or((0.0, 0.0), |price| price.cost(input, output));
                if price.is_none() {
                    limit.unpriced_tokens_this_month += input + output;
                }
                limit.tokens_this_month += input + output;
                limit.cost_this_month += cost.0 + cost.1;
                if today {
                    limit.tokens_today += input + output;
                    limit.cost_today += cost.0 + cost.1;
                }
            }
            limits.push(limit);
        }
        Ok(limits)
    }

    pub fn set_usage_limit(&self, input: SetUsageLimitRequest) -> Result<(), String> {
        let v = &input.values;
        let counts = [v.requests_per_minute, v.tokens_per_day, v.tokens_per_month];
        let costs = [v.cost_per_day, v.cost_per_month];
        // Only a user has a default to switch off with 0.
        let zero_allowed = input.scope == "user" && input.target_id != EVERY_USER;
        if counts.iter().flatten().any(|n| *n < 0 || (*n == 0 && !zero_allowed)) || costs.iter().flatten().any(|n| !n.is_finite() || *n < 0.0 || (*n == 0.0 && !zero_allowed)) {
            return Err("Limits must be more than 0. Leave a field empty for no limit.".into());
        }
        let conn = self.connect()?;
        if input.values == LimitValues::default() {
            conn.execute("DELETE FROM usage_limits WHERE scope = ?1 AND target_id = ?2", params![input.scope, input.target_id])
        } else {
            conn.execute(
                "INSERT OR REPLACE INTO usage_limits (scope, target_id, requests_per_minute, tokens_per_day, tokens_per_month, cost_per_day, cost_per_month) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![input.scope, input.target_id, counts[0], counts[1], counts[2], costs[0], costs[1]],
            )
        }
        .map(|_| ())
        .map_err(|err| err.to_string())
    }

    /// Deletes all API keys with a specific label for a user (used to clean up web session keys).
    pub fn delete_labeled_api_keys(&self, user_id: i64, label: &str) -> Result<(), String> {
        self.connect()?
            .execute(
                "DELETE FROM api_keys WHERE user_id = ?1 AND label = ?2",
                params![user_id, label],
            )
            .map_err(|err| err.to_string())?;
        Ok(())
    }

    pub fn get_api_key(&self, key_id: i64) -> Result<ApiKeyRecord, String> {
        self.connect()?
            .query_row(
                "SELECT api_keys.id, user_id, users.username, users.display_name, label, key_prefix, api_keys.enabled, api_keys.created_at FROM api_keys LEFT JOIN users ON users.id = api_keys.user_id WHERE api_keys.id = ?1",
                params![key_id],
                |row| {
                    Ok(ApiKeyRecord {
                        id: row.get(0)?,
                        user_id: row.get(1)?,
                        username: row.get(2)?,
                        display_name: row.get(3)?,
                        label: row.get(4)?,
                        key_prefix: row.get(5)?,
                        enabled: row.get::<_, i64>(6)? == 1,
                        created_at: row.get(7)?,
                    })
                },
            )
            .map_err(|err| err.to_string())
    }

    pub fn resolve_api_key(&self, secret: &str) -> Result<Option<AuthContext>, String> {
        let secret_hash = hash_secret(secret);
        self.connect()?
            .query_row(
                "SELECT users.id, users.role, api_keys.key_prefix
                 FROM api_keys
                 JOIN users ON users.id = api_keys.user_id
                 WHERE api_keys.secret_hash = ?1 AND api_keys.enabled = 1 AND users.enabled = 1
                 AND (api_keys.label NOT IN (?2, ?4) OR api_keys.created_at > ?3)",
                params![secret_hash, WEB_SESSION_LABEL, now_ts() - WEB_SESSION_TTL_SECS, APP_SESSION_LABEL],
                |row| {
                    Ok(AuthContext {
                        user_id: row.get(0)?,
                        role: row.get(1)?,
                        api_key_prefix: row.get(2)?,
                    })
                },
            )
            .optional()
            .map_err(|err| err.to_string())
    }

    pub fn import_model(&self, path: String) -> Result<ModelRecord, String> {
        let path_ref = Path::new(&path);
        let metadata =
            fs::metadata(path_ref).map_err(|err| format!("Unable to read model path: {err}"))?;
        if metadata.is_dir() {
            return self.import_mlx_directory(path_ref);
        }
        if !metadata.is_file() {
            return Err("Model path must point to a GGUF file or MLX directory.".into());
        }

        let stored_path = self.copy_model_to_store(path_ref)?;
        let stored_metadata = fs::metadata(&stored_path)
            .map_err(|err| format!("Unable to read stored model path: {err}"))?;
        let mut name = stored_path
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or("model")
            .to_string();
        let format = stored_path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or("unknown")
            .to_ascii_lowercase();
        let status = if format == "gguf" {
            "ready"
        } else {
            "unsupported"
        };
        let context_length_max = if format == "gguf" {
            read_gguf_context_length(&stored_path).ok().flatten()
        } else {
            None
        };
        let pooling_type = if format == "gguf" {
            read_gguf_pooling_type(&stored_path).ok().flatten()
        } else {
            None
        };
        name = self.unique_model_name(&name, &stored_path)?;
        let stored_path_string = stored_path.to_string_lossy().to_string();
        let conn = self.connect()?;
        conn.execute(
            "INSERT INTO models (name, path, size_bytes, format, status, context_length_max, created_at, pooling_type)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(path) DO UPDATE SET size_bytes = excluded.size_bytes, format = excluded.format, status = excluded.status, context_length_max = excluded.context_length_max, pooling_type = excluded.pooling_type",
            params![name, stored_path_string, stored_metadata.len() as i64, format, status, context_length_max, now_ts(), pooling_type],
        )
        .map_err(|err| err.to_string())?;
        self.get_model_by_path(stored_path.to_string_lossy().to_string())
    }

    /// MLX folders are registered in place; deleting the model preserves a folder LLMeter did not download.
    fn import_mlx_directory(&self, path: &Path) -> Result<ModelRecord, String> {
        let path = path.canonicalize().map_err(|err| err.to_string())?;
        let (size, context) = crate::runtime_backend::inspect_mlx_directory(&path)?;
        let name = self.unique_model_name(
            path.file_name().and_then(|s| s.to_str()).unwrap_or("mlx-model"), &path,
        )?;
        let path_string = path.to_string_lossy().to_string();
        self.connect()?.execute(
            "INSERT INTO models (name, path, size_bytes, format, status, context_length_max, created_at)
             VALUES (?1, ?2, ?3, 'mlx', 'ready', ?4, ?5)
             ON CONFLICT(path) DO UPDATE SET size_bytes = excluded.size_bytes, format = 'mlx', status = 'ready', context_length_max = excluded.context_length_max",
            params![name, path_string, size, context, now_ts()],
        ).map_err(|err| err.to_string())?;
        self.get_model_by_path(path_string)
    }

    pub fn import_mlx_from_hf(&self, path: &Path, repo: &str) -> Result<ModelRecord, String> {
        let model = self.import_mlx_directory(path)?;
        self.connect()?.execute("UPDATE models SET hf_repo = ?1 WHERE id = ?2", params![repo, model.id])
            .map_err(|err| err.to_string())?;
        self.get_model_by_path(model.path)
    }

    pub fn import_model_from_hf(
        &self,
        path: String,
        hf_repo: String,
        model_type: Option<String>,
        mmproj_path: Option<String>,
    ) -> Result<ModelRecord, String> {
        let path_ref = Path::new(&path);
        let metadata =
            fs::metadata(path_ref).map_err(|err| format!("Unable to read model path: {err}"))?;
        if !metadata.is_file() {
            return Err("Model path must point to a file.".into());
        }

        let stored_path = self.copy_model_to_store(path_ref)?;
        let stored_metadata = fs::metadata(&stored_path)
            .map_err(|err| format!("Unable to read stored model path: {err}"))?;
        let mut name = stored_path
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or("model")
            .to_string();
        let format = stored_path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or("unknown")
            .to_ascii_lowercase();
        let status = if format == "gguf" {
            "ready"
        } else {
            "unsupported"
        };
        let context_length_max = if format == "gguf" {
            read_gguf_context_length(&stored_path).ok().flatten()
        } else {
            None
        };
        let pooling_type = if format == "gguf" {
            read_gguf_pooling_type(&stored_path).ok().flatten()
        } else {
            None
        };
        name = self.unique_model_name(&name, &stored_path)?;
        let stored_path_string = stored_path.to_string_lossy().to_string();
        let conn = self.connect()?;
        conn.execute(
            "INSERT INTO models (name, path, size_bytes, format, status, context_length_max, created_at, hf_repo, model_type, mmproj_path, pooling_type)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(path) DO UPDATE SET size_bytes = excluded.size_bytes, format = excluded.format, status = excluded.status, context_length_max = excluded.context_length_max, hf_repo = excluded.hf_repo, model_type = excluded.model_type, mmproj_path = excluded.mmproj_path, pooling_type = excluded.pooling_type",
            params![name, stored_path_string, stored_metadata.len() as i64, format, status, context_length_max, now_ts(), hf_repo, model_type, mmproj_path, pooling_type],
        )
        .map_err(|err| err.to_string())?;
        self.get_model_by_path(stored_path.to_string_lossy().to_string())
    }

    pub fn model_store_dir(&self) -> PathBuf {
        self.model_store_dir.clone()
    }

    /// Walk model_store_dir recursively and register any .gguf files not already in the DB.
    pub fn scan_model_store(&self) -> Result<(), String> {
        if !self.model_store_dir.exists() {
            return Ok(());
        }
        let conn = self.connect()?;
        let mut stack = vec![self.model_store_dir.clone()];
        while let Some(dir) = stack.pop() {
            let entries = match fs::read_dir(&dir) {
                Ok(e) => e,
                Err(_) => continue,
            };
            for entry in entries.filter_map(|e| e.ok()) {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()) == Some("gguf".to_string()) {
                    let path_str = path.to_string_lossy().to_string();
                    // Skip auxiliary files (mmproj, vision encoders) — not standalone loadable models
                    let lower_name = path.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
                    if lower_name.contains("mmproj") { continue; }
                    // A split GGUF runs from its first part; the other parts are not models.
                    if is_later_split_part(&lower_name) { continue; }
                    // Skip if already tracked
                    let exists: bool = conn
                        .query_row("SELECT 1 FROM models WHERE path = ?1", params![path_str], |_| Ok(true))
                        .unwrap_or(false);
                    if exists {
                        continue;
                    }
                    let metadata = match fs::metadata(&path) {
                        Ok(m) => m,
                        Err(_) => continue,
                    };
                    let name = path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("model")
                        .to_string();
                    let context_length_max = read_gguf_context_length(&path).ok().flatten();
                    let pooling_type = read_gguf_pooling_type(&path).ok().flatten();
                    let name = match self.unique_model_name(&name, &path) {
                        Ok(n) => n,
                        Err(_) => continue,
                    };
                    let _ = conn.execute(
                        "INSERT OR IGNORE INTO models (name, path, size_bytes, format, status, context_length_max, created_at, pooling_type) VALUES (?1, ?2, ?3, 'gguf', 'ready', ?4, ?5, ?6)",
                        params![name, path_str, metadata.len() as i64, context_length_max, crate::auth::now_ts(), pooling_type],
                    );
                }
            }
        }
        Ok(())
    }

    fn copy_model_to_store(&self, source: &Path) -> Result<PathBuf, String> {
        fs::create_dir_all(&self.model_store_dir).map_err(|err| err.to_string())?;
        let file_name = source
            .file_name()
            .and_then(|value| value.to_str())
            .ok_or_else(|| "Model path must include a valid file name.".to_string())?;
        if let (Ok(canonical_source), Ok(canonical_store)) = (
            source.canonicalize(),
            self.model_store_dir.canonicalize(),
        ) {
            if canonical_source.starts_with(&canonical_store) {
                return Ok(source.to_path_buf());
            }
        }
        let destination = self.unique_model_file_path(file_name)?;
        if source.canonicalize().ok() == destination.canonicalize().ok() {
            return Ok(destination);
        }
        fs::copy(source, &destination)
            .map_err(|err| format!("Unable to copy model into app storage: {err}"))?;
        Ok(destination)
    }

    fn unique_model_file_path(&self, file_name: &str) -> Result<PathBuf, String> {
        let candidate = self.model_store_dir.join(file_name);
        if !candidate.exists() {
            return Ok(candidate);
        }

        let source_path = Path::new(file_name);
        let stem = source_path
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or("model");
        let extension = source_path.extension().and_then(|value| value.to_str());
        for index in 2.. {
            let next_name = match extension {
                Some(extension) if !extension.is_empty() => format!("{stem}-{index}.{extension}"),
                _ => format!("{stem}-{index}"),
            };
            let next = self.model_store_dir.join(next_name);
            if !next.exists() {
                return Ok(next);
            }
        }
        unreachable!("unbounded model file name search should always return");
    }

    fn unique_model_name(&self, base_name: &str, path: &Path) -> Result<String, String> {
        let path = path.to_string_lossy().to_string();
        if let Some(existing) = self.get_model_by_name(base_name)? {
            if existing.path == path {
                return Ok(base_name.to_string());
            }
        } else {
            return Ok(base_name.to_string());
        }

        for index in 2.. {
            let candidate = format!("{base_name}-{index}");
            if let Some(existing) = self.get_model_by_name(&candidate)? {
                if existing.path == path {
                    return Ok(candidate);
                }
            } else {
                return Ok(candidate);
            }
        }
        unreachable!("unbounded model name search should always return");
    }

    pub fn list_models(&self) -> Result<Vec<ModelRecord>, String> {
        let conn = self.connect()?;
        let mut stmt = conn
            .prepare("SELECT id, name, path, size_bytes, format, status, context_length_max, created_at, hf_repo, model_type, mmproj_path, pooling_type FROM models ORDER BY name")
            .map_err(|err| err.to_string())?;
        let rows = stmt
            .query_map([], model_from_row)
            .map_err(|err| err.to_string())?;
        collect_rows(rows)
    }

    /// Decode speeds measured on this machine, for calibrating the Import Model page's
    /// estimates: per local model, the median `tokens_per_second` of its last 50 successful
    /// requests that produced at least 32 tokens (MLX: only prompts under 1K tokens, since
    /// mlx-lm's speed is wall time and includes prefill).
    pub fn speed_calibration(&self) -> Result<Vec<SpeedSample>, String> {
        let conn = self.connect()?;
        let mut stmt = conn
            .prepare("SELECT id, name, size_bytes, format FROM models")
            .map_err(|err| err.to_string())?;
        let models: Vec<(i64, String, i64, String)> = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))
            .map_err(|err| err.to_string())?
            .filter_map(Result::ok)
            .collect();
        let mut samples = Vec::new();
        for (_, name, size_bytes, format) in models {
            let max_input = if format == "mlx" { 1024 } else { i64::MAX };
            let mut speeds: Vec<f64> = conn
                .prepare(
                    "SELECT tokens_per_second FROM request_logs
                     WHERE model = ?1 AND status_code = 200 AND tokens_per_second > 0
                       AND output_tokens >= 32 AND input_tokens <= ?2
                     ORDER BY id DESC LIMIT 50",
                )
                .map_err(|err| err.to_string())?
                .query_map(params![name, max_input], |row| row.get::<_, f64>(0))
                .map_err(|err| err.to_string())?
                .filter_map(Result::ok)
                .filter(|v| v.is_finite())
                .collect();
            if speeds.is_empty() {
                continue;
            }
            speeds.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            let mid = speeds.len() / 2;
            let median = if speeds.len() % 2 == 0 { (speeds[mid - 1] + speeds[mid]) / 2.0 } else { speeds[mid] };
            samples.push(SpeedSample { model: name, format, size_bytes, median_tokens_per_second: median, samples: speeds.len() as i64 });
        }
        Ok(samples)
    }

    pub fn get_model_by_name(&self, name: &str) -> Result<Option<ModelRecord>, String> {
        self.connect()?
            .query_row(
                "SELECT id, name, path, size_bytes, format, status, context_length_max, created_at, hf_repo, model_type, mmproj_path, pooling_type FROM models WHERE name = ?1",
                params![name],
                model_from_row,
            )
            .optional()
            .map_err(|err| err.to_string())
    }

    pub fn get_model_by_id(&self, id: i64) -> Result<Option<ModelRecord>, String> {
        self.connect()?
            .query_row(
                "SELECT id, name, path, size_bytes, format, status, context_length_max, created_at, hf_repo, model_type, mmproj_path, pooling_type FROM models WHERE id = ?1",
                params![id],
                model_from_row,
            )
            .optional()
            .map_err(|err| err.to_string())
    }

    pub fn set_mmproj_path(
        &self,
        id: i64,
        mmproj_path: Option<String>,
    ) -> Result<ModelRecord, String> {
        self.connect()?
            .execute(
                "UPDATE models SET mmproj_path = ?1 WHERE id = ?2",
                params![mmproj_path, id],
            )
            .map_err(|err| err.to_string())?;
        self.get_model_by_id(id)?
            .ok_or_else(|| format!("Model {id} not found after update."))
    }

    pub fn update_model_type(
        &self,
        id: i64,
        model_type: Option<String>,
    ) -> Result<ModelRecord, String> {
        self.connect()?
            .execute(
                "UPDATE models SET model_type = ?1 WHERE id = ?2",
                params![model_type, id],
            )
            .map_err(|err| err.to_string())?;
        self.get_model_by_id(id)?
            .ok_or_else(|| format!("Model {id} not found after update."))
    }

    /// Removes the model and the files LLMeter downloaded or copied for it.
    pub fn delete_model(&self, id: i64) -> Result<(), String> {
        let Some(model) = self.get_model_by_id(id)? else {
            return Ok(());
        };

        crate::model_downloads::delete_files(self, &model)?;

        self.connect()?
            .execute("DELETE FROM models WHERE id = ?1", params![id])
            .map_err(|err| err.to_string())?;
        Ok(())
    }

    fn get_model_by_path(&self, path: String) -> Result<ModelRecord, String> {
        self.connect()?
            .query_row(
                "SELECT id, name, path, size_bytes, format, status, context_length_max, created_at, hf_repo, model_type, mmproj_path, pooling_type FROM models WHERE path = ?1",
                params![path],
                model_from_row,
            )
            .map_err(|err| err.to_string())
    }

    pub fn get_settings(&self) -> Result<SettingsRecord, String> {
        self.connect()?
            .query_row(
                "SELECT host, port, default_model, llama_cpp_path, hf_convert_script_path, allow_non_localhost, require_api_key, inference_defaults, mlx_python_path, max_concurrency, max_queue_length, queue_timeout_secs FROM settings WHERE id = 1",
                [],
                |row| {
                    let inference_defaults_json: Option<String> = row.get(7).unwrap_or(None);
                    let inference_defaults = inference_defaults_json
                        .and_then(|json| serde_json::from_str(&json).ok());
                    Ok(SettingsRecord {
                        host: row.get(0)?,
                        port: row.get::<_, i64>(1)? as u16,
                        default_model: row.get(2)?,
                        llama_cpp_path: row.get(3)?,
                        mlx_python_path: row.get(8)?,
                        hf_convert_script_path: row.get(4).unwrap_or(None),
                        allow_non_localhost: row.get::<_, i64>(5)? == 1,
                        require_api_key: row.get::<_, i64>(6).unwrap_or(1) == 1,
                        inference_defaults,
                        max_concurrency: row.get::<_, Option<i64>>(9).unwrap_or(None).map(|n| n as u32),
                        max_queue_length: row.get::<_, Option<i64>>(10).unwrap_or(None).map(|n| n as u32),
                        queue_timeout_secs: row.get::<_, Option<i64>>(11).unwrap_or(None).map(|n| n as u32),
                    })
                },
            )
            .map_err(|err| err.to_string())
    }

    pub fn save_settings(&self, input: SaveSettingsRequest) -> Result<SettingsRecord, String> {
        if input.port == 0 {
            return Err("Port must be between 1 and 65535.".into());
        }
        if input.host != "127.0.0.1" && input.host != "localhost" && !input.allow_non_localhost {
            return Err("Non-localhost binds require explicit confirmation.".into());
        }
        let inference_defaults_json = input
            .inference_defaults
            .as_ref()
            .and_then(|p| serde_json::to_string(p).ok());
        self.connect()?
            .execute(
                "UPDATE settings SET host = ?1, port = ?2, default_model = ?3, llama_cpp_path = ?4, hf_convert_script_path = ?5, allow_non_localhost = ?6, require_api_key = ?7, inference_defaults = ?8, mlx_python_path = ?9, max_concurrency = ?10, max_queue_length = ?11, queue_timeout_secs = ?12 WHERE id = 1",
                params![input.host, input.port, input.default_model, input.llama_cpp_path, input.hf_convert_script_path, bool_i64(input.allow_non_localhost), bool_i64(input.require_api_key), inference_defaults_json, input.mlx_python_path, input.max_concurrency.map(|n| n.clamp(1, 16)), input.max_queue_length.map(|n| n.min(1000)), input.queue_timeout_secs.map(|n| n.min(86_400))],
            )
            .map_err(|err| err.to_string())?;
        self.get_settings()
    }

    pub fn list_skills(&self) -> Result<Vec<crate::skills::SkillRecord>, String> {
        let conn = self.connect()?;
        let mut stmt = conn
            .prepare("SELECT id, content, created_at, updated_at FROM skills ORDER BY name COLLATE NOCASE")
            .map_err(|err| err.to_string())?;
        let rows = stmt
            .query_map([], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?, row.get::<_, i64>(2)?, row.get::<_, i64>(3)?))
            })
            .map_err(|err| err.to_string())?;
        let mut skills = Vec::new();
        for row in rows {
            let (id, content, created_at, updated_at) = row.map_err(|err| err.to_string())?;
            // Stored skills were validated on save; skip any that no longer parse.
            if let Ok(parsed) = crate::skills::parse_skill(&content) {
                skills.push(crate::skills::SkillRecord {
                    id,
                    name: parsed.name,
                    description: parsed.description,
                    instructions: parsed.instructions,
                    content,
                    created_at,
                    updated_at,
                });
            }
        }
        Ok(skills)
    }

    /// Create a skill (`id` None) or replace one, from its SKILL.md text.
    pub fn save_skill(&self, id: Option<i64>, content: &str) -> Result<crate::skills::SkillRecord, String> {
        let parsed = crate::skills::parse_skill(content)?;
        let conn = self.connect()?;
        let now = crate::auth::now_ts();
        let duplicate: Option<i64> = conn
            .query_row(
                "SELECT id FROM skills WHERE name = ?1 COLLATE NOCASE AND id IS NOT ?2",
                params![parsed.name, id],
                |row| row.get(0),
            )
            .ok();
        if duplicate.is_some() {
            return Err(format!("A skill named \"{}\" already exists.", parsed.name));
        }
        let id = match id {
            Some(id) => {
                let changed = conn
                    .execute(
                        "UPDATE skills SET name = ?1, description = ?2, content = ?3, updated_at = ?4 WHERE id = ?5",
                        params![parsed.name, parsed.description, content, now, id],
                    )
                    .map_err(|err| err.to_string())?;
                if changed == 0 {
                    return Err("Skill not found.".into());
                }
                id
            }
            None => {
                conn.execute(
                    "INSERT INTO skills (name, description, content, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?4)",
                    params![parsed.name, parsed.description, content, now],
                )
                .map_err(|err| err.to_string())?;
                conn.last_insert_rowid()
            }
        };
        self.list_skills()?
            .into_iter()
            .find(|skill| skill.id == id)
            .ok_or_else(|| "Skill not found.".into())
    }

    pub fn delete_skill(&self, id: i64) -> Result<(), String> {
        self.connect()?
            .execute("DELETE FROM skills WHERE id = ?1", params![id])
            .map_err(|err| err.to_string())?;
        Ok(())
    }

    pub fn add_log(&self, log: &RequestLogRecord) -> Result<(), String> {
        self.connect()?
            .execute(
                "INSERT INTO request_logs (user_id, api_key_prefix, endpoint, model, input_text, output_text, input_tokens, output_tokens, status_code, error_message, created_at, cached_tokens, tokens_per_second)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                params![log.user_id, log.api_key_prefix, log.endpoint, log.model, log.input_text, log.output_text, log.input_tokens, log.output_tokens, log.status_code, log.error_message, log.created_at, log.cached_tokens, log.tokens_per_second],
            )
            .map_err(|err| err.to_string())?;
        Ok(())
    }

    pub fn list_logs(
        &self,
        search: Option<String>,
        requester_user_id: i64,
        requester_role: String,
    ) -> Result<Vec<RequestLogRecord>, String> {
        let search = search.unwrap_or_default();
        let like = format!("%{}%", search);
        let admin = requester_role == "admin";
        let conn = self.connect()?;
        let mut stmt = conn.prepare(
            "SELECT request_logs.id, request_logs.user_id, users.username, users.display_name, api_key_prefix, endpoint, model, input_text, output_text, input_tokens, output_tokens, status_code, error_message, request_logs.created_at, request_logs.cached_tokens, request_logs.tokens_per_second
             FROM request_logs
             LEFT JOIN users ON users.id = request_logs.user_id
             WHERE (?1 = 1 OR request_logs.user_id = ?2)
               AND (?3 = '' OR endpoint LIKE ?4 OR model LIKE ?4 OR input_text LIKE ?4 OR output_text LIKE ?4 OR api_key_prefix LIKE ?4 OR users.username LIKE ?4 OR users.display_name LIKE ?4)
             ORDER BY request_logs.id DESC LIMIT 500",
        ).map_err(|err| err.to_string())?;
        let rows = stmt
            .query_map(
                params![bool_i64(admin), requester_user_id, search, like],
                log_from_row,
            )
            .map_err(|err| err.to_string())?;
        collect_rows(rows)
    }

    /// Part of the logs for the Logs page, without the prompts and replies.
    pub fn log_page(&self, filter: LogFilter, requester_user_id: i64, requester_role: &str) -> Result<LogPage, String> {
        let admin = bool_i64(requester_role == "admin");
        let search = filter.search.unwrap_or_default();
        let conn = self.connect()?;
        let ids: Vec<i64> = {
            let mut stmt = conn
                .prepare(
                    "SELECT request_logs.id
                     FROM request_logs
                     LEFT JOIN users ON users.id = request_logs.user_id
                     WHERE (?1 = 1 OR request_logs.user_id = ?2)
                       AND (?5 IS NULL OR COALESCE(users.username, users.display_name) = ?5)
                       AND (?6 IS NULL OR model = ?6)
                       AND (?7 IS NULL OR endpoint = ?7)
                       AND (?8 IS NULL OR (status_code >= 400) = ?8)
                       AND (?3 = '' OR endpoint LIKE ?4 OR model LIKE ?4 OR api_key_prefix LIKE ?4 OR users.username LIKE ?4 OR users.display_name LIKE ?4 OR input_text LIKE ?4 OR output_text LIKE ?4)
                     ORDER BY request_logs.id DESC",
                )
                .map_err(|err| err.to_string())?;
            let rows = stmt
                .query_map(
                    params![admin, requester_user_id, search, format!("%{search}%"), filter.user, filter.model, filter.endpoint, filter.status.map(|s| s == "error")],
                    |row| row.get(0),
                )
                .map_err(|err| err.to_string())?;
            collect_rows(rows)?
        };
        let mut one = conn
            .prepare(
                "SELECT request_logs.id, request_logs.user_id, users.username, users.display_name, api_key_prefix, endpoint, model, '', '', input_tokens, output_tokens, status_code, error_message, request_logs.created_at, request_logs.cached_tokens, request_logs.tokens_per_second
                 FROM request_logs
                 LEFT JOIN users ON users.id = request_logs.user_id
                 WHERE request_logs.id = ?1",
            )
            .map_err(|err| err.to_string())?;
        let logs = ids
            .iter()
            .skip(filter.offset)
            .take(filter.limit.min(500))
            .map(|id| one.query_row([id], log_from_row))
            .collect::<Result<_, _>>()
            .map_err(|err| err.to_string())?;
        let total = conn
            .query_row("SELECT COUNT(*) FROM request_logs WHERE ?1 = 1 OR user_id = ?2", params![admin, requester_user_id], |row| row.get(0))
            .map_err(|err| err.to_string())?;
        let choices = |column: &str| -> Result<Vec<String>, String> {
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT DISTINCT {column} AS choice
                     FROM request_logs
                     LEFT JOIN users ON users.id = request_logs.user_id
                     WHERE (?1 = 1 OR request_logs.user_id = ?2) AND choice != ''
                     ORDER BY choice COLLATE NOCASE"
                ))
                .map_err(|err| err.to_string())?;
            let rows = stmt.query_map(params![admin, requester_user_id], |row| row.get(0)).map_err(|err| err.to_string())?;
            collect_rows(rows)
        };
        Ok(LogPage {
            logs,
            total,
            matched: ids.len() as i64,
            users: choices("COALESCE(users.username, users.display_name)")?,
            models: choices("model")?,
            endpoints: choices("endpoint")?,
        })
    }

    /// One log with its prompt and reply. Users who are not admins only get their own.
    pub fn get_log(&self, id: i64, requester_user_id: i64, requester_role: &str) -> Result<RequestLogRecord, String> {
        self.connect()?
            .query_row(
                "SELECT request_logs.id, request_logs.user_id, users.username, users.display_name, api_key_prefix, endpoint, model, input_text, output_text, input_tokens, output_tokens, status_code, error_message, request_logs.created_at, request_logs.cached_tokens, request_logs.tokens_per_second
                 FROM request_logs
                 LEFT JOIN users ON users.id = request_logs.user_id
                 WHERE request_logs.id = ?1 AND (?2 = 1 OR request_logs.user_id = ?3)",
                params![id, bool_i64(requester_role == "admin"), requester_user_id],
                log_from_row,
            )
            .optional()
            .map_err(|err| err.to_string())?
            .ok_or_else(|| "Log not found.".into())
    }

    /// Data for the Overview "Usage detail" view: the same rows the dashboard counts, filtered
    /// by user, time, any set of models and a text search over prompt, reply, endpoint, key and user.
    pub fn usage_detail(
        &self,
        requester_user_id: i64,
        requester_role: &str,
        filter: UsageDetailFilter,
    ) -> Result<UsageDetail, String> {
        let include_all_users = requester_role == "admin" && filter.scope.as_deref() != Some("mine");
        let filter_user_id = if requester_role == "admin" { filter.filter_user_id } else { None };
        let search = filter.search.unwrap_or_default().trim().to_string();
        let like = format!("%{}%", search);
        let conn = self.connect()?;
        let mut stmt = conn
            .prepare(
                "SELECT request_logs.id, request_logs.created_at,
                        strftime('%Y-%m-%d', request_logs.created_at, 'unixepoch', 'localtime'),
                        COALESCE(model, 'unknown'), request_logs.user_id, users.username, users.display_name,
                        endpoint, api_key_prefix, input_tokens, output_tokens, status_code, request_logs.tokens_per_second
             FROM request_logs
             LEFT JOIN users ON users.id = request_logs.user_id
             WHERE (?1 = 1 OR request_logs.user_id = ?2)
               AND (?3 IS NULL OR request_logs.created_at >= ?3)
               AND (?4 IS NULL OR request_logs.created_at <= ?4)
               AND (?5 IS NULL OR request_logs.user_id = ?5)
               AND (?6 = '' OR endpoint LIKE ?7 OR model LIKE ?7 OR input_text LIKE ?7 OR output_text LIKE ?7 OR api_key_prefix LIKE ?7 OR users.username LIKE ?7 OR users.display_name LIKE ?7)
             ORDER BY request_logs.created_at DESC, request_logs.id DESC",
            )
            .map_err(|err| err.to_string())?;
        let rows = stmt
            .query_map(
                params![
                    bool_i64(include_all_users),
                    requester_user_id,
                    filter.start_ts,
                    filter.end_ts,
                    filter_user_id,
                    search,
                    like,
                ],
                |row| {
                    let day: String = row.get(2)?;
                    Ok((
                        day,
                        UsageDetailRequest {
                            id: row.get(0)?,
                            created_at: row.get(1)?,
                            model: row.get(3)?,
                            user_id: row.get(4)?,
                            username: row.get(5)?,
                            display_name: row.get(6)?,
                            endpoint: row.get(7)?,
                            api_key_prefix: row.get(8)?,
                            input_tokens: row.get(9)?,
                            output_tokens: row.get(10)?,
                            status_code: row.get(11)?,
                            tokens_per_second: row.get(12).unwrap_or(None),
                        },
                    ))
                },
            )
            .map_err(|err| err.to_string())?;
        let table = RequestTableFilter {
            model: filter.request_model.filter(|m| !m.is_empty()),
            user_id: filter.request_user_id,
            endpoint: filter.request_endpoint.filter(|e| !e.is_empty()),
            status: filter.request_status,
        };
        Ok(summarize_usage_detail(collect_rows(rows)?, &filter.models, &table))
    }

    pub fn dashboard(
        &self,
        requester_user_id: i64,
        requester_role: String,
        scope: Option<String>,
        start_ts: Option<i64>,
        end_ts: Option<i64>,
        filter_user_id: Option<i64>,
        filter_model: Option<String>,
    ) -> Result<DashboardSummary, String> {
        let include_all_users = requester_role == "admin" && scope.as_deref() != Some("mine");
        let conn = self.connect()?;
        let (request_count, input_tokens, output_tokens) = conn
            .query_row(
                "SELECT COUNT(*), COALESCE(SUM(input_tokens), 0), COALESCE(SUM(output_tokens), 0)
             FROM request_logs
             WHERE (?1 = 1 OR user_id = ?2)
               AND (?3 IS NULL OR created_at >= ?3)
               AND (?4 IS NULL OR created_at <= ?4)
               AND (?5 IS NULL OR user_id = ?5)
               AND (?6 IS NULL OR COALESCE(model, 'unknown') = ?6)",
                params![
                    bool_i64(include_all_users),
                    requester_user_id,
                    start_ts,
                    end_ts,
                    filter_user_id,
                    filter_model,
                ],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .map_err(|err| err.to_string())?;
        let mut stmt = conn
            .prepare(
                "SELECT COALESCE(model, 'unknown') AS model_name,
                        COUNT(*),
                        COALESCE(SUM(input_tokens), 0),
                        COALESCE(SUM(output_tokens), 0)
             FROM request_logs
             WHERE (?1 = 1 OR user_id = ?2)
               AND (?3 IS NULL OR created_at >= ?3)
               AND (?4 IS NULL OR created_at <= ?4)
               AND (?5 IS NULL OR user_id = ?5)
               AND (?6 IS NULL OR COALESCE(model, 'unknown') = ?6)
             GROUP BY model_name ORDER BY COUNT(*) DESC LIMIT 12",
            )
            .map_err(|err| err.to_string())?;
        let rows = stmt
            .query_map(
                params![
                    bool_i64(include_all_users),
                    requester_user_id,
                    start_ts,
                    end_ts,
                    filter_user_id,
                    filter_model,
                ],
                |row| {
                    Ok(ModelUsage {
                        model: row.get(0)?,
                        requests: row.get(1)?,
                        input_tokens: row.get(2)?,
                        output_tokens: row.get(3)?,
                    })
                },
            )
            .map_err(|err| err.to_string())?;
        let mut daily_stmt = conn
            .prepare(
                "SELECT strftime('%Y-%m-%d', created_at, 'unixepoch', 'localtime') AS day,
                        COALESCE(SUM(input_tokens), 0),
                        COALESCE(SUM(output_tokens), 0),
                        COALESCE(SUM(input_tokens + output_tokens), 0),
                        COUNT(*)
             FROM request_logs
             WHERE (?1 = 1 OR user_id = ?2)
               AND (?3 IS NULL OR created_at >= ?3)
               AND (?4 IS NULL OR created_at <= ?4)
               AND (?5 IS NULL OR user_id = ?5)
               AND (?6 IS NULL OR COALESCE(model, 'unknown') = ?6)
             GROUP BY day ORDER BY day ASC",
            )
            .map_err(|err| err.to_string())?;
        let daily_rows = daily_stmt
            .query_map(
                params![
                    bool_i64(include_all_users),
                    requester_user_id,
                    start_ts,
                    end_ts,
                    filter_user_id,
                    filter_model,
                ],
                |row| {
                    Ok(TokenUsagePoint {
                        day: row.get(0)?,
                        input_tokens: row.get(1)?,
                        output_tokens: row.get(2)?,
                        total_tokens: row.get(3)?,
                        requests: row.get(4)?,
                    })
                },
            )
            .map_err(|err| err.to_string())?;
        let mut model_daily_stmt = conn
            .prepare(
                "SELECT strftime('%Y-%m-%d', created_at, 'unixepoch', 'localtime') AS day,
                        COALESCE(model, 'unknown') AS model_name,
                        COALESCE(SUM(input_tokens + output_tokens), 0)
             FROM request_logs
             WHERE (?1 = 1 OR user_id = ?2)
               AND (?3 IS NULL OR created_at >= ?3)
               AND (?4 IS NULL OR created_at <= ?4)
               AND (?5 IS NULL OR user_id = ?5)
               AND (?6 IS NULL OR COALESCE(model, 'unknown') = ?6)
             GROUP BY day, model_name ORDER BY day ASC, model_name ASC",
            )
            .map_err(|err| err.to_string())?;
        let model_daily_rows = model_daily_stmt
            .query_map(
                params![
                    bool_i64(include_all_users),
                    requester_user_id,
                    start_ts,
                    end_ts,
                    filter_user_id,
                    filter_model,
                ],
                |row| {
                    Ok(ModelDailyUsagePoint {
                        day: row.get(0)?,
                        model: row.get(1)?,
                        total_tokens: row.get(2)?,
                    })
                },
            )
            .map_err(|err| err.to_string())?;
        let mut cost_stmt = conn
            .prepare(&format!(
                "SELECT strftime('%Y-%m-%d', created_at, 'unixepoch', 'localtime') AS day,
                        COALESCE(model, 'unknown') AS model_name,
                        COUNT(*),
                        COALESCE(SUM(input_tokens), 0),
                        COALESCE(SUM(output_tokens), 0)
             FROM request_logs
             WHERE (?1 = 1 OR user_id = ?2)
               AND (?3 IS NULL OR created_at >= ?3)
               AND (?4 IS NULL OR created_at <= ?4)
               AND (?5 IS NULL OR user_id = ?5)
               AND (?6 IS NULL OR COALESCE(model, 'unknown') = ?6)
               AND {BILLABLE}
             GROUP BY day, model_name ORDER BY day ASC"
            ))
            .map_err(|err| err.to_string())?;
        let cost_rows = cost_stmt
            .query_map(
                params![
                    bool_i64(include_all_users),
                    requester_user_id,
                    start_ts,
                    end_ts,
                    filter_user_id,
                    filter_model,
                ],
                |row| {
                    Ok(BillableUsage {
                        day: row.get(0)?,
                        model: row.get(1)?,
                        requests: row.get(2)?,
                        input_tokens: row.get(3)?,
                        output_tokens: row.get(4)?,
                    })
                },
            )
            .map_err(|err| err.to_string())?;
        let cost = summarize_cost(&collect_rows(cost_rows)?, &model_prices(&conn)?);
        Ok(DashboardSummary {
            request_count,
            input_tokens,
            output_tokens,
            model_usage: collect_rows(rows)?,
            daily_usage: collect_rows(daily_rows)?,
            model_daily_usage: collect_rows(model_daily_rows)?,
            cost,
        })
    }

    /// Every model that can be priced: imported ones, ones that answered a request before
    /// (including deleted models), and ones that already have a price. A row deleted with
    /// `delete_model_price` stays away until its model is imported, priced or used again.
    pub fn list_model_prices(&self) -> Result<Vec<ModelPriceRecord>, String> {
        let conn = self.connect()?;
        let mut rows: BTreeMap<String, ModelPriceRecord> = BTreeMap::new();
        fn entry<'a>(rows: &'a mut BTreeMap<String, ModelPriceRecord>, name: &str) -> &'a mut ModelPriceRecord {
            let name = price_key(name);
            rows.entry(name.to_string()).or_insert_with(|| ModelPriceRecord { model: name.to_string(), ..Default::default() })
        }
        for model in self.list_models()? {
            entry(&mut rows, &model.name).imported = true;
        }
        let mut stmt = conn
            .prepare(&format!(
                "SELECT model, COUNT(*), COALESCE(SUM(input_tokens), 0), COALESCE(SUM(output_tokens), 0), MAX(created_at)
                 FROM request_logs WHERE model IS NOT NULL AND model != '' AND {BILLABLE} GROUP BY model"
            ))
            .map_err(|err| err.to_string())?;
        let used = stmt
            .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?, row.get::<_, i64>(2)?, row.get::<_, i64>(3)?, row.get::<_, i64>(4)?)))
            .map_err(|err| err.to_string())?;
        let mut last_used: HashMap<String, i64> = HashMap::new();
        for (model, requests, input, output, last) in collect_rows(used)? {
            let seen = last_used.entry(price_key(&model).to_string()).or_insert(last);
            *seen = last.max(*seen);
            let row = entry(&mut rows, &model);
            row.requests += requests;
            row.input_tokens += input;
            row.output_tokens += output;
        }
        for (model, price) in model_prices(&conn)? {
            let row = entry(&mut rows, &model);
            row.input_per_million = Some(price.input_per_million);
            row.output_per_million = Some(price.output_per_million);
            row.updated_at = Some(price.updated_at);
        }
        let mut stmt = conn
            .prepare("SELECT model, hidden, deleted_at FROM model_price_rows")
            .map_err(|err| err.to_string())?;
        let marks = stmt
            .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?, row.get::<_, Option<i64>>(2)?)))
            .map_err(|err| err.to_string())?;
        for (model, hidden, deleted_at) in collect_rows(marks)? {
            let Some(row) = rows.get_mut(&model) else { continue };
            row.hidden = hidden;
            let used_since = last_used.get(&model).copied() > deleted_at;
            if deleted_at.is_some() && !row.imported && row.input_per_million.is_none() && !used_since {
                rows.remove(&model);
            }
        }
        Ok(rows.into_values().collect())
    }

    /// Set a model's price, or remove it when neither price is given.
    pub fn set_model_price(&self, input: SetModelPriceRequest) -> Result<(), String> {
        let model = price_key(input.model.trim());
        if model.is_empty() {
            return Err("Model name is required.".into());
        }
        let conn = self.connect()?;
        match (input.input_per_million, input.output_per_million) {
            (None, None) => conn.execute("DELETE FROM model_prices WHERE model = ?1", params![model]),
            (Some(input_price), Some(output_price)) => {
                if [input_price, output_price].iter().any(|p| !p.is_finite() || *p < 0.0) {
                    return Err("Prices must be 0 or more.".into());
                }
                conn.execute(
                    "INSERT INTO model_prices (model, input_per_million, output_per_million, updated_at) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(model) DO UPDATE SET input_per_million = ?2, output_per_million = ?3, updated_at = ?4",
                    params![model, input_price, output_price, now_ts()],
                )
            }
            _ => return Err("Enter both an input and an output price.".into()),
        }
        .map(|_| ())
        .map_err(|err| err.to_string())
    }

    /// Hide a row on the Model pricing page, or show it again. Its price stays in use.
    pub fn hide_model_price(&self, model: &str, hidden: bool) -> Result<(), String> {
        self.connect()?
            .execute(
                "INSERT INTO model_price_rows (model, hidden) VALUES (?1, ?2) ON CONFLICT(model) DO UPDATE SET hidden = ?2",
                params![price_key(model), hidden],
            )
            .map(|_| ())
            .map_err(|err| err.to_string())
    }

    /// Delete a model's price and its row on the Model pricing page. The request logs stay, so
    /// its past usage counts as unpriced.
    pub fn delete_model_price(&self, model: &str) -> Result<(), String> {
        let model = price_key(model);
        if self.list_models()?.iter().any(|m| price_key(&m.name) == model) {
            return Err("This model is still in the model list. Delete it on the Server & models page first, or hide it here.".into());
        }
        let mut conn = self.connect()?;
        let tx = conn.transaction().map_err(|err| err.to_string())?;
        tx.execute("DELETE FROM model_prices WHERE model = ?1", params![model]).map_err(|err| err.to_string())?;
        tx.execute(
            "INSERT INTO model_price_rows (model, hidden, deleted_at) VALUES (?1, 0, ?2)
             ON CONFLICT(model) DO UPDATE SET hidden = 0, deleted_at = ?2",
            params![model, now_ts()],
        )
        .map_err(|err| err.to_string())?;
        tx.commit().map_err(|err| err.to_string())
    }
}

/// Logged requests that cost something: answered ones, plus ones the client gave up on (499),
/// whose tokens were still generated. Other errors are free.
const BILLABLE: &str = "(status_code < 400 OR status_code = 499)";

struct ModelPrice {
    input_per_million: f64,
    output_per_million: f64,
    updated_at: i64,
}

impl ModelPrice {
    /// US dollars for the input and for the output.
    fn cost(&self, input_tokens: i64, output_tokens: i64) -> (f64, f64) {
        (input_tokens as f64 * self.input_per_million / 1e6, output_tokens as f64 * self.output_per_million / 1e6)
    }
}

struct BillableUsage {
    day: String,
    model: String,
    requests: i64,
    input_tokens: i64,
    output_tokens: i64,
}

/// A second loaded copy of a model is served as `name:2`; it shares the price of `name`.
fn price_key(model: &str) -> &str {
    match model.rsplit_once(':') {
        Some((base, copy)) if !base.is_empty() && copy.parse::<u32>().is_ok() => base,
        _ => model,
    }
}

fn model_prices(conn: &Connection) -> Result<HashMap<String, ModelPrice>, String> {
    let mut stmt = conn
        .prepare("SELECT model, input_per_million, output_per_million, updated_at FROM model_prices")
        .map_err(|err| err.to_string())?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                ModelPrice { input_per_million: row.get(1)?, output_per_million: row.get(2)?, updated_at: row.get(3)? },
            ))
        })
        .map_err(|err| err.to_string())?;
    Ok(collect_rows(rows)?.into_iter().collect())
}

/// Price usage rows at the current prices. Usage of models without a price is listed, never
/// counted as free.
fn summarize_cost(usage: &[BillableUsage], prices: &HashMap<String, ModelPrice>) -> CostSummary {
    let mut summary = CostSummary::default();
    let mut models: BTreeMap<&str, ModelCost> = BTreeMap::new();
    let mut unpriced: BTreeMap<&str, i64> = BTreeMap::new();
    let mut daily: BTreeMap<&str, (f64, f64)> = BTreeMap::new();
    let mut model_daily: BTreeMap<(&str, &str), f64> = BTreeMap::new();
    for row in usage {
        let name = price_key(&row.model);
        let model = models.entry(name).or_insert_with(|| ModelCost { model: name.into(), ..Default::default() });
        model.requests += row.requests;
        let Some(price) = prices.get(name) else {
            *unpriced.entry(name).or_default() += row.input_tokens + row.output_tokens;
            continue;
        };
        let (input, output) = price.cost(row.input_tokens, row.output_tokens);
        model.priced = true;
        model.input += input;
        model.output += output;
        summary.input += input;
        summary.output += output;
        summary.priced_requests += row.requests;
        let day = daily.entry(&row.day).or_default();
        day.0 += input;
        day.1 += output;
        *model_daily.entry((&row.day, name)).or_default() += input + output;
    }
    summary.total = summary.input + summary.output;
    summary.unpriced = unpriced
        .into_iter()
        .filter(|(_, tokens)| *tokens > 0)
        .map(|(model, tokens)| UnpricedUsage { model: model.into(), tokens })
        .collect();
    summary.unpriced.sort_by(|a, b| b.tokens.cmp(&a.tokens));
    summary.daily = daily
        .into_iter()
        .map(|(day, (input, output))| DailyCost { day: day.into(), input, output, cost: input + output })
        .collect();
    summary.model_daily = model_daily
        .into_iter()
        .map(|((day, model), cost)| ModelDailyCost { day: day.into(), model: model.into(), cost })
        .collect();
    summary.models = models.into_values().collect();
    summary.priced_models = summary.models.iter().filter(|m| m.priced).count() as i64;
    summary.models.sort_by(|a, b| b.priced.cmp(&a.priced).then((b.input + b.output).total_cmp(&(a.input + a.output))));
    summary
}

const USER_COLUMNS: &str = "id, uid, username, display_name, role, enabled, created_at, must_change_password, deleted_at IS NOT NULL";

fn user_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<UserAccount> {
    Ok(UserAccount {
        id: row.get(0)?,
        uid: row.get(1)?,
        username: row.get(2)?,
        display_name: row.get(3)?,
        role: row.get(4)?,
        enabled: row.get::<_, i64>(5)? == 1,
        created_at: row.get(6)?,
        must_change_password: row.get::<_, i64>(7)? == 1,
        deleted: row.get(8)?,
    })
}

/// Rate limit buckets, counted per username.
pub const ATTEMPT_LOGIN: &str = "login";
pub const ATTEMPT_RECOVERY: &str = "recovery";
/// Failures allowed inside `LOCKOUT_WINDOW_SECS` before the username is locked.
pub const LOCKOUT_MAX_FAILURES: i64 = 5;
pub const LOCKOUT_WINDOW_SECS: i64 = 15 * 60;
pub const LOCKOUT_SECS: i64 = 15 * 60;
/// How long a temporary password from an admin works.
pub const TEMP_PASSWORD_TTL_SECS: i64 = 24 * 60 * 60;
/// Label of the API key a browser sign-in creates (one per user).
pub const WEB_SESSION_LABEL: &str = "Web session";
/// Label of the API key the desktop app uses with a server started from the command line. The
/// app deletes it when it quits, and at its next start after a crash.
pub const APP_SESSION_LABEL: &str = "Desktop app session";
/// A browser has to sign in again after this long.
pub const WEB_SESSION_TTL_SECS: i64 = 30 * 24 * 60 * 60;

/// Where a password or recovery action came from, for the audit log.
pub const SOURCE_DESKTOP: &str = "desktop";
pub const SOURCE_WEB: &str = "web";
pub const SOURCE_CLI: &str = "cli";

// Forgotten passwords: temporary passwords from an admin, recovery codes, resets on the
// computer that runs LLMeter, rate limiting and the audit log. Secrets are only ever
// stored as Argon2 hashes, and every reset signs the user out of the web UI (their
// "Web session" key is deleted) but leaves their own API keys alone.
impl Db {
    fn find_user_id(&self, conn: &Connection, username: &str) -> Result<Option<i64>, String> {
        conn.query_row(
            "SELECT id FROM users WHERE username = ?1 AND id > 0 AND deleted_at IS NULL",
            params![username],
            |row| row.get(0),
        )
        .optional()
        .map_err(|err| err.to_string())
    }

    /// Store a new password and clear any temporary-password state, then sign the user
    /// out of the web UI.
    fn set_password(&self, conn: &Connection, user_id: i64, password: &str) -> Result<(), String> {
        let password_hash = hash_password(password)?;
        conn.execute(
            "UPDATE users SET password_salt = '', password_hash = ?1, must_change_password = 0, temp_password_expires_at = NULL WHERE id = ?2",
            params![password_hash, user_id],
        )
        .map_err(|err| err.to_string())?;
        conn.execute(
            "DELETE FROM api_keys WHERE user_id = ?1 AND label = ?2",
            params![user_id, WEB_SESSION_LABEL],
        )
        .map_err(|err| err.to_string())?;
        Ok(())
    }

    fn clear_all_failures(&self, conn: &Connection, username: &str) -> Result<(), String> {
        conn.execute("DELETE FROM auth_attempts WHERE subject = ?1", params![username])
            .map_err(|err| err.to_string())?;
        Ok(())
    }

    pub fn log_auth_event(
        &self,
        user_id: Option<i64>,
        username: &str,
        event: &str,
        actor: Option<&str>,
        source: &str,
    ) -> Result<(), String> {
        tracing::info!(target: "llmeter::auth", username, event, actor, source, "auth event");
        self.connect()?
            .execute(
                "INSERT INTO auth_events (user_id, username, event, actor, source, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![user_id, username, event, actor, source, now_ts()],
            )
            .map_err(|err| err.to_string())?;
        Ok(())
    }

    pub fn list_auth_events(&self, limit: i64) -> Result<Vec<AuthEventRecord>, String> {
        let conn = self.connect()?;
        let mut stmt = conn
            .prepare("SELECT id, user_id, username, event, actor, source, created_at FROM auth_events ORDER BY id DESC LIMIT ?1")
            .map_err(|err| err.to_string())?;
        let rows = stmt
            .query_map(params![limit], |row| {
                Ok(AuthEventRecord {
                    id: row.get(0)?,
                    user_id: row.get(1)?,
                    username: row.get(2)?,
                    event: row.get(3)?,
                    actor: row.get(4)?,
                    source: row.get(5)?,
                    created_at: row.get(6)?,
                })
            })
            .map_err(|err| err.to_string())?;
        collect_rows(rows)
    }

    /// Refuse while `subject` is locked out of `scope`.
    pub fn check_not_locked(&self, scope: &str, subject: &str) -> Result<(), String> {
        let locked_until: Option<i64> = self
            .connect()?
            .query_row(
                "SELECT locked_until FROM auth_attempts WHERE scope = ?1 AND subject = ?2",
                params![scope, subject],
                |row| row.get(0),
            )
            .optional()
            .map_err(|err| err.to_string())?
            .flatten();
        match locked_until {
            Some(until) if until > now_ts() => {
                let minutes = ((until - now_ts()) + 59) / 60;
                Err(format!("Too many failed attempts. Try again in {minutes} minute{}.", if minutes == 1 { "" } else { "s" }))
            }
            _ => Ok(()),
        }
    }

    /// Count a failed attempt; the failure that reaches `LOCKOUT_MAX_FAILURES` inside the
    /// window locks the subject for `LOCKOUT_SECS`.
    pub fn record_failure(&self, scope: &str, subject: &str, user_id: Option<i64>) -> Result<(), String> {
        let conn = self.connect()?;
        let now = now_ts();
        let existing: Option<(i64, i64)> = conn
            .query_row(
                "SELECT failures, first_failure_at FROM auth_attempts WHERE scope = ?1 AND subject = ?2",
                params![scope, subject],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|err| err.to_string())?;
        let (failures, first_failure_at) = match existing {
            Some((failures, first)) if first > now - LOCKOUT_WINDOW_SECS => (failures + 1, first),
            _ => (1, now),
        };
        let locked_until = (failures >= LOCKOUT_MAX_FAILURES).then_some(now + LOCKOUT_SECS);
        // A lock starts a fresh count, so the next lock needs another full set of failures.
        let (failures, first_failure_at) = if locked_until.is_some() { (0, now) } else { (failures, first_failure_at) };
        conn.execute(
            "INSERT INTO auth_attempts (scope, subject, failures, first_failure_at, locked_until) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(scope, subject) DO UPDATE SET failures = excluded.failures, first_failure_at = excluded.first_failure_at,
             locked_until = COALESCE(excluded.locked_until, auth_attempts.locked_until)",
            params![scope, subject, failures, first_failure_at, locked_until],
        )
        .map_err(|err| err.to_string())?;
        if locked_until.is_some() {
            let event = if scope == ATTEMPT_RECOVERY { "recovery_locked" } else { "login_locked" };
            self.log_auth_event(user_id, subject, event, None, "-")?;
        }
        Ok(())
    }

    pub fn clear_failures(&self, scope: &str, subject: &str) -> Result<(), String> {
        self.connect()?
            .execute(
                "DELETE FROM auth_attempts WHERE scope = ?1 AND subject = ?2",
                params![scope, subject],
            )
            .map_err(|err| err.to_string())?;
        Ok(())
    }

    /// Check the password of a signed-in user (for example before showing new recovery
    /// codes). Failures count toward the login lockout.
    pub fn verify_user_password(&self, user_id: i64, password: &str) -> Result<(), String> {
        let user = self.get_user(user_id)?;
        self.login(LoginRequest { username: user.username, password: password.to_string() })
            .map(|_| ())
            .map_err(|err| if err.starts_with("Invalid username") { "Password is incorrect.".into() } else { err })
    }

    /// Replace a password by proving the current one. This is how a user leaves a
    /// temporary password behind.
    pub fn change_password(&self, input: ChangePasswordRequest, source: &str) -> Result<UserAccount, String> {
        validate_password_strength(&input.new_password)?;
        if input.new_password == input.current_password {
            return Err("Choose a password different from the current one.".into());
        }
        let user = self.login(LoginRequest { username: input.username.clone(), password: input.current_password })?;
        let conn = self.connect()?;
        self.set_password(&conn, user.id, &input.new_password)?;
        let event = if user.must_change_password { "temporary_password_replaced" } else { "password_changed" };
        self.log_auth_event(Some(user.id), &user.username, event, Some(&user.username), source)?;
        self.get_user(user.id)
    }

    /// Give a user a temporary password that works for `TEMP_PASSWORD_TTL_SECS` and must
    /// be replaced at the next sign-in. Clears any lockout on the account.
    pub fn issue_temporary_password(&self, user_id: i64, actor: &str, source: &str) -> Result<TemporaryPassword, String> {
        if user_id <= 0 {
            return Err("User not found.".into());
        }
        let user = self.get_user(user_id).ok().filter(|user| !user.deleted).ok_or("User not found.")?;
        let password = generate_temporary_password();
        let expires_at = now_ts() + TEMP_PASSWORD_TTL_SECS;
        let conn = self.connect()?;
        self.set_password(&conn, user_id, &password)?;
        conn.execute(
            "UPDATE users SET must_change_password = 1, temp_password_expires_at = ?1 WHERE id = ?2",
            params![expires_at, user_id],
        )
        .map_err(|err| err.to_string())?;
        self.clear_all_failures(&conn, &user.username)?;
        self.log_auth_event(Some(user_id), &user.username, "temporary_password_issued", Some(actor), source)?;
        Ok(TemporaryPassword { password, expires_at })
    }

    /// Temporary password for a username (the CLI's `user reset-password`).
    pub fn issue_temporary_password_for(&self, username: &str, actor: &str, source: &str) -> Result<TemporaryPassword, String> {
        let conn = self.connect()?;
        let user_id = self
            .find_user_id(&conn, username)?
            .ok_or_else(|| format!("No user named '{username}'."))?;
        self.issue_temporary_password(user_id, actor, source)
    }

    /// Set a new admin password from the desktop app. Only callable from the desktop app,
    /// never from the HTTP server: being at the computer is the proof of ownership.
    pub fn reset_admin_password_locally(&self, input: LocalResetRequest) -> Result<UserAccount, String> {
        validate_password_strength(&input.new_password)?;
        let conn = self.connect()?;
        let user_id = self
            .find_user_id(&conn, &input.username)?
            .ok_or_else(|| format!("No user named '{}'.", input.username))?;
        let user = self.get_user(user_id)?;
        if user.role != "admin" {
            return Err("Only admin accounts can be reset on this computer. Ask an admin to reset this account.".into());
        }
        self.set_password(&conn, user_id, &input.new_password)?;
        self.clear_all_failures(&conn, &user.username)?;
        self.log_auth_event(Some(user_id), &user.username, "password_reset_on_computer", None, SOURCE_DESKTOP)?;
        self.get_user(user_id)
    }

    /// Replace a user's recovery codes with `RECOVERY_CODE_COUNT` new ones. The plain codes
    /// are returned once and only their hashes are kept.
    pub fn generate_recovery_codes(&self, user_id: i64, source: &str) -> Result<Vec<String>, String> {
        let user = self.get_user(user_id)?;
        let codes: Vec<String> = (0..RECOVERY_CODE_COUNT).map(|_| generate_recovery_code()).collect();
        let hashes = codes
            .iter()
            .map(|code| hash_password(&normalize_recovery_code(code)))
            .collect::<Result<Vec<_>, _>>()?;
        let mut conn = self.connect()?;
        let tx = conn.transaction().map_err(|err| err.to_string())?;
        tx.execute("DELETE FROM recovery_codes WHERE user_id = ?1", params![user_id])
            .map_err(|err| err.to_string())?;
        let now = now_ts();
        for hash in hashes {
            tx.execute(
                "INSERT INTO recovery_codes (user_id, code_hash, used_at, created_at) VALUES (?1, ?2, NULL, ?3)",
                params![user_id, hash, now],
            )
            .map_err(|err| err.to_string())?;
        }
        tx.commit().map_err(|err| err.to_string())?;
        self.log_auth_event(Some(user_id), &user.username, "recovery_codes_generated", Some(&user.username), source)?;
        Ok(codes)
    }

    pub fn recovery_code_status(&self, user_id: i64) -> Result<RecoveryCodeStatus, String> {
        self.connect()?
            .query_row(
                "SELECT COUNT(*), COALESCE(SUM(used_at IS NULL), 0), MAX(created_at) FROM recovery_codes WHERE user_id = ?1",
                params![user_id],
                |row| {
                    Ok(RecoveryCodeStatus {
                        total: row.get(0)?,
                        remaining: row.get(1)?,
                        generated_at: row.get(2)?,
                    })
                },
            )
            .map_err(|err| err.to_string())
    }

    /// Reset a forgotten password with a recovery code. The code is used up whether or not
    /// anything else changes, failures count toward a separate recovery lockout, and the
    /// error never says whether the username exists.
    pub fn reset_password_with_recovery_code(&self, input: RecoveryResetRequest, source: &str) -> Result<RecoveryResetResult, String> {
        const WRONG: &str = "Username or recovery code is incorrect.";
        validate_password_strength(&input.new_password)?;
        self.check_not_locked(ATTEMPT_RECOVERY, &input.username)?;
        let conn = self.connect()?;
        let Some(user_id) = self.find_user_id(&conn, &input.username)? else {
            self.record_failure(ATTEMPT_RECOVERY, &input.username, None)?;
            return Err(WRONG.into());
        };
        let normalized = normalize_recovery_code(&input.code);
        let mut stmt = conn
            .prepare("SELECT id, code_hash FROM recovery_codes WHERE user_id = ?1 AND used_at IS NULL")
            .map_err(|err| err.to_string())?;
        let codes = collect_rows(
            stmt.query_map(params![user_id], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)))
                .map_err(|err| err.to_string())?,
        )?;
        drop(stmt);
        let matched = codes
            .iter()
            .find(|(_, hash)| !normalized.is_empty() && verify_password(&normalized, "", hash) == PasswordCheck::Match)
            .map(|(id, _)| *id);
        let Some(code_id) = matched else {
            self.record_failure(ATTEMPT_RECOVERY, &input.username, Some(user_id))?;
            return Err(WRONG.into());
        };
        // Spend the code first so a failure below can never let it be used twice.
        let spent = conn
            .execute(
                "UPDATE recovery_codes SET used_at = ?1 WHERE id = ?2 AND used_at IS NULL",
                params![now_ts(), code_id],
            )
            .map_err(|err| err.to_string())?;
        if spent == 0 {
            return Err(WRONG.into());
        }
        let user = self.get_user(user_id)?;
        if !user.enabled {
            return Err("This account is disabled.".into());
        }
        self.set_password(&conn, user_id, &input.new_password)?;
        self.clear_all_failures(&conn, &user.username)?;
        self.log_auth_event(Some(user_id), &user.username, "recovery_code_used", None, source)?;
        Ok(RecoveryResetResult { remaining_codes: self.recovery_code_status(user_id)?.remaining })
    }
}

fn validate_role(role: &str) -> Result<(), String> {
    match role {
        "admin" | "user" => Ok(()),
        _ => Err("Role must be admin or user.".into()),
    }
}

fn validate_password_strength(password: &str) -> Result<(), String> {
    let mut missing = Vec::new();
    if password.chars().count() < 12 {
        missing.push("at least 12 characters");
    }
    if !password.chars().any(|ch| ch.is_uppercase()) {
        missing.push("an uppercase letter");
    }
    if !password.chars().any(|ch| ch.is_lowercase()) {
        missing.push("a lowercase letter");
    }
    if !password.chars().any(|ch| ch.is_numeric()) {
        missing.push("a number");
    }
    if !password
        .chars()
        .any(|ch| !ch.is_alphanumeric() && !ch.is_whitespace())
    {
        missing.push("a symbol");
    }
    if missing.is_empty() {
        Ok(())
    } else {
        Err(format!("Password must include {}.", missing.join(", ")))
    }
}

pub const USAGE_DETAIL_ROW_LIMIT: usize = 500;

/// Filters that narrow only the Usage detail Requests table.
#[derive(Default)]
struct RequestTableFilter {
    model: Option<String>,
    user_id: Option<i64>,
    endpoint: Option<String>,
    status: Option<String>,
}

impl RequestTableFilter {
    fn matches(&self, r: &UsageDetailRequest) -> bool {
        self.model.as_ref().map_or(true, |m| &r.model == m)
            && self.user_id.map_or(true, |id| r.user_id == id)
            && self.endpoint.as_ref().map_or(true, |e| &r.endpoint == e)
            && match self.status.as_deref() {
                Some("ok") => r.status_code < 400,
                Some("error") => r.status_code >= 400,
                _ => true,
            }
    }
}

/// Applies the model filter and adds up the rows (newest first, each with its local day).
/// The Requests table gets the rows that also pass `table`.
fn summarize_usage_detail(rows: Vec<(String, UsageDetailRequest)>, models: &[String], table: &RequestTableFilter) -> UsageDetail {
    let mut available: Vec<String> = rows.iter().map(|(_, r)| r.model.clone()).collect();
    available.sort();
    available.dedup();
    let rows: Vec<_> = rows
        .into_iter()
        .filter(|(_, r)| models.is_empty() || models.contains(&r.model))
        .collect();
    let mut by_model: BTreeMap<String, (UsageDetailModel, f64, i64)> = BTreeMap::new();
    let mut by_day: BTreeMap<String, TokenUsagePoint> = BTreeMap::new();
    let (mut input, mut output, mut errors, mut tps_sum, mut tps_n) = (0i64, 0i64, 0i64, 0f64, 0i64);
    for (day, r) in &rows {
        input += r.input_tokens;
        output += r.output_tokens;
        let failed = r.status_code >= 400;
        if failed {
            errors += 1;
        }
        let entry = by_model.entry(r.model.clone()).or_insert_with(|| {
            (
                UsageDetailModel {
                    model: r.model.clone(),
                    requests: 0,
                    input_tokens: 0,
                    output_tokens: 0,
                    errors: 0,
                    avg_tokens_per_second: None,
                    last_used: r.created_at,
                },
                0.0,
                0,
            )
        });
        entry.0.requests += 1;
        entry.0.input_tokens += r.input_tokens;
        entry.0.output_tokens += r.output_tokens;
        entry.0.last_used = entry.0.last_used.max(r.created_at);
        if failed {
            entry.0.errors += 1;
        }
        if let Some(tps) = r.tokens_per_second.filter(|v| v.is_finite() && *v > 0.0) {
            entry.1 += tps;
            entry.2 += 1;
            tps_sum += tps;
            tps_n += 1;
        }
        let point = by_day.entry(day.clone()).or_insert_with(|| TokenUsagePoint {
            day: day.clone(),
            input_tokens: 0,
            output_tokens: 0,
            total_tokens: 0,
            requests: 0,
        });
        point.input_tokens += r.input_tokens;
        point.output_tokens += r.output_tokens;
        point.total_tokens += r.input_tokens + r.output_tokens;
        point.requests += 1;
    }
    let mut model_usage: Vec<UsageDetailModel> = by_model
        .into_values()
        .map(|(mut m, sum, n)| {
            m.avg_tokens_per_second = (n > 0).then(|| sum / n as f64);
            m
        })
        .collect();
    model_usage.sort_by(|a, b| {
        (b.input_tokens + b.output_tokens)
            .cmp(&(a.input_tokens + a.output_tokens))
            .then_with(|| a.model.cmp(&b.model))
    });
    let mut request_users: Vec<UsageDetailUser> = rows
        .iter()
        .map(|(_, r)| UsageDetailUser {
            id: r.user_id,
            name: r.display_name.clone().filter(|n| !n.is_empty()).or_else(|| r.username.clone()).unwrap_or_else(|| "Anonymous".into()),
        })
        .collect();
    request_users.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.id.cmp(&b.id)));
    request_users.dedup_by_key(|u| u.id);
    let mut request_endpoints: Vec<String> = rows.iter().map(|(_, r)| r.endpoint.clone()).collect();
    request_endpoints.sort();
    request_endpoints.dedup();
    let request_count = rows.len() as i64;
    let matched: Vec<UsageDetailRequest> = rows.into_iter().map(|(_, r)| r).filter(|r| table.matches(r)).collect();
    UsageDetail {
        request_count,
        input_tokens: input,
        output_tokens: output,
        error_count: errors,
        avg_tokens_per_second: (tps_n > 0).then(|| tps_sum / tps_n as f64),
        available_models: available,
        model_usage,
        daily_usage: by_day.into_values().collect(),
        request_match_count: matched.len() as i64,
        requests: matched.into_iter().take(USAGE_DETAIL_ROW_LIMIT).collect(),
        request_users,
        request_endpoints,
    }
}

fn bool_i64(value: bool) -> i64 {
    if value {
        1
    } else {
        0
    }
}

fn collect_rows<T>(
    rows: rusqlite::MappedRows<'_, impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>>,
) -> Result<Vec<T>, String> {
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|err| err.to_string())
}

/// Buffered, because skipping a token list reads hundreds of thousands of lengths.
type GgufReader = BufReader<fs::File>;

fn gguf_pooling_type_to_str(value: u32) -> Option<&'static str> {
    match value {
        1 => Some("none"),
        2 => Some("mean"),
        3 => Some("cls"),
        4 => Some("last"),
        5 => Some("rank"),
        _ => None, // 0 = unspecified
    }
}

/// Opens a GGUF file at the value of the first metadata key that `wanted` accepts, and
/// returns it with the value's type.
fn find_gguf_value(path: &Path, wanted: impl Fn(&str) -> bool) -> Result<Option<(GgufReader, u32)>, String> {
    let mut file = BufReader::new(fs::File::open(path).map_err(|err| err.to_string())?);
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic).map_err(|err| err.to_string())?;
    if &magic != b"GGUF" {
        return Ok(None);
    }
    let _version = read_u32(&mut file)?;
    let _tensor_count = read_u64(&mut file)?;
    let kv_count = read_u64(&mut file)?;
    for _ in 0..kv_count {
        let key_len = read_u64(&mut file)? as usize;
        if key_len > 4096 {
            return Ok(None);
        }
        let mut key = vec![0u8; key_len];
        file.read_exact(&mut key).map_err(|err| err.to_string())?;
        let value_type = read_u32(&mut file)?;
        if wanted(&String::from_utf8_lossy(&key)) {
            return Ok(Some((file, value_type)));
        }
        skip_gguf_value(&mut file, value_type)?;
    }
    Ok(None)
}

fn read_gguf_pooling_type(path: &Path) -> Result<Option<String>, String> {
    let Some((mut file, value_type)) = find_gguf_value(path, |key| key == "llm.pooling_type")? else { return Ok(None) };
    let value = read_gguf_numeric_value(&mut file, value_type)?;
    Ok(value.and_then(gguf_pooling_type_to_str).map(str::to_string))
}

fn read_gguf_context_length(path: &Path) -> Result<Option<u32>, String> {
    let Some((mut file, value_type)) = find_gguf_value(path, |key| key.ends_with(".context_length"))? else { return Ok(None) };
    read_gguf_numeric_value(&mut file, value_type)
}

/// `Ok(None)` when the file has no chat template.
pub fn read_gguf_chat_template(path: &Path) -> Result<Option<String>, String> {
    let Some((mut file, value_type)) = find_gguf_value(path, |key| key == "tokenizer.chat_template")? else { return Ok(None) };
    let len = read_u64(&mut file)?;
    if value_type != 8 || len > 4 * 1024 * 1024 {
        return Err("The GGUF chat template is damaged.".into());
    }
    let mut template = vec![0u8; len as usize];
    file.read_exact(&mut template).map_err(|err| err.to_string())?;
    Ok(Some(String::from_utf8_lossy(&template).into_owned()))
}

fn read_gguf_numeric_value(file: &mut GgufReader, value_type: u32) -> Result<Option<u32>, String> {
    let value = match value_type {
        0 => read_exact_array::<1>(file)?[0] as u64,
        2 => u16::from_le_bytes(read_exact_array::<2>(file)?) as u64,
        4 => read_u32(file)? as u64,
        10 => read_u64(file)?,
        _ => {
            skip_gguf_value(file, value_type)?;
            return Ok(None);
        }
    };
    Ok(u32::try_from(value).ok())
}

fn skip_gguf_value(file: &mut GgufReader, value_type: u32) -> Result<(), String> {
    match value_type {
        0 | 1 | 7 => skip_bytes(file, 1),
        2 | 3 => skip_bytes(file, 2),
        4 | 5 | 6 => skip_bytes(file, 4),
        10 | 11 | 12 => skip_bytes(file, 8),
        8 => {
            let len = read_u64(file)?;
            skip_bytes(file, len)
        }
        9 => {
            let item_type = read_u32(file)?;
            let len = read_u64(file)?;
            for _ in 0..len {
                skip_gguf_value(file, item_type)?;
            }
            Ok(())
        }
        _ => Err(format!("Unknown GGUF metadata value type {value_type}")),
    }
}

fn read_u32(file: &mut GgufReader) -> Result<u32, String> {
    Ok(u32::from_le_bytes(read_exact_array::<4>(file)?))
}

fn read_u64(file: &mut GgufReader) -> Result<u64, String> {
    Ok(u64::from_le_bytes(read_exact_array::<8>(file)?))
}

fn read_exact_array<const N: usize>(file: &mut GgufReader) -> Result<[u8; N], String> {
    let mut bytes = [0u8; N];
    file.read_exact(&mut bytes).map_err(|err| err.to_string())?;
    Ok(bytes)
}

fn skip_bytes(file: &mut GgufReader, bytes: u64) -> Result<(), String> {
    let offset =
        i64::try_from(bytes).map_err(|_| "GGUF metadata value is too large to skip".to_string())?;
    file.seek_relative(offset).map_err(|err| err.to_string())
}

fn model_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ModelRecord> {
    Ok(ModelRecord {
        id: row.get(0)?,
        name: row.get(1)?,
        path: row.get(2)?,
        size_bytes: row.get(3)?,
        format: row.get(4)?,
        status: row.get(5)?,
        context_length_max: row.get(6)?,
        created_at: row.get(7)?,
        hf_repo: row.get(8).unwrap_or(None),
        model_type: row.get(9).unwrap_or(None),
        mmproj_path: row.get(10).unwrap_or(None),
        pooling_type: row.get(11).unwrap_or(None),
        domain: None,
        reads_images: false,
        reasoning: None,
    })
}

fn log_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RequestLogRecord> {
    Ok(RequestLogRecord {
        id: row.get(0)?,
        user_id: row.get(1)?,
        username: row.get(2)?,
        display_name: row.get(3)?,
        api_key_prefix: row.get(4)?,
        endpoint: row.get(5)?,
        model: row.get(6)?,
        input_text: row.get(7)?,
        output_text: row.get(8)?,
        input_tokens: row.get(9)?,
        output_tokens: row.get(10)?,
        status_code: row.get(11)?,
        error_message: row.get(12)?,
        created_at: row.get(13)?,
        cached_tokens: row.get(14).unwrap_or(None),
        tokens_per_second: row.get(15).unwrap_or(None),
    })
}

#[cfg(test)]
mod skill_tests {
    use super::*;

    #[test]
    fn skills_save_update_and_delete() {
        let dir = std::env::temp_dir().join(format!("llmeter-skill-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = Db::new(dir.join("test.db"), dir.join("models"));
        db.init().unwrap();
        let a = db.save_skill(None, "---\nname: alpha\ndescription: First.\n---\nDo A.").unwrap();
        assert_eq!(a.instructions, "Do A.");
        db.save_skill(None, "---\nname: beta\ndescription: Second.\n---\nDo B.").unwrap();
        assert!(db.save_skill(None, "---\nname: Alpha\ndescription: Dup.\n---\nX").is_err());
        let a2 = db.save_skill(Some(a.id), "---\nname: alpha\ndescription: Changed.\n---\nDo A2.").unwrap();
        assert_eq!(a2.description, "Changed.");
        assert_eq!(db.list_skills().unwrap().len(), 2);
        db.delete_skill(a.id).unwrap();
        let names: Vec<_> = db.list_skills().unwrap().into_iter().map(|s| s.name).collect();
        assert_eq!(names, vec!["beta"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod usage_detail_tests {
    use super::*;

    #[test]
    fn dashboard_prices_answered_requests_and_lists_unpriced_models() {
        let dir = std::env::temp_dir().join(generate_secret("llmeter-cost-test"));
        let db = Db::new(dir.join("test.db"), dir.join("models"));
        db.init().unwrap();
        let admin = db
            .setup_admin(SetupAdminRequest { username: "admin".into(), display_name: "Admin".into(), password: "Str0ng!Passw0rd".into() })
            .unwrap()
            .id;
        log(&db, admin, "alpha", "", (1_000_000, 500_000), 200, 1_000, None);
        log(&db, admin, "alpha:2", "", (1_000_000, 0), 200, 1_000, None);
        log(&db, admin, "alpha", "", (0, 100_000), 499, 200_000, None);
        log(&db, admin, "alpha", "", (9_000_000, 1), 400, 200_000, None);
        log(&db, admin, "beta", "", (10, 5), 200, 200_000, None);
        log(&db, admin, "typo", "", (10, 0), 404, 200_000, None);
        let price = |model: &str, input, output| db.set_model_price(SetModelPriceRequest { model: model.into(), input_per_million: input, output_per_million: output });
        let cost = || db.dashboard(admin, "admin".into(), None, None, None, None, None).unwrap().cost;

        assert_eq!(cost().unpriced.len(), 2, "nothing is priced yet, and that is not a zero cost");
        price("alpha", Some(0.5), Some(2.0)).unwrap();
        let summary = cost();
        assert!((summary.input - 1.0).abs() < 1e-9 && (summary.output - 1.2).abs() < 1e-9);
        assert!((summary.total - 2.2).abs() < 1e-9);
        assert_eq!((summary.priced_requests, summary.priced_models, summary.daily.len()), (3, 1, 2));
        assert_eq!(summary.unpriced.iter().map(|u| (u.model.as_str(), u.tokens)).collect::<Vec<_>>(), [("beta", 15)]);
        // The per-model and per-day figures add up to the same total.
        assert_eq!(summary.models.iter().map(|m| (m.model.as_str(), m.requests, m.priced)).collect::<Vec<_>>(), [("alpha", 3, true), ("beta", 1, false)]);
        assert!((summary.models[0].input + summary.models[0].output - 2.2).abs() < 1e-9);
        assert!((summary.daily.iter().map(|d| d.input + d.output).sum::<f64>() - 2.2).abs() < 1e-9);
        assert_eq!(summary.model_daily.len(), 2);
        assert!((summary.model_daily.iter().map(|d| d.cost).sum::<f64>() - 2.2).abs() < 1e-9);

        // 0 is a real price; half a price or a negative one is refused.
        price("beta", Some(0.0), Some(0.0)).unwrap();
        assert!(cost().unpriced.is_empty());
        assert!(price("beta", Some(1.0), None).is_err());
        assert!(price("beta", Some(-1.0), Some(1.0)).is_err());

        let rows = db.list_model_prices().unwrap();
        assert_eq!(rows.iter().map(|r| r.model.as_str()).collect::<Vec<_>>(), ["alpha", "beta"]);
        assert_eq!((rows[0].requests, rows[0].input_per_million), (3, Some(0.5)));
        price("alpha", None, None).unwrap();
        assert_eq!(cost().unpriced[0].model, "alpha");

        // Hiding keeps the price in use; deleting removes it and the row, but not the usage.
        let names = || db.list_model_prices().unwrap().into_iter().map(|r| (r.model, r.hidden)).collect::<Vec<_>>();
        price("alpha", Some(0.5), Some(2.0)).unwrap();
        db.hide_model_price("alpha", true).unwrap();
        assert_eq!(names(), [("alpha".into(), true), ("beta".into(), false)]);
        assert!((cost().total - 2.2).abs() < 1e-9);
        db.delete_model_price("alpha").unwrap();
        assert_eq!(names(), [("beta".into(), false)]);
        let summary = cost();
        assert_eq!((summary.unpriced[0].model.as_str(), summary.unpriced[0].tokens), ("alpha", 2_600_000));
        // A new price or new use brings the row back, no longer hidden.
        price("alpha", Some(1.0), Some(1.0)).unwrap();
        assert_eq!(names().len(), 2);
        db.delete_model_price("alpha").unwrap();
        log(&db, admin, "alpha:2", "", (1, 1), 200, now_ts() + 10, None);
        assert_eq!(names(), [("alpha".into(), false), ("beta".into(), false)]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn log(db: &Db, user_id: i64, model: &str, input: &str, tokens: (i64, i64), status: i64, ts: i64, tps: Option<f64>) {
        db.add_log(&RequestLogRecord {
            id: 0,
            user_id,
            username: None,
            display_name: None,
            api_key_prefix: "llm_test".into(),
            endpoint: "/v1/chat/completions".into(),
            model: Some(model.into()),
            input_text: input.into(),
            output_text: "reply".into(),
            input_tokens: tokens.0,
            output_tokens: tokens.1,
            status_code: status,
            error_message: None,
            created_at: ts,
            cached_tokens: None,
            tokens_per_second: tps,
        })
        .unwrap();
    }

    #[test]
    fn log_pages_cover_every_record_and_leave_out_the_text() {
        let dir = std::env::temp_dir().join(generate_secret("llmeter-log-page-test"));
        let db = Db::new(dir.join("test.db"), dir.join("models"));
        db.init().unwrap();
        let user = |name: &str| {
            db.create_user(CreateUserRequest { username: name.into(), display_name: name.into(), password: "Str0ng!Passw0rd".into(), role: "user".into() }).unwrap().id
        };
        let (ann, bob) = (user("ann"), user("bob"));
        for i in 0..600 {
            let text = if i == 0 { "needle" } else { "hay" };
            log(&db, if i < 10 { bob } else { ann }, if i < 5 { "old" } else { "new" }, text, (1, 1), if i == 1 { 500 } else { 200 }, i, None);
        }
        let page = |filter: LogFilter| db.log_page(LogFilter { limit: 50, ..filter }, 1, "admin").unwrap();

        let last = page(LogFilter { offset: 550, ..Default::default() });
        assert_eq!((last.logs.len(), last.total, last.matched), (50, 600, 600));
        assert_eq!(last.logs[49].created_at, 0);
        assert!(last.logs.iter().all(|l| l.input_text.is_empty() && l.output_text.is_empty()));
        assert_eq!((last.models, last.users), (vec!["new".to_string(), "old".into()], vec!["ann".to_string(), "bob".into()]));

        // The oldest records are found from the first page on.
        let found = page(LogFilter { search: Some("needle".into()), ..Default::default() });
        assert_eq!((found.logs.len(), found.matched, found.total), (1, 1, 600));
        assert_eq!(page(LogFilter { status: Some("error".into()), ..Default::default() }).logs[0].created_at, 1);
        assert_eq!(page(LogFilter { status: Some("ok".into()), model: Some("old".into()), ..Default::default() }).matched, 4);
        assert_eq!(page(LogFilter { user: Some("bob".into()), endpoint: Some("/v1/chat/completions".into()), ..Default::default() }).matched, 10);
        assert_eq!(page(LogFilter { endpoint: Some("/other".into()), ..Default::default() }).matched, 0);

        // Users only see their own, also when they ask for someone else's.
        let own = db.log_page(LogFilter { limit: 50, ..Default::default() }, bob, "user").unwrap();
        assert_eq!((own.total, own.users), (10, vec!["bob".to_string()]));
        let id = found.logs[0].id;
        assert_eq!(db.get_log(id, bob, "user").unwrap().input_text, "needle");
        assert_eq!(db.get_log(id, 1, "admin").unwrap().output_text, "reply");
        assert!(db.get_log(id, ann, "user").is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn deleting_a_user_keeps_their_usage_and_frees_the_name() {
        let dir = std::env::temp_dir().join(generate_secret("llmeter-delete-user-test"));
        let db = Db::new(dir.join("test.db"), dir.join("models"));
        db.init().unwrap();
        let new_bob = || db.create_user(CreateUserRequest { username: "bob".into(), display_name: "Bob".into(), password: "Str0ng!Passw0rd".into(), role: "user".into() });
        let bob = new_bob().unwrap().id;
        let key = db.create_api_key(bob, "laptop".into()).unwrap().secret;
        log(&db, bob, "alpha", "", (10, 5), 200, 1_000, None);
        db.delete_user(bob).unwrap();

        let usage = db.dashboard(1, "admin".into(), None, None, None, Some(bob), None).unwrap();
        assert_eq!((usage.request_count, usage.input_tokens, usage.output_tokens), (1, 10, 5));
        assert_eq!(db.list_logs(None, 1, "admin".into()).unwrap()[0].display_name.as_deref(), Some("Bob (deleted)"));
        assert!(db.resolve_api_key(&key).unwrap().is_none());
        assert!(db.login(LoginRequest { username: "bob".into(), password: "Str0ng!Passw0rd".into() }).is_err());
        assert!(db.issue_temporary_password(bob, "admin", SOURCE_CLI).is_err());
        let gone = db.get_user(bob).unwrap();
        assert!(gone.deleted && !gone.enabled);
        assert!(db.update_user(UpdateUserRequest { id: bob, username: "x".into(), display_name: "x".into(), role: "admin".into(), enabled: true, password: None }).is_err());
        // The name can be used again, and deleted again.
        let second = new_bob().unwrap().id;
        assert_ne!(second, bob);
        db.delete_user(second).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn usage_detail_filters_models_time_and_search() {
        let dir = std::env::temp_dir().join(format!("llmeter-usage-detail-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = Db::new(dir.join("test.db"), dir.join("models"));
        db.init().unwrap();
        let admin = db
            .setup_admin(SetupAdminRequest { username: "admin".into(), display_name: "Admin".into(), password: "Str0ng!Passw0rd".into() })
            .unwrap();
        let other = db
            .create_user(CreateUserRequest { username: "bob".into(), display_name: "Bob".into(), password: "Str0ng!Passw0rd".into(), role: "user".into() })
            .unwrap();
        let (a, b) = (admin.id, other.id);
        log(&db, a, "alpha", "hello world", (10, 5), 200, 1_000, Some(20.0));
        log(&db, a, "alpha", "other text", (30, 10), 500, 2_000, Some(40.0));
        log(&db, a, "beta", "hello again", (100, 50), 200, 3_000, None);
        log(&db, b, "gamma", "someone else", (7, 7), 200, 3_500, None);

        let all = db.usage_detail(a, "admin", UsageDetailFilter::default()).unwrap();
        assert_eq!(all.request_count, 4);
        assert_eq!(all.available_models, vec!["alpha", "beta", "gamma"]);
        assert_eq!(all.model_usage[0].model, "beta");
        assert_eq!(all.requests[0].created_at, 3_500);

        let mine = db.usage_detail(a, "user", UsageDetailFilter::default()).unwrap();
        assert_eq!(mine.request_count, 3);

        let alpha = db
            .usage_detail(a, "admin", UsageDetailFilter { models: vec!["alpha".into()], ..Default::default() })
            .unwrap();
        assert_eq!(alpha.request_count, 2);
        assert_eq!(alpha.input_tokens, 40);
        assert_eq!(alpha.error_count, 1);
        assert_eq!(alpha.model_usage[0].errors, 1);
        assert_eq!(alpha.avg_tokens_per_second, Some(30.0));
        assert_eq!(alpha.available_models.len(), 3);

        let hello = db
            .usage_detail(a, "admin", UsageDetailFilter { search: Some("hello".into()), ..Default::default() })
            .unwrap();
        assert_eq!(hello.request_count, 2);

        let late = db
            .usage_detail(a, "admin", UsageDetailFilter { start_ts: Some(2_500), end_ts: Some(3_200), ..Default::default() })
            .unwrap();
        assert_eq!(late.request_count, 1);
        assert_eq!(late.model_usage[0].model, "beta");

        // Requests table filters narrow only the table; totals stay the same.
        let errors = db
            .usage_detail(a, "admin", UsageDetailFilter { request_status: Some("error".into()), ..Default::default() })
            .unwrap();
        assert_eq!(errors.request_count, 4);
        assert_eq!(errors.request_match_count, 1);
        assert_eq!(errors.requests.len(), 1);
        assert_eq!(errors.requests[0].status_code, 500);
        assert_eq!(errors.request_users.iter().map(|u| u.name.as_str()).collect::<Vec<_>>(), vec!["Admin", "Bob"]);
        assert_eq!(errors.request_endpoints, vec!["/v1/chat/completions"]);

        let bob_ok = db
            .usage_detail(a, "admin", UsageDetailFilter { request_user_id: Some(b), request_status: Some("ok".into()), ..Default::default() })
            .unwrap();
        assert_eq!(bob_ok.request_match_count, 1);
        assert_eq!(bob_ok.requests[0].model, "gamma");

        let beta_rows = db
            .usage_detail(a, "admin", UsageDetailFilter { request_model: Some("beta".into()), request_endpoint: Some("/v1/messages".into()), ..Default::default() })
            .unwrap();
        assert_eq!(beta_rows.request_match_count, 0);
        assert_eq!(beta_rows.input_tokens, 147);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod password_recovery_tests {
    use super::*;

    const PW: &str = "Str0ng!Passw0rd";
    const NEW_PW: &str = "N3w!Passw0rd-xyz";

    fn fresh_db(name: &str) -> (Db, i64, i64) {
        let dir = std::env::temp_dir().join(format!("llmeter-recovery-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = Db::new(dir.join("test.db"), dir.join("models"));
        db.init().unwrap();
        let admin = db
            .setup_admin(SetupAdminRequest { username: "admin".into(), display_name: "Admin".into(), password: PW.into() })
            .unwrap();
        let bob = db
            .create_user(CreateUserRequest { username: "bob".into(), display_name: "Bob".into(), password: PW.into(), role: "user".into() })
            .unwrap();
        (db, admin.id, bob.id)
    }

    fn login(db: &Db, username: &str, password: &str) -> Result<UserAccount, String> {
        db.login(LoginRequest { username: username.into(), password: password.into() })
    }

    #[test]
    fn temporary_password_forces_a_change_and_signs_out_web_sessions() {
        let (db, _, bob) = fresh_db("temp");
        db.create_api_key(bob, WEB_SESSION_LABEL.into()).unwrap();
        let personal = db.create_api_key(bob, "Laptop".into()).unwrap();

        let temp = db.issue_temporary_password(bob, "admin", SOURCE_DESKTOP).unwrap();
        assert!(login(&db, "bob", PW).is_err(), "old password stops working");
        let user = login(&db, "bob", &temp.password).unwrap();
        assert!(user.must_change_password);

        let labels: Vec<String> = db.list_api_keys(Some(bob)).unwrap().into_iter().map(|k| k.label).collect();
        assert_eq!(labels, vec!["Laptop".to_string()], "web session gone, personal key kept");
        assert!(db.resolve_api_key(&personal.secret).unwrap().is_some());

        let err = db
            .change_password(ChangePasswordRequest { username: "bob".into(), current_password: temp.password.clone(), new_password: temp.password.clone() }, SOURCE_WEB)
            .unwrap_err();
        assert!(err.contains("different"));
        let changed = db
            .change_password(ChangePasswordRequest { username: "bob".into(), current_password: temp.password.clone(), new_password: NEW_PW.into() }, SOURCE_WEB)
            .unwrap();
        assert!(!changed.must_change_password);
        assert!(login(&db, "bob", &temp.password).is_err(), "temporary password is one-time");
        assert!(!login(&db, "bob", NEW_PW).unwrap().must_change_password);

        let events: Vec<String> = db.list_auth_events(10).unwrap().into_iter().map(|e| e.event).collect();
        assert_eq!(events, vec!["temporary_password_replaced", "temporary_password_issued"]);
    }

    #[test]
    fn web_sessions_expire_and_end_when_an_admin_sets_the_password() {
        let (db, _, bob) = fresh_db("session");
        let session = db.create_api_key(bob, WEB_SESSION_LABEL.into()).unwrap();
        let personal = db.create_api_key(bob, "Laptop".into()).unwrap();
        assert!(db.resolve_api_key(&session.secret).unwrap().is_some());
        db.connect().unwrap().execute("UPDATE api_keys SET created_at = created_at - ?1", params![WEB_SESSION_TTL_SECS]).unwrap();
        assert!(db.resolve_api_key(&session.secret).unwrap().is_none());
        assert!(db.resolve_api_key(&personal.secret).unwrap().is_some(), "API keys do not expire");

        let session = db.create_api_key(bob, WEB_SESSION_LABEL.into()).unwrap();
        let user = db.get_user(bob).unwrap();
        db.update_user(UpdateUserRequest { id: bob, username: "bobby".into(), display_name: user.display_name, role: user.role, enabled: true, password: Some(NEW_PW.into()) }).unwrap();
        assert!(db.resolve_api_key(&session.secret).unwrap().is_none());
        assert!(login(&db, "bobby", NEW_PW).is_ok());
    }

    #[test]
    fn expired_temporary_password_is_refused() {
        let (db, _, bob) = fresh_db("expired");
        let temp = db.issue_temporary_password(bob, "admin", SOURCE_DESKTOP).unwrap();
        db.connect().unwrap().execute("UPDATE users SET temp_password_expires_at = 1 WHERE id = ?1", params![bob]).unwrap();
        assert!(login(&db, "bob", &temp.password).unwrap_err().contains("expired"));
    }

    #[test]
    fn recovery_codes_work_once_and_are_stored_hashed() {
        let (db, _, bob) = fresh_db("codes");
        assert_eq!(db.recovery_code_status(bob).unwrap().remaining, 0);
        let codes = db.generate_recovery_codes(bob, SOURCE_WEB).unwrap();
        assert_eq!(codes.len(), RECOVERY_CODE_COUNT);
        let stored: Vec<String> = {
            let conn = db.connect().unwrap();
            let mut stmt = conn.prepare("SELECT code_hash FROM recovery_codes").unwrap();
            let rows = stmt.query_map([], |row| row.get(0)).unwrap();
            rows.map(|r| r.unwrap()).collect()
        };
        assert!(stored.iter().all(|hash| hash.starts_with("$argon2id$")));
        assert!(!stored.iter().any(|hash| codes.iter().any(|code| hash.contains(code.as_str()))));

        let reset = |code: &str, password: &str| {
            db.reset_password_with_recovery_code(
                RecoveryResetRequest { username: "bob".into(), code: code.into(), new_password: password.into() },
                SOURCE_WEB,
            )
        };
        // A weak password is refused before the code is spent.
        assert!(reset(&codes[0], "short").unwrap_err().starts_with("Password must"));
        // Typed in capitals with a space instead of the dash still works.
        let result = reset(&codes[0].to_uppercase().replace('-', " "), NEW_PW).unwrap();
        assert_eq!(result.remaining_codes, RECOVERY_CODE_COUNT as i64 - 1);
        assert!(login(&db, "bob", NEW_PW).is_ok());
        assert!(reset(&codes[0], NEW_PW).is_err(), "a code works only once");

        // New codes replace the old set.
        let fresh = db.generate_recovery_codes(bob, SOURCE_WEB).unwrap();
        assert!(reset(&codes[1], NEW_PW).is_err());
        assert_eq!(db.recovery_code_status(bob).unwrap().remaining, RECOVERY_CODE_COUNT as i64);
        assert!(reset(&fresh[3], PW).is_ok());
    }

    #[test]
    fn repeated_failures_lock_the_username() {
        let (db, _, bob) = fresh_db("lock");
        for _ in 0..LOCKOUT_MAX_FAILURES {
            assert!(login(&db, "bob", "wrong").unwrap_err().starts_with("Invalid"));
        }
        // Even the right password is refused while locked.
        assert!(login(&db, "bob", PW).unwrap_err().starts_with("Too many failed attempts"));
        // Other users are not affected.
        assert!(login(&db, "admin", PW).is_ok());
        // Recovery has its own counter.
        let codes = db.generate_recovery_codes(bob, SOURCE_WEB).unwrap();
        for _ in 0..LOCKOUT_MAX_FAILURES {
            let err = db
                .reset_password_with_recovery_code(RecoveryResetRequest { username: "bob".into(), code: "aaaaa-aaaaa".into(), new_password: NEW_PW.into() }, SOURCE_WEB)
                .unwrap_err();
            assert!(err.starts_with("Username or recovery code"));
        }
        let err = db
            .reset_password_with_recovery_code(RecoveryResetRequest { username: "bob".into(), code: codes[0].clone(), new_password: NEW_PW.into() }, SOURCE_WEB)
            .unwrap_err();
        assert!(err.starts_with("Too many failed attempts"));
        // An admin's temporary password clears the lock.
        let temp = db.issue_temporary_password(bob, "admin", SOURCE_DESKTOP).unwrap();
        assert!(login(&db, "bob", &temp.password).is_ok());
        let events: Vec<String> = db.list_auth_events(20).unwrap().into_iter().map(|e| e.event).collect();
        assert!(events.contains(&"login_locked".to_string()) && events.contains(&"recovery_locked".to_string()));
    }

    #[test]
    fn a_saved_anthropic_key_is_erased_at_start() {
        let (db, _, _) = fresh_db("cloud-key");
        db.connect().unwrap().execute_batch("ALTER TABLE settings ADD COLUMN anthropic_api_key TEXT; UPDATE settings SET anthropic_api_key = 'sk-ant-secret', port = 4321;").unwrap();
        db.init().unwrap();
        db.init().unwrap();
        assert!(db.connect().unwrap().prepare("SELECT anthropic_api_key FROM settings").is_err());
        assert_eq!(db.get_settings().unwrap().port, 4321);
    }

    #[test]
    fn local_reset_is_for_admins_only() {
        let (db, _, _) = fresh_db("local");
        let err = db.reset_admin_password_locally(LocalResetRequest { username: "bob".into(), new_password: NEW_PW.into() }).unwrap_err();
        assert!(err.contains("Only admin accounts"));
        db.reset_admin_password_locally(LocalResetRequest { username: "admin".into(), new_password: NEW_PW.into() }).unwrap();
        assert!(login(&db, "admin", NEW_PW).is_ok());
        assert!(login(&db, "admin", PW).is_err());
    }
}

/// `model-00002-of-00003.gguf` and later parts: llama-server opens part 1 and finds the rest.
pub fn is_later_split_part(file_name: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    let Some(stem) = lower.strip_suffix(".gguf") else { return false };
    let Some((head, total)) = stem.rsplit_once("-of-") else { return false };
    let index = head.rsplit(|c: char| !c.is_ascii_digit()).next().unwrap_or("");
    index.len() == 5 && total.len() == 5 && total.chars().all(|c| c.is_ascii_digit()) && index != "00001"
}

#[cfg(test)]
mod split_part_tests {
    use super::is_later_split_part;

    #[test]
    fn only_parts_after_the_first_are_skipped() {
        assert!(!is_later_split_part("Qwen3-235B-Q4_K_M-00001-of-00003.gguf"));
        assert!(is_later_split_part("Qwen3-235B-Q4_K_M-00002-of-00003.gguf"));
        assert!(is_later_split_part("model-00003-of-00003.GGUF"));
        assert!(!is_later_split_part("Qwen3-8B-Q4_K_M.gguf"));
        assert!(!is_later_split_part("weird-of-model.gguf"));
    }
}
