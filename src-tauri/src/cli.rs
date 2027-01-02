use crate::db::{Db, SOURCE_CLI};
use crate::model_runtime::ModelRuntime;
use crate::server::ServerManager;
use crate::server_link;
use crate::types::{
    CreateUserRequest, LimitValues, LoginRequest, ModelLoadSettings, ModelRecord, SaveSettingsRequest, SetModelPriceRequest,
    SetUsageLimitRequest, UpdateUserRequest, UserAccount, ANONYMOUS_USER, DEFAULT_MAX_QUEUE_LENGTH, DEFAULT_QUEUE_TIMEOUT_SECS, EVERY_USER,
};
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

// ── arg parser ────────────────────────────────────────────────────────────────

/// Whether `arg` starts an option. `-1` and `-0.5` are values.
fn is_flag(arg: &str) -> bool {
    arg.starts_with('-') && !arg[1..].starts_with(|c: char| c.is_ascii_digit() || c == '.')
}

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
                if i + 1 < raw.len() && !is_flag(&raw[i + 1]) {
                    flags.insert(key.to_string(), raw[i + 1].clone());
                    i += 2;
                } else {
                    flags.insert(key.to_string(), "true".into());
                    i += 1;
                }
            } else if arg.starts_with('-') && arg.len() == 2 {
                let key = arg[1..].to_string();
                if i + 1 < raw.len() && !is_flag(&raw[i + 1]) {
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

    /// Like `get`, but an option without a value is an error. `none` and an empty value clear the setting.
    fn change(&self, long: &str) -> Result<Option<Option<String>>, String> {
        match self.flags.get(long).map(|value| value.trim()) {
            None => Ok(None),
            Some("true") => Err(format!("--{long} needs a value")),
            Some("" | "none") => Ok(Some(None)),
            Some(value) => Ok(Some(Some(value.to_string()))),
        }
    }

    fn change_number<T: std::str::FromStr>(&self, long: &str) -> Result<Option<Option<T>>, String> {
        match self.change(long)? {
            Some(Some(value)) => value.parse().map(|n| Some(Some(n))).map_err(|_| format!("--{long} must be a number, or none")),
            cleared => Ok(cleared.map(|_| None)),
        }
    }

    fn yes_no(&self, long: &str) -> Result<Option<bool>, String> {
        match self.flags.get(long).map(String::as_str) {
            None => Ok(None),
            Some("yes") => Ok(Some(true)),
            Some("no") => Ok(Some(false)),
            Some(_) => Err(format!("--{long} must be yes or no")),
        }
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

pub(crate) fn process_running(pid: u32) -> bool {
    if cfg!(windows) {
        return runs_this_program(pid);
    }
    // kill -0 checks existence without sending a signal
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Whether `pid` is a process of this same program. Windows soon gives a used id to another
/// program, and `server stop` ends the process by force there, so an old PID file must not match.
fn runs_this_program(pid: u32) -> bool {
    let pid = sysinfo::Pid::from_u32(pid);
    let mut system = sysinfo::System::new();
    system.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]), true);
    let own = std::env::current_exe().unwrap_or_default();
    system
        .process(pid)
        .is_some_and(|process| own.file_name().is_some_and(|name| process.name().eq_ignore_ascii_case(name)))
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

/// Where the running server listens. The settings may have changed since it started.
fn server_url(db: &Db) -> Result<String, String> {
    match server_link::running(db.data_dir()).and_then(|server| server.info) {
        Some(info) => Ok(info.url),
        None => Ok(format!("http://127.0.0.1:{}", db.get_settings()?.port)),
    }
}

/// Calls the running server as `user`: a POST with a body, else a GET.
fn call_server(db: &Db, user: &UserAccount, path: &str, body: Option<serde_json::Value>) -> Result<serde_json::Value, String> {
    let server = server_url(db)?;
    let mut answer = serde_json::Value::Null;
    with_temp_key(db, user, |secret| {
        answer = make_runtime()?.block_on(async {
            let client = reqwest::Client::new();
            let url = format!("{server}{path}");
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

fn find_user(db: &Db, name: &str) -> Result<UserAccount, String> {
    db.list_users()?
        .into_iter()
        .find(|u| !u.deleted && u.username.eq_ignore_ascii_case(name))
        .ok_or_else(|| format!("no user found with username '{name}'"))
}

/// The model of `--name` or `--id`.
fn find_model(db: &Db, a: &Args) -> Result<ModelRecord, String> {
    match a.get("name", "n") {
        Some(name) => db.get_model_by_name(name)?.ok_or_else(|| format!("no model found with name '{name}'")),
        None => {
            let id = a.parse_id("id", "i")?;
            db.get_model_by_id(id)?.ok_or_else(|| format!("no model found with id {id}"))
        }
    }
}

/// Unix times as local date and time. SQLite knows the time zone; std does not.
fn local_times(times: impl Iterator<Item = i64>) -> Result<Vec<String>, String> {
    let clock = rusqlite::Connection::open_in_memory().map_err(|err| err.to_string())?;
    times
        .map(|ts| clock.query_row("SELECT strftime('%Y-%m-%d %H:%M:%S', ?1, 'unixepoch', 'localtime')", [ts], |row| row.get(0)))
        .collect::<Result<_, _>>()
        .map_err(|err| err.to_string())
}

fn or_dash<T: ToString>(value: Option<T>) -> String {
    value.map_or_else(|| "—".into(), |value| value.to_string())
}

fn dollars(value: f64) -> String {
    format!("${value:.4}")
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
    let server = ServerManager::new();
    // Lifetime auto-eject and cache TTL apply to the headless server too.
    runtime.start_auto_eject_loop();

    let status = server
        .ensure_service(db.clone(), runtime.clone(), session_store_dir)
        .await
        .inspect_err(|err| tracing::error!("cannot start the server: {err}"))?;
    server.start_api();
    crate::start_environment_check(db, runtime.clone());

    // Tells `server start` that the server is up, and `server stop` where to find it.
    server_link::announce(parent, &status, false);

    // Block until SIGTERM (what `server stop` sends), Ctrl-C or `/web/admin/server/stop`. Plain SIGTERM would kill this
    // process outright and leave the llama-server / oMLX children running, holding their RAM.
    tokio::select! {
        signal = wait_for_shutdown_signal() => signal?,
        // Leaves a moment to send the answer to the request that stopped it.
        () = server.stopped() => tokio::time::sleep(std::time::Duration::from_millis(500)).await,
    }
    server.stop();
    runtime.shutdown_all().await;
    server_link::withdraw(parent);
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

/// Ends a server process of this program and waits until it is gone.
pub(crate) fn stop_process(pid: u32) -> Result<(), String> {
    // Windows cannot ask a process without a window to quit, so /F ends it by force and
    // /T ends its model processes too.
    let (program, options): (_, &[&str]) =
        if cfg!(windows) { ("taskkill", &["/F", "/T", "/PID"]) } else { ("kill", &[]) };
    std::process::Command::new(program)
        .args(options)
        .arg(pid.to_string())
        .stdout(Stdio::null())
        .status()
        .map_err(|e| format!("failed to run {program}: {e}"))?;

    // The daemon stops its model processes before exiting, which can take a moment.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while process_running(pid) {
        if std::time::Instant::now() > deadline {
            return Err(format!("server (pid={pid}) did not exit within 15s; check it with `server status`"));
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Ok(())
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

            if let Some(server) = server_link::running(db.data_dir()) {
                let settings = db.get_settings()?;
                println!(
                    "server already running (pid={}) → {}",
                    server.pid,
                    crate::tls::base_url(&settings.host, settings.port)
                );
                if server.info.is_some_and(|info| info.app) {
                    println!("it was started in the LLMeter app and stops when the app quits");
                }
                return Ok(());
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
                    inference_defaults: s.inference_defaults,
                    max_concurrency: s.max_concurrency,
                    max_queue_length: s.max_queue_length,
                    queue_timeout_secs: s.queue_timeout_secs,
                })?;
            }

            // The background process has no terminal to report a taken port to, so check here.
            let settings = db.get_settings()?;
            let addr = format!("{}:{}", settings.host, settings.port);
            std::net::TcpListener::bind(&addr)
                .map_err(|e| format!("cannot listen on {addr}: {e}; is another program using this port?"))?;

            let exe = std::env::current_exe()
                .map_err(|e| format!("cannot locate current executable: {e}"))?;

            let mut cmd = std::process::Command::new(&exe);
            cmd.arg("--daemon-worker")
                .arg("--db")
                .arg(&db_path)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            // CREATE_NO_WINDOW: in this terminal's console, closing it or Ctrl-C would end the server.
            #[cfg(windows)]
            std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000);

            let mut child = cmd
                .spawn()
                .map_err(|e| format!("failed to spawn daemon: {e}"))?;

            let pid = child.id();
            // The daemon writes its PID once it accepts connections; after that it runs independently.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while server_link::read_pid(db.data_dir()) != Some(pid) {
                let exited = child.try_wait().map_err(|e| e.to_string())?.is_some();
                if exited || std::time::Instant::now() > deadline {
                    let _ = child.kill();
                    return Err(format!("the server did not start; see the log in {}", db_path.with_file_name("logs").display()));
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }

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
            let user = authenticate(&db, &a)?;

            let pid = server_link::read_pid(db.data_dir()).ok_or("server is not running (no PID file found)")?;
            let Some(server) = server_link::running(db.data_dir()) else {
                let _ = std::fs::remove_file(server_link::pid_path(db.data_dir()));
                return Err(format!("no process found with pid={pid}"));
            };
            // Ending the process would close the app with it.
            if server.info.is_some_and(|info| info.app) {
                call_server(&db, &user, "/web/admin/server/stop", Some(serde_json::json!({})))?;
                println!("server stopped; the LLMeter app stays open");
                return Ok(());
            }
            stop_process(pid)?;
            let _ = std::fs::remove_file(server_link::pid_path(db.data_dir()));
            println!("server stopped (pid={pid})");
            Ok(())
        }

        ("server", "status") => {
            let db = open_db(&a)?;
            authenticate(&db, &a)?;
            let settings = db.get_settings()?;

            match server_link::read_pid(db.data_dir()) {
                Some(pid) if process_running(pid) => {
                    println!(
                        "running  pid={pid}  {}",
                        crate::tls::base_url(&settings.host, settings.port)
                    );
                }
                Some(pid) => {
                    let _ = std::fs::remove_file(server_link::pid_path(db.data_dir()));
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

        ("user" | "users", "update") => {
            let db = open_db(&a)?;
            authenticate(&db, &a)?;
            let name = a.positional.get(2).ok_or("usage: llmeter user update <username> [options]")?;
            let user = find_user(&db, name)?;
            let (username, display_name, role, password) = (a.change("new-username")?, a.change("display-name")?, a.change("role")?, a.change("new-password")?);
            let enabled = a.yes_no("enabled")?;
            if username.is_none() && display_name.is_none() && role.is_none() && password.is_none() && enabled.is_none() {
                return Err("nothing to change; use --new-username, --display-name, --role, --enabled or --new-password".into());
            }
            let updated = db.update_user(UpdateUserRequest {
                id: user.id,
                username: username.flatten().unwrap_or(user.username),
                display_name: display_name.flatten().unwrap_or(user.display_name),
                role: role.flatten().unwrap_or(user.role),
                enabled: enabled.unwrap_or(user.enabled),
                password: password.flatten(),
            })?;
            println!(
                "updated user '{}' (id={}): display name '{}', role {}, {}",
                updated.username,
                updated.id,
                updated.display_name,
                updated.role,
                if updated.enabled { "enabled" } else { "disabled" }
            );
            Ok(())
        }

        ("user" | "users", "events") => {
            let db = open_db(&a)?;
            authenticate(&db, &a)?;
            let events = db.list_auth_events(500)?;
            println!("{:<20} {:<20} {:<28} {:<20} {}", "Time", "User", "Event", "By", "Source");
            println!("{}", "─".repeat(100));
            for (event, time) in events.iter().zip(local_times(events.iter().map(|e| e.created_at))?) {
                println!("{time:<20} {:<20} {:<28} {:<20} {}", event.username, event.event, or_dash(event.actor.as_ref()), event.source);
            }
            Ok(())
        }

        // Only for the account that signs in, as in Profile.
        ("user" | "users", "recovery-codes") => {
            let db = open_db(&a)?;
            let user = authenticate(&db, &a)?;
            if a.flags.contains_key("generate") {
                println!("New recovery codes for '{}'. Older codes no longer work. Each code works once:", user.username);
                for code in db.generate_recovery_codes(user.id, SOURCE_CLI)? {
                    println!("  {code}");
                }
                println!("  (save these codes — they will not be shown again)");
            } else {
                let status = db.recovery_code_status(user.id)?;
                println!("{} of {} recovery codes left for '{}'", status.remaining, status.total, user.username);
            }
            Ok(())
        }

        // ── model ─────────────────────────────────────────────────────────────
        ("model" | "models", "list") => {
            let db = open_db(&a)?;
            authenticate(&db, &a)?;
            let mut models = db.list_models()?;
            models.iter_mut().for_each(crate::model_info::describe_files);
            let thinking = |m: &ModelRecord| m.reasoning.as_ref().map_or("-".to_string(), |r| r.to_string());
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
                    println!("  Thinking  : {}", thinking(m));
                    if let Some(repo) = &m.hf_repo {
                        println!("  HF Repo   : {repo}");
                    }
                    println!();
                }
                if models.is_empty() {
                    println!("no models imported");
                }
            } else {
                println!("{:<6} {:<40} {:<8} {:<8} {}", "ID", "Name", "Format", "Status", "Thinking");
                println!("{}", "─".repeat(100));
                for m in models {
                    println!("{:<6} {:<40} {:<8} {:<8} {}", m.id, m.name, m.format, m.status, thinking(&m));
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
            println!("deleted model id={id} and the files LLMeter stored for it");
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
                    // 0 turns compacting off; omitted keeps the default.
                    compact_percent: Some(compact_percent.unwrap_or(crate::compact::DEFAULT_PERCENT)).filter(|n| *n > 0),
                    parallel,
                })
            } else {
                None
            };

            let server = server_url(&db)?;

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
                        .post(format!("{server}/web/admin/models/load"))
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

            let server = server_url(&db)?;

            let display_name = model_name.clone().unwrap_or_else(|| "all models".into());
            with_temp_key(&db, &user, |secret| {
                let body = serde_json::json!({ "model_name": model_name });
                let secret = secret.to_string();
                make_runtime()?.block_on(async move {
                    let client = reqwest::Client::new();
                    let resp = client
                        .post(format!("{server}/web/admin/models/eject"))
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

            let server = server_url(&db)?;

            with_temp_key(&db, &user, |secret| {
                let secret = secret.to_string();
                make_runtime()?.block_on(async move {
                    let client = reqwest::Client::new();
                    let resp = client
                        .get(format!("{server}/web/server"))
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

        ("model" | "models", "scan") => {
            let db = open_db(&a)?;
            authenticate(&db, &a)?;
            let before = db.list_models()?.len();
            db.scan_model_store()?;
            println!("scanned {}: {} models (before: {before})", db.model_store_dir().display(), db.list_models()?.len());
            Ok(())
        }

        ("model" | "models", "set-mmproj") => {
            let db = open_db(&a)?;
            authenticate(&db, &a)?;
            let model = find_model(&db, &a)?;
            let path = match a.change("path")?.ok_or("missing required flag --path (use --path none to remove it)")? {
                Some(path) => {
                    let path = std::path::absolute(path).map_err(|err| err.to_string())?;
                    if !path.is_file() {
                        return Err(format!("mmproj file not found: {}", path.display()));
                    }
                    Some(path.to_string_lossy().into_owned())
                }
                None => None,
            };
            let model = db.set_mmproj_path(model.id, path)?;
            println!("vision projector of '{}': {}", model.name, model.mmproj_path.as_deref().unwrap_or("none"));
            Ok(())
        }

        ("model" | "models", "refresh-type") => {
            let db = open_db(&a)?;
            authenticate(&db, &a)?;
            let model = find_model(&db, &a)?;
            let repo = model.hf_repo.as_deref().ok_or("this model has no Hugging Face repo recorded")?;
            let model_type = make_runtime()?
                .block_on(crate::fetch_hf_pipeline_tag(&reqwest::Client::new(), repo))
                .ok_or_else(|| format!("Hugging Face gave no type for {repo}; the saved one is unchanged"))?;
            db.update_model_type(model.id, Some(model_type.clone()))?;
            println!("type of '{}': {model_type}", model.name);
            Ok(())
        }

        ("model" | "models", "logs") => {
            let db = open_db(&a)?;
            let user = authenticate(&db, &a)?;
            if a.flags.contains_key("clear") {
                call_server(&db, &user, "/web/admin/models/logs/clear", Some(serde_json::json!({})))?;
                println!("cleared the runtime logs");
                return Ok(());
            }
            let answer = call_server(&db, &user, "/web/admin/models/logs", None)?;
            for line in answer["lines"].as_array().into_iter().flatten() {
                println!("{}", line.as_str().unwrap_or_default());
            }
            Ok(())
        }

        // ── queue ────────────────────────────────────────────────────────────
        ("queue", "" | "list") => {
            let db = open_db(&a)?;
            let user = authenticate(&db, &a)?;
            let queue = call_server(&db, &user, "/web/queue?scope=all", None)?;
            let queue: crate::types::QueueSnapshot = serde_json::from_value(queue).map_err(|e| format!("parse error: {e}"))?;
            if queue.tasks.is_empty() {
                println!("no requests running or waiting");
                return Ok(());
            }
            for m in &queue.models {
                println!("{}: {} running, {} waiting, {} at once", m.model, m.running, m.queued, m.slots);
            }
            println!("\n{:<8} {:<9} {:<9} {:<20} {:<26} {}", "State", "Position", "Seconds", "User", "Endpoint", "Model");
            println!("{}", "─".repeat(100));
            for t in &queue.tasks {
                println!(
                    "{:<8} {:<9} {:<9} {:<20} {:<26} {}",
                    t.state,
                    or_dash(t.position),
                    queue.now - t.started_at.unwrap_or(t.enqueued_at),
                    t.username.as_deref().unwrap_or("(anonymous)"),
                    t.endpoint,
                    t.model
                );
            }
            Ok(())
        }

        // ── usage and logs ───────────────────────────────────────────────────
        ("usage", "" | "show") => {
            let db = open_db(&a)?;
            let admin = authenticate(&db, &a)?;
            let days: Option<i64> = a.change_number("days")?.flatten();
            if days.is_some_and(|n| !(1..=36_500).contains(&n)) {
                return Err("--days must be between 1 and 36500".into());
            }
            let user_id = a.change("user")?.flatten().map(|name| find_user(&db, &name)).transpose()?.map(|u| u.id);
            let model = a.change("model")?.flatten();
            let start = days.map(|n| crate::auth::now_ts() - n * 86_400);
            let d = db.dashboard(admin.id, admin.role, Some("all".into()), start, None, user_id, model)?;
            println!("Period        : {}", days.map_or("all time".into(), |n| format!("last {n} days")));
            println!("Requests      : {}", d.request_count);
            println!("Input tokens  : {}", d.input_tokens);
            println!("Output tokens : {}", d.output_tokens);
            println!("Cost          : {} (input {}, output {})", dollars(d.cost.total), dollars(d.cost.input), dollars(d.cost.output));
            if !d.cost.unpriced.is_empty() {
                let names: Vec<_> = d.cost.unpriced.iter().map(|u| u.model.as_str()).collect();
                println!("No price set  : {} (not in the cost)", names.join(", "));
            }
            println!("\n{:<44} {:<10} {:<14} {:<14} {}", "Model", "Requests", "Input", "Output", "Cost");
            println!("{}", "─".repeat(96));
            for m in &d.model_usage {
                let cost = d.cost.models.iter().find(|c| c.model == m.model && c.priced).map(|c| dollars(c.input + c.output));
                println!("{:<44} {:<10} {:<14} {:<14} {}", m.model, m.requests, m.input_tokens, m.output_tokens, or_dash(cost));
            }
            Ok(())
        }

        ("log" | "logs", "" | "list") => {
            let db = open_db(&a)?;
            let admin = authenticate(&db, &a)?;
            let limit: usize = a.change_number("limit")?.flatten().unwrap_or(20);
            // shortcut: searches return the newest 500 matches, as on the Logs page; page through them when more is needed.
            let mut logs = db.list_logs(a.change("search")?.flatten(), admin.id, admin.role)?;
            logs.truncate(limit);
            let times = local_times(logs.iter().map(|l| l.created_at))?;
            let detail = a.flags.contains_key("detail");
            if !detail {
                println!("{:<8} {:<20} {:<7} {:<16} {:<9} {:<9} {:<26} {}", "ID", "Time", "Status", "User", "Input", "Output", "Endpoint", "Model");
                println!("{}", "─".repeat(120));
            }
            for (l, time) in logs.iter().zip(times) {
                let user = l.username.as_deref().filter(|_| l.user_id != ANONYMOUS_USER).unwrap_or("(anonymous)");
                let model = l.model.as_deref().unwrap_or("—");
                if detail {
                    println!("─── {} · {time} · {} · {user} · {} · {model}", l.id, l.status_code, l.endpoint);
                    println!("{} input tokens, {} output tokens", l.input_tokens, l.output_tokens);
                    if let Some(error) = &l.error_message {
                        println!("Error: {error}");
                    }
                    println!("Input:\n{}\nOutput:\n{}\n", l.input_text, l.output_text);
                } else {
                    println!("{:<8} {time:<20} {:<7} {user:<16} {:<9} {:<9} {:<26} {model}", l.id, l.status_code, l.input_tokens, l.output_tokens, l.endpoint);
                }
            }
            Ok(())
        }

        // ── limits and prices ────────────────────────────────────────────────
        ("limit" | "limits", "list") => {
            let db = open_db(&a)?;
            authenticate(&db, &a)?;
            let users = db.list_users()?;
            let keys = db.list_api_keys(None)?;
            println!("{:<30} {:<9} {:<24} {:<26} {:<20} {}", "Applies to", "Req/min", "Tokens/day", "Tokens/month", "Cost/day", "Cost/month");
            println!("{}", "─".repeat(132));
            for l in db.usage_limits(None)? {
                let v = &l.values;
                let every = l.scope == "user" && l.target_id == EVERY_USER;
                let target = match (l.scope.as_str(), l.target_id) {
                    ("user", EVERY_USER) => "(every user)".into(),
                    ("user", ANONYMOUS_USER) => "(anonymous)".into(),
                    ("user", id) => users.iter().find(|u| u.id == id).map_or(format!("user {id}"), |u| u.username.clone()),
                    (_, id) => keys.iter().find(|k| k.id == id).map_or(format!("key {id}"), |k| format!("key {id} ({})", k.label)),
                };
                // The default for every user has no usage of its own.
                let cell = |used: String, max: Option<String>| match max {
                    Some(max) if every => max,
                    Some(max) => format!("{used} / {max}"),
                    None => "—".into(),
                };
                println!(
                    "{target:<30} {:<9} {:<24} {:<26} {:<20} {}",
                    or_dash(v.requests_per_minute),
                    cell(l.tokens_today.to_string(), v.tokens_per_day.map(|n| n.to_string())),
                    cell(l.tokens_this_month.to_string(), v.tokens_per_month.map(|n| n.to_string())),
                    cell(dollars(l.cost_today), v.cost_per_day.map(dollars)),
                    cell(dollars(l.cost_this_month), v.cost_per_month.map(dollars)),
                );
            }
            Ok(())
        }

        ("limit" | "limits", "set") => {
            let db = open_db(&a)?;
            authenticate(&db, &a)?;
            let name = a.positional.get(2);
            let (every, anonymous, key) = (a.flags.contains_key("every-user"), a.flags.contains_key("anonymous"), a.flags.contains_key("key"));
            if [name.is_some(), every, anonymous, key].iter().filter(|given| **given).count() != 1 {
                return Err("name one target: <username>, --every-user, --anonymous or --key <id>".into());
            }
            let (scope, target_id) = if key {
                let id = a.parse_id("key", "key")?;
                if !db.list_api_keys(None)?.iter().any(|k| k.id == id) {
                    return Err(format!("no API key found with id {id}"));
                }
                ("key", id)
            } else if every {
                ("user", EVERY_USER)
            } else if let Some(name) = name {
                ("user", find_user(&db, name)?.id)
            } else {
                ("user", ANONYMOUS_USER)
            };
            // Options that were not given keep their value.
            let old = db.usage_limits(None)?.into_iter().find(|l| l.scope == scope && l.target_id == target_id).map(|l| l.own).unwrap_or_default();
            let values = LimitValues {
                requests_per_minute: a.change_number("requests-per-minute")?.unwrap_or(old.requests_per_minute),
                tokens_per_day: a.change_number("tokens-per-day")?.unwrap_or(old.tokens_per_day),
                tokens_per_month: a.change_number("tokens-per-month")?.unwrap_or(old.tokens_per_month),
                cost_per_day: a.change_number("cost-per-day")?.unwrap_or(old.cost_per_day),
                cost_per_month: a.change_number("cost-per-month")?.unwrap_or(old.cost_per_month),
            };
            if values == old {
                return Err("nothing to change; use --requests-per-minute, --tokens-per-day, --tokens-per-month, --cost-per-day or --cost-per-month".into());
            }
            db.set_usage_limit(SetUsageLimitRequest { scope: scope.into(), target_id, values })?;
            println!("saved; `llmeter limit list` shows the limits that apply");
            Ok(())
        }

        ("price" | "prices", "list") => {
            let db = open_db(&a)?;
            authenticate(&db, &a)?;
            println!("{:<44} {:<16} {:<16} {}", "Model", "Input $/1M", "Output $/1M", "Requests");
            println!("{}", "─".repeat(88));
            for p in db.list_model_prices()? {
                println!("{:<44} {:<16} {:<16} {}", p.model, or_dash(p.input_per_million), or_dash(p.output_per_million), p.requests);
            }
            Ok(())
        }

        ("price" | "prices", "set" | "clear") => {
            let db = open_db(&a)?;
            authenticate(&db, &a)?;
            let model = a.positional.get(2).ok_or("usage: llmeter price set <model> --input <dollars> --output <dollars>, or price clear <model>")?;
            let known = db.list_model_prices()?.iter().any(|p| &p.model == model);
            let (input_per_million, output_per_million) = match sub {
                "clear" => (None, None),
                _ => {
                    a.require("input", "input")?;
                    a.require("output", "output")?;
                    let price = |flag| a.change_number::<f64>(flag)?.flatten().ok_or_else(|| format!("--{flag} must be a number"));
                    (Some(price("input")?), Some(price("output")?))
                }
            };
            if sub == "clear" && !known {
                return Err(format!("no price found for '{model}'"));
            }
            db.set_model_price(SetModelPriceRequest { model: model.clone(), input_per_million, output_per_million })?;
            println!("{} the price of {model}", if sub == "clear" { "removed" } else { "saved" });
            if !known {
                println!("note: no imported model or logged request has this name yet");
            }
            Ok(())
        }

        // ── settings ─────────────────────────────────────────────────────────
        ("settings", "" | "show") => {
            let db = open_db(&a)?;
            authenticate(&db, &a)?;
            let s = db.get_settings()?;
            let yes_no = |on| if on { "yes" } else { "no" };
            println!("host                   : {}", s.host);
            println!("port                   : {}", s.port);
            println!("allow-remote           : {}", yes_no(s.allow_non_localhost));
            println!("require-api-key        : {}", yes_no(s.require_api_key));
            println!("default-model          : {}", or_dash(s.default_model.as_ref()));
            println!("max-concurrency        : {}", s.max_concurrency.unwrap_or(1));
            println!("max-queue-length       : {}", s.max_queue_length.unwrap_or(DEFAULT_MAX_QUEUE_LENGTH));
            println!("queue-timeout          : {} seconds", s.queue_timeout_secs.unwrap_or(DEFAULT_QUEUE_TIMEOUT_SECS));
            println!("llama-server-path      : {}", or_dash(s.llama_cpp_path.as_ref()));
            println!("mlx-python-path        : {}", or_dash(s.mlx_python_path.as_ref()));
            println!("convert-script-path    : {}", or_dash(s.hf_convert_script_path.as_ref()));
            println!("\nDefault sampling values");
            let p = s.inference_defaults.unwrap_or_default();
            println!("temperature            : {}", or_dash(p.temperature));
            println!("max-tokens             : {}", or_dash(p.max_tokens));
            println!("top-p                  : {}", or_dash(p.top_p));
            println!("top-k                  : {}", or_dash(p.top_k));
            println!("min-p                  : {}", or_dash(p.min_p));
            println!("repeat-penalty         : {}", or_dash(p.repeat_penalty));
            println!("presence-penalty       : {}", or_dash(p.presence_penalty));
            println!("stop                   : {}", or_dash(p.stop.map(|s| s.join(","))));
            println!("reasoning-effort       : {}", or_dash(p.reasoning_effort));
            let db_path = resolve_db_path(&a);
            println!("\nFiles");
            println!("database               : {}", db_path.display());
            println!("models                 : {}", db.model_store_dir().display());
            println!("logs                   : {}", db_path.with_file_name("logs").display());
            println!("certificate (HTTPS)    : {}", crate::tls::ca_cert_path(&db.tls_dir()).display());
            Ok(())
        }

        ("settings", "set") => {
            let db = open_db(&a)?;
            authenticate(&db, &a)?;
            let s = db.get_settings()?;
            let before = serde_json::to_value(&s).map_err(|err| err.to_string())?;
            let number = |flag, max: u32| match a.change_number::<u32>(flag)? {
                Some(Some(n)) if n > max || (flag == "max-concurrency" && n == 0) => Err(format!("--{flag} is out of range (at most {max})")),
                value => Ok::<_, String>(value),
            };
            let mut p = s.inference_defaults.unwrap_or_default();
            p.temperature = a.change_number("temperature")?.unwrap_or(p.temperature);
            p.max_tokens = a.change_number("max-tokens")?.unwrap_or(p.max_tokens);
            p.top_p = a.change_number("top-p")?.unwrap_or(p.top_p);
            p.top_k = a.change_number("top-k")?.unwrap_or(p.top_k);
            p.min_p = a.change_number("min-p")?.unwrap_or(p.min_p);
            p.repeat_penalty = a.change_number("repeat-penalty")?.unwrap_or(p.repeat_penalty);
            p.presence_penalty = a.change_number("presence-penalty")?.unwrap_or(p.presence_penalty);
            if let Some(stop) = a.change("stop")? {
                p.stop = stop.map(|v| v.split(',').filter(|s| !s.is_empty()).map(String::from).collect());
            }
            // Here "none" is a level (no thinking), so only an empty value clears it.
            if let Some(effort) = a.flags.get("reasoning-effort") {
                if !effort.is_empty() {
                    crate::reasoning::validate(effort)?;
                }
                p.reasoning_effort = Some(effort.clone()).filter(|e| !e.is_empty());
            }
            let no_defaults = serde_json::to_value(&p).is_ok_and(|v| v == serde_json::json!({}));
            let saved = db.save_settings(SaveSettingsRequest {
                host: a.change("host")?.flatten().unwrap_or(s.host),
                port: a.change_number("port")?.flatten().unwrap_or(s.port),
                default_model: a.change("default-model")?.unwrap_or(s.default_model),
                llama_cpp_path: a.change("llama-server-path")?.unwrap_or(s.llama_cpp_path),
                mlx_python_path: a.change("mlx-python-path")?.unwrap_or(s.mlx_python_path),
                hf_convert_script_path: a.change("convert-script-path")?.unwrap_or(s.hf_convert_script_path),
                allow_non_localhost: a.yes_no("allow-remote")?.unwrap_or(s.allow_non_localhost),
                require_api_key: a.yes_no("require-api-key")?.unwrap_or(s.require_api_key),
                inference_defaults: Some(p).filter(|_| !no_defaults),
                max_concurrency: number("max-concurrency", 16)?.unwrap_or(s.max_concurrency),
                max_queue_length: number("max-queue-length", 1000)?.unwrap_or(s.max_queue_length),
                queue_timeout_secs: number("queue-timeout", 86_400)?.unwrap_or(s.queue_timeout_secs),
            })?;
            if serde_json::to_value(&saved).map_err(|err| err.to_string())? == before {
                return Err("nothing changed; `llmeter settings show` lists the options".into());
            }
            println!("saved; the address applies when the server starts, engine paths and max-concurrency when a model loads");
            Ok(())
        }

        // ── skill ────────────────────────────────────────────────────────────
        ("skill" | "skills", "list") => {
            let db = open_db(&a)?;
            authenticate(&db, &a)?;
            println!("{:<6} {:<30} {}", "ID", "Name", "Description");
            println!("{}", "─".repeat(90));
            for s in db.list_skills()? {
                println!("{:<6} {:<30} {}", s.id, s.name, s.description);
            }
            Ok(())
        }

        ("skill" | "skills", "show") => {
            let db = open_db(&a)?;
            authenticate(&db, &a)?;
            let id = a.parse_id("id", "i")?;
            let skill = db.list_skills()?.into_iter().find(|s| s.id == id).ok_or_else(|| format!("no skill found with id {id}"))?;
            println!("{}", skill.content);
            Ok(())
        }

        ("skill" | "skills", "add" | "update") => {
            let db = open_db(&a)?;
            authenticate(&db, &a)?;
            let id = if sub == "update" { Some(a.parse_id("id", "i")?) } else { None };
            let file = a.positional.get(2).ok_or_else(|| format!("usage: llmeter skill {sub} <SKILL.md>"))?;
            let content = std::fs::read_to_string(file).map_err(|err| format!("cannot read {file}: {err}"))?;
            let skill = db.save_skill(id, &content)?;
            println!("saved skill '{}' (id={})", skill.name, skill.id);
            Ok(())
        }

        ("skill" | "skills", "delete") => {
            let db = open_db(&a)?;
            authenticate(&db, &a)?;
            let id = a.parse_id("id", "i")?;
            if !db.list_skills()?.iter().any(|s| s.id == id) {
                return Err(format!("no skill found with id {id}"));
            }
            db.delete_skill(id)?;
            println!("deleted skill id={id}");
            Ok(())
        }

        // ── key ──────────────────────────────────────────────────────────────
        ("key" | "keys", "list") => {
            let db = open_db(&a)?;
            authenticate(&db, &a)?;
            let user_id = if let Some(name) = a.get("user", "U") {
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

        ("backup", "list") => {
            let db = open_db(&a)?;
            authenticate(&db, &a)?;
            let dir = a.positional.get(2).map_or_else(|| crate::backup::default_dir(&db), PathBuf::from);
            let backups = crate::backup::list(&dir)?;
            println!("{} backups in {}", backups.len(), dir.display());
            for (b, time) in backups.iter().zip(local_times(backups.iter().map(|b| b.created_at))?) {
                println!("{time}  {:<10} {}", format_bytes(b.size_bytes), b.name);
            }
            Ok(())
        }

        ("backup", "restore") => {
            let db = open_db(&a)?;
            // A new installation has nobody to sign in as, and nothing to protect.
            if !db.needs_setup()? {
                authenticate(&db, &a)?;
            }
            if server_link::running(db.data_dir()).is_some() {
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
    println!("  user update <name>           Change a user; only the options given change");
    println!("    --new-username <u>  --display-name <n>  --role user|admin  --enabled yes|no  --new-password <p>");
    println!("  user events                  Password resets and other sign-in events");
    println!("  user recovery-codes          How many of your own recovery codes are left");
    println!("    --generate                   Print new codes; the old ones stop working");
    println!("  user reset-password <name>   Forgotten password: print a one-time temporary password");
    println!("                               (no admin sign-in needed; run it on the LLMeter computer)\n");
    println!("MODEL COMMANDS");
    println!("  model list                   List imported models");
    println!("    --detail                     Show size, path, max context, type, thinking options, and HF repo");
    println!("  model import --path <p>      Import a GGUF model file");
    println!("  model download <repo>...     Add Hugging Face models to the download queue of the running server");
    println!("    --file <version>             Version to download, e.g. Q4_K_M, when a repo has several");
    println!("    --no-mmproj                  Leave out the vision projector");
    println!("  model downloads              Show the download queue");
    println!("  model cancel-download --id <id>  Stop a download, or take it out of the queue");
    println!("  model delete --id <id>       Delete a model and the files LLMeter stored for it");
    println!("  model load                   Load a model into the running server");
    println!("    --name <n>                   Model name (use instead of --id)");
    println!("    --id   <id>                  Model ID");
    println!("    --ctx <n>                    Context window size (tokens), GGUF and MLX");
    println!("    --compact <percent>          Summarize older messages when a chat fills this much of the context (30-90, default 80, 0 = off)");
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
    println!("    --detail                     Show inference settings for each loaded model");
    println!("  model scan                   Find models that were copied into the model folder");
    println!("  model set-mmproj             Set a model's vision projector (--name or --id)");
    println!("    --path <p>                   The mmproj .gguf file, or none to remove it");
    println!("  model refresh-type           Read a model's type from Hugging Face again (--name or --id)");
    println!("  model logs [--clear]         Show or clear the runtime logs of the running server\n");
    println!("QUEUE, USAGE AND LOG COMMANDS");
    println!("  queue list                   Requests running and waiting now, of all users");
    println!("  usage show                   Requests, tokens and cost, in total and per model");
    println!("    --days <n>  --user <name>  --model <name>");
    println!("  log list                     Latest requests");
    println!("    --search <text>              Search input, output, model, endpoint, key and user");
    println!("    --limit <n>                  How many (default 20, at most 500)");
    println!("    --detail                     Show the whole input and output\n");
    println!("LIMIT AND PRICE COMMANDS");
    println!("  limit list                   Usage limits and how much of them is used");
    println!("  limit set <target>           <username>, --every-user, --anonymous or --key <id>; only the options given change");
    println!("    --requests-per-minute <n>  --tokens-per-day <n>  --tokens-per-month <n>");
    println!("    --cost-per-day <dollars>   --cost-per-month <dollars>");
    println!("                               (none removes a limit; 0 frees one user from the limit for every user)");
    println!("  price list                   Model prices in US dollars per million tokens");
    println!("  price set <model>            --input <dollars> --output <dollars>");
    println!("  price clear <model>          Remove a model's price\n");
    println!("SETTINGS COMMANDS");
    println!("  settings show                All settings, default sampling values and file locations");
    println!("  settings set                 Options have the names that `settings show` prints; none clears one");
    println!("                               e.g. --port 1234 --require-api-key yes --temperature 0.7\n");
    println!("SKILL COMMANDS");
    println!("  skill list                   List skills");
    println!("  skill show --id <id>         Print a skill's SKILL.md");
    println!("  skill add <SKILL.md>         Add a skill from a file");
    println!("  skill update <SKILL.md> --id <id>");
    println!("                               Replace a skill with a file");
    println!("  skill delete --id <id>       Delete a skill\n");
    println!("API KEY COMMANDS");
    println!("  key list                     List API keys");
    println!("    --user-id  <id>              Filter by user ID");
    println!("    --user <name>                Filter by username (case-insensitive)");
    println!("  key create                   Create an API key");
    println!("    --user-id <id>               Target user id (required)");
    println!("    --label   <l>                Key label     (required)");
    println!("  key delete --id <id>         Delete an API key\n");
    println!("BACKUP COMMANDS");
    println!("  backup create [<folder>]     Save accounts, keys, usage, logs, settings and chats in one file");
    println!("                               (default folder: backups, next to the database)");
    println!("  backup list [<folder>]       List the backups in a folder");
    println!("  backup restore <file>        Replace all data with a backup (quit the app and stop the server first)");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::SetupAdminRequest;

    // Linux cuts process names to 15 characters, less than this test program's. Only Windows uses the check.
    #[cfg(not(target_os = "linux"))]
    #[test]
    fn only_a_process_of_this_program_counts() {
        assert!(runs_this_program(std::process::id()));
        let mut other = std::process::Command::new(if cfg!(windows) { "ping" } else { "sleep" })
            .args(if cfg!(windows) { &["-n", "60", "127.0.0.1"][..] } else { &["60"] })
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let counted = runs_this_program(other.id());
        other.kill().unwrap();
        other.wait().unwrap();
        assert!(!counted);
    }

    #[test]
    fn set_commands_change_only_what_is_given() {
        let dir = std::env::temp_dir().join(crate::auth::generate_secret("llmeter-cli-test"));
        let db_path = dir.join("test.db");
        let run = |line: &str| {
            let login = ["-u", "admin", "-p", "Str0ng!Passw0rd", "--db", db_path.to_str().unwrap()];
            dispatch(&login.into_iter().chain(line.split(' ')).map(String::from).collect::<Vec<_>>())
        };
        let db = Db::new(db_path.clone(), dir.join("models"));
        db.init().unwrap();
        db.setup_admin(SetupAdminRequest { username: "admin".into(), display_name: "Admin".into(), password: "Str0ng!Passw0rd".into() }).unwrap();
        run("user create --new-username ann --new-password Str0ng!Passw0rd").unwrap();

        run("user update ANN --enabled no --display-name Ann").unwrap();
        let ann = find_user(&db, "ann").unwrap();
        assert_eq!((ann.display_name.as_str(), ann.role.as_str(), ann.enabled), ("Ann", "user", false));
        assert!(run("user update ann").is_err());
        assert!(run("user update ann --enabled maybe").is_err());

        let own = |id: i64| db.usage_limits(None).unwrap().into_iter().find(|l| l.scope == "user" && l.target_id == id).map(|l| l.own);
        run("limit set ann --tokens-per-day 100 --cost-per-month 2.5").unwrap();
        run("limit set ann --tokens-per-day none").unwrap();
        run("limit set --every-user --requests-per-minute 5").unwrap();
        assert_eq!(own(ann.id), Some(LimitValues { cost_per_month: Some(2.5), ..Default::default() }));
        assert_eq!(own(EVERY_USER), Some(LimitValues { requests_per_minute: Some(5), ..Default::default() }));
        assert!(run("limit set ann --every-user --tokens-per-day 1").is_err());
        assert!(run("limit set ann --tokens-per-day lots").is_err());
        assert!(run("limit set --key 999 --tokens-per-day 1").is_err());

        run("price set m --input 1 --output 0").unwrap();
        assert!(run("price set m --input 1").is_err());
        assert_eq!(db.list_model_prices().unwrap()[0].input_per_million, Some(1.0));

        run("settings set --default-model m --temperature 0.5 --presence-penalty -0.5 --reasoning-effort none").unwrap();
        run("settings set --port 4321 --temperature none").unwrap();
        assert!(run("settings set --max-concurrency 17").is_err());
        assert!(run("settings set --host 0.0.0.0").is_err());
        let s = db.get_settings().unwrap();
        let p = s.inference_defaults.unwrap();
        assert_eq!((s.port, s.default_model.as_deref(), s.host.as_str()), (4321, Some("m"), "127.0.0.1"));
        assert_eq!((p.temperature, p.presence_penalty, p.reasoning_effort.as_deref()), (None, Some(-0.5), Some("none")));

        for command in ["limit list", "price list", "settings show", "usage show --days 7 --user ann", "log list", "user events", "user recovery-codes", "skill list", "backup list", "key list --user ann"] {
            run(command).unwrap_or_else(|err| panic!("{command}: {err}"));
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}
