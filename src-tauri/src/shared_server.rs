//! What the desktop app does while a server started with `llmeter server start` runs: it works on
//! that server's models, chats, queue, logs and downloads instead of its own, over the same HTTP
//! routes as the web UI and the CLI, with an API key of the signed-in user.

use crate::auth::token_estimate;
use crate::db::{Db, APP_SESSION_LABEL};
use crate::model_runtime::ModelRuntime;
use crate::server_link;
use crate::types::{CreatedApiKey, LoadedModelStatus};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The server of the command line, as the app reaches it.
pub struct SharedServer {
    pid: u32,
    url: String,
    db: Db,
    client: reqwest::Client,
    /// One key per user who did something, deleted when the app or the server ends.
    keys: Mutex<HashMap<i64, CreatedApiKey>>,
}

#[derive(Clone, Default)]
enum Link {
    #[default]
    None,
    Shared(Arc<SharedServer>),
    /// It is of another version, which may understand requests differently.
    OtherVersion(String),
}

#[derive(Clone, Default)]
pub struct ServerFollower {
    link: Arc<Mutex<Link>>,
}

impl ServerFollower {
    /// The server to use instead of the app's own runtime.
    pub fn shared(&self) -> Option<Arc<SharedServer>> {
        match &*self.link.lock().unwrap() {
            Link::Shared(server) => Some(server.clone()),
            _ => None,
        }
    }

    /// As `shared`, for loading models and adding downloads: next to a server that the app cannot
    /// use, these would run a second time in the app.
    pub fn shared_for_new_work(&self) -> Result<Option<Arc<SharedServer>>, String> {
        match &*self.link.lock().unwrap() {
            Link::None => Ok(None),
            Link::Shared(server) => Ok(Some(server.clone())),
            Link::OtherVersion(message) => Err(message.clone()),
        }
    }

    /// Looks for a server started or ended since the last call. Models the app has loaded move to
    /// a new server; each leaves the app's memory before the server loads it.
    pub async fn follow(&self, db: &Db, runtime: &ModelRuntime) {
        let Some(found) = server_link::other(db.data_dir()) else {
            self.leave();
            return;
        };
        let server = match self.shared().filter(|server| server.pid == found.pid) {
            Some(server) => server,
            None => {
                let link = match found.info {
                    Some(info) if info.version == env!("CARGO_PKG_VERSION") => Link::Shared(Arc::new(SharedServer::new(info.pid, info.url, db.clone()))),
                    info => Link::OtherVersion(format!(
                        "The running server was started by LLMeter {}, and this app is {}. Stop the server and start it again to use it here.",
                        info.map_or("0.2.1 or older".into(), |info| info.version),
                        env!("CARGO_PKG_VERSION")
                    )),
                };
                // Replies in progress end in the app; until then it keeps using its own models.
                if matches!(link, Link::Shared(_)) && runtime.statuses().await.iter().any(|model| model.busy || model.loading) {
                    return;
                }
                self.leave();
                *self.link.lock().unwrap() = link;
                match self.shared() {
                    Some(server) => server,
                    None => return,
                }
            }
        };
        for model in runtime.statuses().await {
            let (Some(id), Some(name)) = (model.model_id, model.model_name.clone()) else { continue };
            // A model that just got busy is tried again at the next call.
            if model.loaded && runtime.eject_model(Some(name.clone())).await.is_ok() {
                if let Err(err) = server.take_over(id, &model).await {
                    tracing::error!("model '{name}' could not move to the server: {err}");
                }
            }
        }
    }

    /// Back to the app's own runtime.
    pub fn leave(&self) {
        let link = std::mem::take(&mut *self.link.lock().unwrap());
        if let Link::Shared(server) = link {
            for (_, key) in server.keys.lock().unwrap().drain() {
                let _ = server.db.delete_api_key(key.record.id);
            }
        }
    }
}

impl SharedServer {
    fn new(pid: u32, url: String, db: Db) -> Self {
        // A proxy from the environment must not get to see requests to this computer.
        let client = reqwest::Client::builder().no_proxy().connect_timeout(Duration::from_secs(5)).build().unwrap_or_default();
        Self { pid, url, db, client, keys: Default::default() }
    }

    fn key(&self, user_id: i64) -> Result<String, String> {
        let mut keys = self.keys.lock().unwrap();
        if let Some(key) = keys.get(&user_id) {
            return Ok(key.secret.clone());
        }
        let key = self.db.create_api_key(user_id, APP_SESSION_LABEL.into())?;
        let secret = key.secret.clone();
        keys.insert(user_id, key);
        Ok(secret)
    }

    /// A POST with a body, else a GET. The server decides from the key what the user may do.
    async fn send(&self, user_id: i64, path: &str, body: Option<&Value>) -> Result<reqwest::Response, String> {
        let mut renewed = false;
        loop {
            let url = format!("{}{path}", self.url);
            let request = match body {
                Some(body) => self.client.post(url).json(body),
                None => self.client.get(url),
            };
            let response = request.bearer_auth(self.key(user_id)?).send().await.map_err(|err| format!("Cannot reach the LLMeter server: {err}"))?;
            let status = response.status();
            if status.is_success() {
                return Ok(response);
            }
            // The key can be gone: deleted by an admin, or expired.
            if status == reqwest::StatusCode::UNAUTHORIZED && !renewed {
                renewed = true;
                let old = self.keys.lock().unwrap().remove(&user_id);
                if let Some(key) = old {
                    let _ = self.db.delete_api_key(key.record.id);
                }
                continue;
            }
            let answer: Value = response.json().await.unwrap_or_default();
            return Err(answer["error"]["message"].as_str().map_or(format!("The LLMeter server answered {status}."), String::from));
        }
    }

    pub async fn get<T: DeserializeOwned>(&self, user_id: i64, path: &str) -> Result<T, String> {
        self.send(user_id, path, None).await?.json().await.map_err(|err| err.to_string())
    }

    pub async fn post(&self, user_id: i64, path: &str, body: Value) -> Result<Value, String> {
        self.send(user_id, path, Some(&body)).await?.json().await.map_err(|err| err.to_string())
    }

    /// Whom the app's admin pages act as: their commands say only that the user is an admin.
    pub fn admin(&self) -> Result<i64, String> {
        self.db
            .list_users()?
            .into_iter()
            .find(|user| user.role == "admin" && user.enabled && !user.deleted)
            .map(|user| user.id)
            .ok_or_else(|| "There is no enabled admin account.".into())
    }

    pub async fn statuses(&self) -> Result<Vec<LoadedModelStatus>, String> {
        loaded_models(self.get(self.admin()?, "/web/server").await?)
    }

    pub async fn load_model(&self, body: Value) -> Result<Vec<LoadedModelStatus>, String> {
        loaded_models(self.post(self.admin()?, "/web/admin/models/load", body).await?)
    }

    pub async fn eject_model(&self, model_name: Option<String>) -> Result<Vec<LoadedModelStatus>, String> {
        loaded_models(self.post(self.admin()?, "/web/admin/models/eject", json!({ "model_name": model_name })).await?)
    }

    async fn take_over(&self, model_id: i64, model: &LoadedModelStatus) -> Result<(), String> {
        // Someone may have loaded it on the server meanwhile.
        if self.statuses().await?.iter().any(|loaded| loaded.model_id == Some(model_id)) {
            return Ok(());
        }
        self.load_model(json!({
            "model_id": model_id, "context_length": model.context_length, "n_threads": model.n_threads, "load_settings": model.load_settings,
        }))
        .await
        .map(|_| ())
    }

    /// One chat reply. `on_delta` gets the text as it arrives.
    pub async fn chat(&self, user_id: i64, body: Value, on_delta: &(dyn Fn(&str) + Send + Sync)) -> Result<Value, String> {
        let mut response = self.send(user_id, "/web/chat", Some(&body)).await?;
        let (mut buffer, mut text) = (Vec::new(), String::new());
        let error = 'reply: loop {
            match response.chunk().await {
                Ok(Some(bytes)) => buffer.extend_from_slice(&bytes),
                Ok(None) | Err(_) => break "The server stopped before the reply was finished.".to_string(),
            }
            while let Some(end) = buffer.windows(2).position(|pair| pair == b"\n\n") {
                let frame: Vec<u8> = buffer.drain(..end + 2).collect();
                let frame = String::from_utf8_lossy(&frame);
                let Some(event) = frame.trim().strip_prefix("data:").and_then(|data| serde_json::from_str::<Value>(data).ok()) else { continue };
                match event["type"].as_str() {
                    Some("delta") => {
                        let delta = event["delta"].as_str().unwrap_or_default();
                        text.push_str(delta);
                        on_delta(delta);
                    }
                    Some("done") => return Ok(event["result"].clone()),
                    _ => break 'reply event["message"].as_str().unwrap_or("The reply failed.").to_string(),
                }
            }
        };
        if text.is_empty() {
            return Err(error);
        }
        tracing::error!("reply cut off: {error}");
        Ok(json!({ "text": text, "output_tokens": token_estimate(&text), "input_tokens": 0, "time_ms": 0, "finish_reason": "interrupted" }))
    }
}

fn loaded_models(mut answer: Value) -> Result<Vec<LoadedModelStatus>, String> {
    serde_json::from_value(answer["loaded_models"].take()).map_err(|err| err.to_string())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::server::ServerManager;
    use crate::server_link::{pid_path, ServerInfo};
    use crate::types::{CreateUserRequest, SetupAdminRequest};
    use std::os::unix::fs::PermissionsExt;

    /// A model that says ten words, one every 100 ms.
    const SLOW_MODEL: &str = r#"#!/usr/bin/env python3
import json, sys, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200 if self.path == '/health' else 404)
        self.end_headers()
    def do_POST(self):
        self.rfile.read(int(self.headers['Content-Length']))
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.end_headers()
        for n in range(10):
            time.sleep(0.1)
            chunk = {'id':'t','object':'chat.completion.chunk','created':0,'model':'m','choices':[{'index':0,'delta':{'content':'w%d ' % n},'finish_reason':'stop' if n == 9 else None}]}
            self.wfile.write(('data: ' + json.dumps(chunk) + '\n\n').encode())
            self.wfile.flush()
        self.wfile.write(b'data: [DONE]\n\n')
if '--port' in sys.argv:
    ThreadingHTTPServer(('127.0.0.1', int(sys.argv[sys.argv.index('--port')+1])), Handler).serve_forever()
"#;

    #[tokio::test]
    async fn the_app_works_on_the_server_of_the_command_line() {
        let root = std::env::temp_dir().join(crate::auth::generate_secret("llmeter-shared-test"));
        std::fs::create_dir_all(&root).unwrap();
        let program = root.join("llama-server");
        std::fs::write(&program, SLOW_MODEL).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(root.join("m.gguf"), "test weights").unwrap();
        let db = Db::new(root.join("test.sqlite"), root.join("store"));
        db.init().unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let settings = json!({ "host": "127.0.0.1", "port": port, "allow_non_localhost": false, "require_api_key": true, "llama_cpp_path": program });
        db.save_settings(serde_json::from_value(settings).unwrap()).unwrap();
        let admin = db.setup_admin(SetupAdminRequest { username: "admin".into(), display_name: "A".into(), password: "Str0ng!Passw0rd".into() }).unwrap().id;
        let bob = serde_json::from_value::<CreateUserRequest>(json!({ "username": "bob", "display_name": "B", "role": "user", "password": "Str0ng!Passw0rd" })).unwrap();
        let bob = db.create_user(bob).unwrap().id;
        let model = db.import_model(root.join("m.gguf").to_string_lossy().into()).unwrap();

        // The app has a model loaded when the server starts.
        let (app, server) = (ModelRuntime::new(), ModelRuntime::new());
        let follower = ServerFollower::default();
        app.load_model(&db, model.id, Some(4096), None, None).await.unwrap();
        follower.follow(&db, &app).await;
        assert!(follower.shared().is_none() && app.statuses().await.len() == 1);
        ServerManager::new().start(db.clone(), server.clone(), root.join("sessions")).await.unwrap();
        // This test's parent stands in for the process of the server.
        let pid = std::os::unix::process::parent_id();
        let announce = |version: &str| {
            let info = ServerInfo { pid, url: format!("http://127.0.0.1:{port}"), version: version.into(), app: false };
            std::fs::write(root.join("llmeter-server.json"), serde_json::to_string(&info).unwrap()).unwrap();
            std::fs::write(pid_path(&root), pid.to_string()).unwrap();
        };

        // One of another version: the app keeps its models but starts nothing new beside it.
        announce("0.0.1");
        follower.follow(&db, &app).await;
        assert!(follower.shared().is_none() && app.statuses().await.len() == 1);
        assert!(follower.shared_for_new_work().err().unwrap().contains("0.0.1"));

        // The model moves, with its settings.
        announce(env!("CARGO_PKG_VERSION"));
        follower.follow(&db, &app).await;
        let shared = follower.shared().unwrap();
        assert!(app.statuses().await.is_empty());
        assert_eq!(server.statuses().await[0].context_length, Some(4096));
        assert_eq!(shared.statuses().await.unwrap().len(), 1);

        // The key decides who may do what, and is replaced when it is gone.
        assert!(shared.post(bob, "/web/admin/models/eject", json!({})).await.unwrap_err().contains("Admin"));
        db.delete_labeled_api_keys(admin, APP_SESSION_LABEL).unwrap();
        assert_eq!(shared.statuses().await.unwrap().len(), 1);

        let body = || json!({ "model": model.name, "messages": [{ "role": "user", "content": "hi" }], "request_id": "r", "desktop": true });
        let deltas = Mutex::new(String::new());
        let reply = shared.chat(bob, body(), &|delta| deltas.lock().unwrap().push_str(delta)).await.unwrap();
        assert_eq!((reply["text"].as_str().unwrap().trim(), deltas.lock().unwrap().trim()), ("w0 w1 w2 w3 w4 w5 w6 w7 w8 w9", "w0 w1 w2 w3 w4 w5 w6 w7 w8 w9"));

        // The app disappears in the middle of a reply: the server stops generating.
        let _ = tokio::time::timeout(Duration::from_millis(350), shared.chat(bob, body(), &|_| {})).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!server.statuses().await[0].busy);

        // The server disappears in the middle of a reply: what arrived is kept.
        let crashing = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let broken = SharedServer::new(pid, format!("http://{}", crashing.local_addr().unwrap()), db.clone());
        let (reply, ()) = tokio::join!(broken.chat(bob, body(), &|_| {}), async {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let (mut stream, _) = crashing.accept().await.unwrap();
            let _ = stream.read(&mut [0; 4096]).await;
            let start = b"HTTP/1.1 200 OK\r\nContent-Length: 9999\r\n\r\ndata: {\"type\":\"delta\",\"delta\":\"w0 \"}\n\ndata: {\"ty";
            stream.write_all(start).await.unwrap();
        });
        let reply = reply.unwrap();
        assert_eq!((reply["text"].as_str(), reply["finish_reason"].as_str()), (Some("w0 "), Some("interrupted")));
        for (_, key) in broken.keys.lock().unwrap().drain() {
            db.delete_api_key(key.record.id).unwrap();
        }
        server.shutdown_all().await;

        // Back to its own runtime, without leaving keys behind.
        std::fs::remove_file(pid_path(&root)).unwrap();
        follower.follow(&db, &app).await;
        assert!(follower.shared().is_none());
        assert!(db.list_api_keys(None).unwrap().iter().all(|key| key.label != APP_SESSION_LABEL));
        std::fs::remove_dir_all(root).unwrap();
    }
}
