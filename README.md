# LLMeter -- Local Large Model Meter

A desktop application for running and managing local large language models (LLMs). LLMeter bundles a full HTTP inference server, a multi-user access control system, and a chat interface into a single native app — no cloud required.

Built with **Tauri 2** (Rust backend) and **React + TypeScript** (frontend). A Rust Runtime Manager loads **GGUF** models through a native **llama-server** process and **MLX** models through a **oMLX Python** process on Apple Silicon.

---

## Features

- **Local inference server** — OpenAI-compatible HTTP API served from your machine, accessible to other tools and scripts
- **Multi-user accounts** — Admin and standard user roles; per-user API keys with label management
- **Skills** — Claude-style `SKILL.md` instruction packs, managed on the Skills page and switched on per chat
- **Chat interface** — Persistent chat sessions organised into projects/groups with rename, duplicate, and export (JSON / Markdown)
- **Model management** — Import GGUF files or local MLX model folders, configure inference parameters per-load (temperature, top-p, context window, etc.), and monitor loaded state
- **Dashboard** — Real-time charts for token throughput, request counts, and model usage
- **Logs viewer** — Scrollable structured log output from the inference server
- **CLI** — Full admin CLI for headless/scripted control of the server and all resources
- **Collapsible sidebar** — Icon-only collapsed mode to maximise content area

---

## Getting Started

### Prerequisites

- [Rust](https://rustup.rs/) (stable)
- [Node.js](https://nodejs.org/) 18+
- [Tauri CLI](https://tauri.app/start/prerequisites/)

### Development

```bash
npm install
npm run tauri dev
```

### Production build

```bash
npm run tauri build
```

---

## Runtime architecture

```text
Tauri + React
      │
Rust Runtime Manager
      ├── llama-server (native process) ── GGUF file
      └── Python / oMLX (process) ─────── MLX model folder
```

Each loaded model has its own child process and localhost port. Rust handles startup,
health checks, request routing, logs and unloading. Both backends can stay loaded
at the same time when memory permits. Clients use the same public API and select a
loaded model by its name.
The GGUF backend uses the native executable, rather than linking llama.cpp into Rust.

At startup LLMeter looks for a `llama-server` that runs: the path in Settings, then one installed on
the computer (PATH, Homebrew). If there is none, it downloads a fixed official llama.cpp build to
`<app-data>/runtimes`, checks its SHA-256 and uses that. This needs network access once. There is no
ready-made build for Intel Macs; install one there with `brew install llama.cpp`.

Startup check, install and model errors are saved in `<app-data>/logs/llmeter.log.<date>`, for the
desktop app and the daemon. Settings shows the folder.

### Set up MLX (Apple Silicon)

At desktop or daemon startup, LLMeter checks its private environment at
`<app-data>/python-envs`. On Apple Silicon it creates two environments using
Python's `venv` module: `omlx` for [oMLX](https://github.com/jundot/omlx) (chat models, a fixed release) and `mlx` for
`mlx-vlm` (embedding models). It installs them through pip if missing,
and verifies that the MLX runtime imports successfully. Already installed packages
are checked without reinstalling or upgrading them. Windows, Linux and Intel Macs
skip this step. oMLX needs an ARM64 Python 3.11, 3.12 or 3.13; without one, LLMeter downloads Python
3.13 to `<app-data>/runtimes`. It also needs Git: on a Mac without it, macOS shows a dialog to install
the Command Line Tools. Accept it, then restart LLMeter or load the model again.

Setup runs in the background, so the interface and GGUF service remain available.
Loading an MLX model waits for setup when necessary. Failures appear in Runtime
Logs and the log file, and the next startup or MLX load retries. The first install needs network access.
A file lock prevents desktop and daemon instances from installing simultaneously.

1. Leave **Settings → Runtime → MLX Python path** blank to use the managed venv.
   An explicit path remains an override for users managing their own environment;
   automatic installation only modifies LLMeter's private environment.
2. In **Models → Import Local Model**, enter the absolute path to a complete local
   MLX snapshot: `config.json`, `tokenizer_config.json`, tokenizer assets and
   `.safetensors` weights (including all shards referenced by the weight index).
3. Load the model, then select its name in Chat or in the API's `model` field.
   You can load a GGUF model alongside it.

The same bootstrap can be run manually from this repository:

```bash
python3 src-tauri/python/setup_mlx.py "$HOME/Library/Application Support/com.local.llmeter/python-envs/omlx" omlx
```

MLX folders are registered in place, not copied. Deleting such a model
leaves your folder intact; a model that LLMeter downloaded is deleted from disk with its cache. In the Hugging Face browser, MLX-tagged models offer **Download MLX**: the
whole repo, except Python files, is downloaded to a fresh snapshot and imported directly as
MLX. Other transformer models retain the optional GGUF conversion flow.

The manager starts one oMLX server per loaded model, on a localhost port and with Hub offline mode
enabled. Its settings and prompt cache are in `<app-data>/omlx/<model>`. Unsupported architectures
fail to load and report runtime logs. Python and MLX weights are not bundled in the desktop build.

Finished prompts are cached on disk (20 GB per model by default), so a chat continues without
being read again, even after a reload. The cache holds conversation data; deleting the model in LLMeter deletes it.

This MLX integration supports chat with text and images, and text embeddings. Images need a vision
model whose conversion kept the vision weights. GGUF projectors are not supported.
Embedding models run on [mlx-vlm](https://github.com/Blaizzy/mlx-vlm) in
their own managed venv, installed at startup, and serve
`/v1/embeddings` only. Add the model's own task prefixes to the input.

oMLX batches requests: set **Parallel requests** when loading a model, or **Concurrent requests per
model** in Settings. The context length is chosen at load. Sampling defaults are applied by Rust, with
explicit request values taking precedence. The llama.cpp CPU-thread control has no MLX equivalent.

### Verify the integration

```bash
npm run build
python3 -m unittest discover -s src-tauri/python -p 'test_*.py'
cargo test --manifest-path src-tauri/Cargo.toml --lib
```

On Apple Silicon, the integration test starts mock HTTP child processes to check
mixed-backend loading, model routing and independent unloading. It needs permission
to bind localhost ports and a `python3` executable. These tests do not validate
real model generation; that requires a configured runtime and local weights.

---

## Connecting from other computers

By default only this computer can reach the server, over `http://127.0.0.1:1234`. To let others in, set Host to
`0.0.0.0` and turn on **Allow non-localhost bind**, then restart the server. Other computers must use
`https://<this computer's address>:1234`; plain HTTP from them is refused, so passwords, API keys and chats are never
sent readable. This computer can keep using `http://localhost:1234`.

LLMeter makes its own certificate, which other devices do not know yet. Copy `llmeter-ca.crt` to each of them (the
Settings page shows where it is) and trust it once:

- **Windows, macOS, iPhone/iPad, Android, Linux:** on the Settings page, choose **Installation guide** and pick the system
  of this computer and of the other device.
- **Claude Code** uses the system's certificates, so that is enough. **Other Node.js programs:**
  `NODE_EXTRA_CA_CERTS=/path/to/llmeter-ca.crt`. **curl:** `--cacert`.

A browser also works after clicking through its warning, but then nothing proves that it is talking to your computer.
Never copy `llmeter-ca-key.pem`. The certificate covers local addresses and names, so use a VPN or a reverse proxy with its
own certificate to reach LLMeter over the internet. A proxy on this computer counts as this computer.

---

## CLI Reference

The same binary that runs the GUI also exposes an admin CLI. Any invocation with arguments is routed to the CLI; bare invocation opens the GUI.

```
llmeter <command> [options]
```

### Global options

| Flag | Env var | Description |
|---|---|---|
| `-u, --username <name>` | `LLMETER_USERNAME` | Admin username |
| `-p, --password <pass>` | `LLMETER_PASSWORD` | Admin password |
| `--db <path>` | `LLMETER_DB` | Override database path |

---

### Server commands

```
llmeter server start [options]    Start the HTTP API server in the background
llmeter server stop               Stop the background server
llmeter server status             Show running state and address
```

**`server start` options**

| Flag | Description |
|---|---|
| `--host <ip>` | Bind address (default: `127.0.0.1`) |
| `--port <n>` | Port number (default: from settings) |
| `--allow-remote` | Allow non-localhost bind addresses (other computers must use HTTPS) |

---

### User commands

```
llmeter user list                 List all users
llmeter user create [options]     Create a new user
llmeter user delete --id <id>     Delete a user
```

**`user create` options**

| Flag | Description |
|---|---|
| `--new-username <u>` | Username (required) |
| `--new-password <p>` | Password (required) |
| `--display-name <n>` | Display name (optional) |
| `--role <r>` | `user` or `admin` (default: `user`) |

---

### Model commands

```
llmeter model list                List imported models
llmeter model import --path <p>   Import a GGUF file or MLX folder
llmeter model delete --id <id>    Remove a model record
llmeter model load [options]      Load a model into the running server
llmeter model unload [--name <n>] Unload a model (omit --name to unload all)
llmeter model status              Show currently loaded models
```

**`model load` options**

| Flag | Description |
|---|---|
| `--name <n>` | Model name (alternative to `--id`) |
| `--id <id>` | Model ID |
| `--ctx <n>` | Context window size in tokens (GGUF and MLX) |
| `--compact <percent>` | Summarize older messages when a chat fills this much of the context (`30`-`90`, default off) |
| `--threads <n>` | CPU threads to use |
| `--temperature <f>` | Sampling temperature (e.g. `0.8`) |
| `--top-p <f>` | Top-p nucleus sampling (e.g. `0.95`) |
| `--top-k <n>` | Top-k sampling (e.g. `40`) |
| `--min-p <f>` | Min-p sampling (e.g. `0.05`) |
| `--repeat-penalty <f>` | Repetition penalty (e.g. `1.1`) |
| `--max-tokens <n>` | Maximum response tokens |
| `--flash-attn <s>` | Flash attention: `auto`, `on` or `off` |
| `--cache-reuse <n>` | Min chunk to reuse a cached prompt prefix (`0` = off, default `256`) |
| `--cache-type-k <t>` / `--cache-type-v <t>` | KV cache type: `f16`, `q8_0`, `q5_1`, `q5_0`, `q4_1`, `q4_0` (quantized V needs flash attention) |
| `--draft <name\|id>` | Draft model for speculative decoding (a smaller GGUF of the same family) |
| `--draft-max <n>` | Max draft tokens per step (default `16`) |
| `--cache-ttl <n>` | Clear the model's KV cache after `<n>` idle minutes |
| `--cache-ram <MiB>` | Prompt cache in memory (GGUF: `0` = off, `-1` = no limit; MLX: default off, finished prompts stay on disk) |
| `--prompt-batch <n>` | GGUF: prompt tokens processed at once; smaller uses less memory |
| `--kv-bits <n>` | MLX: compress the KV cache to `8`, `6`, `4`, `3` or `2` bits |
| `--ssd-cache <GB>` | MLX: disk space for finished prompts (default `20`) |
| `--ple-on-ssd` | MLX: read Qwen4's n-gram table from disk instead of memory |
| `--parallel <n>` | Requests answered at once, batched together (`1`-`16`, default: Settings) |
| `--sleep-idle <n>` | GGUF: free the model's memory after `<n>` idle minutes; the next request reloads it |
| `--ctx-checkpoints <n>` | GGUF: saved states for sliding-window and hybrid models |
| `--load-mode <s>` | GGUF: `mmap`, `none` or `mlock` |
| `--lazy-embeddings` | GGUF: read per-layer embeddings from disk on demand |
| `--draft-cache-type <t>` | GGUF: KV cache type of the draft model |
| `--gpu-layers <n>` | GGUF: layers on the GPU (default: as many as fit) |
| `--cpu-moe <n>` | GGUF: keep the MoE experts of the first `<n>` layers in system RAM |
| `--kv-on-cpu` | GGUF: keep the KV cache in system RAM |

---

### API key commands

```
llmeter key list [--user-id <id>]   List API keys
llmeter key create [options]         Create an API key
llmeter key delete --id <id>         Delete an API key

llmeter backup create [<folder>]     Save all data except models in one file
llmeter backup restore <file>        Replace all data with a backup
```

**`key create` options**

| Flag | Description |
|---|---|
| `--user-id <id>` | Target user ID (required) |
| `--label <l>` | Key label (required) |

---

## Environment variables

Credentials can be passed via environment variables instead of flags, which is convenient for scripting:

```bash
export LLMETER_USERNAME=admin
export LLMETER_PASSWORD=yourpassword

llmeter server status
llmeter model list
```

---

## Install Issues:

### Issue 1: 
“LLMeter.app” is damaged and can’t be opened. You should eject the disk image.

#### Reason: 
The downloaded unauthorized application will be quarantined by default.
#### Solution:  
```bash
# replace /Applications/YourAppName.app with actual APP path 
# (default will be /Applications/LLMeter.app)
xattr -cr /Applications/YourAppName.app
```

---

## License

LLMeter is licensed under the [Apache License 2.0](LICENSE). The third-party programs it downloads keep their own licenses; see [NOTICE](NOTICE).
