use crate::{db::Db, download::install_archive, model_runtime::ModelRuntime};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::process::Command;
use tokio::sync::Mutex;
use tokio::time::{timeout, Duration};

const SETUP_SCRIPT: &str = include_str!("../python/setup_mlx.py");
/// Installed when the computer has no Python that fits (python-build-standalone, Apple Silicon).
/// The checksum is the one GitHub shows on the release page.
const PYTHON_VERSION: &str = "3.13.18";
const PYTHON_RELEASE: &str = "20261215";
const PYTHON_SHA256: &str = "d48c41b0e03bb060c3a87e18b00e4b1947671fb0286fa6c9066e1637f40c82c8";
static SETUP_LOCK: Mutex<()> = Mutex::const_new(());

/// Startup and first model load share the same setup operation. Python also
/// locks across processes so a desktop and daemon cannot install concurrently.
pub async fn ensure(db: &Db, runtime: &ModelRuntime) -> Result<Option<PathBuf>, String> {
    prepare(db, db.omlx_env_dir(), "omlx", runtime).await
}

/// mlx-vlm, which runs embedding models, has its own venv: oMLX pins another version of it.
/// Separate from `ensure` so that chat models still load when only this install fails.
pub async fn ensure_embeddings(db: &Db, runtime: &ModelRuntime) -> Result<Option<PathBuf>, String> {
    prepare(db, db.mlx_env_dir(), "mlx-vlm", runtime).await
}

async fn prepare(db: &Db, env_dir: PathBuf, package: &str, runtime: &ModelRuntime) -> Result<Option<PathBuf>, String> {
    let result = run_setup(&db.runtimes_dir(), env_dir, package, runtime).await;
    if let Err(error) = &result {
        runtime.push_log(format!("[MLX] ERROR — {package}: {error}")).await;
    }
    result
}

async fn run_setup(runtimes: &Path, env_dir: PathBuf, package: &str, runtime: &ModelRuntime) -> Result<Option<PathBuf>, String> {
    if !cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        runtime
            .push_log("[MLX] Setup skipped: requires macOS on Apple Silicon.".into())
            .await;
        return Ok(None);
    }
    let _guard = SETUP_LOCK.lock().await;
    runtime
        .push_log(format!("[MLX] Checking Python venv: {}", env_dir.display()))
        .await;
    let python = match find_python(package == "omlx").await {
        Some(python) => python,
        None => install_python(runtimes, runtime).await?,
    };
    let mut command = Command::new(python);
    command
        .args(["-u", "-c", SETUP_SCRIPT])
        .arg(&env_dir)
        .arg(package)
        .env_remove("PYTHONHOME")
        .env_remove("PYTHONPATH")
        .env("PIP_REQUIRE_VIRTUALENV", "true")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    let output = timeout(Duration::from_secs(2400), command.output())
        .await
        .map_err(|_| {
            "MLX setup timed out. Check the Python environment and network, then retry loading."
                .to_string()
        })?
        .map_err(|e| format!("Unable to start MLX environment setup: {e}"))?;
    for text in [&output.stdout, &output.stderr] {
        // The log file gets every line, Runtime Logs only the end.
        for line in String::from_utf8_lossy(text).lines() {
            tracing::info!("[MLX] {line}");
        }
        for line in String::from_utf8_lossy(text)
            .lines()
            .rev()
            .take(40)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
        {
            runtime.push_log(format!("[MLX] {line}")).await;
        }
    }
    if !output.status.success() {
        return Err(format!(
            "MLX environment setup failed ({}). See Runtime Logs. GGUF remains available.",
            output.status
        ));
    }
    let python = env_dir.join("bin/python");
    if !python.is_file() {
        return Err("MLX setup did not create the venv Python executable.".into());
    }
    Ok(Some(python))
}

async fn install_python(runtimes: &Path, runtime: &ModelRuntime) -> Result<PathBuf, String> {
    let dest = runtimes.join(format!("python-{PYTHON_VERSION}"));
    if !dest.is_dir() {
        runtime.push_log(format!("[MLX] No Python that fits is installed; downloading Python {PYTHON_VERSION}...")).await;
    }
    let url = format!("https://github.com/astral-sh/python-build-standalone/releases/download/{PYTHON_RELEASE}/cpython-{PYTHON_VERSION}%2B{PYTHON_RELEASE}-aarch64-apple-darwin-install_only_stripped.tar.gz");
    install_archive(&url, PYTHON_SHA256, &dest).await?;
    Ok(dest.join("python/bin/python3.13"))
}

/// The first Python that can hold the venv. oMLX needs 3.11 to 3.13; mlx-vlm any from 3.10.
async fn find_python(for_omlx: bool) -> Option<PathBuf> {
    // Finder-launched apps often lack Homebrew and python.org entries in PATH.
    let mut candidates: Vec<String> = Vec::new();
    if for_omlx {
        let home = std::env::var("HOME").unwrap_or_default();
        for version in ["3.13", "3.12", "3.11"] {
            candidates.push(format!("python{version}"));
            for dir in ["/opt/homebrew/bin", "/usr/local/bin"] {
                candidates.push(format!("{dir}/python{version}"));
            }
            candidates.push(format!("/Library/Frameworks/Python.framework/Versions/{version}/bin/python{version}"));
            for conda in ["/opt/miniconda3", "/opt/homebrew/Caskroom/miniconda/base"] {
                candidates.push(format!("{conda}/bin/python{version}"));
            }
            for conda in ["miniconda3", "anaconda3", "miniforge3"] {
                candidates.push(format!("{home}/{conda}/bin/python{version}"));
            }
        }
    }
    candidates.extend(
        [
            "python3",
            "/opt/homebrew/bin/python3",
            "/usr/local/bin/python3",
            "/Library/Frameworks/Python.framework/Versions/Current/bin/python3",
            "/usr/bin/python3",
        ]
        .map(String::from),
    );
    let versions = if for_omlx { "(3, 11) <= sys.version_info[:2] <= (3, 13)" } else { "sys.version_info >= (3, 10)" };
    let check = format!("import platform, sys, venv; raise SystemExit(0 if {versions} and platform.machine() == 'arm64' else 1)");
    for candidate in candidates {
        let mut command = Command::new(&candidate);
        command.args(["-c", check.as_str()])
            .env_remove("PYTHONHOME").env_remove("PYTHONPATH")
            .stdin(Stdio::null()).kill_on_drop(true);
        if let Ok(Ok(output)) = timeout(Duration::from_secs(15), command.output()).await {
            if output.status.success() {
                return Some(PathBuf::from(candidate));
            }
        }
    }
    None
}
