# Project Structure

LLMeter is a Tauri 2 desktop application. The Rust backend serves a local LLM via llama.cpp and exposes an OpenAI-compatible HTTP API; the React/TypeScript frontend provides the management UI rendered inside the Tauri webview.

---

## Root

```
LLMeter/
├── index.html              # Vite HTML entry point (mounts #root for React)
├── vite.config.ts          # Vite build config (React plugin, Tauri dev server)
├── tsconfig.json           # TypeScript compiler config
├── package.json            # Frontend dependencies & scripts
├── package-lock.json
├── deny.toml               # cargo-deny license/advisory policy
├── .gitignore
├── .cargo/
│   └── config.toml         # Cargo workspace settings (linker flags, etc.)
├── figures/
│   └── icon.png            # Source app icon
├── docs/                   # Project documentation
├── scripts/                # Node utility scripts
├── website/                # Landing page (static, no build step; open index.html). English in `index.html`, Traditional Chinese in `zh/index.html`: change both. The user manual is `docs/index.html` and `zh/docs/index.html`; its contents list and search are built from the headings. For a release, add its version as the first `<option>` and to the introduction in both languages, then mark only what changed: `data-until="0.2.0"` on text that was last true in 0.2.0, `data-from="<new version>"` on what replaces it. After editing it, run `node scripts/check-docs.mjs`, which compares the two languages and checks links. `pages.yml` publishes it to GitHub Pages. Screenshots use demo data
└── src-tauri/              # Tauri / Rust backend
    src/                    # React / TypeScript frontend
```

---

## Frontend — `src/`

```
src/
├── main.tsx                # App entry point — all pages, state, and Tauri command calls (~3 200 lines)
├── types.ts                # Shared TypeScript type definitions
├── constants.ts            # App-wide constants
├── vite-env.d.ts           # Vite client type references (CSS imports, env vars)
├── assets/model-logos/     # Model family logos (from Lobe Icons, see NOTICE)
├── components/
│   ├── common.tsx          # Shared UI components (ErrorCard, etc.)
│   ├── Markdown.tsx        # Markdown of chat replies and skills (react-markdown); treats the text as untrusted
│   └── FitRadar.tsx        # Model fit radar, memory bar and fit card (Import Model)
├── hooks/
│   ├── useAsyncData.ts     # Generic async data-loading hook
│   ├── useModelFit.ts      # Machine profile + per-repo fit estimates for Import Model
│   └── useTableState.ts    # Filters + search + pagination state for tables (pairs with TableControls)
├── lib/
│   ├── modelFit.ts         # GGUF header / config.json parsing, memory, speed and calibration estimates
│   ├── modelLogo.ts        # Model logo by name or publisher, Hugging Face avatars for the rest
│   └── pagination.ts       # Table pagination and search helpers
└── styles/                 # Modular CSS (loaded via styles/index.css)
    ├── index.css           # @import barrel for all style modules
    ├── base.css            # CSS variables, body reset, utility classes
    ├── auth.css            # Login / register pages, Mantine input/button overrides
    ├── layout.css          # Top bar, tab bar, page shell, content wrappers
    ├── chat.css            # Chat sidebar, messages, composer, markdown renderer
    ├── models.css          # Model cards, load-settings panel, HuggingFace browser
    ├── dashboard.css       # Usage charts, metric cards, date-range picker
    ├── settings.css        # Settings modal, storage path row, settings panel
    └── components.css      # Tables, filter rail, notice/secret cards, bar charts
```

### Frontend dependencies

| Package | Version | Purpose |
|---|---|---|
| react | ^19.2 | UI framework |
| react-dom | ^19.2 | DOM renderer |
| @mantine/core | ^8.3 | Component library |
| @mantine/hooks | ^8.3 | Utility hooks |
| @tauri-apps/api | ^2.10 | Tauri IPC (`invoke`, `listen`, events) |
| bootstrap-icons | ^1.13 | Icon font |

---

## Backend — `src-tauri/src/`

```
src-tauri/src/
├── main.rs             # Binary entry: CLI dispatch → daemon → tauri::run (~22 lines)
├── lib.rs              # Tauri commands, IPC handlers, HuggingFace download logic (~1 630 lines)
├── auth.rs             # Password hashing, JWT-style session tokens, role checks (~50 lines)
├── cli.rs              # CLI command dispatch (user/model/key/server subcommands) (~505 lines)
├── db.rs               # SQLite via rusqlite — models, users, API keys, sessions, usage (~1 065 lines)
├── hardware.rs         # Machine profile for model fit: usable memory, bandwidth, runtimes
├── chat_store.rs       # Chat JSON files: list without messages, load some messages, save part of a chat
├── inference.rs        # Chat completion request/response types, token helpers (~465 lines)
├── llama_server.rs     # Finds a llama-server that runs, or installs the official llama.cpp build
├── download.rs         # Downloads, checks (SHA-256) and unpacks runtimes into <app-data>/runtimes
├── omlx.rs             # Settings files and arguments of oMLX (MLX chat models)
├── compact.rs          # Summarizes older messages when a chat nears the context length
├── tls.rs              # HTTPS for other computers: certificates and the listener that takes TLS and HTTP
├── skills.rs           # SKILL.md parsing for skills (instruction packs added to the system prompt)
├── model_runtime.rs    # llama-server process lifecycle (start/stop/health) (~396 lines)
├── server_link.rs      # Finds the server the app or `llmeter server start` runs on this computer
├── shared_server.rs    # Lets the desktop app work on the command-line server
├── server.rs           # Axum HTTP server — OpenAI-compatible /v1/ routes (~1 733 lines)
└── types.rs            # Shared Rust types and Serde structs (~265 lines)
```

### Rust dependencies

| Crate | Purpose |
|---|---|
| tauri 2.x | Desktop shell, IPC, file/window APIs |
| axum 0.8 | OpenAI-compatible HTTP server |
| tokio 1.x | Async runtime (multi-thread, signals, process) |
| rusqlite 0.37 (bundled) | SQLite database |
| reqwest 0.12 | HuggingFace API and model downloads |
| serde / serde_json | Serialisation |
| tower-http | CORS middleware for the HTTP server |
| tracing / tracing-subscriber / tracing-appender | Structured logging |
| sha2, rand | Password hashing and token generation |
| base64 | Token encoding |

---

## Backend resources — `src-tauri/`

```
src-tauri/
├── Cargo.toml              # Rust workspace manifest
├── Cargo.lock
├── build.rs                # Tauri build script
├── tauri.conf.json         # App metadata, bundle config, permissions
├── capabilities/
│   └── default.json        # Tauri capability grants (filesystem, shell, etc.)
├── gen/schemas/            # Auto-generated Tauri ACL/capability JSON schemas
├── icons/                  # All platform icon sizes (macOS .icns, Windows .ico, iOS, Android)
└── build.rs                # Embeds ../dist (the built React UI) so the API server can serve it
```

---

## Scripts — `scripts/`

```
scripts/
└── llmeter-cli.mjs        # Node wrapper that invokes the Tauri binary as a CLI tool
```

---

## Docs — `docs/`

```
docs/
├── ARCHITECTURE.md         # System architecture overview
├── CHANGELOG.md            # Version history
├── CLI.md                  # CLI quick-reference
├── CLI_MANUAL.md           # Full CLI manual
├── SPEC.md                 # Feature specification
├── TEST_PLAN.md            # Manual and automated test plan
└── TODO.md                 # Backlog and known issues
```

---

## Data Flow

```
User (GUI)
  └─► React (main.tsx)
        └─► invoke() / listen()          [Tauri IPC]
              └─► lib.rs (Tauri commands)
                    ├─► db.rs            [SQLite — models, users, keys, usage]
                    ├─► model_runtime.rs [llama-server process]
                    └─► server.rs        [Axum HTTP — /v1/chat/completions, etc.]

External Client (curl / OpenAI SDK)
  └─► server.rs (/v1/ routes)
        ├─► auth.rs                      [API key validation]
        └─► model_runtime.rs             [forward to llama-server]
```

---

## Key Architectural Decisions

- **Single binary, three modes** — the Tauri binary acts as a GUI app, a CLI tool (`user`/`model`/`key`/`server` subcommands), or a headless daemon (`--daemon-worker`), selected before Tauri initialises.
- **llama-server as a subprocess** — inference is delegated to a `llama-server` process managed by `model_runtime.rs`. The Tauri process proxies/streams responses.
- **SQLite for all state** — users, API keys, loaded-model config, and usage logs are stored in a single SQLite file under the OS data directory. Chats are JSON files in the `sessions` folder next to it; `chat_files.rs` keeps their attachments in `<chat>.files/`.
- **mmproj auto-download** — when downloading a GGUF from HuggingFace, `fetch_hf_repo_meta` checks the repo for an mmproj file and downloads it automatically after the main model; the file is excluded from the manual download list in the UI.
