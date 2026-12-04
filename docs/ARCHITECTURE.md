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
- `src-tauri/src/chat_service.rs` runs the in-app chat. With **Tools** on, it offers the MCP tools to the model, runs each `tool_calls` entry through `mcp.rs` and sends the results back, up to 8 rounds.
- `src-tauri/src/mcp.rs` is the MCP (Model Context Protocol) client. Servers are configured on the **Tools** page using Claude Desktop's `mcpServers` JSON (stored in `settings.mcp_servers`); stdio servers run as child processes, `url` servers use Streamable HTTP. Connections open lazily and are kept in `ModelRuntime::mcp` until the configuration changes or `shutdown_all()`. Only admins can run tools, and only with local models.
- `src-tauri/src/skills.rs` parses skills: Claude-style `SKILL.md` text (front matter `name`, `description`, then instructions), stored in the `skills` table. Admins edit them on the Tools page (desktop); everyone can turn them on in Chat, which adds them to the system prompt.
- `src-tauri/src/auth.rs` centralizes key generation, hashing, timestamps, and approximate token counting.

## Persistence

SQLite is stored under the Tauri app data directory as `llmeter.sqlite`. First launch creates tables for users, API keys, models, request logs, and settings. No default admin is seeded; the first admin is created through setup.

## API Surface

- `GET /v1/models`
- `POST /v1/chat/completions`
- `GET /` web UI (the same React app as the desktop app, embedded from `dist/` at build time)
- `POST /web/chat` (streaming chat, Server-Sent Events: `delta`, `tool`, `done`/`error`; `use_tools: true` enables MCP tools for admins), `POST /web/chat/cancel`, `GET /web/settings`
- `GET /web/mcp/status` (admins: configured MCP servers, connection state and tools)
- `GET /web/skills` (signed-in users: skills for the Tools page and the Chat skills picker)
- `GET /web/setup-state`
- `POST /web/setup`
- `POST /web/login`
- `GET /web/dashboard`
- `GET /web/logs`

Both endpoints require `Authorization: Bearer <api_key>`.

## Commercialization Guardrails

- Node production dependencies are checked with `npm run license:node`.
- Rust dependencies are checked with `cargo deny --manifest-path src-tauri/Cargo.toml check licenses`.
- User-imported model weights are not redistributed by the app; bundled model weights must be reviewed separately.
