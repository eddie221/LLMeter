//! MCP (Model Context Protocol) client.
//!
//! LLMeter connects to the MCP servers an admin lists in Settings and offers their tools to
//! local models in the in-app chat (see `chat_service`). The configuration uses the same
//! JSON shape as Claude Desktop, so an existing `mcpServers` block can be pasted as is:
//!
//! ```json
//! { "mcpServers": {
//!     "filesystem": { "command": "npx", "args": ["-y", "@modelcontextprotocol/server-filesystem", "/tmp"] },
//!     "remote":     { "url": "https://example.com/mcp", "headers": { "Authorization": "Bearer ..." } }
//! } }
//! ```
//!
//! Two transports are supported: **stdio** (a child process speaking newline-delimited
//! JSON-RPC) and **Streamable HTTP** (JSON-RPC over POST, answered with JSON or SSE).
//! Connections are opened lazily, the first time tools are needed, and are kept until the
//! configuration changes or the app shuts down. The configuration lives in the database, so
//! the desktop app and the background daemon both pick up changes on their next use.

use crate::db::Db;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{oneshot, Mutex};

const PROTOCOL_VERSION: &str = "2025-06-18";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(60);
const CALL_TIMEOUT: Duration = Duration::from_secs(120);
/// OpenAI-style function names allow at most 64 characters of `[A-Za-z0-9_-]`.
const MAX_TOOL_NAME: usize = 64;
/// Tool results larger than this are cut before they are handed back to the model.
const MAX_RESULT_CHARS: usize = 32_000;
const STDERR_TAIL_LINES: usize = 20;

// --- configuration -----------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct McpServerConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disabled: bool,
}

impl McpServerConfig {
    pub fn transport(&self) -> &'static str {
        if self.url.is_some() { "http" } else { "stdio" }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct McpConfig {
    #[serde(rename = "mcpServers", default)]
    pub servers: BTreeMap<String, McpServerConfig>,
}

/// Parse and validate the Settings JSON. An empty text means "no servers".
pub fn parse_config(text: &str) -> Result<McpConfig, String> {
    if text.trim().is_empty() {
        return Ok(McpConfig::default());
    }
    let config: McpConfig =
        serde_json::from_str(text).map_err(|err| format!("MCP configuration is not valid JSON: {err}"))?;
    for (name, server) in &config.servers {
        if name.trim().is_empty() {
            return Err("MCP server names must not be empty.".into());
        }
        match (&server.command, &server.url) {
            (Some(_), Some(_)) => {
                return Err(format!("MCP server \"{name}\" sets both \"command\" and \"url\"; use one."))
            }
            (None, None) => {
                return Err(format!("MCP server \"{name}\" needs a \"command\" (stdio) or a \"url\" (HTTP)."))
            }
            (Some(command), None) if command.trim().is_empty() => {
                return Err(format!("MCP server \"{name}\" has an empty \"command\"."))
            }
            (None, Some(url)) if !(url.starts_with("http://") || url.starts_with("https://")) => {
                return Err(format!("MCP server \"{name}\" needs an http:// or https:// \"url\"."))
            }
            _ => {}
        }
    }
    Ok(config)
}

// --- public status types -----------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct McpToolInfo {
    /// The name the model sees: `<server>__<tool>`.
    pub name: String,
    pub tool: String,
    pub description: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct McpServerStatus {
    pub name: String,
    pub transport: String,
    pub enabled: bool,
    pub connected: bool,
    pub error: Option<String>,
    pub tools: Vec<McpToolInfo>,
}

/// The tools of every enabled server, ready to send to a model.
#[derive(Debug, Clone, Default)]
pub struct McpToolset {
    /// OpenAI `tools` entries (`{type: "function", function: {...}}`).
    pub tools: Vec<Value>,
    /// Exposed name → (server, original tool name).
    routes: HashMap<String, (String, String)>,
}

impl McpToolset {
    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }

    /// The server and the MCP tool name behind a name the model called.
    pub fn route(&self, exposed: &str) -> Option<(&str, &str)> {
        self.routes.get(exposed).map(|(server, tool)| (server.as_str(), tool.as_str()))
    }
}

// --- manager -----------------------------------------------------------------------------

#[derive(Clone, Default)]
pub struct McpManager {
    state: Arc<Mutex<ManagerState>>,
}

#[derive(Default)]
struct ManagerState {
    config: McpConfig,
    servers: HashMap<String, ServerSlot>,
}

#[derive(Default)]
struct ServerSlot {
    client: Option<Arc<McpClient>>,
    tools: Vec<RemoteTool>,
    error: Option<String>,
}

#[derive(Clone, Debug)]
struct RemoteTool {
    name: String,
    description: String,
    input_schema: Value,
}

impl McpManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Re-read the configuration from the database. Servers whose settings changed (or that
    /// were removed) are disconnected; unchanged servers keep their connection.
    async fn sync(&self, db: &Db) -> Result<(), String> {
        let text = db.get_mcp_config()?;
        let config = parse_config(&text)?;
        let mut stale = Vec::new();
        {
            let mut state = self.state.lock().await;
            if state.config == config {
                return Ok(());
            }
            let names: Vec<String> = state.servers.keys().cloned().collect();
            for name in names {
                let changed = state.config.servers.get(&name) != config.servers.get(&name);
                if changed {
                    if let Some(slot) = state.servers.remove(&name) {
                        stale.extend(slot.client);
                    }
                }
            }
            state.config = config;
        }
        for client in stale {
            client.shutdown().await;
        }
        Ok(())
    }

    /// Connect (if needed) to every enabled server and remember its tools. Errors are kept
    /// per server, so one broken server does not hide the others.
    async fn connect_all(&self, runtime_log: &(dyn Fn(String) + Send + Sync)) {
        let pending: Vec<(String, McpServerConfig)> = {
            let state = self.state.lock().await;
            state
                .config
                .servers
                .iter()
                .filter(|(name, server)| {
                    !server.disabled
                        && !state
                            .servers
                            .get(*name)
                            .and_then(|slot| slot.client.as_ref())
                            .map(|client| client.is_alive())
                            .unwrap_or(false)
                })
                .map(|(name, server)| (name.clone(), server.clone()))
                .collect()
        };
        for (name, server) in pending {
            let outcome = connect_server(&name, &server).await;
            let mut state = self.state.lock().await;
            // The configuration may have changed while connecting.
            if state.config.servers.get(&name) != Some(&server) {
                if let Ok((client, _)) = outcome {
                    drop(state);
                    client.shutdown().await;
                }
                continue;
            }
            let slot = state.servers.entry(name.clone()).or_default();
            match outcome {
                Ok((client, tools)) => {
                    runtime_log(format!("[mcp] Connected to \"{name}\" ({} tools)", tools.len()));
                    slot.client = Some(client);
                    slot.tools = tools;
                    slot.error = None;
                }
                Err(err) => {
                    runtime_log(format!("[mcp] Failed to connect to \"{name}\": {}", crate::truncate_log(&err, 200)));
                    slot.client = None;
                    slot.tools.clear();
                    slot.error = Some(err);
                }
            }
        }
    }

    /// Status of every configured server, connecting to enabled ones first.
    pub async fn status(
        &self,
        db: &Db,
        runtime_log: &(dyn Fn(String) + Send + Sync),
    ) -> Result<Vec<McpServerStatus>, String> {
        self.sync(db).await?;
        self.connect_all(runtime_log).await;
        let state = self.state.lock().await;
        Ok(state
            .config
            .servers
            .iter()
            .map(|(name, server)| {
                let slot = state.servers.get(name);
                McpServerStatus {
                    name: name.clone(),
                    transport: server.transport().into(),
                    enabled: !server.disabled,
                    connected: slot.and_then(|s| s.client.as_ref()).map(|c| c.is_alive()).unwrap_or(false),
                    error: if server.disabled { None } else { slot.and_then(|s| s.error.clone()) },
                    tools: slot
                        .map(|s| {
                            s.tools
                                .iter()
                                .map(|tool| McpToolInfo {
                                    name: exposed_name(name, &tool.name),
                                    tool: tool.name.clone(),
                                    description: tool.description.clone(),
                                })
                                .collect()
                        })
                        .unwrap_or_default(),
                }
            })
            .collect())
    }

    /// All tools of the enabled, reachable servers.
    pub async fn toolset(
        &self,
        db: &Db,
        runtime_log: &(dyn Fn(String) + Send + Sync),
    ) -> Result<McpToolset, String> {
        self.sync(db).await?;
        self.connect_all(runtime_log).await;
        let state = self.state.lock().await;
        let mut set = McpToolset::default();
        for (name, server) in &state.config.servers {
            if server.disabled {
                continue;
            }
            let Some(slot) = state.servers.get(name) else { continue };
            if slot.client.is_none() {
                continue;
            }
            for tool in &slot.tools {
                let mut exposed = exposed_name(name, &tool.name);
                // Two tools can sanitize to the same name; keep both reachable.
                let mut n = 2;
                while set.routes.contains_key(&exposed) {
                    let suffix = format!("_{n}");
                    exposed = format!("{}{}", truncate_chars(&exposed_name(name, &tool.name), MAX_TOOL_NAME - suffix.len()), suffix);
                    n += 1;
                }
                set.tools.push(json!({
                    "type": "function",
                    "function": {
                        "name": exposed,
                        "description": tool.description,
                        "parameters": normalize_schema(&tool.input_schema),
                    }
                }));
                set.routes.insert(exposed, (name.clone(), tool.name.clone()));
            }
        }
        Ok(set)
    }

    /// Run one tool. The result is the text the model should read; a tool that reports an
    /// error still returns `Ok` (with `is_error` set) so the model can react to it.
    pub async fn call_tool(&self, server: &str, tool: &str, arguments: Value) -> Result<ToolOutcome, String> {
        let client = {
            let state = self.state.lock().await;
            state
                .servers
                .get(server)
                .and_then(|slot| slot.client.clone())
                .ok_or_else(|| format!("MCP server \"{server}\" is not connected."))?
        };
        let arguments = if arguments.is_object() { arguments } else { json!({}) };
        let result = client
            .request("tools/call", json!({ "name": tool, "arguments": arguments }), CALL_TIMEOUT)
            .await;
        if !client.is_alive() {
            // The process exited; forget it so the next chat reconnects.
            let mut state = self.state.lock().await;
            if let Some(slot) = state.servers.get_mut(server) {
                if slot.client.as_ref().map(|c| Arc::ptr_eq(c, &client)).unwrap_or(false) {
                    slot.client = None;
                }
            }
        }
        let result = result?;
        Ok(ToolOutcome {
            text: truncate_chars(&tool_result_text(&result), MAX_RESULT_CHARS),
            is_error: result.get("isError").and_then(Value::as_bool).unwrap_or(false),
        })
    }

    /// Drop one server's connection so the next use connects again.
    pub async fn disconnect(&self, server: &str) {
        let client = {
            let mut state = self.state.lock().await;
            state.servers.remove(server).and_then(|slot| slot.client)
        };
        if let Some(client) = client {
            client.shutdown().await;
        }
    }

    /// Disconnect every server (stops stdio child processes).
    pub async fn shutdown(&self) {
        let clients: Vec<Arc<McpClient>> = {
            let mut state = self.state.lock().await;
            state.servers.drain().filter_map(|(_, slot)| slot.client).collect()
        };
        for client in clients {
            client.shutdown().await;
        }
    }
}

#[derive(Debug, Clone)]
pub struct ToolOutcome {
    pub text: String,
    pub is_error: bool,
}

async fn connect_server(name: &str, server: &McpServerConfig) -> Result<(Arc<McpClient>, Vec<RemoteTool>), String> {
    let client = Arc::new(match &server.url {
        Some(url) => McpClient::http(url, &server.headers)?,
        None => McpClient::stdio(name, server)?,
    });
    let init = async {
        client
            .request(
                "initialize",
                json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "capabilities": {},
                    "clientInfo": { "name": "LLMeter", "version": env!("CARGO_PKG_VERSION") },
                }),
                CONNECT_TIMEOUT,
            )
            .await?;
        client.notify("notifications/initialized", json!({})).await?;
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let params = match &cursor {
                Some(cursor) => json!({ "cursor": cursor }),
                None => json!({}),
            };
            let page = client.request("tools/list", params, CONNECT_TIMEOUT).await?;
            for tool in page.get("tools").and_then(Value::as_array).into_iter().flatten() {
                let Some(name) = tool.get("name").and_then(Value::as_str) else { continue };
                tools.push(RemoteTool {
                    name: name.to_string(),
                    description: tool
                        .get("description")
                        .and_then(Value::as_str)
                        .or_else(|| tool.get("title").and_then(Value::as_str))
                        .unwrap_or_default()
                        .to_string(),
                    input_schema: tool.get("inputSchema").cloned().unwrap_or_else(|| json!({})),
                });
            }
            cursor = page.get("nextCursor").and_then(Value::as_str).map(String::from);
            if cursor.is_none() {
                break;
            }
        }
        Ok::<_, String>(tools)
    };
    match init.await {
        Ok(tools) => Ok((client, tools)),
        Err(err) => {
            let detail = client.stderr_tail().await;
            client.shutdown().await;
            Err(if detail.is_empty() { err } else { format!("{err}\n{detail}") })
        }
    }
}

// --- client ------------------------------------------------------------------------------

type Pending = Arc<std::sync::Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;

pub struct McpClient {
    transport: Transport,
    next_id: AtomicU64,
}

enum Transport {
    Stdio {
        child: Mutex<Option<tokio::process::Child>>,
        stdin: Arc<Mutex<Option<tokio::process::ChildStdin>>>,
        pending: Pending,
        alive: Arc<AtomicBool>,
        stderr: Arc<std::sync::Mutex<std::collections::VecDeque<String>>>,
    },
    Http {
        client: reqwest::Client,
        url: String,
        headers: BTreeMap<String, String>,
        session_id: std::sync::Mutex<Option<String>>,
        protocol_version: std::sync::Mutex<Option<String>>,
    },
}

impl McpClient {
    fn stdio(name: &str, server: &McpServerConfig) -> Result<Self, String> {
        let command_name = server.command.as_deref().unwrap_or_default().trim();
        let path_env = augmented_path();
        let program = resolve_command(command_name, &path_env);
        let mut command = tokio::process::Command::new(&program);
        command
            .args(&server.args)
            .env("PATH", &path_env)
            .envs(&server.env)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        if let Some(cwd) = server.cwd.as_deref().filter(|c| !c.trim().is_empty()) {
            command.current_dir(cwd);
        }
        #[cfg(windows)]
        {
            // Do not flash a console window for each server.
            command.creation_flags(0x0800_0000);
        }
        let mut child = command
            .spawn()
            .map_err(|err| format!("Could not start MCP server \"{name}\" (`{command_name}`): {err}"))?;
        let stdin = child.stdin.take().ok_or("MCP server stdin is unavailable")?;
        let stdout = child.stdout.take().ok_or("MCP server stdout is unavailable")?;
        let stderr = child.stderr.take().ok_or("MCP server stderr is unavailable")?;

        let pending: Pending = Arc::default();
        let alive = Arc::new(AtomicBool::new(true));
        let stdin = Arc::new(Mutex::new(Some(stdin)));
        let stderr_tail: Arc<std::sync::Mutex<std::collections::VecDeque<String>>> = Arc::default();

        {
            let pending = pending.clone();
            let alive = alive.clone();
            let stdin = stdin.clone();
            let name = name.to_string();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stdout).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let line = line.trim();
                    if line.is_empty() {
                        continue;
                    }
                    let Ok(message) = serde_json::from_str::<Value>(line) else {
                        tracing::debug!(server = %name, "ignoring non-JSON MCP output: {line}");
                        continue;
                    };
                    for message in batch(message) {
                        if let Some(reply) = handle_server_request(&message) {
                            if let Some(stdin) = stdin.lock().await.as_mut() {
                                let _ = write_line(stdin, &reply).await;
                            }
                            continue;
                        }
                        dispatch_response(&pending, message);
                    }
                }
                alive.store(false, Ordering::SeqCst);
                let waiting: Vec<_> = pending.lock().unwrap().drain().map(|(_, tx)| tx).collect();
                for tx in waiting {
                    let _ = tx.send(Err(format!("MCP server \"{name}\" exited.")));
                }
            });
        }
        {
            let tail = stderr_tail.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let mut tail = tail.lock().unwrap();
                    tail.push_back(line);
                    while tail.len() > STDERR_TAIL_LINES {
                        tail.pop_front();
                    }
                }
            });
        }

        Ok(Self {
            transport: Transport::Stdio {
                child: Mutex::new(Some(child)),
                stdin,
                pending,
                alive,
                stderr: stderr_tail,
            },
            next_id: AtomicU64::new(1),
        })
    }

    fn http(url: &str, headers: &BTreeMap<String, String>) -> Result<Self, String> {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .build()
            .map_err(|err| err.to_string())?;
        Ok(Self {
            transport: Transport::Http {
                client,
                url: url.to_string(),
                headers: headers.clone(),
                session_id: std::sync::Mutex::new(None),
                protocol_version: std::sync::Mutex::new(None),
            },
            next_id: AtomicU64::new(1),
        })
    }

    pub fn is_alive(&self) -> bool {
        match &self.transport {
            Transport::Stdio { alive, .. } => alive.load(Ordering::SeqCst),
            Transport::Http { .. } => true,
        }
    }

    async fn stderr_tail(&self) -> String {
        match &self.transport {
            Transport::Stdio { stderr, .. } => {
                // Give the reader a moment to collect what the process printed before exiting.
                tokio::time::sleep(Duration::from_millis(100)).await;
                stderr.lock().unwrap().iter().cloned().collect::<Vec<_>>().join("\n")
            }
            Transport::Http { .. } => String::new(),
        }
    }

    async fn request(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let message = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let outcome = tokio::time::timeout(timeout, async {
            match &self.transport {
                Transport::Stdio { stdin, pending, alive, .. } => {
                    if !alive.load(Ordering::SeqCst) {
                        return Err("MCP server is not running.".to_string());
                    }
                    let (tx, rx) = oneshot::channel();
                    pending.lock().unwrap().insert(id, tx);
                    let written = match stdin.lock().await.as_mut() {
                        Some(stdin) => write_line(stdin, &message).await,
                        None => Err("MCP server is closed.".into()),
                    };
                    if let Err(err) = written {
                        pending.lock().unwrap().remove(&id);
                        return Err(err);
                    }
                    rx.await.map_err(|_| "MCP server closed the connection.".to_string())?
                }
                Transport::Http { .. } => self.http_send(&message, Some(id)).await,
            }
        })
        .await;
        match outcome {
            Ok(result) => result.map_err(|err| format!("{method}: {err}")),
            Err(_) => {
                if let Transport::Stdio { pending, .. } = &self.transport {
                    pending.lock().unwrap().remove(&id);
                }
                Err(format!("{method}: MCP server did not answer within {}s.", timeout.as_secs()))
            }
        }
    }

    async fn notify(&self, method: &str, params: Value) -> Result<(), String> {
        let message = json!({ "jsonrpc": "2.0", "method": method, "params": params });
        match &self.transport {
            Transport::Stdio { stdin, .. } => match stdin.lock().await.as_mut() {
                Some(stdin) => write_line(stdin, &message).await,
                None => Err("MCP server is closed.".into()),
            },
            Transport::Http { .. } => self.http_send(&message, None).await.map(|_| ()),
        }
    }

    /// POST one JSON-RPC message. For a request (`id` set) the answer comes back either as a
    /// JSON body or as an SSE stream that eventually carries the matching response.
    async fn http_send(&self, message: &Value, id: Option<u64>) -> Result<Value, String> {
        let Transport::Http { client, url, headers, session_id, protocol_version } = &self.transport else {
            unreachable!()
        };
        let mut builder = client
            .post(url)
            .header("Accept", "application/json, text/event-stream")
            .header("Content-Type", "application/json")
            .json(message);
        for (key, value) in headers {
            builder = builder.header(key, value);
        }
        if let Some(session) = session_id.lock().unwrap().clone() {
            builder = builder.header("Mcp-Session-Id", session);
        }
        if let Some(version) = protocol_version.lock().unwrap().clone() {
            builder = builder.header("MCP-Protocol-Version", version);
        }
        let mut response = builder.send().await.map_err(|err| format!("request failed: {err}"))?;
        if let Some(session) = response.headers().get("mcp-session-id").and_then(|v| v.to_str().ok()) {
            *session_id.lock().unwrap() = Some(session.to_string());
        }
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(format!("HTTP {status}{}", if body.trim().is_empty() { String::new() } else { format!(": {}", crate::truncate_log(body.trim(), 300)) }));
        }
        let Some(id) = id else { return Ok(Value::Null) };
        let is_sse = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(|v| v.starts_with("text/event-stream"))
            .unwrap_or(false);
        let result = if is_sse {
            let mut buffer: Vec<u8> = Vec::new();
            let mut data = String::new();
            let mut found: Option<Result<Value, String>> = None;
            'read: while let Some(chunk) = response.chunk().await.map_err(|err| format!("stream failed: {err}"))? {
                buffer.extend_from_slice(&chunk);
                while let Some(pos) = buffer.iter().position(|b| *b == b'\n') {
                    let line_bytes: Vec<u8> = buffer.drain(..=pos).collect();
                    let line = String::from_utf8_lossy(&line_bytes);
                    let line = line.trim_end_matches(['\r', '\n']);
                    if line.is_empty() {
                        if !data.is_empty() {
                            if let Ok(value) = serde_json::from_str::<Value>(&data) {
                                for message in batch(value) {
                                    if message.get("id").and_then(Value::as_u64) == Some(id) {
                                        found = Some(response_result(&message));
                                    }
                                }
                            }
                            data.clear();
                            if found.is_some() {
                                break 'read;
                            }
                        }
                    } else if let Some(rest) = line.strip_prefix("data:") {
                        if !data.is_empty() {
                            data.push('\n');
                        }
                        data.push_str(rest.strip_prefix(' ').unwrap_or(rest));
                    }
                }
            }
            if found.is_none() && !data.is_empty() {
                if let Ok(value) = serde_json::from_str::<Value>(&data) {
                    for message in batch(value) {
                        if message.get("id").and_then(Value::as_u64) == Some(id) {
                            found = Some(response_result(&message));
                        }
                    }
                }
            }
            found.unwrap_or_else(|| Err("the server closed the stream without answering.".into()))
        } else {
            let body = response.text().await.map_err(|err| err.to_string())?;
            let value: Value = serde_json::from_str(&body)
                .map_err(|err| format!("unexpected response ({err}): {}", crate::truncate_log(&body, 200)))?;
            batch(value)
                .into_iter()
                .find(|m| m.get("id").and_then(Value::as_u64) == Some(id))
                .map(|m| response_result(&m))
                .unwrap_or_else(|| Err("the server's answer did not match the request.".into()))
        }?;
        if let Some(version) = result.get("protocolVersion").and_then(Value::as_str) {
            *protocol_version.lock().unwrap() = Some(version.to_string());
        }
        Ok(result)
    }

    pub async fn shutdown(&self) {
        match &self.transport {
            Transport::Stdio { child, stdin, alive, .. } => {
                // Closing stdin asks a well-behaved server to exit; kill it if it lingers.
                stdin.lock().await.take();
                if let Some(mut child) = child.lock().await.take() {
                    if tokio::time::timeout(Duration::from_secs(2), child.wait()).await.is_err() {
                        let _ = child.kill().await;
                        let _ = child.wait().await;
                    }
                }
                alive.store(false, Ordering::SeqCst);
            }
            Transport::Http { client, url, headers, session_id, .. } => {
                let session = session_id.lock().unwrap().take();
                if let Some(session) = session {
                    let mut builder = client.delete(url).header("Mcp-Session-Id", session);
                    for (key, value) in headers {
                        builder = builder.header(key, value);
                    }
                    let _ = tokio::time::timeout(Duration::from_secs(3), builder.send()).await;
                }
            }
        }
    }
}

async fn write_line(stdin: &mut tokio::process::ChildStdin, message: &Value) -> Result<(), String> {
    let mut line = serde_json::to_string(message).map_err(|err| err.to_string())?;
    line.push('\n');
    stdin.write_all(line.as_bytes()).await.map_err(|err| format!("could not write to MCP server: {err}"))?;
    stdin.flush().await.map_err(|err| format!("could not write to MCP server: {err}"))
}

fn batch(value: Value) -> Vec<Value> {
    match value {
        Value::Array(items) => items,
        other => vec![other],
    }
}

fn response_result(message: &Value) -> Result<Value, String> {
    if let Some(error) = message.get("error") {
        let text = error.get("message").and_then(Value::as_str).unwrap_or("unknown error");
        return Err(match error.get("code").and_then(Value::as_i64) {
            Some(code) => format!("{text} (code {code})"),
            None => text.to_string(),
        });
    }
    Ok(message.get("result").cloned().unwrap_or(Value::Null))
}

fn dispatch_response(pending: &Pending, message: Value) {
    let Some(id) = message.get("id").and_then(Value::as_u64) else { return };
    if message.get("method").is_some() {
        return;
    }
    if let Some(tx) = pending.lock().unwrap().remove(&id) {
        let _ = tx.send(response_result(&message));
    }
}

/// Answer requests the server sends to us. We advertise no client capabilities, so only
/// `ping` is meaningful; everything else is politely refused.
fn handle_server_request(message: &Value) -> Option<Value> {
    let method = message.get("method")?.as_str()?;
    let id = message.get("id")?.clone();
    if id.is_null() {
        return None;
    }
    Some(if method == "ping" {
        json!({ "jsonrpc": "2.0", "id": id, "result": {} })
    } else {
        json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("LLMeter does not support {method}") } })
    })
}

// --- helpers -----------------------------------------------------------------------------

/// `<server>__<tool>`, limited to the characters and length OpenAI-style function names allow.
pub fn exposed_name(server: &str, tool: &str) -> String {
    let clean = |s: &str| -> String {
        s.chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
            .collect()
    };
    truncate_chars(&format!("{}__{}", clean(server), clean(tool)), MAX_TOOL_NAME)
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        text.chars().take(max).collect()
    }
}

/// Chat templates expect an object schema; some servers omit `type` or `properties`.
fn normalize_schema(schema: &Value) -> Value {
    let mut schema = if schema.is_object() { schema.clone() } else { json!({}) };
    if schema.get("type").is_none() {
        schema["type"] = json!("object");
    }
    if schema.get("type") == Some(&json!("object")) && schema.get("properties").is_none() {
        schema["properties"] = json!({});
    }
    schema
}

/// Flatten an MCP `CallToolResult` into plain text for the model.
pub fn tool_result_text(result: &Value) -> String {
    let mut parts = Vec::new();
    for item in result.get("content").and_then(Value::as_array).into_iter().flatten() {
        match item.get("type").and_then(Value::as_str) {
            Some("text") => parts.push(item.get("text").and_then(Value::as_str).unwrap_or_default().to_string()),
            Some("image") | Some("audio") => parts.push(format!(
                "[{} content: {}]",
                item["type"].as_str().unwrap_or_default(),
                item.get("mimeType").and_then(Value::as_str).unwrap_or("unknown type")
            )),
            Some("resource") => {
                let resource = &item["resource"];
                match resource.get("text").and_then(Value::as_str) {
                    Some(text) => parts.push(text.to_string()),
                    None => parts.push(format!("[resource: {}]", resource.get("uri").and_then(Value::as_str).unwrap_or("?"))),
                }
            }
            Some("resource_link") => parts.push(format!(
                "[resource link: {}]",
                item.get("uri").and_then(Value::as_str).unwrap_or("?")
            )),
            _ => parts.push(item.to_string()),
        }
    }
    if parts.is_empty() {
        if let Some(structured) = result.get("structuredContent") {
            return structured.to_string();
        }
    }
    parts.join("\n")
}

/// Apps started from Finder/Dock get a minimal PATH, so `npx`, `uvx` and friends would not
/// be found. Add the usual install locations after the inherited PATH.
fn augmented_path() -> std::ffi::OsString {
    let mut dirs: Vec<std::path::PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    #[cfg(unix)]
    {
        let mut extra: Vec<std::path::PathBuf> = vec![
            "/opt/homebrew/bin".into(),
            "/usr/local/bin".into(),
            "/usr/bin".into(),
            "/bin".into(),
        ];
        if let Some(home) = std::env::var_os("HOME").map(std::path::PathBuf::from) {
            for sub in [".local/bin", ".cargo/bin", ".bun/bin", ".deno/bin", ".volta/bin"] {
                extra.push(home.join(sub));
            }
            // nvm installs each Node version in its own folder; take the newest.
            if let Ok(entries) = std::fs::read_dir(home.join(".nvm/versions/node")) {
                let mut versions: Vec<_> = entries.flatten().map(|e| e.path()).collect();
                versions.sort();
                if let Some(latest) = versions.pop() {
                    extra.push(latest.join("bin"));
                }
            }
        }
        for dir in extra {
            if !dirs.contains(&dir) {
                dirs.push(dir);
            }
        }
    }
    std::env::join_paths(dirs).unwrap_or_default()
}

/// Find `name` on `path`, so the augmented PATH is honoured and, on Windows, `npx` finds
/// `npx.cmd`. Names with a directory part are used as given.
fn resolve_command(name: &str, path: &std::ffi::OsStr) -> std::path::PathBuf {
    let candidate = std::path::Path::new(name);
    if candidate.components().count() > 1 || candidate.is_absolute() {
        return candidate.to_path_buf();
    }
    let extensions: &[&str] = if cfg!(windows) { &["", ".exe", ".cmd", ".bat"] } else { &[""] };
    for dir in std::env::split_paths(path) {
        for ext in extensions {
            let full = dir.join(format!("{name}{ext}"));
            if full.is_file() {
                return full;
            }
        }
    }
    candidate.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_claude_desktop_config() {
        let config = parse_config(
            r#"{ "mcpServers": {
                "fs": { "command": "npx", "args": ["-y", "server"], "env": { "A": "1" } },
                "web": { "url": "https://example.com/mcp", "headers": { "Authorization": "Bearer x" }, "disabled": true }
            } }"#,
        )
        .unwrap();
        assert_eq!(config.servers.len(), 2);
        assert_eq!(config.servers["fs"].transport(), "stdio");
        assert_eq!(config.servers["web"].transport(), "http");
        assert!(config.servers["web"].disabled);
        assert!(parse_config("").unwrap().servers.is_empty());
    }

    #[test]
    fn rejects_bad_config() {
        assert!(parse_config("{").is_err());
        assert!(parse_config(r#"{"mcpServers":{"x":{}}}"#).is_err());
        assert!(parse_config(r#"{"mcpServers":{"x":{"command":"a","url":"http://b"}}}"#).is_err());
        assert!(parse_config(r#"{"mcpServers":{"x":{"url":"ftp://b"}}}"#).is_err());
    }

    #[test]
    fn exposed_names_are_valid_function_names() {
        assert_eq!(exposed_name("my server", "read.file"), "my_server__read_file");
        let long = exposed_name(&"s".repeat(50), &"t".repeat(50));
        assert_eq!(long.len(), MAX_TOOL_NAME);
    }

    #[test]
    fn flattens_tool_results() {
        let text = tool_result_text(&json!({
            "content": [
                { "type": "text", "text": "hello" },
                { "type": "image", "data": "...", "mimeType": "image/png" },
                { "type": "resource", "resource": { "uri": "file:///a", "text": "body" } }
            ]
        }));
        assert_eq!(text, "hello\n[image content: image/png]\nbody");
        assert_eq!(tool_result_text(&json!({ "content": [], "structuredContent": { "a": 1 } })), r#"{"a":1}"#);
    }

    #[test]
    fn schema_gets_object_defaults() {
        assert_eq!(normalize_schema(&json!({})), json!({ "type": "object", "properties": {} }));
    }

    /// End-to-end over stdio against a tiny Python MCP server.
    #[tokio::test]
    async fn stdio_round_trip() {
        if std::process::Command::new("python3").arg("--version").output().is_err() {
            return;
        }
        let script = r#"
import sys, json
for line in sys.stdin:
    msg = json.loads(line)
    if "id" not in msg:
        continue
    m = msg["method"]
    if m == "initialize":
        res = {"protocolVersion": msg["params"]["protocolVersion"], "capabilities": {"tools": {}}, "serverInfo": {"name": "t", "version": "1"}}
    elif m == "tools/list":
        res = {"tools": [{"name": "echo", "description": "Echo text", "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}}}]}
    elif m == "tools/call":
        res = {"content": [{"type": "text", "text": "echo: " + msg["params"]["arguments"]["text"]}]}
    else:
        res = {}
    print(json.dumps({"jsonrpc": "2.0", "id": msg["id"], "result": res}), flush=True)
"#;
        let server = McpServerConfig {
            command: Some("python3".into()),
            args: vec!["-c".into(), script.into()],
            ..Default::default()
        };
        let (client, tools) = connect_server("test", &server).await.unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "echo");
        let result = client
            .request("tools/call", json!({ "name": "echo", "arguments": { "text": "hi" } }), CALL_TIMEOUT)
            .await
            .unwrap();
        assert_eq!(tool_result_text(&result), "echo: hi");
        client.shutdown().await;
        assert!(!client.is_alive());
    }
}

#[cfg(test)]
mod http_tests {
    use super::*;
    use axum::{extract::State, http::HeaderMap, response::IntoResponse, routing::post, Json, Router};

    /// A minimal Streamable HTTP server: JSON for `initialize`, SSE for everything else,
    /// and a session id that later requests must send back.
    async fn handle(State(_): State<()>, headers: HeaderMap, Json(msg): Json<Value>) -> axum::response::Response {
        let Some(id) = msg.get("id").cloned() else {
            return axum::http::StatusCode::ACCEPTED.into_response();
        };
        let method = msg["method"].as_str().unwrap_or_default();
        if method == "initialize" {
            return (
                [("mcp-session-id", "s1")],
                Json(json!({ "jsonrpc": "2.0", "id": id, "result": { "protocolVersion": PROTOCOL_VERSION, "capabilities": {} } })),
            )
                .into_response();
        }
        assert_eq!(headers.get("mcp-session-id").unwrap(), "s1");
        let result = match method {
            "tools/list" => json!({ "tools": [{ "name": "add", "inputSchema": { "type": "object" } }] }),
            "tools/call" => json!({ "content": [{ "type": "text", "text": "3" }] }),
            _ => json!({}),
        };
        let body = format!(
            "event: message\ndata: {}\n\ndata: {}\n\n",
            json!({ "jsonrpc": "2.0", "method": "notifications/progress", "params": {} }),
            json!({ "jsonrpc": "2.0", "id": id, "result": result })
        );
        ([("content-type", "text/event-stream")], body).into_response()
    }

    #[tokio::test]
    async fn http_round_trip() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route("/mcp", post(handle)).with_state(());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let server = McpServerConfig { url: Some(format!("http://{addr}/mcp")), ..Default::default() };
        let (client, tools) = connect_server("web", &server).await.unwrap();
        assert_eq!(tools.len(), 1);
        let result = client
            .request("tools/call", json!({ "name": "add", "arguments": { "a": 1, "b": 2 } }), CALL_TIMEOUT)
            .await
            .unwrap();
        assert_eq!(tool_result_text(&result), "3");
    }
}
