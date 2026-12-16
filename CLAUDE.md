# LLMeter

Desktop app (Tauri 2, Rust + React/TypeScript) that runs local LLMs behind an OpenAI-compatible HTTP server.
Models run as child processes: **llama-server** for GGUF, **mlx-lm** (`python -m mlx_lm server`) for MLX on Apple Silicon.

## Commands

```bash
npm install
npm run tauri dev            # desktop app with hot reload
npm run build                # tsc + vite build -> dist/
npx tsc --noEmit             # frontend type check
cd src-tauri && cargo test   # Rust tests
cd src-tauri && cargo build  # also builds the `llmeter` CLI/daemon binary
```

`docs/` holds ARCHITECTURE, PROJECT_STRUCTURE, CLI and TEST_PLAN; `MANUAL.md` documents the Rust modules function by function. Update them when you change what they describe.

## Layout

- `src/` – React frontend. Pages in `src/pages/`, styles in `src/styles/` (one CSS file per area, no CSS modules).
- `src-tauri/src/`
  - `lib.rs` – Tauri commands and app state. `cli.rs` – admin CLI and the `--daemon-worker` headless server.
  - `server.rs` – axum API: `/v1/*` and `/api/v1/*` (public API), `/web/*` (browser UI), and the embedded web UI as fallback.
  - `model_runtime.rs` – loads/ejects model processes, per-model request queue. `runtime_backend.rs` – builds the llama-server / mlx-lm command lines.
  - `inference.rs` – talks to the model process (streaming and non-streaming). `chat_service.rs` – the in-app chat flow shared by desktop and web.
  - `db.rs` – SQLite. `mlx_env.rs` + `python/` – app-managed MLX venv.
- `src-tauri/build.rs` embeds `dist/` into the binary so the server can serve the web UI.

## How things fit together

- **One frontend, two transports.** Pages never import `@tauri-apps/*`; they use `src/lib/backend.ts`. In the desktop app it is Tauri `invoke`/`listen`; in a browser it maps each command to a `/web/*` route (the maps live in `webCommands`). New command used by a page → add the Tauri command **and**, if the web should have it, a `webCommands` entry plus the server route. Unmapped commands fail with "only available in the desktop app".
- **The web UI is use-and-view only** (Dashboard, Chat, Logs, Profile, read-only Models). Model import/download/load/delete, Settings, user admin and the CLI guide are desktop-only. On the server, identity always comes from the API key, never from request arguments.
- **Chat streams.** `run_chat_streaming` reads the model's SSE; desktop emits Tauri `chat-delta` events, web streams SSE from `POST /web/chat`. Stopping is `cancel_chat` / `/web/chat/cancel`; the partial reply is kept and finishes as `stopped`.
- **Requests queue per model.** `ModelRuntime::acquire_slot` gates each loaded model to `max_concurrency` (Settings, default 1; MLX is always 1). llama-server is started with the same number as `--parallel` plus `--kv-unified`, so `--ctx-size` stays the total, not per slot. Changing it applies on next model load. A queued request counts as busy so the model is not auto-ejected.
- **Acceleration options are per model load.** `ModelLoadSettings` carries flash attention, `--cache-reuse`, KV cache types, a draft model (`draft_model_id`, resolved to its path in `load_model_inner`) and `cache_ttl_secs`; `runtime_backend::acceleration_args` turns them into llama-server flags, picking spellings that changed between llama.cpp releases (`--spec-draft-n-max` vs `--draft-max`, `-fa on` vs `-fa`) from the binary's cached `--help`. The cache TTL loop (`start_cache_ttl_loop`, started with the auto-eject loop) takes every request slot of an idle model and calls `POST /slots/{i}?action=erase`. The desktop UI remembers each model's acceleration options in localStorage.
- **Shutdown must kill model processes.** The daemon and the desktop app call `ModelRuntime::shutdown_all()`; `kill_on_drop` alone is not enough because a signal kills the process without dropping anything.

## Frontend conventions

- Narrow screens: `useIsCompact()` (`src/hooks/useIsCompact.ts`) is true at <=900px (sidebar becomes a drawer, Chat list/conversation alternate); `PHONE_WIDTH` (640px) turns tables into cards. The Tauri window has a 1080x720 minimum, so none of this affects desktop.
- To make a table stack into cards on phones, add `className="stackTable"` and a `data-label="Column name"` on every `Table.Td` (empty label = full-width action cell), and use `minWidth={isPhone ? 0 : N}` on `Table.ScrollContainer`.
- Dark theme only; colors come from the CSS variables in `src/styles/base.css`.

## Testing and verifying changes

- Rust: `cargo test`. Frontend has no test runner; run `npx tsc --noEmit` and check the page in a browser.
- Try the web UI without touching your real data: set `LLMETER_DB=<scratch>/llmeter.db`, set `port` in its `settings` table, run `target/debug/llmeter --daemon-worker`, create the admin through `POST /web/setup`, then `LLMETER_API=http://127.0.0.1:<port> npx vite` and open http://localhost:1420. The CLI (`llmeter model import/load`, `server stop`) reads `LLMETER_USERNAME`/`LLMETER_PASSWORD`.
- Starting the daemon on a new database begins an MLX venv install in the background (needs network). Kill it if you only want to test the UI.
- Build order matters for the embedded UI: `npm run build` first, then `cargo build`. Without `dist/` the binary serves a "web UI is not built" message.

## Git

- Commit subjects start with an uppercase verb: `ADD`, `UPDATE`, `FIX` (e.g. `FIX Linux and Windows build by gating the macOS-only Reopen event`).
- macOS-only Tauri items (e.g. `RunEvent::Reopen`) must be `cfg`-gated or Linux/Windows builds break.
