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

- Chat now shows when each of your messages was sent, on the right of the message (date and time). It was already saved with the chat but only visible on hover.
- Added forgotten-password recovery (no email needed):
  - **Admin reset.** Users & keys has a Reset password button per user. It gives the user a one-time temporary password (works for 24 hours); signing in with it opens a "Choose a new password" screen and no session starts until they do. `admin_reset_password` (desktop only).
  - **Recovery codes.** Profile has a Recovery codes card: 8 one-time codes, shown once, made after entering your password; making new ones cancels the old set. The first admin gets codes right after setup, and anyone without codes is asked once after signing in. "Forgot password?" on the login screen resets a password with a code, in the desktop app and in the browser.
  - **Reset on this computer.** In the desktop app only, "Forgot password?" also offers This computer: set a new password for an admin account without the old one. There is no HTTP route for it, so the browser UI cannot do it.
  - **CLI.** `llmeter user reset-password <username>` prints a temporary password without an admin sign-in (it needs the LLMeter database on that computer).
  - Codes and temporary passwords are stored only as Argon2id hashes and each works once. Every reset deletes the user's "Web session" key (signs them out of the browser) but leaves their API keys alone. Five wrong passwords, or five wrong recovery codes, within 15 minutes lock that username for 15 minutes (the web routes answer 429); an admin reset clears the lock. Resets, new codes and lockouts are written to the `auth_events` table and listed under Password activity in Users & keys.

- Every table now has the same controls: column filters, search, a Rows picker and Previous / Next (always shown, even on one page), plus a Clear button and an "x of y" count while anything is narrowed. Filters: Users (Role, Enabled), API keys (User), Personal API keys (Label), Available models (Status, Type, Format), Queue (Status, Model, User for admins, From), Logs (User, Model, Endpoint, Status; on top of the server search), Overview model breakdown (Model), Usage detail By model (Errors, plus search and paging it lacked) and Requests (search added next to its server-side filters). Built into `useTableState` (`filters` option) and `TableControls`.
- Chat replies now show their stats next to the Copy / Delete buttons: speed (tok/s, the runtime's own figure when it reports one), output tokens, total time, time to first token, stop reason (EOS, Max tokens, Stopped by user, ...) and the time the reply ended. Fixed those stats disappearing after switching chats or reopening the app: saved chat sessions now keep each message's `meta` (`ChatMessageRecord.meta`). Replies saved before this fix only show their end time.
- Added filters to the Requests table in Usage detail: model, user (admins), endpoint and status (All / OK / Errors), with a Clear filters button. They narrow only that table, not the totals, donuts or trend. The server applies them before the 500-row limit, so the count ("6 of 120 requests") and paging cover every match. Reset clears them too, and the CSV export lists them.
- Fixed Usage detail sometimes opening empty: `useAsyncData` now reloads when its `enabled` flag turns on, so a view that stays mounted (like this dialog) loads when it opens.
- The Queue page's Mine / All users switch now uses the same joined segmented control as the Overview and Usage detail time range, instead of two separate buttons. The control is one shared component (`Segmented` in `src/components/common.tsx`, styles in `components.css`), and its keyboard focus ring is drawn inside each button so the group does not clip it.
- Added a Details button to each Overview donut panel. It opens a "Usage detail" view with its own filters (whose usage, any set of models, time range with custom dates, and a search over prompt, reply, user, API key and endpoint), readouts (requests, tokens, tokens per request, average speed, errors), the three donuts (click a model to filter), a daily trend, a sortable per-model table and the matching requests, plus CSV export. Backed by `usage_detail` / `GET /web/usage-detail`.
- Fixed MLX models that mlx-lm cannot load (for example an unsupported architecture such as `qwen4_moe`) being reported as loaded. mlx-lm answers `/health` even after its loading thread dies, so the load now waits for a one-token warmup request and fails with mlx-lm's own error instead of leaving chats hanging with the GPU idle.
- Added a menu bar (macOS) / system tray icon. It stays while the window is closed; a left click opens a small status panel under the icon (server address and state, remote access on/off, API key required or not, parallel requests and queue limits, each loaded model with its load settings, and per-model queue counts). It refreshes every 2 s and closes when it loses focus or on Escape. Right click: Open LLMeter / Quit. Code: `src-tauri/src/tray.rs`, `src/pages/TrayPanel.tsx`.
- Restyled the whole app in the "Instrument" look: graphite panels, amber accent with cyan and violet for data, IBM Plex Sans/Mono and Barlow Condensed for labels, bundled with the app (no network fonts). The theme lives in `src/theme/index.ts`; colors stay in `src/styles/base.css`.
- Reworked the Overview: one filter bar (who, model, range), an odometer for total tokens with input/output/request readouts, a Loaded models card with running/queued slots, and the three donut panels (requests by model, tokens by model, input vs output) restyled. Export CSV moved to the page header.
- Sidebar groups pages into Use and Manage and shows the API server state and address; Server and Admin pages are renamed "Server & models" and "Users & keys", and Admin's create forms moved into "New user" / "New API key" dialogs.
- The "API key created" dialog now shows a ready-to-run curl example. Logs columns are picked from a menu; tables hide paging when everything fits on one page.
- Debug builds include the Tauri MCP bridge (`tauri-plugin-mcp-bridge`, 127.0.0.1:9223) so Claude Code can screenshot and drive the running app; release builds do not. Tauri is now 2.12.
- Changed API key creation (Profile and Admin): the new key now opens in a dialog that shows the whole key with a Copy button and a "shown only once" warning; it closes only with its button, not by Escape or clicking outside.
- Replaced browser `confirm()` prompts (delete API key, delete downloaded model) with in-app confirm dialogs; Admin create/edit/delete actions show loading states and a toast, and admins can no longer disable, delete or demote their own account from the UI.
- Polished dialogs: sentence-case titles, centered, Enter submits, Cancel is focused first on destructive confirms, empty names cannot be saved; login and setup use real forms with autocomplete; Settings shows "Settings saved" as a toast; added aria-labels / aria-pressed to icon-only and toggle buttons (Chat, Models downloads, Dashboard).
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
