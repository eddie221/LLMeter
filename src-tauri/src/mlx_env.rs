use crate::{db::Db, model_runtime::ModelRuntime};
use std::path::PathBuf;
use std::process::Stdio;
use tokio::process::Command;
use tokio::sync::Mutex;
use tokio::time::{timeout, Duration};

const SETUP_SCRIPT: &str = include_str!("../python/setup_mlx.py");
static SETUP_LOCK: Mutex<()> = Mutex::const_new(());

/// Startup and first model load share the same setup operation. Python also
/// locks across processes so a desktop and daemon cannot install concurrently.
pub async fn ensure(db: &Db, runtime: &ModelRuntime) -> Result<Option<PathBuf>, String> {
    prepare(db.omlx_env_dir(), "omlx", runtime).await
}

/// mlx-vlm, which runs embedding models, has its own venv: oMLX pins another version of it.
/// Separate from `ensure` so that chat models still load when only this install fails.
pub async fn ensure_embeddings(db: &Db, runtime: &ModelRuntime) -> Result<Option<PathBuf>, String> {
    prepare(db.mlx_env_dir(), "mlx-vlm", runtime).await
}

async fn prepare(env_dir: PathBuf, package: &str, runtime: &ModelRuntime) -> Result<Option<PathBuf>, String> {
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
    let python = find_python(package == "omlx").await?;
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

pub fn start_background(db: Db, runtime: ModelRuntime) {
    tauri::async_runtime::spawn(async move {
        let mut result = ensure(&db, &runtime).await;
        if result.is_ok() {
            result = ensure_embeddings(&db, &runtime).await;
        }
        if let Err(error) = result {
            tracing::warn!(%error, "MLX initialization failed");
            runtime.push_log(format!("[MLX] {error}")).await;
        }
    });
}

/// The first Python that can hold the venv. oMLX needs 3.11 to 3.13; mlx-vlm any from 3.10.
async fn find_python(for_omlx: bool) -> Result<PathBuf, String> {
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
                return Ok(PathBuf::from(candidate));
            }
        }
    }
    Err(if for_omlx {
        "MLX chat models run on oMLX, which needs Python 3.11, 3.12 or 3.13 for Apple Silicon. Install one (for example `brew install python@3.13`) and load the model again.".into()
    } else {
        "MLX setup needs an ARM64 Python 3.10+ with venv. Install Python and restart the app.".into()
    })
}
