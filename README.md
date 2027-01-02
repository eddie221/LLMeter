# LLMeter -- Local Large Model Meter

LLMeter runs large language models on your own computer, shares them through an API, and meters who uses how much. One desktop app holds the model manager, an OpenAI- and Anthropic-compatible server, user accounts with API keys and limits, and a chat interface.

All inference is local: LLMeter does not forward requests to any cloud model. It uses the network to browse and download models and to install the programs that run them.

Built with **Tauri 2** (Rust) and **React + TypeScript**. **GGUF** models run on **llama-server** (macOS, Linux, Windows), **MLX** models on **oMLX** (Apple Silicon).

---

## Features

### Models

- **Download from Hugging Face** with a queue. Each model shows whether it runs well on this computer, before you download it. A download brings the whole repo (for GGUF: the version you choose, its vision projector and the small files), except Python files.
- **Import** a GGUF file or an MLX model folder you already have.
- **Load several models at once**, GGUF and MLX side by side. Settings per load include context length, sampling defaults, thinking effort, KV cache compression, GPU and memory options, a draft model for speculative decoding (GGUF) and auto-eject.
- **Images** work with GGUF models that have a vision projector and with MLX models whose conversion kept the vision weights.
- **Long conversations** can be compacted: when the context fills up, the model summarizes the older messages. On by default, at 80% of the context.
- **Deleting a model frees its disk space**, including its cache. Files and folders you imported yourself stay where they are.

### API server

- **OpenAI-compatible** chat and embeddings, and an **Anthropic-compatible** Messages API, both with streaming and tool calls. See [Using the API](#using-the-api).
- **Request queue** per model, with batching, a maximum queue length and a timeout.
- **HTTPS for other computers** on your network. See [Connecting from other computers](#connecting-from-other-computers).

### Chat

- Chats are saved and sorted into projects. Rename, duplicate, or export them as JSON or Markdown.
- Replies show full Markdown (tables, nested lists, code) while they stream, with speed and token counts.
- Attach text files and images. Follow-up questions send earlier images again, so the model still sees them.
- Choose the thinking effort for models that support it.
- **Skills:** instruction packs in the `SKILL.md` format, switched on per chat.

### Metering and administration

- **Overview** of tokens, requests and cost by model and user, with CSV export. Costs use the prices you set in Model pricing.
- **Usage limits** per user or API key: tokens and cost per day and month, and requests per minute.
- **Logs** of every request with its prompt and reply, with search and filters. **Queue** shows what is running and waiting.
- **Accounts** with admin and user roles, personal API keys, recovery codes and temporary passwords.
- **Backup and restore** of everything except models and the HTTPS certificate, in one file. The file is not encrypted.
- **Menu bar / system tray panel** with the server state and loaded models.
- **Web interface** at the server's address for Overview, Chat, Queue, Logs, Profile and a read-only model list. Model management, settings and user administration stay in the desktop app and the CLI.

LLMeter keeps the full text of prompts and replies in its database on this computer, and admins can read them in Logs.

---

## Getting started

### Install

Download the file for your system from the [latest release](https://github.com/eddie221/LLMeter/releases/latest):

| System | File |
|---|---|
| macOS, Apple Silicon | `.dmg` |
| Windows, 64-bit x86 | `.exe` or `.msi` |
| Linux, 64-bit x86 (Intel, AMD) | `_amd64.deb`, `.x86_64.rpm` or `_amd64.AppImage` |
| Linux, ARM64 (such as NVIDIA DGX Spark and other GB10 computers) | `_arm64.deb`, `.aarch64.rpm` or `_aarch64.AppImage` |

On Linux, `uname -m` shows which one you have: `x86_64` or `aarch64`. Version 0.3.0 and older have no ARM64 files for Linux;
build those from source.

### Build from source

You need [Rust](https://rustup.rs/) (stable), [Node.js](https://nodejs.org/) 20.19+ or 22.12+, and the [Tauri prerequisites](https://tauri.app/start/prerequisites/) for your system.

```bash
npm install
npm run tauri dev      # run with hot reload
npm run tauri build    # build the installers
```

### First run

1. Create the admin account. Save the recovery codes that it shows.
2. In **Server & models → Models**, import or download a model.
3. In the **Server** tab, press **Load model**, then turn the server on if other programs should use it.
4. Open **Chat**, or create an API key in **Profile** and call the API.

---

## Using the API

The server listens on `http://127.0.0.1:1234` by default. Requests need an API key, as `Authorization: Bearer <key>` or `x-api-key: <key>`, unless an admin turns off **Require API key**.

| Endpoint | Description |
|---|---|
| `GET /v1/models` | Loaded models, with context length, default sampling values and thinking levels |
| `POST /v1/chat/completions` | OpenAI-compatible chat: streaming, tool calls, images, `reasoning_effort` |
| `POST /v1/embeddings` | OpenAI-compatible embeddings, from a loaded embedding model |
| `POST /v1/messages` | Anthropic-compatible Messages API: streaming, tool use, images |
| `POST /api/v1/chat` | Short form: `model`, `input` and an optional `system_prompt` |

```bash
curl http://127.0.0.1:1234/v1/chat/completions \
  -H "Authorization: Bearer $LLMETER_API_KEY" \
  -H "Content-Type: application/json" \
  -d '{"model": "<loaded model name>", "messages": [{"role": "user", "content": "Hello"}]}'
```

- `model` is the name of a loaded model.
- Send images as base64 data; web addresses do not work with MLX models.
- Tool calls are passed between the client and the model. LLMeter does not run tools itself, and how well they work depends on the model.
- A request over a usage limit, or one that finds the queue full, gets HTTP 429. One that waits too long in the queue gets 503.

### Claude Code with a local model

```bash
export ANTHROPIC_BASE_URL=http://127.0.0.1:1234
export ANTHROPIC_AUTH_TOKEN=<your LLMeter API key>
export ANTHROPIC_MODEL=<loaded model name>
export ANTHROPIC_DEFAULT_HAIKU_MODEL=<loaded model name>   # background tasks
claude
```

Coding agents send long prompts, so load the model with a large context.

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
Loading an MLX model waits for setup when necessary. Failures appear in the runtime
logs and the log file, and the next startup or MLX load retries. The first install needs network access.
A file lock prevents desktop and daemon instances from installing simultaneously.

1. Leave **MLX Python path** (**Server & models → Server → Settings**, under Runtime) blank to use the managed venv.
   An explicit path remains an override for users managing their own environment;
   automatic installation only modifies LLMeter's private environment.
2. In **Server & models → Import model → Import local model**, enter the absolute path to a complete local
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
MLX. Other transformer models can be downloaded and converted to GGUF; this needs the path of llama.cpp's
`convert_hf_to_gguf.py` in the server settings.

The manager starts one oMLX server per loaded model, on a localhost port and with Hub offline mode
enabled. Its settings and prompt cache are in `<app-data>/omlx/<model>`. Unsupported architectures
fail to load and report runtime logs. Python and MLX weights are not bundled in the desktop build.

Finished prompts are cached on disk (20 GB per model by default), so a chat continues without
being read again, even after a reload. The cache holds conversation data; deleting the model in LLMeter deletes it.

This MLX integration supports chat with text and images, and text embeddings. Images need a vision
model whose conversion kept the vision weights; GGUF projector files do not work with MLX models.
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

By default only this computer can reach the server, over `http://127.0.0.1:1234`. To let others in, open
**Server & models → Server → Settings**, set Host to `0.0.0.0` and turn on **Allow non-localhost bind**, then restart LLMeter. Other computers must use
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

The same binary that runs the GUI is also an admin CLI: with arguments it runs a command, without arguments it opens the GUI. Every command except `user reset-password` needs an admin account. `llmeter --help` lists everything; [docs/CLI_MANUAL.md](docs/CLI_MANUAL.md) has details and examples.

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
| `--allow-remote` | Allow non-localhost bind addresses; use it together with `--host` (other computers must use HTTPS) |

---

### User commands

```
llmeter user list                 List all users
llmeter user create [options]     Create a new user
llmeter user update <name>        Change a user's name, role, password or access
llmeter user delete --id <id>     Delete a user (their usage and logs stay)
llmeter user usage [<name>]       Tokens and cost today and this month, with limits
llmeter user events               Password resets and other sign-in events
llmeter user recovery-codes       Your remaining recovery codes (--generate for new ones)
llmeter user reset-password <n>   Print a one-time temporary password (no sign-in needed)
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
llmeter model download <repo>...  Add Hugging Face models to the download queue
llmeter model downloads           Show the download queue
llmeter model cancel-download --id <id>
                                  Stop a download or take it out of the queue
llmeter model delete --id <id>    Delete a model and the files LLMeter stored for it
llmeter model load [options]      Load a model into the running server
llmeter model unload [--name <n>] Unload a model (omit --name to unload all)
llmeter model status              Show currently loaded models
llmeter model scan                Find models copied into the model folder
llmeter model set-mmproj          Set a model's vision projector
llmeter model refresh-type        Read a model's type from Hugging Face again
llmeter model logs                Show the runtime logs (--clear to clear them)
```

**`model load` options**

| Flag | Description |
|---|---|
| `--name <n>` | Model name (alternative to `--id`) |
| `--id <id>` | Model ID |
| `--ctx <n>` | Context window size in tokens (GGUF and MLX) |
| `--compact <percent>` | Summarize older messages when a chat fills this much of the context (`30`-`90`, default `80`, `0` = off) |
| `--threads <n>` | CPU threads to use |
| `--temperature <f>` | Sampling temperature (e.g. `0.8`) |
| `--top-p <f>` | Top-p nucleus sampling (e.g. `0.95`) |
| `--top-k <n>` | Top-k sampling (e.g. `40`) |
| `--min-p <f>` | Min-p sampling (e.g. `0.05`) |
| `--repeat-penalty <f>` | Repetition penalty (e.g. `1.1`) |
| `--presence-penalty <f>` | Presence penalty (e.g. `0.0`) |
| `--max-tokens <n>` | Maximum response tokens |
| `--stop <s>` | Comma-separated stop strings |
| `--reasoning-effort <s>` | Default thinking effort: `none`, `minimal`, `low`, `medium`, `high`, `xhigh` or `max` |
| `--embeddings` | Serve `/v1/embeddings` with this model |
| `--pooling <s>` | Embedding pooling: `none`, `mean`, `cls`, `last` or `rank` |
| `--lifetime <n>` | Unload the model after `<n>` idle minutes |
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
```

**`key create` options**

| Flag | Description |
|---|---|
| `--user-id <id>` | Target user ID (required) |
| `--label <l>` | Key label (required) |

---

### Other commands

```
llmeter queue list                Requests running and waiting now
llmeter usage show                Requests, tokens and cost, in total and per model
llmeter log list                  Latest requests
llmeter limit list | set          Usage limits per user or API key
llmeter price list | set | clear  Model prices in US dollars per million tokens
llmeter settings show | set       Server settings
llmeter skill list | show | add | update | delete
llmeter backup create [<folder>]  Save all data except models in one file
llmeter backup list [<folder>]    List the backups in a folder
llmeter backup restore <file>     Replace all data with a backup (quit LLMeter first)
```

There is also a small Node CLI with LM Studio-style commands (`ls`, `ps`, `load`, `chat`), which talks to a running server with an API key: `npm run cli -- help`. See [docs/CLI.md](docs/CLI.md).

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

## Install issues

### “LLMeter.app” is damaged and can’t be opened

macOS quarantines downloaded apps that are not notarized by Apple. Remove the quarantine from the app:

```bash
xattr -cr /Applications/LLMeter.app
```

---

## License

LLMeter is licensed under the [Apache License 2.0](LICENSE). The third-party programs it downloads keep their own licenses; see [NOTICE](NOTICE).
