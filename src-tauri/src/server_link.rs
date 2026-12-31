//! One server at a time: finds the server that the app or `llmeter server start` runs on this
//! computer. Two files next to the database name it: `llmeter-daemon.pid` holds only the process
//! id, which older versions read too, and `llmeter-server.json` says how to reach it.

use crate::types::ServerStatus;
use serde::{Deserialize, Serialize};
use std::net::IpAddr;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerInfo {
    pub pid: u32,
    /// Its address for programs on this computer.
    pub url: String,
    pub version: String,
    /// The desktop app runs it, not `llmeter server start`.
    pub app: bool,
}

pub struct RunningServer {
    pub pid: u32,
    /// `None` for a server of version 0.2.1 or older.
    pub info: Option<ServerInfo>,
}

pub fn pid_path(data_dir: &Path) -> PathBuf {
    data_dir.join("llmeter-daemon.pid")
}

fn info_path(data_dir: &Path) -> PathBuf {
    data_dir.join("llmeter-server.json")
}

pub fn read_pid(data_dir: &Path) -> Option<u32> {
    std::fs::read_to_string(pid_path(data_dir)).ok()?.trim().parse().ok()
}

/// Names this process as the one that runs the server. Call it once the port is open.
pub fn announce(data_dir: &Path, status: &ServerStatus, app: bool) {
    let info = ServerInfo { pid: std::process::id(), url: local_url(&status.host, status.port), version: env!("CARGO_PKG_VERSION").into(), app };
    // The PID file goes last: `server start` takes it as the sign that the server is up.
    let written = std::fs::write(info_path(data_dir), serde_json::to_string(&info).unwrap_or_default())
        .and_then(|()| std::fs::write(pid_path(data_dir), info.pid.to_string()));
    if let Err(err) = written {
        tracing::error!("cannot write the server's PID file: {err}");
    }
}

/// Removes both files, but only if they name this process: the app must not delete those of a
/// server that was started from the command line, or `server stop` can no longer find it.
pub fn withdraw(data_dir: &Path) {
    if read_pid(data_dir) == Some(std::process::id()) {
        let _ = std::fs::remove_file(pid_path(data_dir));
        let _ = std::fs::remove_file(info_path(data_dir));
    }
}

/// The server that runs on this data, if any.
pub fn running(data_dir: &Path) -> Option<RunningServer> {
    let pid = read_pid(data_dir).filter(|pid| crate::cli::process_running(*pid))?;
    let info = std::fs::read(info_path(data_dir)).ok().and_then(|json| serde_json::from_slice::<ServerInfo>(&json).ok());
    // A crash can leave the file of an earlier server behind.
    Some(RunningServer { pid, info: info.filter(|info| info.pid == pid) })
}

/// The server that another process runs.
pub fn other(data_dir: &Path) -> Option<RunningServer> {
    if read_pid(data_dir)? == std::process::id() {
        return None;
    }
    running(data_dir)
}

/// Plain HTTP is fine from this computer, also when the server speaks HTTPS to others.
fn local_url(host: &str, port: u16) -> String {
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) if ip.is_unspecified() => format!("http://127.0.0.1:{port}"),
        Ok(IpAddr::V6(ip)) if ip.is_unspecified() => format!("http://[::1]:{port}"),
        Ok(IpAddr::V6(ip)) => format!("http://[{ip}]:{port}"),
        _ => format!("http://{host}:{port}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_process_only_withdraws_its_own_server() {
        let dir = std::env::temp_dir().join(crate::auth::generate_secret("llmeter-link-test"));
        std::fs::create_dir_all(&dir).unwrap();
        let status = ServerStatus { state: "running".into(), host: "0.0.0.0".into(), port: 4321, error: None };

        announce(&dir, &status, true);
        assert_eq!(running(&dir).unwrap().info.unwrap().url, "http://127.0.0.1:4321");
        assert!(other(&dir).is_none());

        // A server of an older version, which writes only the PID file, over a stale info file.
        #[cfg(unix)]
        {
            std::fs::write(pid_path(&dir), std::os::unix::process::parent_id().to_string()).unwrap();
            withdraw(&dir);
            assert!(other(&dir).is_some_and(|server| server.info.is_none()));
        }

        announce(&dir, &status, false);
        withdraw(&dir);
        assert!(running(&dir).is_none() && !info_path(&dir).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
