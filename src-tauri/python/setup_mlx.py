"""Prepare LLMeter's private MLX venv. Also usable as a standalone setup command.

usage: setup_mlx.py ENV_DIR [mlx-lm | mlx-vlm]

Both packages share the one venv: mlx-lm runs chat models, mlx-vlm embedding models.
"""
from pathlib import Path
import platform
import subprocess
import sys
import venv


# pip requirement, modules that must exist, and the import that proves it works.
RUNTIMES = {
    "mlx-lm": ("mlx-lm", ("mlx", "mlx_lm"), "import mlx.core; import mlx_lm; import mlx_lm.server"),
    "mlx-vlm": ("mlx-vlm>=0.8.5", ("mlx", "mlx_vlm"), "import mlx.core; import mlx_vlm.embedding_loader"),
}


def supports_mlx():
    return sys.platform == "darwin" and platform.machine() == "arm64"


def run_python(python, *args):
    subprocess.run([str(python), *args], check=True, timeout=900)


def prepare(env_dir, runtime="mlx-lm"):
    requirement, modules, import_check = RUNTIMES[runtime]
    if not supports_mlx():
        print("MLX setup skipped: requires macOS on Apple Silicon.", flush=True)
        return

    import fcntl

    env_dir = Path(env_dir).absolute()
    env_dir.parent.mkdir(parents=True, exist_ok=True)
    # Coordinate desktop and daemon startup, including concurrent app instances.
    with (env_dir.parent / ".mlx-setup.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        python = env_dir / "bin" / "python"
        if not python.is_file():
            print(f"Creating MLX venv: {env_dir}", flush=True)
            venv.EnvBuilder(with_pip=True).create(env_dir)
        # Never let a malformed environment turn installation into a global pip install.
        run_python(python, "-c", "import sys; assert sys.prefix != sys.base_prefix, 'MLX requires a venv'")
        installed = subprocess.run(
            [str(python), "-c", f"import importlib.util; raise SystemExit(0 if all(importlib.util.find_spec(name) for name in {modules!r}) else 1)"],
            check=False, timeout=30,
        )
        if installed.returncode == 1:
            print(f"Installing {runtime} into the MLX venv...", flush=True)
            if runtime == "mlx-vlm":
                # The pip bundled with Python can crash on mlx-audio's "music" extra
                # (InvalidVersion: 'music'); a current pip resolves it.
                run_python(python, "-m", "pip", "--disable-pip-version-check", "--no-input",
                           "install", "--timeout", "60", "--retries", "2", "--upgrade", "pip")
            run_python(python, "-m", "pip", "--disable-pip-version-check", "--no-input",
                       "install", "--timeout", "60", "--retries", "2", requirement)
        elif installed.returncode != 0:
            raise RuntimeError("Unable to inspect packages in the MLX venv.")
        # Import the actual runtime, not just a marker file or package metadata.
        run_python(python, "-c", import_check)
        print(f"MLX environment ready: {python}", flush=True)


if __name__ == "__main__":
    try:
        prepare(*sys.argv[1:3])
    except (OSError, subprocess.SubprocessError, RuntimeError) as error:
        print(f"MLX environment setup failed: {error}", file=sys.stderr, flush=True)
        sys.exit(1)
