# Changelog

## 0.1.0

- Added Tauri + React + TypeScript scaffold.
- Added Mantine UI shell with Dashboard, Models, Server, Logs, Admin, Profile, and Settings pages.
- Added SQLite persistence and first-run migrations.
- Added user, role, API key, model, settings, and request log data flows.
- Added OpenAI-compatible `GET /v1/models` and non-streaming `POST /v1/chat/completions` endpoints.
- Added process-based `llama.cpp` adapter configuration.
- Added commercial-use dependency license gates for Node and Rust.

## Unreleased

- Changed the Load Model dialog (Server tab): picking a model now opens its load settings beside the list (context length, auto-eject, KV cache lifetime, KV cache reuse, prompt cache RAM, KV cache types, flash attention, draft model), and the model loads only when you press Load model. The Models tab section is now "KV cache & acceleration", with "KV cache lifetime (min)" (clear the KV cache after that many idle minutes) as its first field.
- Added first-run admin setup; no default admin is seeded.
- Added desktop login screen before the application dashboard.
- Added dark visual styling for desktop and web.
- Added browser-viewable dashboard served by the local API server at `/`.
- Added web setup and login endpoints plus authenticated web data endpoints: `/web/setup-state`, `/web/setup`, `/web/login`, `/web/dashboard`, and `/web/logs`.
- Added admin-only model Load/Eject controls on the Models page.
- Added a multi-model runtime that starts one private `llama-server` process per loaded GGUF model and keeps each model resident in RAM until ejected.
- Routed chat completions through the public LLMeter port by model name, then internally proxies to the matching private `llama-server` process.
- Added a Queue page (desktop and web) where each user sees their own requests waiting for or running on a model, with their place in line and how busy each model is. Admins can switch to all users. Backed by `queue_status` / `GET /web/queue`.
- Added token-by-token streaming (`"stream": true`) to the public `POST /v1/chat/completions` and `POST /v1/messages` endpoints, including tool calls; a client disconnect stops generation.
- Changed the UI to meet WCAG 2.2 AA and Apple HIG basics: text contrast of at least 4.5:1, no text smaller than 12px, a visible keyboard focus ring, the system Reduce Motion setting honored, accessible names on icon-only buttons and sidebar items, and 24px minimum click targets.
- Changed password storage to Argon2id; existing SHA-256 password hashes are upgraded automatically at the next sign-in.
- Added per-model queue limits (Settings → Runtime): a full queue answers 429 and a request that waits too long answers 503.
