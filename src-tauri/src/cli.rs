use crate::db::{Db, SOURCE_CLI};
use crate::model_runtime::ModelRuntime;
use crate::server::ServerManager;
use crate::types::{CreateUserRequest, LoginRequest, ModelLoadSettings, SaveSettingsRequest, UserAccount};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;

// ── path helpers ─────────────────────────────────────────────────────────────

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

fn default_db_path() -> PathBuf {
    let Some(home) = home_dir() else {
        return PathBuf::from("llmeter.sqlite");
    };
    #[cfg(target_os = "macos")]
    return home.join("Library/Application Support/com.local.llmeter/llmeter.sqlite");
    #[cfg(target_os = "windows")]
    return home.join("AppData/Roaming/com.local.llmeter/llmeter.sqlite");
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    return home.join(".local/share/com.local.llmeter/llmeter.sqlite");
}

fn pid_file_path(db_path: &Path) -> PathBuf {
    db_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("llmeter-daemon.pid")
}

// ── arg parser ────────────────────────────────────────────────────────────────

struct Args {
    positional: Vec<String>,
    flags: HashMap<String, String>,
}

impl Args {
    fn parse(raw: &[String]) -> Self {
        let mut positional = Vec::new();
        let mut flags = HashMap::new();
        let mut i = 0;
        while i < raw.len() {
            let arg = &raw[i];
            if let Some(key) = arg.strip_prefix("--") {
                if i + 1 < raw.len() && !raw[i + 1].starts_with('-') {
                    flags.insert(key.to_string(), raw[i + 1].clone());
                    i += 2;
                } else {
                    flags.insert(key.to_string(), "true".into());
                    i += 1;
                }
            } else if arg.starts_with('-') && arg.len() == 2 {
                let key = arg[1..].to_string();
                if i + 1 < raw.len() && !raw[i + 1].starts_with('-') {
                    flags.insert(key, raw[i + 1].clone());
                    i += 2;
                } else {
                    flags.insert(key, "true".into());
                    i += 1;
                }
            } else {
                positional.push(arg.clone());
                i += 1;
            }
        }
        Self { positional, flags }
    }

    fn get(&self, long: &str, short: &str) -> Option<&str> {
        self.flags
            .get(long)
            .or_else(|| self.flags.get(short))
            .map(String::as_str)
    }

    fn require(&self, long: &str, short: &str) -> Result<&str, String> {
        self.get(long, short)
            .ok_or_else(|| format!("missing required flag --{long}"))
    }

    fn parse_id(&self, long: &str, short: &str) -> Result<i64, String> {
        self.require(long, short)?
            .parse::<i64>()
            .map_err(|_| format!("--{long} must be an integer"))
    }

    fn flag_u32(&self, long: &str) -> Option<u32> {
        self.flags.get(long).and_then(|v| v.parse().ok())
    }

    fn flag_f32(&self, long: &str) -> Option<f32> {
        self.flags.get(long).and_then(|v| v.parse().ok())
    }
}

// ── db / auth helpers ─────────────────────────────────────────────────────────

fn resolve_db_path(args: &Args) -> PathBuf {
    args.get("db", "D")
        .map(PathBuf::from)
        .or_else(|| std::env::var("LLMETER_DB").ok().map(PathBuf::from))
        .unwrap_or_else(default_db_path)
}

fn open_db(args: &Args) -> Result<Db, String> {
    let db_path = resolve_db_path(args);
    let model_store_dir = db_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("models");
    let db = Db::new(db_path, model_store_dir);
    db.init()?;
    Ok(db)
}

fn authenticate(db: &Db, args: &Args) -> Result<UserAccount, String> {
    let username = args
        .get("username", "u")
        .map(str::to_string)
        .or_else(|| std::env::var("LLMETER_USERNAME").ok())
        .ok_or("admin credentials required — use -u/--username and -p/--password, or LLMETER_USERNAME / LLMETER_PASSWORD")?;
    let password = args
        .get("password", "p")
        .map(str::to_string)
        .or_else(|| std::env::var("LLMETER_PASSWORD").ok())
        .ok_or("admin credentials required — use -u/--username and -p/--password, or LLMETER_USERNAME / LLMETER_PASSWORD")?;
    let user = db.login(LoginRequest { username, password })?;
    if user.role != "admin" {
        return Err("only admin accounts can use the CLI".into());
    }
    if user.must_change_password {
        return Err("this account has a temporary password; sign in to the app and choose a new one first".into());
    }
    Ok(user)
}

// ── process helpers (for server start/stop/status) ────────────────────────────

fn read_pid(pid_path: &Path) -> Option<u32> {
    std::fs::read_to_string(pid_path)
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
}

fn process_running(pid: u32) -> bool {
    #[cfg(unix)]
    {
        // kill -0 checks existence without sending a signal
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

// ── daemon HTTP helper ────────────────────────────────────────────────────────

/// Creates a temporary API key, runs `f` with it, then deletes the key.
/// Returns the result of `f`.
fn with_temp_key<F>(db: &Db, user: &UserAccount, f: F) -> Result<(), String>
where
    F: FnOnce(&str) -> Result<(), String>,
{
    let created = db.create_api_key(user.id, "CLI session".to_string())?;
    let key_id = created.record.id;
    let secret = created.secret.clone();
    let result = f(&secret);
    let _ = db.delete_api_key(key_id);
    result
}

/// Calls the running server as `user`: a POST with a body, else a GET.
fn call_server(db: &Db, user: &UserAccount, path: &str, body: Option<serde_json::Value>) -> Result<serde_json::Value, String> {
    let port = db.get_settings()?.port;
    let mut answer = serde_json::Value::Null;
    with_temp_key(db, user, |secret| {
        answer = make_runtime()?.block_on(async {
            let client = reqwest::Client::new();
            let url = format!("http://127.0.0.1:{port}{path}");
            let request = match &body {
                Some(body) => client.post(url).json(body),
                None => client.get(url),
            };
            let response = request.bearer_auth(secret).send().await.map_err(|e| format!("cannot reach server — is it running? ({e})"))?;
            let status = response.status();
            let answer: serde_json::Value = response.json().await.unwrap_or_default();
            if !status.is_success() {
                return Err(answer["error"]["message"].as_str().map_or(format!("server error {status}"), String::from));
            }
            Ok(answer)
        })?;
        Ok(())
    })?;
    Ok(answer)
}

fn make_runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Runtime::new().map_err(|e| format!("failed to start tokio runtime: {e}"))
}

fn format_bytes(bytes: i64) -> String {
    const GB: i64 = 1_073_741_824;
    const MB: i64 = 1_048_576;
    if bytes >= GB {
        format!("{:.1} GB", bytes as f64 / GB as f64)
    } else if bytes >= MB {
        format!("{:.0} MB", bytes as f64 / MB as f64)
    } else {
        format!("{} B", bytes)
    }
}

// ── public entry points ───────────────────────────────────────────────────────

pub fn run(args: &[String]) -> i32 {
    match dispatch(args) {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("error: {err}");
            1
        }
    }
}

/// Runs the HTTP API server in the foreground, blocking until SIGTERM/SIGINT.
/// Called from main() when `--daemon-worker` is detected.
pub fn run_daemon_worker(args: &[String]) -> i32 {
    let a = Args::parse(args);
    let db_path = resolve_db_path(&a);
    let rt = match tokio::runtime::Runtime::new() {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("error: failed to start tokio runtime: {err}");
            return 1;
        }
    };
    rt.block_on(async move {
        match daemon_main(db_path).await {
            Ok(()) => 0,
            Err(err) => {
                eprintln!("error: {err}");
                1
            }
        }
    })
}

async fn daemon_main(db_path: PathBuf) -> Result<(), String> {
    let parent = db_path.parent().unwrap_or_else(|| Path::new("."));
    let model_store_dir = parent.join("models");
    let session_store_dir = parent.join("sessions");

    // `server start` discards the daemon's output, so errors have to go to the log file.
    let _log_guard = crate::init_file_log(&parent.join("logs")).map_err(|err| format!("cannot open the log file: {err}"))?;

    let db = Db::new(db_path.clone(), model_store_dir);
    db.init().inspect_err(|err| tracing::error!("cannot open the database: {err}"))?;

    let runtime = ModelRuntime::new();
    crate::start_environment_check(db.clone(), runtime.clone());
    let server = ServerManager::new();
    // Lifetime auto-eject and cache TTL apply to the headless server too.
    runtime.start_auto_eject_loop();

    server
        .ensure_service(db, runtime.clone(), session_store_dir)
        .await
        .inspect_err(|err| tracing::error!("cannot start the server: {err}"))?;
    server.start_api();

    // Write our own PID so 'server stop' can find us
    let pid = std::process::id();
    let pid_path = pid_file_path(&db_path);
    let _ = std::fs::write(&pid_path, pid.to_string());

    // Block until SIGTERM (what `server stop` sends) or Ctrl-C. Plain SIGTERM would kill this
    // process outright and leave the llama-server / oMLX children running, holding their RAM.
    wait_for_shutdown_signal().await?;
    server.stop();
    runtime.shutdown_all().await;
    let _ = std::fs::remove_file(&pid_path);
    Ok(())
}

pub(crate) async fn wait_for_shutdown_signal() -> Result<(), String> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut term = signal(SignalKind::terminate()).map_err(|e| format!("signal error: {e}"))?;
        let mut hup = signal(SignalKind::hangup()).map_err(|e| format!("signal error: {e}"))?;
        tokio::select! {
            res = tokio::signal::ctrl_c() => res.map_err(|e| format!("signal error: {e}")),
            _ = term.recv() => Ok(()),
            _ = hup.recv() => Ok(()),
        }
    }
    #[cfg(not(unix))]
    {
        tokio::signal::ctrl_c().await.map_err(|e| format!("signal error: {e}"))
    }
}

// ── command dispatch ──────────────────────────────────────────────────────────

fn dispatch(args: &[String]) -> Result<(), String> {
    let a = Args::parse(args);

    if a.flags.contains_key("version") || a.flags.contains_key("V") {
        println!("llmeter {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }

    if a.flags.contains_key("help") || a.flags.contains_key("h") || a.positional.is_empty() {
        print_help();
        return Ok(());
    }

    let group = a.positional[0].as_str();
    let sub = a.positional.get(1).map(String::as_str).unwrap_or("");

    match (group, sub) {
        // ── server ───────────────────────────────────────────────────────────
        ("server", "start") => {
            let db = open_db(&a)?;
            authenticate(&db, &a)?;
            let db_path = resolve_db_path(&a);
            let pid_path = pid_file_path(&db_path);

            if let Some(pid) = read_pid(&pid_path) {
                if process_running(pid) {
                    let settings = db.get_settings()?;
                    println!(
                        "server already running (pid={pid}) → {}",
                        crate::tls::base_url(&settings.host, settings.port)
                    );
                    return Ok(());
                }
            }

            // Apply --host / --port overrides before starting
            if a.flags.contains_key("host") || a.flags.contains_key("port") {
                let s = db.get_settings()?;
                let new_host = a.get("host", "H").unwrap_or(&s.host).to_string();
                let new_port = match a.get("port", "P") {
                    Some(p) => p
                        .parse::<u16>()
                        .map_err(|_| "--port must be a number between 1 and 65535")?,
                    None => s.port,
                };
                let allow_remote = a.flags.contains_key("allow-remote") || s.allow_non_localhost;
                db.save_settings(SaveSettingsRequest {
                    host: new_host,
                    port: new_port,
                    default_model: s.default_model,
                    llama_cpp_path: s.llama_cpp_path,
                    mlx_python_path: s.mlx_python_path,
                    hf_convert_script_path: s.hf_convert_script_path,
                    allow_non_localhost: allow_remote,
                    require_api_key: s.require_api_key,
                    anthropic_api_key: s.anthropic_api_key,
                    inference_defaults: s.inference_defaults,
                    max_concurrency: s.max_concurrency,
                    max_queue_length: s.max_queue_length,
                    queue_timeout_secs: s.queue_timeout_secs,
                })?;
            }

            let exe = std::env::current_exe()
                .map_err(|e| format!("cannot locate current executable: {e}"))?;

            let mut cmd = std::process::Command::new(&exe);
            cmd.arg("--daemon-worker")
                .arg("--db")
                .arg(&db_path)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());

            let child = cmd
                .spawn()
                .map_err(|e| format!("failed to spawn daemon: {e}"))?;

            let pid = child.id();
            // Write PID immediately so 'server stop' can use it before the
            // daemon overwrites it with its own pid (same value).
            let _ = std::fs::write(&pid_path, pid.to_string());
            // Do not wait — the child runs independently.
            std::mem::forget(child);

            let settings = db.get_settings()?;
            println!(
                "server started (pid={pid}) → {}",
                crate::tls::base_url(&settings.host, settings.port)
            );
            if !crate::tls::is_loopback_host(&settings.host) {
                println!(
                    "other computers must use https and trust {}",
                    crate::tls::ca_cert_path(&db.tls_dir()).display()
                );
            }
            Ok(())
        }

        ("server", "stop") => {
            let db = open_db(&a)?;
            authenticate(&db, &a)?;
            let pid_path = pid_file_path(&resolve_db_path(&a));

            let pid = read_pid(&pid_path).ok_or("server is not running (no PID file found)")?;
            if !process_running(pid) {
                let _ = std::fs::remove_file(&pid_path);
                return Err(format!("no process found with pid={pid}"));
            }

            #[cfg(unix)]
            {
                std::process::Command::new("kill")
                    .arg(pid.to_string())
                    .status()
                    .map_err(|e| format!("failed to send SIGTERM: {e}"))?;
            }
            #[cfg(not(unix))]
            {
                return Err("server stop is not supported on this platform".into());
            }

            // The daemon stops its model processes before exiting, which can take a moment.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
            while process_running(pid) && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            if process_running(pid) {
                return Err(format!(
                    "server (pid={pid}) did not exit within 15s; check it with `server status`"
                ));
            }
            let _ = std::fs::remove_file(&pid_path);
            println!("server stopped (pid={pid})");
            Ok(())
        }

        ("server", "status") => {
            let db = open_db(&a)?;
            authenticate(&db, &a)?;
            let pid_path = pid_file_path(&resolve_db_path(&a));
            let settings = db.get_settings()?;

            match read_pid(&pid_path) {
                Some(pid) if process_running(pid) => {
                    println!(
                        "running  pid={pid}  {}",
                        crate::tls::base_url(&settings.host, settings.port)
                    );
                }
                Some(pid) => {
                    let _ = std::fs::remove_file(&pid_path);
                    println!(
                        "stopped  (stale pid={pid})  configured: {}:{}",
                        settings.host, settings.port
                    );
                }
                None => {
                    println!(
                        "stopped  configured: {}:{}",
                        settings.host, settings.port
                    );
                }
            }
            Ok(())
        }

        // ── user ─────────────────────────────────────────────────────────────
        ("user" | "users", "list") => {
            let db = open_db(&a)?;
            authenticate(&db, &a)?;
            let users = db.list_users()?;
            println!(
                "{:<6} {:<20} {:<25} {:<8} {}",
                "ID", "Username", "Display Name", "Role", "Enabled"
            );
            println!("{}", "─".repeat(68));
            for u in users.into_iter().filter(|u| !u.deleted) {
                println!(
                    "{:<6} {:<20} {:<25} {:<8} {}",
                    u.id,
                    u.username,
                    u.display_name,
                    u.role,
                    if u.enabled { "yes" } else { "no" }
                );
            }
            Ok(())
        }

        ("user" | "users", "usage") => {
            let db = open_db(&a)?;
            authenticate(&db, &a)?;
            let name = a.positional.get(2);
            let id = match name {
                Some(name) => Some(
                    db.list_users()?
                        .into_iter()
                        .find(|u| !u.deleted && u.username.eq_ignore_ascii_case(name))
                        .ok_or_else(|| format!("no user found with username '{name}'"))?
                        .id,
                ),
                None => None,
            };
            let amount = |used: String, max: Option<String>| max.map_or(used.clone(), |max| format!("{used} / {max}"));
            let cost = |value: f64| format!("${value:.4}");
            println!(
                "{:<20} {:<24} {:<24} {:<22} {}",
                "Username", "Tokens today", "Tokens this month", "Cost today", "Cost this month"
            );
            println!("{}", "─".repeat(112));
            let rows = db.user_usage(id)?;
            for row in &rows {
                let (u, max) = (&row.usage, &row.usage.values);
                println!(
                    "{:<20} {:<24} {:<24} {:<22} {}",
                    row.username.as_deref().unwrap_or("(anonymous)"),
                    amount(u.tokens_today.to_string(), max.tokens_per_day.map(|n| n.to_string())),
                    amount(u.tokens_this_month.to_string(), max.tokens_per_month.map(|n| n.to_string())),
                    amount(cost(u.cost_today), max.cost_per_day.map(cost)),
                    amount(cost(u.cost_this_month), max.cost_per_month.map(cost)),
                );
            }
            let unpriced: i64 = rows.iter().map(|row| row.usage.unpriced_tokens_this_month).sum();
            if unpriced > 0 {
                println!("costs leave out {unpriced} tokens this month of models without a price");
            }
            Ok(())
        }

        ("user" | "users", "create") => {
            let db = open_db(&a)?;
            authenticate(&db, &a)?;
            let username = a.require("new-username", "U")?;
            let display_name = a.get("display-name", "n").unwrap_or(username);
            let password = a.require("new-password", "P")?;
            let role = a.get("role", "r").unwrap_or("user");
            let user = db.create_user(CreateUserRequest {
                username: username.to_string(),
                display_name: display_name.to_string(),
                password: password.to_string(),
                role: role.to_string(),
            })?;
            println!("created user '{}' (id={})", user.username, user.id);
            Ok(())
        }

        // No admin sign-in: this is the way back in when the password is forgotten.
        // Access to the database file on this computer is the proof of ownership.
        ("user" | "users", "reset-password") => {
            let db = open_db(&a)?;
            let username = a
                .positional
                .get(2)
                .map(String::as_str)
                .or_else(|| a.get("user", "U"))
                .ok_or("usage: llmeter user reset-password <username>")?;
            let temp = db.issue_temporary_password_for(username, "cli", SOURCE_CLI)?;
            let hours = (temp.expires_at - crate::auth::now_ts() + 1800) / 3600;
            println!("Temporary password for '{username}': {}", temp.password);
            println!("It works for {hours} hours. Sign in with it and you will be asked to choose a new password.");
            println!("Browser sessions for this user were signed out; API keys keep working.");
            Ok(())
        }

        ("user" | "users", "delete") => {
            let db = open_db(&a)?;
            authenticate(&db, &a)?;
            let id = a.parse_id("id", "i")?;
            db.delete_user(id)?;
            println!("deleted user id={id} (their usage and request logs are kept)");
            Ok(())
        }

        // ── model ─────────────────────────────────────────────────────────────
        ("model" | "models", "list") => {
            let db = open_db(&a)?;
            authenticate(&db, &a)?;
            let models = db.list_models()?;
            let detail = a.flags.contains_key("detail");
            if detail {
                for m in &models {
                    println!("─── {} (id={}) ", m.name, m.id);
                    println!("  Format    : {}", m.format);
                    println!("  Status    : {}", m.status);
                    println!("  Size      : {}", format_bytes(m.size_bytes));
                    println!("  Path      : {}", m.path);
                    if let Some(ctx) = m.context_length_max {
                        println!("  Max Ctx   : {ctx}");
                    }
                    if let Some(t) = &m.model_type {
                        println!("  Type      : {t}");
                    }
                    if let Some(repo) = &m.hf_repo {
                        println!("  HF Repo   : {repo}");
                    }
                    println!();
                }
                if models.is_empty() {
                    println!("no models imported");
                }
            } else {
                println!("{:<6} {:<40} {:<8} {}", "ID", "Name", "Format", "Status");
                println!("{}", "─".repeat(62));
                for m in models {
                    println!("{:<6} {:<40} {:<8} {}", m.id, m.name, m.format, m.status);
                }
            }
            Ok(())
        }

        ("model" | "models", "import") => {
            let db = open_db(&a)?;
            authenticate(&db, &a)?;
            let path = a.require("path", "f")?;
            let model = db.import_model(path.to_string())?;
            println!("imported model '{}' (id={})", model.name, model.id);
            Ok(())
        }

        ("model" | "models", "download") => {
            let db = open_db(&a)?;
            let user = authenticate(&db, &a)?;
            let repos = &a.positional[2..];
            if repos.is_empty() {
                return Err("usage: llmeter model download <owner/repo>... [--file <version>] [--no-mmproj]".into());
            }
            if a.flags.get("no-mmproj").is_some_and(|value| value != "true") {
                return Err("put --no-mmproj after the repo names".into());
            }
            let mut failed = 0;
            for repo in repos {
                let body = serde_json::json!({ "repo": repo, "file": a.flags.get("file"), "no_mmproj": a.flags.contains_key("no-mmproj") });
                match call_server(&db, &user, "/web/admin/downloads", Some(body)) {
                    Ok(job) => println!("queued '{}' (download id={})", job["label"].as_str().unwrap_or(repo), job["id"]),
                    Err(err) => {
                        eprintln!("{repo}: {err}");
                        failed += 1;
                    }
                }
            }
            if failed > 0 {
                return Err(format!("{failed} of {} not added", repos.len()));
            }
            println!("follow the queue with `llmeter model downloads`");
            Ok(())
        }

        ("model" | "models", "downloads") => {
            let db = open_db(&a)?;
            let user = authenticate(&db, &a)?;
            let jobs = call_server(&db, &user, "/web/admin/downloads", None)?;
            println!("{:<6} {:<12} {:<22} {}", "ID", "Status", "Downloaded", "Model");
            println!("{}", "─".repeat(72));
            for job in jobs.as_array().into_iter().flatten() {
                let size = |key: &str| job[key].as_i64().map(format_bytes);
                let progress = [size("downloaded_bytes"), size("total_bytes")].into_iter().flatten().collect::<Vec<_>>().join(" / ");
                println!("{:<6} {:<12} {:<22} {}", job["id"].as_i64().unwrap_or_default(), job["status"].as_str().unwrap_or("—"), progress, job["label"].as_str().unwrap_or("—"));
                if let Some(error) = job["error"].as_str() {
                    println!("       {error}");
                }
            }
            Ok(())
        }

        ("model" | "models", "cancel-download") => {
            let db = open_db(&a)?;
            let user = authenticate(&db, &a)?;
            let id = a.parse_id("id", "i")?;
            call_server(&db, &user, "/web/admin/downloads/cancel", Some(serde_json::json!({ "id": id })))?;
            println!("cancelled download id={id}");
            Ok(())
        }

        ("model" | "models", "delete") => {
            let db = open_db(&a)?;
            authenticate(&db, &a)?;
            let id = a.parse_id("id", "i")?;
            db.delete_model(id)?;
            println!("deleted model id={id}");
            Ok(())
        }

        ("model" | "models", "load") => {
            let db = open_db(&a)?;
            let user = authenticate(&db, &a)?;
            let model_id = if let Some(name) = a.get("name", "n") {
                db.get_model_by_name(name)?
                    .ok_or_else(|| format!("no model found with name '{name}'"))?
                    .id
            } else {
                a.parse_id("id", "i")?
            };

            let context_length = a.flag_u32("ctx");
            let n_threads = a.flag_u32("threads");

            let temperature = a.flag_f32("temperature");
            let top_p = a.flag_f32("top-p");
            let top_k = a.flag_u32("top-k");
            let min_p = a.flag_f32("min-p");
            let repeat_penalty = a.flag_f32("repeat-penalty");
            let presence_penalty = a.flag_f32("presence-penalty");
            let max_tokens = a.flag_u32("max-tokens");
            let context_overflow = a.get("context-overflow", "o")
                .unwrap_or("truncate_middle")
                .to_string();
            let stop_strings: Vec<String> = a.get("stop", "S")
                .map(|v| v.split(',').map(|s| s.to_string()).filter(|s| !s.is_empty()).collect())
                .unwrap_or_default();
            let enable_embeddings = a.flags.contains_key("embeddings");
            let pooling = a.get("pooling", "P").map(str::to_string);
            let lifetime_secs = a.flag_u32("lifetime").map(|m| m * 60);
            let reasoning_effort = a.get("reasoning-effort", "re").map(str::to_string);
            if let Some(effort) = &reasoning_effort {
                crate::reasoning::validate(effort)?;
            }
            let flash_attention = a.get("flash-attn", "fa").map(str::to_string);
            let cache_type_k = a.get("cache-type-k", "ctk").map(str::to_string);
            let cache_type_v = a.get("cache-type-v", "ctv").map(str::to_string);
            let cache_reuse = a.flag_u32("cache-reuse");
            let draft_model_id = match a.get("draft", "md") {
                Some(name) => Some(match name.parse::<i64>() {
                    Ok(id) => id,
                    Err(_) => db.get_model_by_name(name)?
                        .ok_or_else(|| format!("no draft model found with name '{name}'"))?
                        .id,
                }),
                None => None,
            };
            let draft_max = a.flag_u32("draft-max");
            let cache_ttl_secs = a.flag_u32("cache-ttl").map(|m| m * 60);
            let cache_ram_mib = a.get("cache-ram", "cram").and_then(|v| v.parse::<i32>().ok());
            let kv_bits = a.flag_u32("kv-bits");
            let ssd_cache_gb = a.flag_u32("ssd-cache");
            let ple_on_ssd = a.flags.contains_key("ple-on-ssd");
            let parallel = a.flag_u32("parallel");
            let prompt_batch_size = a.flag_u32("prompt-batch");
            let load_mode = a.get("load-mode", "lm").map(str::to_string);
            let lazy_tensors = a.flags.contains_key("lazy-embeddings");
            let ctx_checkpoints = a.flag_u32("ctx-checkpoints");
            let sleep_idle_secs = a.flag_u32("sleep-idle").map(|m| m * 60);
            let draft_cache_type = a.get("draft-cache-type", "ctd").map(str::to_string);
            let n_gpu_layers = a.flag_u32("gpu-layers");
            let n_cpu_moe = a.flag_u32("cpu-moe");
            let kv_on_cpu = a.flags.contains_key("kv-on-cpu");
            let compact_percent = a.flag_u32("compact");
            let has_memory = kv_bits.is_some()
                || compact_percent.is_some()
                || ssd_cache_gb.is_some()
                || ple_on_ssd
                || parallel.is_some()
                || prompt_batch_size.is_some()
                || load_mode.is_some()
                || lazy_tensors
                || ctx_checkpoints.is_some()
                || sleep_idle_secs.is_some()
                || draft_cache_type.is_some()
                || n_gpu_layers.is_some()
                || n_cpu_moe.is_some()
                || kv_on_cpu;
            let has_acceleration = flash_attention.is_some()
                || cache_type_k.is_some()
                || cache_type_v.is_some()
                || cache_reuse.is_some()
                || draft_model_id.is_some()
                || cache_ttl_secs.is_some()
                || cache_ram_mib.is_some();

            let has_any_setting = temperature.is_some()
                || top_p.is_some()
                || top_k.is_some()
                || min_p.is_some()
                || repeat_penalty.is_some()
                || presence_penalty.is_some()
                || max_tokens.is_some()
                || a.flags.contains_key("context-overflow")
                || !stop_strings.is_empty()
                || enable_embeddings
                || pooling.is_some()
                || lifetime_secs.is_some()
                || reasoning_effort.is_some()
                || has_acceleration
                || has_memory;

            let load_settings = if has_any_setting {
                Some(ModelLoadSettings {
                    temperature: temperature.unwrap_or(0.8),
                    limit_response_length: max_tokens.is_some(),
                    max_tokens,
                    context_overflow,
                    stop_strings,
                    top_k,
                    repeat_penalty_enabled: repeat_penalty.is_some(),
                    repeat_penalty,
                    presence_penalty_enabled: presence_penalty.is_some(),
                    presence_penalty,
                    top_p_enabled: top_p.is_some(),
                    top_p,
                    min_p_enabled: min_p.is_some(),
                    min_p,
                    enable_embeddings,
                    pooling,
                    lifetime_secs,
                    reasoning_effort,
                    flash_attention,
                    // 0 turns prompt-prefix reuse off; omitted keeps the default of 256.
                    cache_reuse: Some(cache_reuse.unwrap_or(256)).filter(|n| *n > 0),
                    cache_type_k,
                    cache_type_v,
                    draft_model_id,
                    draft_max: draft_max.or(draft_model_id.map(|_| 16)),
                    cache_ttl_secs,
                    cache_ram_mib,
                    kv_bits,
                    ssd_cache_gb,
                    ple_on_ssd,
                    prompt_batch_size,
                    load_mode,
                    lazy_tensors,
                    ctx_checkpoints,
                    sleep_idle_secs,
                    draft_cache_type,
                    n_gpu_layers,
                    n_cpu_moe,
                    kv_on_cpu,
                    compact_percent,
                    parallel,
                })
            } else {
                None
            };

            let settings = db.get_settings()?;
            let port = settings.port;

            with_temp_key(&db, &user, |secret| {
                let body = serde_json::json!({
                    "model_id": model_id,
                    "context_length": context_length,
                    "n_threads": n_threads,
                    "load_settings": load_settings,
                });
                let secret = secret.to_string();
                make_runtime()?.block_on(async move {
                    let client = reqwest::Client::new();
                    let resp = client
                        .post(format!("http://127.0.0.1:{port}/web/admin/models/load"))
                        .header("Authorization", format!("Bearer {secret}"))
                        .json(&body)
                        .send()
                        .await
                        .map_err(|e| format!("cannot reach server — is it running? ({e})"))?;
                    let status = resp.status();
                    let text = resp.text().await.unwrap_or_default();
                    if !status.is_success() {
                        return Err(format!("server error {status}: {text}"));
                    }
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
                        if let Some(models) = v["loaded_models"].as_array() {
                            for m in models {
                                if m["loaded"].as_bool().unwrap_or(false) {
                                    println!(
                                        "loaded  {}  (id={})  port={}  ctx={}",
                                        m["model_name"].as_str().unwrap_or("?"),
                                        m["model_id"].as_i64().unwrap_or(0),
                                        m["port"].as_i64().unwrap_or(0),
                                        m["context_length"]
                                            .as_i64()
                                            .map(|n| n.to_string())
                                            .unwrap_or_else(|| "default".into()),
                                    );
                                }
                            }
                        }
                    } else {
                        println!("model loaded");
                    }
                    Ok(())
                })
            })
        }

        ("model" | "models", "unload") => {
            let db = open_db(&a)?;
            let user = authenticate(&db, &a)?;
            let model_name = a.get("name", "n").map(str::to_string);

            let settings = db.get_settings()?;
            let port = settings.port;

            let display_name = model_name.clone().unwrap_or_else(|| "all models".into());
            with_temp_key(&db, &user, |secret| {
                let body = serde_json::json!({ "model_name": model_name });
                let secret = secret.to_string();
                make_runtime()?.block_on(async move {
                    let client = reqwest::Client::new();
                    let resp = client
                        .post(format!("http://127.0.0.1:{port}/web/admin/models/eject"))
                        .header("Authorization", format!("Bearer {secret}"))
                        .json(&body)
                        .send()
                        .await
                        .map_err(|e| format!("cannot reach server — is it running? ({e})"))?;
                    let status = resp.status();
                    let text = resp.text().await.unwrap_or_default();
                    if !status.is_success() {
                        return Err(format!("server error {status}: {text}"));
                    }
                    Ok(())
                })
            })?;
            println!("unloaded {display_name}");
            Ok(())
        }

        ("model" | "models", "status") => {
            let db = open_db(&a)?;
            let user = authenticate(&db, &a)?;
            let detail = a.flags.contains_key("detail");

            let settings = db.get_settings()?;
            let port = settings.port;

            with_temp_key(&db, &user, |secret| {
                let secret = secret.to_string();
                make_runtime()?.block_on(async move {
                    let client = reqwest::Client::new();
                    let resp = client
                        .get(format!("http://127.0.0.1:{port}/web/server"))
                        .header("Authorization", format!("Bearer {secret}"))
                        .send()
                        .await
                        .map_err(|e| format!("cannot reach server — is it running? ({e})"))?;
                    let status = resp.status();
                    let text = resp.text().await.unwrap_or_default();
                    if !status.is_success() {
                        return Err(format!("server error {status}: {text}"));
                    }
                    let v: serde_json::Value =
                        serde_json::from_str(&text).map_err(|e| format!("parse error: {e}"))?;
                    let loaded = v["loaded_models"].as_array();
                    let models = loaded.map(|v| v.as_slice()).unwrap_or(&[]);
                    let active: Vec<&serde_json::Value> = models
                        .iter()
                        .filter(|m| m["loaded"].as_bool().unwrap_or(false))
                        .collect();
                    if active.is_empty() {
                        println!("no models loaded");
                    } else if detail {
                        for m in &active {
                            let name = m["model_name"].as_str().unwrap_or("?");
                            let model_id = m["model_id"].as_i64().unwrap_or(0);
                            println!("─── {} (id={}) ", name, model_id);
                            println!(
                                "  Port        : {}",
                                m["port"].as_i64().unwrap_or(0)
                            );
                            let ctx = m["context_length"]
                                .as_i64()
                                .map(|n| n.to_string())
                                .unwrap_or_else(|| "default".into());
                            println!("  Context     : {ctx}");
                            if let Some(t) = m["n_threads"].as_i64() {
                                println!("  Threads     : {t}");
                            }
                            let state = if m["loading"].as_bool().unwrap_or(false) {
                                "loading"
                            } else if m["busy"].as_bool().unwrap_or(false) {
                                "busy"
                            } else {
                                "idle"
                            };
                            println!("  State       : {state}");
                            if let Some(mt) = m["model_type"].as_str() {
                                println!("  Model Type  : {mt}");
                            }
                            if let Some(s) = m.get("load_settings") {
                                if !s.is_null() {
                                    println!(
                                        "  Temperature : {}",
                                        s["temperature"].as_f64().unwrap_or(0.8)
                                    );
                                    if s["top_p_enabled"].as_bool().unwrap_or(false) {
                                        println!(
                                            "  Top-P       : {}",
                                            s["top_p"].as_f64().map(|v| v.to_string()).unwrap_or_else(|| "—".into())
                                        );
                                    }
                                    if let Some(tk) = s["top_k"].as_i64() {
                                        println!("  Top-K       : {tk}");
                                    }
                                    if s["min_p_enabled"].as_bool().unwrap_or(false) {
                                        println!(
                                            "  Min-P       : {}",
                                            s["min_p"].as_f64().map(|v| v.to_string()).unwrap_or_else(|| "—".into())
                                        );
                                    }
                                    if s["repeat_penalty_enabled"].as_bool().unwrap_or(false) {
                                        println!(
                                            "  Repeat Pen  : {}",
                                            s["repeat_penalty"].as_f64().map(|v| v.to_string()).unwrap_or_else(|| "—".into())
                                        );
                                    }
                                    if s["presence_penalty_enabled"].as_bool().unwrap_or(false) {
                                        println!(
                                            "  Presence Pen: {}",
                                            s["presence_penalty"].as_f64().map(|v| v.to_string()).unwrap_or_else(|| "—".into())
                                        );
                                    }
                                    if s["limit_response_length"].as_bool().unwrap_or(false) {
                                        println!(
                                            "  Max Tokens  : {}",
                                            s["max_tokens"].as_i64().map(|n| n.to_string()).unwrap_or_else(|| "—".into())
                                        );
                                    }
                                    println!(
                                        "  Ctx Overflow: {}",
                                        s["context_overflow"].as_str().unwrap_or("truncate_middle")
                                    );
                                    if s["enable_embeddings"].as_bool().unwrap_or(false) {
                                        println!("  Embeddings  : yes");
                                        if let Some(p) = s["pooling"].as_str() {
                                            println!("  Pooling     : {p}");
                                        }
                                    }
                                    if let Some(effort) = s["reasoning_effort"].as_str() {
                                        println!("  Reasoning   : {effort}");
                                    }
                                    if let Some(secs) = s["lifetime_secs"].as_i64() {
                                        println!("  Lifetime    : {} min", secs / 60);
                                    }
                                    if let Some(stops) = s["stop_strings"].as_array() {
                                        if !stops.is_empty() {
                                            let list: Vec<&str> = stops
                                                .iter()
                                                .filter_map(|v| v.as_str())
                                                .collect();
                                            println!("  Stop        : {}", list.join(", "));
                                        }
                                    }
                                }
                            }
                            println!();
                        }
                    } else {
                        println!("{:<6} {:<40} {:<8} {}", "ModelID", "Name", "Port", "Ctx");
                        println!("{}", "─".repeat(62));
                        for m in &active {
                            let ctx = m["context_length"]
                                .as_i64()
                                .map(|n| n.to_string())
                                .unwrap_or_else(|| "default".into());
                            println!(
                                "{:<6} {:<40} {:<8} {}",
                                m["model_id"].as_i64().unwrap_or(0),
                                m["model_name"].as_str().unwrap_or("?"),
                                m["port"].as_i64().unwrap_or(0),
                                ctx,
                            );
                        }
                    }
                    Ok(())
                })
            })
        }

        // ── key ──────────────────────────────────────────────────────────────
        ("key" | "keys", "list") => {
            let db = open_db(&a)?;
            authenticate(&db, &a)?;
            let user_id = if let Some(name) = a.get("username", "U") {
                let users = db.list_users()?;
                let found = users
                    .into_iter()
                    .find(|u| u.username.eq_ignore_ascii_case(name))
                    .ok_or_else(|| format!("no user found with username '{name}'"))?;
                Some(found.id)
            } else {
                a.get("user-id", "i").and_then(|v| v.parse::<i64>().ok())
            };
            let keys = db.list_api_keys(user_id)?;
            println!(
                "{:<6} {:<14} {:<25} {:<20} {}",
                "ID", "Prefix", "User", "Label", "Enabled"
            );
            println!("{}", "─".repeat(72));
            for k in keys {
                println!(
                    "{:<6} {:<14} {:<25} {:<20} {}",
                    k.id,
                    k.key_prefix,
                    k.username.as_deref().unwrap_or("—"),
                    k.label,
                    if k.enabled { "yes" } else { "no" }
                );
            }
            Ok(())
        }

        ("key" | "keys", "create") => {
            let db = open_db(&a)?;
            authenticate(&db, &a)?;
            let user_id = a.parse_id("user-id", "i")?;
            let label = a.require("label", "l")?;
            let created = db.create_api_key(user_id, label.to_string())?;
            println!("created API key for user id={user_id}");
            println!("  label  : {}", created.record.label);
            println!("  prefix : {}", created.record.key_prefix);
            println!("  key    : {}", created.secret);
            println!("  (save this key — it will not be shown again)");
            Ok(())
        }

        ("key" | "keys", "delete") => {
            let db = open_db(&a)?;
            authenticate(&db, &a)?;
            let id = a.parse_id("id", "i")?;
            db.delete_api_key(id)?;
            println!("deleted API key id={id}");
            Ok(())
        }

        // ── backup ───────────────────────────────────────────────────────────
        ("backup", "create") => {
            let db = open_db(&a)?;
            authenticate(&db, &a)?;
            let dir = match a.positional.get(2) {
                Some(dir) => std::path::absolute(dir).map_err(|err| err.to_string())?,
                None => crate::backup::default_dir(&db),
            };
            let saved = crate::backup::create(&db, &dir)?;
            println!("saved {} ({})", saved.path, format_bytes(saved.size_bytes));
            Ok(())
        }

        ("backup", "restore") => {
            let db = open_db(&a)?;
            // A new installation has nobody to sign in as, and nothing to protect.
            if !db.needs_setup()? {
                authenticate(&db, &a)?;
            }
            if read_pid(&pid_file_path(&resolve_db_path(&a))).is_some_and(process_running) {
                return Err("the server is running; stop it with `llmeter server stop` first".into());
            }
            let file = a.positional.get(2).ok_or("usage: llmeter backup restore <file>")?;
            let replaced = crate::backup::restore(&db, Path::new(file))?;
            println!("restored {file}");
            println!("the data it replaced was saved to {}", replaced.path);
            Ok(())
        }

        _ => {
            eprintln!("unknown command: {group} {sub}");
            eprintln!("run `llmeter --help` for usage");
            Err("unknown command".into())
        }
    }
}

fn print_help() {
    println!("LLMeter Admin CLI\n");
    println!("USAGE");
    println!("  llmeter <command> [options]\n");
    println!("GLOBAL OPTIONS");
    println!("  -u, --username <name>        Admin username  (or LLMETER_USERNAME)");
    println!("  -p, --password <pass>        Admin password  (or LLMETER_PASSWORD)");
    println!("      --db      <path>         Override DB path (or LLMETER_DB)\n");
    println!("SERVER COMMANDS");
    println!("  server start                 Start the HTTP API server in the background");
    println!("    --host <ip>                  Bind address (default: 127.0.0.1)");
    println!("    --port <n>                   Port number  (default: from settings)");
    println!("    --allow-remote               Allow non-localhost bind addresses");
    println!("  server stop                  Stop the background server");
    println!("  server status                Show server running state and address\n");
    println!("USER COMMANDS");
    println!("  user list                    List all users");
    println!("  user usage [<name>]          Tokens and cost today and this month, with limits");
    println!("  user create                  Create a new user");
    println!("    --new-username <u>           Username (required)");
    println!("    --new-password <p>           Password (required)");
    println!("    --display-name <n>           Display name (optional)");
    println!("    --role         <r>           Role: user | admin  (default: user)");
    println!("  user delete --id <id>        Delete a user");
    println!("  user reset-password <name>   Forgotten password: print a one-time temporary password");
    println!("                               (no admin sign-in needed; run it on the LLMeter computer)\n");
    println!("MODEL COMMANDS");
    println!("  model list                   List imported models");
    println!("    --detail                     Show size, path, max context, type, and HF repo");
    println!("  model import --path <p>      Import a GGUF model file");
    println!("  model download <repo>...     Add Hugging Face models to the download queue of the running server");
    println!("    --file <version>             Version to download, e.g. Q4_K_M, when a repo has several");
    println!("    --no-mmproj                  Leave out the vision projector");
    println!("  model downloads              Show the download queue");
    println!("  model cancel-download --id <id>  Stop a download, or take it out of the queue");
    println!("  model delete --id <id>       Remove a model record");
    println!("  model load                   Load a model into the running server");
    println!("    --name <n>                   Model name (use instead of --id)");
    println!("    --id   <id>                  Model ID");
    println!("    --ctx <n>                    Context window size (tokens), GGUF and MLX");
    println!("    --compact <percent>          Summarize older messages when a chat fills this much of the context (30-90)");
    println!("    --threads <n>                CPU threads to use");
    println!("    --temperature <f>            Sampling temperature       (e.g. 0.8)");
    println!("    --top-p <f>                  Top-p nucleus sampling     (e.g. 0.95)");
    println!("    --top-k <n>                  Top-k sampling             (e.g. 40)");
    println!("    --min-p <f>                  Min-p sampling             (e.g. 0.05)");
    println!("    --repeat-penalty <f>         Repetition penalty         (e.g. 1.1)");
    println!("    --presence-penalty <f>       Presence penalty           (e.g. 0.0)");
    println!("    --max-tokens <n>             Max response tokens");
    println!("    --context-overflow <s>       Accepted for old scripts; has no effect (use --compact)");
    println!("    --stop <s>                   Comma-separated stop strings");
    println!("    --embeddings                 Enable embeddings mode (/v1/embeddings)");
    println!("    --pooling <s>                Pooling: none | mean | cls | last | rank");
    println!("    --lifetime <n>               Auto-eject after <n> minutes of inactivity");
    println!("    --reasoning-effort <s>       Default thinking effort: none | minimal | low | medium | high | xhigh | max");
    println!("    --flash-attn <s>             Flash attention: auto | on | off");
    println!("    --cache-reuse <n>            Min chunk to reuse a cached prompt prefix (0 = off, default 256)");
    println!("    --cache-type-k <t>           KV cache type for K: f16 | q8_0 | q5_1 | q5_0 | q4_1 | q4_0");
    println!("    --cache-type-v <t>           KV cache type for V (quantized V needs flash attention)");
    println!("    --draft <name|id>            Draft model for speculative decoding (smaller GGUF, same family)");
    println!("    --draft-max <n>              Max draft tokens per step (default 16)");
    println!("    --cache-ttl <n>              Clear the KV cache after <n> idle minutes");
    println!("    --cache-ram <MiB>            Prompt-cache limit, GGUF and MLX (0 = off, -1 = no limit)");
    println!("    --prompt-batch <n>           GGUF: prompt tokens processed at once; smaller uses less memory");
    println!("    --kv-bits <n>                MLX: compress the KV cache to 8, 6, 4, 3 or 2 bits");
    println!("    --ssd-cache <GB>             MLX: disk space for finished prompts (default 20)");
    println!("    --ple-on-ssd                 MLX: read Qwen4's n-gram table from disk");
    println!("    --parallel <n>               Requests answered at once, batched together (1-16)");
    println!("    --sleep-idle <n>             GGUF: free the model's memory after <n> idle minutes; next request reloads it");
    println!("    --ctx-checkpoints <n>        GGUF: saved states for sliding-window and hybrid models (default 32)");
    println!("    --load-mode <s>              GGUF: mmap | none | mlock");
    println!("    --lazy-embeddings            GGUF: read per-layer embeddings from disk on demand");
    println!("    --draft-cache-type <t>       GGUF: KV cache type of the draft model");
    println!("    --gpu-layers <n>             GGUF: layers on the GPU (default: as many as fit)");
    println!("    --cpu-moe <n>                GGUF: keep the MoE experts of the first <n> layers in system RAM");
    println!("    --kv-on-cpu                  GGUF: keep the KV cache in system RAM");
    println!("  model unload [--name <n>]    Unload a named model (omit to unload all)");
    println!("  model status                 Show currently loaded models");
    println!("    --detail                     Show inference settings for each loaded model\n");
    println!("API KEY COMMANDS");
    println!("  key list                     List API keys");
    println!("    --user-id  <id>              Filter by user ID");
    println!("    --username <u>               Filter by username (case-insensitive)");
    println!("  key create                   Create an API key");
    println!("    --user-id <id>               Target user id (required)");
    println!("    --label   <l>                Key label     (required)");
    println!("  key delete --id <id>         Delete an API key\n");
    println!("BACKUP COMMANDS");
    println!("  backup create [<folder>]     Save accounts, keys, usage, logs, settings and chats in one file");
    println!("                               (default folder: backups, next to the database)");
    println!("  backup restore <file>        Replace all data with a backup (quit the app and stop the server first)");
}
