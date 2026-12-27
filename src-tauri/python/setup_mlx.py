"""Prepare one of LLMeter's private MLX venvs. Also usable as a standalone setup command.

usage: setup_mlx.py ENV_DIR [omlx | mlx-vlm]

oMLX runs chat models, mlx-vlm embedding models. Each has a venv of its own, because oMLX
pins the versions of mlx, mlx-lm and mlx-vlm it was built for.
"""
from pathlib import Path
import platform
import subprocess
import sys
import venv


# The oMLX release LLMeter's settings files (src/omlx.rs) are written for.
OMLX_VERSION = "0.8.9"

# pip requirement, check that it is installed, and the import that proves it works.
RUNTIMES = {
    "omlx": (
        f"omlx @ git+https://github.com/jundot/omlx@v{OMLX_VERSION}",
        f"from importlib.metadata import version; ok = version('omlx') == '{OMLX_VERSION}'",
        "import mlx.core; import omlx.cli; import omlx.server",
    ),
    "mlx-vlm": (
        "mlx-vlm>=0.8.5",
        "from importlib.util import find_spec; ok = all(find_spec(name) for name in ('mlx', 'mlx_vlm'))",
        "import mlx.core; import mlx_vlm.embedding_loader",
    ),
}


def supports_mlx():
    return sys.platform == "darwin" and platform.machine() == "arm64"


def run_python(python, *args):
    subprocess.run([str(python), *args], check=True, timeout=1800)


def check_git():
    # Without Apple's Command Line Tools, /usr/bin/git only opens the dialog that installs them.
    try:
        subprocess.run(["git", "--version"], check=True, capture_output=True, timeout=60)
    except (OSError, subprocess.SubprocessError) as error:
        raise RuntimeError(
            "Git is not installed. Accept the macOS dialog that installs the Command Line Tools "
            "(or run `xcode-select --install`), then restart LLMeter or load the model again."
        ) from error


def prepare(env_dir, runtime="omlx"):
    requirement, installed_check, import_check = RUNTIMES[runtime]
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
            [str(python), "-c", f"try:\n    {installed_check.replace('; ', chr(10) + '    ')}\nexcept ImportError:\n    ok = False\nraise SystemExit(0 if ok else 1)"],
            check=False, timeout=30,
        )
        if installed.returncode == 1:
            if "git+" in requirement:
                check_git()
            print(f"Installing {runtime} into its venv. This can take several minutes...", flush=True)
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
