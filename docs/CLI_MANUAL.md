# LLMeter CLI Manual

The `llmeter` binary doubles as a command-line administration tool. When the first positional argument is a recognised command group, the application runs headlessly — no GUI window opens.

---

## Table of Contents

- [Authentication](#authentication)
- [Global Options](#global-options)
- [Server Commands](#server-commands)
- [User Commands](#user-commands)
- [Model Commands](#model-commands)
- [API Key Commands](#api-key-commands)
- [Queue, Usage and Log Commands](#queue-usage-and-log-commands)
- [Limit and Price Commands](#limit-and-price-commands)
- [Settings Commands](#settings-commands)
- [Skill Commands](#skill-commands)
- [Backup Commands](#backup-commands)
- [Exit Codes](#exit-codes)

---

## Authentication

Every command requires admin credentials, except `user reset-password`. Supply them as flags or environment variables.

### Flags

```bash
llmeter <command> -u <username> -p <password>
# or
llmeter <command> --username <username> --password <password>
```

### Environment variables

```bash
export LLMETER_USERNAME=admin
export LLMETER_PASSWORD=yourpassword
llmeter <command>
```

Using environment variables avoids exposing the password in your shell history.

---

## Global Options

| Flag | Short | Env var | Description |
|------|-------|---------|-------------|
| `--username` | `-u` | `LLMETER_USERNAME` | Admin username |
| `--password` | `-p` | `LLMETER_PASSWORD` | Admin password |
| `--db` | | `LLMETER_DB` | Override the database file path |
| `--help` | `-h` | | Print help and exit |

### Default database path

| Platform | Path |
|----------|------|
| macOS | `~/Library/Application Support/com.local.llmeter/llmeter.sqlite` |
| Linux | `~/.local/share/com.local.llmeter/llmeter.sqlite` |
| Windows | `%APPDATA%\com.local.llmeter\llmeter.sqlite` |

---

## Server Commands

Start, stop, and inspect the background HTTP API server without opening the GUI.

### `server start`

Spawns the HTTP API server as a background process and returns once it answers. The server keeps running when the desktop app is opened or quits.

```bash
llmeter server start -u <username> -p <password>
```

**Output:**
```
server started (pid=12345) → http://127.0.0.1:1234
```

If the server is already running the command reports it without starting a second instance:
```
server already running (pid=12345) → http://127.0.0.1:1234
```

While this server runs, the desktop app works on it: loading models, Chat, the queue, runtime logs and downloads. Models that were loaded in the app move to the server. The app and the server must be the same version; otherwise the app can only stop it.

A server started with the app's Start button stops when the app quits, and the command says so. For one that outlives the app, stop it there and run `server start`.

The command fails when another program uses the port.

The server process runs silently with no terminal output. A PID file is written to the same directory as the database (`llmeter-daemon.pid`).

---

### `server stop`

Stops the background server and its models, and removes the PID file. On macOS and Linux it sends SIGTERM; on Windows it ends the processes with `taskkill /F /T`. If the desktop app runs the server, only the server stops and the app stays open; models loaded in the app stay loaded.

```bash
llmeter server stop -u <username> -p <password>
```

**Output:**
```
server stopped (pid=12345)
```

---

### `server status`

Shows whether the server is running, its PID, and its configured address.

```bash
llmeter server status -u <username> -p <password>
```

**Output (running):**
```
running  pid=12345  http://127.0.0.1:1234
```

**Output (stopped):**
```
stopped  configured: 127.0.0.1:1234
```

---

## User Commands

### `user list`

Lists all user accounts.

```bash
llmeter user list -u <username> -p <password>
```

**Output:**
```
ID     Username             Display Name              Role     Enabled
────────────────────────────────────────────────────────────────────
1      admin                Administrator             admin    yes
2      alice                Alice Smith               user     yes
3      bob                  Bob Jones                 user     no
```

---

### `user usage`

Shows what each user has used today and this month: tokens and cost, followed by the limit when there is one. With a username it shows only that user. Days start at midnight on this computer. Anonymous requests are listed when there are any this month.

```bash
llmeter user usage -u <username> -p <password> [<name>]
```

---

### `user create`

Creates a new user account.

```bash
llmeter user create -u <username> -p <password> \
  --new-username <u> \
  --new-password <p> \
  [--display-name <n>] \
  [--role user|admin]
```

| Flag | Required | Default | Description |
|------|----------|---------|-------------|
| `--new-username` | Yes | | Login username for the new account |
| `--new-password` | Yes | | Password (must meet strength requirements) |
| `--display-name` | No | same as username | Human-readable name |
| `--role` | No | `user` | Role: `user` or `admin` |

**Password requirements:** 12+ characters, uppercase, lowercase, number, and symbol.

**Example:**
```bash
llmeter user create -u admin -p adminpass \
  --new-username alice \
  --new-password "Str0ng!Pass#2024" \
  --display-name "Alice Smith" \
  --role user
```

**Output:**
```
created user 'alice' (id=2)
```

---

### `user delete`

Permanently deletes a user account and all their API keys. Their usage and request logs are kept, shown under their name with "(deleted)". The username can be used again.

```bash
llmeter user delete -u <username> -p <password> --id <id>
```

| Flag | Required | Description |
|------|----------|-------------|
| `--id` / `-i` | Yes | ID of the user to delete (from `user list`) |

**Example:**
```bash
llmeter user delete -u admin -p adminpass --id 3
```

**Output:**
```
deleted user id=3 (their usage and request logs are kept)
```

---

### `user reset-password`

For a forgotten password. Gives the account a one-time temporary password that works for 24 hours; signing in with it asks for a new password. Needs no admin sign-in, because it reads the LLMeter database on this computer directly. The user's browser sessions are signed out; their API keys keep working.

```bash
llmeter user reset-password <username>
```

**Output:**
```
Temporary password for 'admin': Kp7d-Qm3x-Tz9a-Hb2w
It works for 24 hours. Sign in with it and you will be asked to choose a new password.
Browser sessions for this user were signed out; API keys keep working.
```

---

### `user update`

Changes a user. Only the options given change.

```bash
llmeter user update <name> [--new-username <u>] [--display-name <n>] [--role user|admin] [--enabled yes|no] [--new-password <p>]
```

### `user events`

Lists the latest 500 password resets and other sign-in events.

### `user recovery-codes`

Shows how many recovery codes are left for the account that signs in. `--generate` prints new ones once; the old ones stop working.

---

## Model Commands

### `model list`

Lists all imported model records.

```bash
llmeter model list -u <username> -p <password>
```

**Output:**
```
ID     Name                                     Format   Status   Thinking
────────────────────────────────────────────────────────────────────────────────────────────────────
1      llama-3.2-3b-instruct-q8_0               gguf     ready    no
2      Qwen4-35B-A3B-MLX-4bit                   mlx      ready    off/low/high/xhigh (default high)
```

**Thinking** lists the `reasoning_effort` choices the model has, read from its files, so it also works for models that are not loaded. `off/on` means the model has no levels, `no` that it cannot think, and `-` that it has no chat template to read. `off` is `none` in requests and in `--reasoning-effort`.

---

### `model import`

Registers a local GGUF file as an importable model.

```bash
llmeter model import -u <username> -p <password> --path <path>
```

| Flag | Required | Description |
|------|----------|-------------|
| `--path` / `-f` | Yes | Absolute path to the `.gguf` file |

**Example:**
```bash
llmeter model import -u admin -p adminpass \
  --path /Users/you/models/llama-3.2-3b-q8_0.gguf
```

**Output:**
```
imported model 'llama-3.2-3b-q8_0' (id=1)
```

---

### `model download`

Adds models from Hugging Face to the download queue of the running server or app, which downloads them one after another. A split GGUF and its vision projector count as one download. An MLX repo is downloaded whole; from a GGUF repo you get the chosen version and every file that is not weights. Python files are never downloaded. A model that is already queued or downloaded is refused; other versions (quantizations) of the same repo are not.

```bash
llmeter model download -u <username> -p <password> <owner/repo>... [--file <version>] [--no-mmproj]
```

| Flag | Required | Description |
|------|----------|-------------|
| `--file` | When the repo has several versions | Part of the version's name, such as `Q4_K_M`. Without it, the error lists the versions |
| `--no-mmproj` | No | Leaves out the vision projector |

### `model downloads`

Shows the queue: ID, status, downloaded size and errors. The queue is forgotten when the server or app quits.

### `model cancel-download`

Stops a running download, or takes a waiting one out of the queue.

```bash
llmeter model cancel-download -u <username> -p <password> --id <id>
```

---

### `model delete`

Removes a model and deletes the files LLMeter downloaded or copied for it, including its cache. Files you imported from another folder stay. Files that another version of the same repo uses are kept. Unload the model first if it is loaded.

```bash
llmeter model delete -u <username> -p <password> --id <id>
```

| Flag | Required | Description |
|------|----------|-------------|
| `--id` / `-i` | Yes | ID of the model to remove (from `model list`) |

**Example:**
```bash
llmeter model delete -u admin -p adminpass --id 2
```

**Output:**
```
deleted model id=2 and the files LLMeter stored for it
```

---

### `model load`, `model unload`, `model status`

Load a model into the running server, unload one or all, and show what is loaded. `llmeter --help` lists the load options.

### `model scan`

Finds models that were copied into the model folder.

### `model set-mmproj`

Sets a model's vision projector. `--path none` removes it.

```bash
llmeter model set-mmproj (--name <n> | --id <id>) --path <mmproj.gguf>
```

### `model refresh-type`

Reads a model's type from Hugging Face again (`--name` or `--id`).

### `model logs`

Prints the runtime logs of the running server. `--clear` clears them.

---

## API Key Commands

### `key list`

Lists API keys. Optionally filtered to a single user.

```bash
llmeter key list -u <username> -p <password> [--user-id <id> | --user <name>]
```

| Flag | Required | Description |
|------|----------|-------------|
| `--user-id` / `-i` | No | Filter to keys belonging to this user ID |
| `--user` / `-U` | No | Filter to keys belonging to this username |

**Output:**
```
ID     Prefix           User                      Label                Enabled
────────────────────────────────────────────────────────────────────────
1      ais_3f7a92b1c4   alice                     production           yes
2      ais_88d1e0fa22   alice                     dev-local            yes
3      ais_cc4590b7d3   bob                       my-app               no
```

---

### `key create`

Creates a new API key for a user. **The full key is shown only once.**

```bash
llmeter key create -u <username> -p <password> \
  --user-id <id> \
  --label <label>
```

| Flag | Required | Description |
|------|----------|-------------|
| `--user-id` / `-i` | Yes | ID of the user to create the key for |
| `--label` / `-l` | Yes | Human-readable label for the key |

**Example:**
```bash
llmeter key create -u admin -p adminpass \
  --user-id 2 \
  --label "production"
```

**Output:**
```
created API key for user id=2
  label  : production
  prefix : ais_3f7a92b1
  key    : ais_3f7a92b1c4e5d6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b1c2d3e4f5a6b7c8d9e0f
  (save this key — it will not be shown again)
```

---

### `key delete`

Revokes and permanently deletes an API key.

```bash
llmeter key delete -u <username> -p <password> --id <id>
```

| Flag | Required | Description |
|------|----------|-------------|
| `--id` / `-i` | Yes | ID of the key to delete (from `key list`) |

**Example:**
```bash
llmeter key delete -u admin -p adminpass --id 3
```

**Output:**
```
deleted API key id=3
```

---

## Queue, Usage and Log Commands

### `queue list`

Lists the requests that run or wait now, of all users. Needs the running server.

### `usage show`

Shows requests, tokens and cost, in total and per model.

```bash
llmeter usage show [--days <n>] [--user <name>] [--model <name>]
```

### `log list`

Lists the latest requests, 20 unless `--limit` says otherwise (at most 500). `--detail` prints the whole input and output.

```bash
llmeter log list [--search <text>] [--limit <n>] [--detail]
```

---

## Limit and Price Commands

### `limit list`

Lists the limits that apply, with how much is used.

### `limit set`

Sets the limits of one target: a username, `--every-user` (the default for every user), `--anonymous` (requests without an API key) or `--key <id>`.

```bash
llmeter limit set (<name> | --every-user | --anonymous | --key <id>) \
  [--requests-per-minute <n>] [--tokens-per-day <n>] [--tokens-per-month <n>] \
  [--cost-per-day <dollars>] [--cost-per-month <dollars>]
```

Options that are left out keep their value. `none` removes a limit, so the one for every user applies again; `0` frees one user from it.

### `price list`, `price set`, `price clear`

Model prices in US dollars per million tokens. `price list` includes models that are hidden on the Model pricing page, but not deleted ones; `price set` brings a deleted one back.

```bash
llmeter price set <model> --input <dollars> --output <dollars>
llmeter price clear <model>
```

---

## Settings Commands

### `settings show`

Prints all settings, the default sampling values and where the files are.

### `settings set`

Takes the names that `settings show` prints. Options that are left out keep their value; `none` clears one. For `--reasoning-effort`, `none` is a level, so clear it with an empty value (`--reasoning-effort ""`).

```bash
llmeter settings set --port 8080 --require-api-key yes --temperature 0.7
```

A new address applies when the server starts again. Engine paths and `--max-concurrency` apply when a model loads.

---

## Skill Commands

```bash
llmeter skill list
llmeter skill show --id <id>
llmeter skill add <SKILL.md>
llmeter skill update <SKILL.md> --id <id>
llmeter skill delete --id <id>
```

---

## Backup Commands

### `backup create`

Saves accounts, API keys, usage, request logs, prices, skills, settings and chats in one `.llmeter-backup` file. Works while the server runs, so it can be scheduled with cron. Models and the HTTPS certificate are not included. The file is not encrypted: it holds password hashes and chats.

```bash
llmeter backup create -u <username> -p <password> [<folder>]
```

Without a folder it goes to `backups`, next to the database.

### `backup list`

Lists the backups in a folder (default: `backups`, next to the database).

```bash
llmeter backup list -u <username> -p <password> [<folder>]
```

### `backup restore`

Replaces all data with a backup. Stop the server and quit the app first. The data it replaces is saved to the default backup folder as `before-restore-<time>.llmeter-backup`. On a new installation without an admin account no sign-in is needed. Models have to be imported again on another computer.

```bash
llmeter backup restore -u <username> -p <password> <file>
```

---

## Exit Codes

| Code | Meaning |
|------|---------|
| `0` | Command completed successfully |
| `1` | Error — message printed to stderr |
