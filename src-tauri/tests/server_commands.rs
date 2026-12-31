//! `llmeter server start / status / stop` with the real program, on every platform CI runs.

use std::fs::File;
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

struct Cli {
    dir: PathBuf,
}

impl Cli {
    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_llmeter"));
        // The server installs missing model runtimes at start; an unusable proxy prevents the download.
        command.env("HTTPS_PROXY", "http://127.0.0.1:9").arg("--db").arg(self.db()).stdin(Stdio::null());
        command
    }

    fn db(&self) -> PathBuf {
        self.dir.join("test.db")
    }

    fn run(&self, line: &str) -> (bool, String) {
        // Into a file: on Windows the server inherits a pipe and would keep it open.
        let path = self.dir.join("output.txt");
        let output = File::create(&path).unwrap();
        let status = self
            .command()
            .args(["-u", "admin", "-p", "Str0ng!Passw0rd"])
            .args(line.split(' '))
            .stdout(output.try_clone().unwrap())
            .stderr(output)
            .status()
            .unwrap();
        (status.success(), std::fs::read_to_string(path).unwrap())
    }
}

/// A failed check must not leave a server behind.
impl Drop for Cli {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.run("server stop");
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn wait_for_port(port: u16, open: bool) {
    let start = Instant::now();
    while TcpStream::connect(("127.0.0.1", port)).is_ok() != open {
        assert!(start.elapsed() < Duration::from_secs(30), "port {port}: expected open={open}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn post(port: u16, path: &str, body: &'static str, key: &str) -> (u16, serde_json::Value) {
    let request = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}{path}"))
        .header("content-type", "application/json")
        .bearer_auth(key)
        .body(body);
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let response = request.send().await.unwrap();
        (response.status().as_u16(), response.json().await.unwrap_or_default())
    })
}

fn create_admin(port: u16) {
    let (status, _) = post(port, "/web/setup", r#"{"username":"admin","display_name":"Admin","password":"Str0ng!Passw0rd"}"#, "");
    assert_eq!(status, 200);
}

fn use_port(db: &Path, port: u16) {
    rusqlite::Connection::open(db).unwrap().execute("UPDATE settings SET port = ?1", [port]).unwrap();
}

#[test]
fn server_starts_reports_and_stops() {
    let dir = std::env::temp_dir().join(format!("llmeter-server-commands-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // A file where the MLX venvs belong ends their setup at once; it would outlive the test on a Mac.
    std::fs::write(dir.join("python-envs"), "").unwrap();
    let cli = Cli { dir };
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();

    // Any command creates the database; the first admin can only be made through a running server.
    assert!(!cli.run("server status").0);
    use_port(&cli.db(), port);
    let mut worker = cli.command().arg("--daemon-worker").stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    wait_for_port(port, true);
    create_admin(port);
    worker.kill().unwrap();
    worker.wait().unwrap();
    drop(worker);
    wait_for_port(port, false);

    // The killed server left its PID file behind.
    let (ok, text) = cli.run("server status");
    assert!(ok && text.starts_with("stopped"), "{text}");

    // Another program has the port: say so, and leave no server behind.
    let other = TcpListener::bind(("127.0.0.1", port)).unwrap();
    let (ok, text) = cli.run("server start");
    assert!(!ok && text.contains("cannot listen on"), "{text}");
    drop(other);
    let (ok, text) = cli.run("server status");
    assert!(ok && text.starts_with("stopped"), "{text}");

    // Once `server start` returns, the server answers.
    let (ok, text) = cli.run("server start");
    assert!(ok && text.starts_with("server started"), "{text}");
    assert!(TcpStream::connect(("127.0.0.1", port)).is_ok());
    let (ok, text) = cli.run("server status");
    assert!(ok && text.starts_with("running"), "{text}");
    let (ok, text) = cli.run("server start");
    assert!(ok && text.starts_with("server already running"), "{text}");
    let (ok, text) = cli.run("backup restore missing.zip");
    assert!(!ok && text.contains("the server is running"), "{text}");

    let (ok, text) = cli.run("server stop");
    assert!(ok && text.contains("server stopped"), "{text}");
    wait_for_port(port, false);
    let (ok, text) = cli.run("server status");
    assert!(ok && text.starts_with("stopped"), "{text}");

    // Stopped over HTTP, the background process must end too. Only an admin key may do that.
    assert!(cli.run("server start").0);
    let stop = |key: &str| post(port, "/web/admin/server/stop", "{}", key).0;
    assert_eq!((stop(""), stop("wrong")), (401, 401));
    let login = post(port, "/web/login", r#"{"username":"admin","password":"Str0ng!Passw0rd"}"#, "").1;
    assert_eq!(stop(login["api_key"].as_str().unwrap()), 200);
    wait_for_port(port, false);
    let (ok, text) = cli.run("server status");
    assert!(ok && text.starts_with("stopped"), "{text}");
}
