# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Project

LLMeter is a desktop app (Tauri 2, Rust + React/TypeScript) that runs local LLMs behind an OpenAI-compatible HTTP server.
Models run as child processes: **llama-server** for GGUF, **oMLX** (`omlx serve`) for MLX on Apple Silicon.

## Commands

```bash
npm install
npm run tauri dev            # desktop app with hot reload
npm run build                # tsc + vite build -> dist/
npx tsc --noEmit             # frontend type check
cd src-tauri && cargo test   # Rust tests
cd src-tauri && cargo test <name_substring>   # one Rust test, e.g. `cargo test acquire_slot`
cd src-tauri && cargo build  # also builds the `llmeter` CLI/daemon binary
python3 -m unittest discover -s src-tauri/python -p 'test_*.py'   # MLX venv bootstrap tests
npm run license:check        # license allowlist: Node deps + cargo-deny (deny.toml)
```

Rust unit tests live in `#[cfg(test)]` modules at the bottom of the file they test (most files in `src-tauri/src/` have one). CI (`.github/workflows/ci.yml`, Linux/macOS/Windows) runs `npx tsc --noEmit`, `npm run build`, `cargo build`, `cargo test`, and CLI smoke tests (`--help` and a bad-credentials rejection); pushes to main also build a draft Tauri release, unless the version in `tauri.conf.json` is already published (has a `v<version>` tag; up to 0.2.2 also with `-<commit>` at the end). Pushes that only touch `website/` or `docs/` do not run CI.

`docs/` holds ARCHITECTURE, PROJECT_STRUCTURE, SPEC, CLI, CLI_MANUAL, TEST_PLAN, TODO and CHANGELOG. Update them when you change what they describe.

## Layout

- `src/` – React frontend. Pages in `src/pages/`, styles in `src/styles/` (one CSS file per area, no CSS modules).
- `src-tauri/src/`
  - `lib.rs` – Tauri commands and app state. `cli.rs` – admin CLI and the `--daemon-worker` headless server.
  - `server.rs` – axum API: `/v1/*` and `/api/v1/*` (public API), `/web/*` (browser UI), and the embedded web UI as fallback.
  - `model_runtime.rs` – loads/ejects model processes, per-model request queue. `runtime_backend.rs` – builds the llama-server / oMLX command lines. `omlx.rs` – writes the settings files oMLX reads at start.
  - `inference.rs` – talks to the model process (streaming and non-streaming). `chat_service.rs` – the in-app chat flow shared by desktop and web.
  - Public API formats: OpenAI-compatible `/v1/models`, `/v1/chat/completions` and `/v1/embeddings`, and Anthropic-compatible `/v1/messages`, all in `server.rs`.
  - `auth.rs` – password and API-key hashing, temporary passwords, recovery codes, the token estimate. `hardware.rs` – detects this machine's memory, bandwidth and backends for the fit estimates in `src/lib/modelFit.ts`.
  - `skills.rs` – `SKILL.md` parsing; skills live in the `skills` table and Chat adds the chosen ones to the system prompt. Managed on the Skills page (`src/pages/Skills.tsx`).
  - No MCP: LLMeter is a token meter, API-key manager and gateway. Tool use belongs to the client (e.g. Claude Code); the gateway only forwards `tools` / `tool_calls` unchanged.
  - `db.rs` – SQLite. `mlx_env.rs` + `python/` – two app-managed venvs: `python-envs/omlx` (chat; the release is pinned in `setup_mlx.py`, needs Python 3.11-3.13) and `python-envs/mlx` with mlx-vlm (embedding models; `python/serve_embeddings.py`, `RuntimeBackend::MlxEmbeddings`).
  - `llama_server.rs` – `ensure` picks the llama-server: Settings override, then a system one that passes `--version`, then the official build pinned in `LLAMA_BUILD` (release file and SHA-256 per platform), which `download.rs` installs into `<app-data>/runtimes`. Nothing is bundled. `mlx_env.rs` gets Python from there too when none fits.
  - `start_environment_check` (`lib.rs`) runs both checks at start of the app and the daemon; model loads wait for the same install. `push_log` lines containing `ERROR` also go to `<app-data>/logs`.
- `src-tauri/src/main.rs`: `--daemon-worker` runs the headless server; any other argument runs the Rust admin CLI; no arguments opens the GUI.
- `scripts/llmeter-cli.mjs` (`npm run cli`) is a separate Node CLI with LM Studio-style commands (`ls`, `ps`, `load`, `chat`, ...) that talks to a running server over HTTP with an API key. It is not the Rust CLI in `cli.rs`.
- `src-tauri/build.rs` embeds `dist/` into the binary so the server can serve the web UI.

## How things fit together

- **One frontend, two transports.** Pages never import `@tauri-apps/*`; they use `src/lib/backend.ts`. In the desktop app it is Tauri `invoke`/`listen`; in a browser it maps each command to a `/web/*` route (the maps live in `webCommands`). New command used by a page → add the Tauri command **and**, if the web should have it, a `webCommands` entry plus the server route. Unmapped commands fail with "only available in the desktop app".
- **The web UI is use-and-view only** (Dashboard, Chat, Logs, Profile, read-only Models). Model import/download/load/delete, Settings, user admin and the CLI guide are desktop-only. On the server, identity always comes from the API key, never from request arguments.
- **HTTPS for other computers.** `tls.rs` serves TLS and plain HTTP on one port; `require_https` (`server.rs`) refuses plain HTTP unless the client is this computer. Handlers can take `ConnectInfo<ConnInfo>` to tell (`local`, `encrypted`). Show addresses with `serverUrl` (`backend.ts`) or `tls::base_url`, never a hand-written `http://`. New public API routes go in `public_api` (open CORS); `/web/*` routes must stay outside it.
- **Chat streams.** `run_chat_streaming` reads the model's SSE; desktop emits Tauri `chat-delta` events, web streams SSE from `POST /web/chat`. Stopping is `cancel_chat` / `/web/chat/cancel`; the partial reply is kept and finishes as `stopped`.
- **Chat pages hold part of a chat.** `list_chat_sessions` has no messages; `load_chat_messages` returns some, and `ChatSession.messages` starts at index `messageStart` (missing until the chat is opened). `chat_store::save` replaces only the messages from there on, and none when a save leaves `messages` out. Anything that needs the whole chat (sending, export, duplicate) loads it first. A reply is added with `append_chat_message`, because its chat may no longer be on the page.
- **Downloads queue.** `model_downloads.rs` holds one queue (`ModelRuntime::downloads`) for the app, `/web/admin/downloads` and the CLIs, and downloads one model at a time. `DownloadJob.key` decides what counts as the same model; `Models.tsx` builds the same key. `choose_files` takes the whole repo (GGUF: the chosen version plus every file that is not weights) but never `.py` files, because the runtimes would run them. `delete_files` in the same file undoes a download when a model is deleted; anything new a download stores has to be removed there. The Models page polls `list_downloads`; it stays mounted while hidden, and `DownloadsDock.tsx` shows the progress on every page through a portal.
- **Requests queue per model.** `ModelRuntime::acquire_slot` gates each loaded model to `ModelLoadSettings::slots` (`parallel` of the load, else `max_concurrency` in Settings, default 1; MLX embeddings always 1). Both engines batch the requests they get at once (continuous batching). llama-server is started with the same number as `--parallel` plus `--kv-unified`, so `--ctx-size` stays the total, not per slot. Changing it applies on next model load. A queued request counts as busy so the model is not auto-ejected. Every caller passes a `TaskOwner` so the Queue page (`queue_status`, `/web/queue`) can show users their own requests; non-admins only ever see their own entries plus per-model counts.
- **Acceleration options are per model load.** `ModelLoadSettings` carries flash attention, `--cache-reuse`, KV cache types, a draft model (`draft_model_id`, resolved to its path in `load_model_inner`) and `cache_ttl_secs`; `runtime_backend::acceleration_args` turns them into llama-server flags, picking spellings that changed between llama.cpp releases (`--spec-draft-n-max` vs `--draft-max`, `-fa on` vs `-fa`) from the binary's cached `--help`. The cache TTL loop (`start_cache_ttl_loop`, started with the auto-eject loop) takes every request slot of an idle model and calls `POST /slots/{i}?action=erase`. The desktop UI remembers each model's acceleration options in localStorage.
- **Memory options** are in the same struct: `memory_args` (llama-server) turns them into flags and returns an error when the binary's `--help` lacks one; `omlx::write_config` writes them to `<app-data>/omlx/<runtime name>/settings.json` and `model_settings.json`, whose formats belong to the pinned oMLX release (check them when raising `OMLX_VERSION`). oMLX names a model after its folder, so requests must carry `omlx::model_id`. Its prompt cache on disk always has a size limit: oMLX's own default takes half of the free space. New `ModelLoadSettings` fields go in the same order in `types.rs` and `constants.ts` (the Load Settings panel compares them as JSON), and in `accelerationKeys`.
- **Context limit and compacting.** `compact.rs` applies a loaded model's `ContextPolicy` in `run_chat_with`, after the request has its slot, so app chat and every API route get it on both engines. At `compact_percent` of the window (left out = 80, null = off; `localStorage` saves off as 0) the model summarizes the older messages; summaries are kept in memory per user and matched by a hash of the messages they replace, because clients resend the whole history. In Chat (`within_context` of `run_chat_with`) the threshold also keeps room for the reply (Max Tokens, else `REPLY_RESERVE`, at most half the window), and a reply that still fills the window while it is written is compacted with `continue_request` and goes on, at most `MAX_CONTINUES` times. A failed summary never fails the request. Token estimates learn text and images apart (`Rates`), since an image takes a hundred to thousands of tokens. Logs keep what the client sent; the summary request is logged with the endpoint suffix ` (compact)`. The engines refuse prompts that are still too long. `ContextFields.tsx` shows the length that fits, from `contextThatFits` in `modelFit.ts` and `read_model_header`. `context_overflow` is stored but nothing uses it.
- **Reasoning effort.** `reasoning.rs` reads each model's levels from its chat template at load (`LoadedModelStatus.reasoning`) and turns `reasoning_effort` into `chat_template_kwargs`. Never forward the raw value: templates raise an error for levels they do not know. Request beats the load setting, which beats the template default.
- **Model information.** `model_info.rs` works out at load what `GET /v1/models` adds to OpenAI's fields (context, default sampling values, reasoning), from llama-server's `/props` or the load settings. Unknown is `null`; never fill in an assumed default.
- **Images.** `model_runtime::reads_images` decides from the files (GGUF projector, or vision tensors in an MLX folder); for a loaded model `ModelInfo.input_modalities` is the answer, because oMLX falls back to text only, and then drops images silently, when the vision part does not load. The UI reads `reads_images`, never `mmproj_path` or the Hugging Face task.
- **Cost.** `model_prices` holds US dollars per million tokens per model name, edited on the admin Model pricing page (`src/pages/Pricing.tsx`, desktop only). `summarize_cost` in `db.rs` prices logs at read time with the current prices. A model without a price is reported in `CostSummary.unpriced`, never counted as 0. Thinking tokens are output tokens: runtimes include them in `completion_tokens`, and replies cut short are estimated with `partial_output_tokens`.
- **Usage limits.** `limits::admit` checks a user's and an API key's cost, token and request limits (`usage_limits`; user -1 is the default for every user, user 0 is anonymous) in `run_chat_with` and the embeddings handler; a new way to run a model must call it too. Errors start with `LIMIT_ERROR`, which `chat_error_status` answers with 429.
- **Backups.** `backup.rs`; anything new that LLMeter stores outside the SQLite file has to be added there or it is lost in a restore. Deleting a user only marks the row (`deleted_at`), because `request_logs` needs its owner.
- **Menu bar panel.** `tray.rs` adds the tray icon and a second webview window labelled `tray` that loads the same bundle; `main.tsx` renders `TrayPanel` when `windowLabel === 'tray'`. Its data comes from `tray_snapshot` (no login; per-model queue counts only, never whose requests). New windows must be added to `capabilities/default.json`.
- **Forgotten passwords** (`db.rs`, the `impl Db` block after the main one): admin temporary passwords force a change at next sign-in (`must_change_password`; `/web/login` returns no key until then), recovery codes and temporary passwords are stored only as Argon2id hashes and work once, `auth_attempts` locks a username after 5 failures in 15 min, and resets go to `auth_events`. The reset on this computer is a Tauri command only; never add a `/web` route for it. Resets delete the user's "Web session" key, never their API keys.
- **App server and command-line server.** One runs at a time, and both the app and the CLI control it. `server_link.rs` finds it: `announce` writes `llmeter-daemon.pid` and `llmeter-server.json` (address, version, whether the app runs it), `withdraw` removes only this process's own. The app binds the port only in `start_server`, so that `llmeter server start` works while the app is open. While a command-line server runs, `ServerFollower` (`shared_server.rs`, checked every second) makes the app a client of it over the `/web/*` routes, with a "Desktop app session" API key per user. A Tauri command that uses `state.runtime` must ask `state.follower` first: `shared()`, or `shared_for_new_work()` for anything that loads or downloads (it refuses a server of another version).
- **Shutdown must kill model processes.** The daemon and the desktop app (Quit, `RunEvent::Exit`, SIGINT/SIGTERM/SIGHUP) call `ModelRuntime::shutdown_all()`, which also stops models that are still loading; `kill_on_drop` alone is not enough because a signal kills the process without dropping anything. For crashes and force quits, `child_guard.rs` gives each model process and the GGUF converter a watchdog that kills it when LLMeter disappears (macOS/Linux only). Spawn any new long-running child with a `ChildGuard`.

## Frontend conventions

- Narrow screens: `useIsCompact()` (`src/hooks/useIsCompact.ts`) is true at <=900px (sidebar becomes a drawer, Chat list/conversation alternate); `PHONE_WIDTH` (640px) turns tables into cards. The Tauri window has a 1080x720 minimum, so none of this affects desktop.
- To make a table stack into cards on phones, add `className="stackTable"` and a `data-label="Column name"` on every `Table.Td` (empty label = full-width action cell), and use `minWidth={isPhone ? 0 : N}` on `Table.ScrollContainer`.
- Every table gets column filters, search and Previous / Next: `const table = useTableState(rows, (row) => 'text to search', { filters: [{ key, label, value: (row) => string }] })` (`src/hooks/useTableState.ts`), then `<TableControls {...table.controls} />` above the table, render `table.rows`, and show `<NoMatches search={table.search} filtered={table.filtersActive} />` when `table.noMatches`. A filter without `options` offers every distinct value in the rows; give `options` for fixed sets (Role, Enabled, Status). The pager and Rows picker always show, even on one page. Logs searches, filters and pages on the server (`Db::log_page`, two pages per load, never the prompt or reply text; `get_log` reads one record) and passes its own state to `TableControls`; server-side filters (Usage detail Requests) stay in their own filter row.
- Pick-one filters with a few options (time range, Mine / All users) use `Segmented` from `src/components/common.tsx`, not separate buttons.
- Dark theme only; colors come from the CSS variables in `src/styles/base.css`.
- Accessibility (WCAG 2.2 AA + Apple HIG): text must keep at least 4.5:1 contrast against its panel (use `--muted`/`dimmed`, not darker greys or low-alpha white), no font size below 12px, click targets at least 24px, never remove focus outlines without a `:focus-visible` replacement, and every icon-only button (`ActionIcon`, bare `<button>` with an icon) needs an `aria-label`. Global focus and reduced-motion rules live in `base.css`.

## Testing and verifying changes

- Rust: `cargo test`. Frontend has no test runner; run `npx tsc --noEmit` and check the page in a browser.
- Try the web UI without touching your real data: set `LLMETER_DB=<scratch>/llmeter.db`, set `port` in its `settings` table, run `target/debug/llmeter --daemon-worker`, create the admin through `POST /web/setup`, then `LLMETER_API=http://127.0.0.1:<port> npx vite` and open http://localhost:1420. The CLI (`llmeter model import/load`, `server stop`) reads `LLMETER_USERNAME`/`LLMETER_PASSWORD`.
- Starting the daemon on a new database begins an MLX venv install in the background (needs network). Kill it if you only want to test the UI.
- Inspect the running desktop app with the Tauri MCP server (`.mcp.json`, `@hypothesi/tauri-mcp-server`). Debug builds register `tauri-plugin-mcp-bridge` on 127.0.0.1:9223 (`lib.rs`, `mcp-bridge:default` capability); release builds do not. Run the app (`npm run tauri dev`), then use `driver_session` start, `webview_screenshot`, `webview_interact`, `webview_execute_js`.
- Build order matters for the embedded UI: `npm run build` first, then `cargo build`. Without `dist/` the binary serves a "web UI is not built" message.

## Git

- The GitHub remote may be named `main` instead of `origin` in a local checkout; check `git remote -v`, and write `refs/heads/main` when `main` is ambiguous.
- Commit subjects start with an uppercase verb: `ADD`, `UPDATE`, `FIX` (e.g. `FIX Linux and Windows build by gating the macOS-only Reopen event`).
- macOS-only Tauri items (e.g. `RunEvent::Reopen`) must be `cfg`-gated or Linux/Windows builds break.
- CI pins its runner images (`macos-*`, `ubuntu-*`, `windows-*`) in two matrices, `build` and `tauri-release`; change both. GitHub retires old images, and a job on a retired one is cancelled at once without a log.
