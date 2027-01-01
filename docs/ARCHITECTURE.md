# LLMeter Architecture

## Runtime Shape

LLMeter is a Tauri desktop app with a React + TypeScript frontend and a Rust backend. The frontend starts with first-run setup or login, then renders the control dashboard. The Rust backend owns persistence, API key auth, local HTTP server lifecycle, and the process-based `llama-server` residency adapter.

## Frontend

- `src/main.tsx` contains the Mantine app shell and pages: Dashboard, Models, Server, Logs, Admin, Profile, and Settings.
- Frontend-to-backend calls use Tauri `invoke` commands from `@tauri-apps/api/core`.
- Charts are simple CSS bars to avoid adding a charting dependency before license review.

## Backend

- `src-tauri/src/lib.rs` wires Tauri state and commands.
- `src-tauri/src/db.rs` manages SQLite migrations and CRUD operations.
- `src-tauri/src/server.rs` runs the OpenAI-compatible HTTP server with API-key authentication.
- `src-tauri/src/model_runtime.rs` keeps one selected model resident through `llama-server`; `src-tauri/src/inference.rs` proxies chat requests to that loaded model.
- `src-tauri/src/omlx.rs` writes the settings files of oMLX, the engine for MLX chat models: one server process and one folder (settings, prompt cache) per loaded model.
- `src-tauri/src/compact.rs` summarizes the older messages of a long conversation before they reach the model (setting: Compact long conversations).
- `src-tauri/src/skills.rs` parses skills: Claude-style `SKILL.md` text (front matter `name`, `description`, then instructions), stored in the `skills` table. Admins edit them on the Skills page (desktop); everyone can turn them on in Chat, which adds them to the system prompt.
- `src-tauri/src/auth.rs` centralizes key generation, hashing, timestamps, and approximate token counting. Passwords are stored as Argon2id PHC strings; accounts that still have the old salted SHA-256 hash are re-hashed with Argon2id the next time they sign in.

### Connections from other computers

`tls.rs` lets one port speak TLS and plain HTTP by looking at a connection's first byte. TLS is on when the host is not a loopback address. `<app-data>/tls` holds a certificate authority (`llmeter-ca.crt`, and its key, readable by the owner only) that is made once and limited to the names `localhost` and `*.local`; server certificates are made in memory per local address, so a new address needs no new trust. The `require_https` layer in `server.rs` refuses plain HTTP unless the client is this computer (loopback, or the same address on both ends) and redirects page loads. `POST /web/setup` works from this computer only. CORS is open on `/v1` and `/api` and off on `/web`, and the web UI is sent with a Content-Security-Policy. A web session ends after 30 days (`WEB_SESSION_TTL_SECS`) or when the password changes.

### Forgotten passwords

`db.rs` (the `impl Db` block after the main one) handles temporary passwords from an admin (`issue_temporary_password`, sets `users.must_change_password` and `temp_password_expires_at`), recovery codes (`recovery_codes` table, Argon2id hashes, `used_at` marks a spent code), the admin-only reset on this computer (`reset_admin_password_locally`, a Tauri command with no `/web` route) and the CLI's `user reset-password`. `login` refuses a locked username (`auth_attempts`: 5 failures in 15 minutes lock it for 15 minutes, separately for passwords and recovery codes) and an expired temporary password. A user who must change their password gets no web session from `/web/login`; they set a new one through `/web/change-password` (desktop: `change_password`) and then sign in. Every reset deletes the user's "Web session" key but not their API keys, and is logged to `auth_events`.

### Model fit (Import Model)

The Hugging Face browser estimates, before download, whether each version runs here. `hardware.rs` (`get_hardware_profile`) reports the memory a model may occupy and the memory bandwidth; `Db::speed_calibration` (`get_speed_calibration`) returns measured decode speeds from `request_logs`. `src/lib/modelFit.ts` reads each repo's structure (GGUF header through an HTTP Range request, or `config.json`), then computes memory = weights + KV cache(context) + runtime buffers, the largest context that fits, and decode tok/s = efficiency x bandwidth / (active weights + KV), with the efficiency per runtime calibrated from the logs. Both commands are desktop-only, like the rest of model download.

## Persistence

SQLite is stored under the Tauri app data directory as `llmeter.sqlite`. First launch creates tables for users, API keys, models, request logs, and settings. No default admin is seeded; the first admin is created through setup. Deleting a user keeps the `users` row (`deleted_at` set, renamed, password and keys removed) so that usage, costs and request logs keep their owner; `list_users` returns such rows with `deleted: true`.

`backup.rs` writes a backup as one SQLite file: `VACUUM INTO` copies the database while it is in use, and the chat files go into a `backup_files` table. `restore` checks the file, saves the current data to `<app-data>/backups`, copies the backup over the live database with SQLite's backup API, runs `Db::init` (so backups of older versions get the new columns) and swaps the sessions folder. The app then restarts, because loaded models and signed-in users belong to the old data. Commands: `list_backups`, `create_backup`, `restore_backup` (desktop only) and `llmeter backup` in the CLI.

## API Surface

- `GET /v1/models` (loaded models, with context window, default sampling values and thinking support; see Model information)
- `POST /v1/chat/completions` (`"stream": true` streams OpenAI `chat.completion.chunk` events as the model generates, ending with `data: [DONE]`; the usage chunk is sent only with `stream_options.include_usage`; `developer` messages join the leading system message)
- `POST /v1/messages` (Anthropic Messages format; `"stream": true` streams `text_delta` events, tool calls arrive as complete `tool_use` blocks at the end; a reply cut off at its token limit reports `max_tokens` and leaves out calls with unfinished arguments; images from tool results go in the user message after them, or become a note when the model cannot read images)

Chat requests may be up to 32 MB. MLX models take images only as base64 data, not as web addresses (an oMLX rule).

A streaming request that fails before generating (unknown model, bad parameters, full queue) gets a normal JSON error and status code. If the client disconnects mid-stream, generation stops and the request is logged with status 499.

### Reasoning effort

`POST /v1/chat/completions` takes `reasoning_effort` (`none`, `minimal`, `low`, `medium`, `high`, `xhigh`, `max`). When a model loads, `reasoning::detect` reads its chat template (llama-server `GET /props`, or the MLX folder's template file) for the levels it accepts and the variable that switches thinking off; the result is `LoadedModelStatus.reasoning`. `runtime_backend::prepare_payload` then replaces the field with `chat_template_kwargs`, moved to the nearest level the model has. Order of precedence: the request, the model's `reasoning_effort` load setting, the template's own default. Models without reasoning options ignore it. `/v1/messages` and `/api/v1/chat` have no field for it and use the load setting.

### Model information

Each entry of `GET /v1/models` keeps OpenAI's `id`, `object`, `created` and `owned_by` and adds what LLMeter knows about the loaded model. `model_info::describe` works it out once, at load. `null` always means unknown, never a guess.

| Field | Meaning |
| --- | --- |
| `type` | `llm`, `vlm`, `embedding`, `reranker` or `audio` |
| `input_modalities` | What the model accepts as LLMeter runs it: `text`, plus `image` for a GGUF with a projector or an MLX model with vision weights |
| `context_length` | Context window in use, in tokens. GGUF: what llama-server reports; MLX: the length chosen at load, else the model's own limit |
| `max_context_length` | The longest context the model was made for |
| `default_parameters` | `temperature`, `top_k`, `top_p`, `min_p`, `repeat_penalty`, `presence_penalty` that apply when a request does not name them. GGUF: read from llama-server (`GET /props`), so its built-in defaults are included. MLX: the load settings; a value that is not set there is `null` and mlx-lm's own default applies. `null` as a whole for embedding and reranker models |
| `reasoning` | `supported`; `levels` for `reasoning_effort` (empty = thinking is only on or off); `can_disable` (`none` turns it off); `default_enabled` (whether the model thinks when a request does not say) and `default_effort` (its level then): the load setting, else what the chat template states, else `null`. llama-server turns `enable_thinking` on by itself, so a model whose template defaults to off (Gemma 4) thinks by default as GGUF but not as MLX. `null` as a whole when the chat template could not be read |

`GET /v1/models` lists only loaded models, because clients take every entry as ready to use. `GET /web/models` (any valid API key) lists all imported models; each has the same `reasoning` object, read from the model's files by `model_info::describe_files` (MLX: the folder's template; GGUF: `tokenizer.chat_template` in the header). There the default is always the model's own, not a load setting. The model list and the Info tab on the Server & models page, `llmeter model list` and `npm run cli -- ls` show it.

### Request queue limits

Each loaded model runs `max_concurrency` requests at once; the rest wait in order. Settings → Runtime caps the wait: `max_queue_length` (default 32, 0 = no limit) refuses further requests with **429**, and `queue_timeout_secs` (default 600, 0 = no limit) fails a request that waited too long with **503**. Both apply to chat and embeddings.

### Usage limits

Admins can limit cost (US dollars) and tokens a day and a month, and requests a minute, for each user and each API key (`usage_limits` table; desktop only, `set_usage_limit`). Two targets with scope `user` are set in Settings: `EVERY_USER` (-1), the limits each user gets, and `ANONYMOUS_USER` (0), shared by all requests while no API key is required. Field by field, a user's own limit replaces the one of `EVERY_USER`; empty keeps it and 0 means no limit. API keys do not get the limits of `EVERY_USER` themselves, but their user's limits cover all their keys and app chats. `Db::usage_limits` returns the limits that apply and, in `own`, what was set.

`limits::admit` checks them before a request joins the queue, in `run_chat_with` and the embeddings handler, so the API, the web chat and the desktop chat all go through it; a refused request is logged and answered with **429**. Usage is what `request_logs` holds that also counts for cost, read through the covering index `idx_request_logs_cost`; days and months follow this computer's time zone. Cost uses the current prices, so a price change also changes what was spent this month, and a model without a price adds nothing (Settings warns about those). Usage is counted when a request ends, so requests already running can go past a limit. Requests a minute are counted in memory.

- `GET /` web UI (the same React app as the desktop app, embedded from `dist/` at build time)
- `GET /web/chat/sessions` (a folder's chats without their messages), `GET /web/chat/messages` (the last `limit` messages before index `before`), `POST /web/chat/sessions` (`messages` replace the stored ones from `messageStart` on; without `messages` the stored ones stay), `POST /web/chat/messages` (adds a reply at the end)
- `POST /web/chat` (streaming chat, Server-Sent Events: `delta`, `done`/`error`), `POST /web/chat/cancel`, `GET /web/settings`
- `GET /web/skills` (signed-in users: skills for the Skills page and the Chat skills picker)
- `GET /web/setup-state`
- `POST /web/setup`
- `POST /web/login`
- `GET /web/dashboard` (`cost` in the reply prices the same usage with `model_prices`; see `summarize_cost` in `db.rs`)
- `GET /web/logs` (the newest 500 logs with their full prompts and replies, for the CLI's `--json`; can be hundreds of megabytes)
- `GET /web/logs/page` (Logs page: `limit`, `offset`, `search`, `user`, `model`, `endpoint`, `status` (`ok` or `error`); search and filters cover every log. Returns `logs` without prompts and replies, `total`, `matched`, and the `users` / `models` / `endpoints` choices)
- `GET /web/logs/detail?id=` (one log with its prompt and reply; users who are not admins only get their own)
- `GET /web/usage-detail` (Overview "Usage detail" view: `scope`, `start_ts`, `end_ts`, `filter_user_id` (admins), `models` (newline-separated), `search`, plus Requests-table-only `request_model`, `request_user_id`, `request_endpoint`, `request_status` (`ok` = below 400, `error` = 400 and up); returns totals, per-model and daily usage, the newest 500 requests that also pass the table filters (without prompt text), `request_match_count`, and the `request_users` / `request_endpoints` choices for those filters)
- `GET /web/queue` (the caller's queued and running model requests; admins may pass `scope=all`)

Both endpoints require `Authorization: Bearer <api_key>`.

## Commercialization Guardrails

- Node production dependencies are checked with `npm run license:node`. OFL-1.1 is allowed for the bundled `@fontsource` fonts.
- Rust dependencies are checked with `cargo deny --manifest-path src-tauri/Cargo.toml check licenses`.
- User-imported model weights are not redistributed by the app; bundled model weights must be reviewed separately.
