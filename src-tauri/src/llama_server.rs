use crate::{db::Db, download::install_archive, model_runtime::ModelRuntime};
use std::path::{Path, PathBuf};
use std::process::Command as StdCommand;
use tokio::sync::Mutex;

/// The llama.cpp build LLMeter installs when the computer has none (llama.cpp v1.2.0).
/// Checksums are the ones GitHub shows on the release page; change them together with the tag.
const LLAMA_BUILD: &str = "b13368";
static INSTALL_LOCK: Mutex<()> = Mutex::const_new(());

/// Release file for this computer and its SHA-256. The Vulkan builds also run without a GPU.
fn release_asset(os: &str, arch: &str) -> Option<(&'static str, &'static str)> {
    Some(match (os, arch) {
        ("macos", "aarch64") => ("macos-arm64.tar.gz", "615d610946ca893197d29d6fe4fced29db4a65aafc06c6883617902cdf8b066c"),
        ("linux", "x86_64") => ("ubuntu-vulkan-x64.tar.gz", "cf3808175fe69d93f2b5283a9585638603cb61a7b4e6bb7e03fc2f8994ebddd5"),
        ("linux", "aarch64") => ("ubuntu-vulkan-arm64.tar.gz", "fc115b1915440b027e787cbeb323afca71c79f461ac3e264f0df744b0c4f31be"),
        ("windows", "x86_64") => ("win-vulkan-x64.zip", "77549767d85ad0fa04d8c5823394baad7b24ee032e2f444b065c65d51e125a07"),
        ("windows", "aarch64") => ("win-vulkan-arm64.zip", "2ec662c8493b390b331fd7ac5162a7841f8c41555422f30767326817c0947400"),
        _ => return None,
    })
}

/// The llama-server to use: the path in Settings, then one installed on this computer that
/// runs, then LLMeter's own copy, which is downloaded the first time it is needed.
pub async fn ensure(db: &Db, runtime: &ModelRuntime) -> Result<PathBuf, String> {
    let configured = db.get_settings()?.llama_cpp_path.filter(|path| !path.trim().is_empty());
    let result = resolve(configured.as_deref(), system_candidates(), &db.runtimes_dir(), runtime).await;
    if let Err(error) = &result {
        runtime.push_log(format!("[llama.cpp] ERROR — {error}")).await;
    }
    result
}

async fn resolve(configured: Option<&str>, system: Vec<PathBuf>, runtimes: &Path, runtime: &ModelRuntime) -> Result<PathBuf, String> {
    if let Some(path) = configured {
        let path = PathBuf::from(path.trim());
        return if path.is_file() {
            Ok(path)
        } else {
            Err(format!("The llama-server path in Settings, '{}', was not found. Clear it to use an installed llama-server, or set a valid path.", path.display()))
        };
    }
    for candidate in system.into_iter().filter(|path| path.is_file()) {
        match check_runs(&candidate).await {
            Ok(()) => return Ok(candidate),
            Err(error) => runtime.push_log(format!("[llama.cpp] ERROR — skipping {error}")).await,
        }
    }

    let _guard = INSTALL_LOCK.lock().await;
    let (os, arch) = (std::env::consts::OS, std::env::consts::ARCH);
    let (asset, sha256) = release_asset(os, arch).ok_or_else(|| {
        format!("llama-server is not installed, and llama.cpp has no ready-made version for {os} {arch}. Install llama.cpp (for example `brew install llama.cpp`) or set its path in Settings.")
    })?;
    let dest = runtimes.join(format!("llama-{LLAMA_BUILD}"));
    if !dest.is_dir() {
        runtime.push_log(format!("[llama.cpp] llama-server is not installed; downloading {LLAMA_BUILD} ({asset})...")).await;
    }
    let url = format!("https://github.com/ggml-org/llama.cpp/releases/download/{LLAMA_BUILD}/llama-{LLAMA_BUILD}-bin-{asset}");
    install_archive(&url, sha256, &dest).await?;
    // The .tar.gz files hold one folder, the .zip files do not.
    let executable = if cfg!(windows) {
        dest.join("llama-server.exe")
    } else {
        dest.join(format!("llama-{LLAMA_BUILD}")).join("llama-server")
    };
    check_runs(&executable).await?;
    runtime.push_log(format!("[llama.cpp] Ready: {}", executable.display())).await;
    Ok(executable)
}

/// A file that exists may still not run: macOS kills one with a broken signature, and a
/// library may be missing.
async fn check_runs(executable: &Path) -> Result<(), String> {
    let shown = executable.display();
    let output = tokio::process::Command::new(executable)
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    match tokio::time::timeout(std::time::Duration::from_secs(60), output).await {
        Err(_) => Err(format!("{shown}: `--version` did not finish within 60 s")),
        Ok(Err(error)) => Err(format!("{shown}: cannot be started: {error}")),
        Ok(Ok(output)) if !output.status.success() => {
            Err(format!("{shown}: does not run ({}) {}", output.status, String::from_utf8_lossy(&output.stderr).trim()))
        }
        Ok(Ok(_)) => Ok(()),
    }
}

fn system_candidates() -> Vec<PathBuf> {
    let name = if cfg!(windows) { "llama-server.exe" } else { "llama-server" };
    let mut candidates: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).map(|dir| dir.join(name)).collect())
        .unwrap_or_default();
    // Finder-launched apps often lack these in PATH.
    for path in ["/opt/homebrew/bin/llama-server", "/usr/local/bin/llama-server", "/usr/bin/llama-server"] {
        if !candidates.contains(&PathBuf::from(path)) {
            candidates.push(path.into());
        }
    }
    candidates
}

/// `--help` output of a llama-server binary, cached per path. Used to pick flag spellings
/// that changed between llama.cpp releases. Empty if the binary could not be run.
pub fn help_text(executable: &std::path::Path) -> String {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, (Option<std::time::SystemTime>, String)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    // Re-read when the binary is replaced (e.g. the user points Settings at a newer build).
    let modified = std::fs::metadata(executable).and_then(|m| m.modified()).ok();
    if let Some((seen, text)) = cache.lock().unwrap().get(executable) {
        if *seen == modified {
            return text.clone();
        }
    }
    let text = run_help(executable, &["--help"]);
    cache.lock().unwrap().insert(executable.to_path_buf(), (modified, text.clone()));
    text
}

/// Runs a command that prints help and returns its output, or "" if it could not be run.
pub fn run_help(executable: &std::path::Path, args: &[&str]) -> String {
    use std::time::{Duration, Instant};
    (|| {
        let mut child = StdCommand::new(executable)
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .ok()?;
        // Read pipes on threads so a long help text cannot block the child.
        let mut stdout = child.stdout.take()?;
        let mut stderr = child.stderr.take()?;
        let out = std::thread::spawn(move || { let mut s = String::new(); let _ = std::io::Read::read_to_string(&mut stdout, &mut s); s });
        let err = std::thread::spawn(move || { let mut s = String::new(); let _ = std::io::Read::read_to_string(&mut stderr, &mut s); s });
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
            }
        }
        Some(format!("{}{}", out.join().unwrap_or_default(), err.join().unwrap_or_default()))
    })()
    .unwrap_or_default()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn script(path: &Path, body: &str) -> PathBuf {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path.to_path_buf()
    }

    #[tokio::test]
    async fn resolve_skips_a_broken_llama_server_and_logs_why() {
        let root = std::env::temp_dir().join(format!("llmeter-llama-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let runtime = ModelRuntime::new();
        let killed = script(&root.join("a/llama-server"), "kill -9 $$");
        let works = script(&root.join("b/llama-server"), "exit 0");
        let runtimes = root.join("runtimes");

        let found = resolve(None, vec![root.join("missing"), killed.clone(), works.clone()], &runtimes, &runtime).await;
        assert_eq!(found.unwrap(), works);
        let logs = runtime.logs().await;
        assert!(logs.len() == 1 && logs[0].contains("ERROR") && logs[0].contains("signal: 9"), "{logs:?}");

        // LLMeter's own copy is used when nothing else runs. It is already there, so nothing is downloaded.
        if release_asset(std::env::consts::OS, std::env::consts::ARCH).is_some() {
            let own = script(&runtimes.join(format!("llama-{LLAMA_BUILD}/llama-{LLAMA_BUILD}/llama-server")), "exit 0");
            assert_eq!(resolve(None, vec![killed], &runtimes, &runtime).await.unwrap(), own);
        }

        let gone = root.join("gone");
        assert!(resolve(gone.to_str(), vec![works], &runtimes, &runtime).await.unwrap_err().contains("Settings"));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
