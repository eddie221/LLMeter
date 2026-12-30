//! The queue of model downloads from Hugging Face, one at a time in the order they were added.
//! The app, `/web/admin/downloads` and the CLI share it. One entry is everything that makes one
//! runnable model: all parts of a split GGUF, its vision projector and its drafter.
// shortcut: the queue is kept in memory, so quitting LLMeter forgets what was still waiting; save
// it in the database if downloads must continue after a restart.

use crate::db::Db;
use crate::types::{HuggingFaceRepoFileRequest, ModelRecord};
use crate::{encode_url_path_segment, sanitize_model_file_name, sanitize_storage_id, unique_download_path, validate_hugging_face_model_id, validate_hugging_face_repo_file};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const CANCELLED: &str = "Download cancelled.";
/// Output type of the GGUF converter.
const CONVERT_TYPE: &str = "q8_0";
/// Buffer disk writes so each network chunk does not become its own write syscall.
const DOWNLOAD_BUFFER_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DownloadKind {
    Gguf,
    Mlx,
    /// Downloads the original weights and converts them to GGUF.
    Convert,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DownloadStatus {
    Queued,
    Downloading,
    Converting,
    Done,
    Failed,
    Cancelled,
}

impl DownloadStatus {
    fn active(self) -> bool {
        matches!(self, Self::Queued | Self::Downloading | Self::Converting)
    }
}

/// `kind` and `files` can be left out: they are then read from the repo, where `file` picks the
/// version when there are several. Only a GGUF's `files` are used: the other kinds take the whole repo.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct DownloadRequest {
    pub repo: String,
    pub kind: Option<DownloadKind>,
    #[serde(default)]
    pub files: Vec<HuggingFaceRepoFileRequest>,
    pub file: Option<String>,
    pub mmproj: Option<HuggingFaceRepoFileRequest>,
    /// Leaves out the vision projector when the files are read from the repo.
    #[serde(default)]
    pub no_mmproj: bool,
    /// A GGUF for speculative decoding with this model.
    pub drafter: Option<HuggingFaceRepoFileRequest>,
    /// The repo's files that are not weights, downloaded along with a GGUF.
    #[serde(skip)]
    extras: Vec<HuggingFaceRepoFileRequest>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DownloadJob {
    pub id: i64,
    /// Same model, same key: `kind:repo`, and for a GGUF its (first) file. Lowercase.
    pub key: String,
    pub label: String,
    pub repo: String,
    pub kind: DownloadKind,
    pub status: DownloadStatus,
    /// The file being downloaded.
    pub file_name: String,
    /// Bytes of all files together. The total is `None` when a size is unknown.
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    /// Why it failed, or which extra file of a finished download is missing.
    pub error: Option<String>,
    pub model_id: Option<i64>,
    pub draft_model_id: Option<i64>,
    #[serde(skip)]
    request: DownloadRequest,
    #[serde(skip)]
    cancel: bool,
}

#[derive(Default)]
struct Queue {
    last_id: i64,
    jobs: Vec<DownloadJob>,
    /// Whether the task that works through the queue is running.
    working: bool,
}

#[derive(Clone)]
pub struct DownloadQueue {
    queue: Arc<Mutex<Queue>>,
    client: reqwest::Client,
    /// Replaced in tests.
    hub: String,
}

impl Default for DownloadQueue {
    fn default() -> Self {
        // A connection that went silent must not hold up the downloads behind it.
        let client = reqwest::Client::builder().read_timeout(Duration::from_secs(60)).build().unwrap_or_default();
        Self { queue: Default::default(), client, hub: "https://huggingface.co".into() }
    }
}

struct Finished {
    model: ModelRecord,
    draft_model_id: Option<i64>,
    note: Option<String>,
}

impl DownloadQueue {
    pub fn list(&self) -> Vec<DownloadJob> {
        self.queue.lock().unwrap().jobs.clone()
    }

    /// Adds a model to the queue. Fails when the same model is in it already or is downloaded.
    pub async fn add(&self, db: &Db, mut request: DownloadRequest) -> Result<DownloadJob, String> {
        request.repo = request.repo.trim().to_string();
        validate_hugging_face_model_id(&request.repo)?;
        let info = self.repo_info(&request.repo).await?;
        choose_files(&mut request, &info)?;
        let kind = request.kind.ok_or("Say what kind of model this is.")?;
        let first = request.files[0].name.clone();
        for file in &request.files {
            if kind == DownloadKind::Gguf { validate_gguf(&file.name)? } else { validate_hugging_face_repo_file(&file.name)? }
        }
        for file in request.mmproj.iter().chain(&request.drafter) {
            validate_gguf(&file.name)?;
        }
        if kind == DownloadKind::Convert {
            converter_script(db)?;
        }
        let (key, label) = match kind {
            DownloadKind::Gguf => (format!("gguf:{}:{first}", request.repo), version_name(&first).to_string()),
            DownloadKind::Mlx => (format!("mlx:{}", request.repo), format!("{} (MLX)", request.repo)),
            DownloadKind::Convert => (format!("convert:{}", request.repo), format!("{} (convert to GGUF)", request.repo)),
        };
        let key = key.to_ascii_lowercase();
        if let Some(model) = downloaded(db, kind, &request.repo, &first)? {
            return Err(format!("{label} is already downloaded as '{}'.", model.name));
        }

        let sizes = request.files.iter().chain(&request.extras).chain(&request.mmproj).chain(&request.drafter).map(|file| file.size);
        let mut queue = self.queue.lock().unwrap();
        if queue.jobs.iter().any(|job| job.key == key && job.status.active()) {
            return Err(format!("{label} is already in the download queue."));
        }
        queue.jobs.retain(|job| job.key != key);
        queue.last_id += 1;
        let job = DownloadJob {
            id: queue.last_id,
            key,
            label,
            repo: request.repo.clone(),
            kind,
            status: DownloadStatus::Queued,
            file_name: first,
            downloaded_bytes: 0,
            total_bytes: sizes.sum(),
            error: None,
            model_id: None,
            draft_model_id: None,
            request,
            cancel: false,
        };
        queue.jobs.push(job.clone());
        if !std::mem::replace(&mut queue.working, true) {
            let (downloads, db) = (self.clone(), db.clone());
            tokio::spawn(async move { downloads.work(db).await });
        }
        Ok(job)
    }

    /// Takes a waiting download out of the queue, or stops the running one.
    pub fn cancel(&self, id: i64) -> Result<(), String> {
        let mut queue = self.queue.lock().unwrap();
        let job = queue.jobs.iter_mut().find(|job| job.id == id).ok_or_else(|| format!("There is no download {id}."))?;
        match job.status {
            DownloadStatus::Queued => job.status = DownloadStatus::Cancelled,
            DownloadStatus::Downloading => job.cancel = true,
            DownloadStatus::Converting => return Err("The conversion to GGUF cannot be stopped.".into()),
            _ => return Err(format!("Download {id} has already ended.")),
        }
        Ok(())
    }

    /// Forgets the downloads that have ended.
    pub fn clear(&self) {
        self.queue.lock().unwrap().jobs.retain(|job| job.status.active());
    }

    async fn work(&self, db: Db) {
        loop {
            let job = {
                let mut queue = self.queue.lock().unwrap();
                let Some(job) = queue.jobs.iter_mut().find(|job| job.status == DownloadStatus::Queued) else {
                    queue.working = false;
                    return;
                };
                job.status = DownloadStatus::Downloading;
                job.clone()
            };
            tracing::info!(id = job.id, label = %job.label, "model download started");
            // In a task of its own, so that a panic fails this download and not the queue.
            let (downloads, task_db, id) = (self.clone(), db.clone(), job.id);
            let result = tokio::spawn(async move {
                match job.kind {
                    DownloadKind::Gguf => downloads.gguf(&task_db, &job).await,
                    DownloadKind::Mlx => downloads.mlx(&task_db, &job).await,
                    DownloadKind::Convert => downloads.convert(&task_db, &job).await,
                }
            })
            .await
            .unwrap_or_else(|err| Err(format!("The download stopped unexpectedly: {err}")));
            self.update(id, |job| match result {
                Ok(done) => {
                    job.status = DownloadStatus::Done;
                    job.model_id = Some(done.model.id);
                    job.draft_model_id = done.draft_model_id;
                    job.error = done.note;
                }
                Err(err) if err == CANCELLED => job.status = DownloadStatus::Cancelled,
                Err(err) => {
                    tracing::error!(id, label = %job.label, "model download failed: {err}");
                    job.status = DownloadStatus::Failed;
                    job.error = Some(err);
                }
            });
        }
    }

    fn update(&self, id: i64, change: impl FnOnce(&mut DownloadJob)) {
        if let Some(job) = self.queue.lock().unwrap().jobs.iter_mut().find(|job| job.id == id) {
            change(job);
        }
    }

    async fn repo_info(&self, repo: &str) -> Result<serde_json::Value, String> {
        let response = self.client.get(format!("{}/api/models/{repo}?blobs=true", self.hub)).send().await.map_err(|err| format!("Unable to reach Hugging Face: {err}"))?;
        if !response.status().is_success() {
            return Err(format!("Hugging Face has no public model '{repo}' (HTTP {}).", response.status()));
        }
        response.json().await.map_err(|err| format!("Unexpected answer from Hugging Face: {err}"))
    }

    async fn pipeline_tag(&self, repo: &str) -> Option<String> {
        self.repo_info(repo).await.ok()?.get("pipeline_tag")?.as_str().map(String::from)
    }

    /// Downloads one file of the job's repo to `destination`, and removes it again on failure.
    async fn fetch(&self, job: &DownloadJob, file: &HuggingFaceRepoFileRequest, destination: &Path) -> Result<(), String> {
        let result = self.fetch_inner(job, file, destination).await;
        if result.is_err() {
            let _ = fs::remove_file(destination);
        }
        result
    }

    async fn fetch_inner(&self, job: &DownloadJob, file: &HuggingFaceRepoFileRequest, destination: &Path) -> Result<(), String> {
        let name = &file.name;
        self.update(job.id, |job| job.file_name = name.clone());
        let path = name.split('/').map(encode_url_path_segment).collect::<Vec<_>>().join("/");
        let mut response = self
            .client
            .get(format!("{}/{}/resolve/main/{path}", self.hub, job.repo))
            .send()
            .await
            .map_err(|err| format!("Unable to start the download of '{name}': {err}"))?;
        if !response.status().is_success() {
            return Err(format!("Download of '{name}' failed with HTTP {}.", response.status()));
        }
        let mut out = fs::File::create(destination)
            .map(|file| std::io::BufWriter::with_capacity(DOWNLOAD_BUFFER_BYTES, file))
            .map_err(|err| format!("Unable to create download file: {err}"))?;
        loop {
            let chunk = response.chunk().await.map_err(|err| format!("Download of '{name}' was interrupted: {err}"))?;
            let mut cancelled = false;
            self.update(job.id, |job| {
                job.downloaded_bytes += chunk.as_ref().map_or(0, |chunk| chunk.len() as u64);
                cancelled = job.cancel;
            });
            if cancelled {
                return Err(CANCELLED.into());
            }
            let Some(chunk) = chunk else { break };
            out.write_all(&chunk).map_err(|err| format!("Unable to write '{name}': {err}"))?;
        }
        out.flush().map_err(|err| format!("Unable to write '{name}': {err}"))
    }

    async fn gguf(&self, db: &Db, job: &DownloadJob) -> Result<Finished, String> {
        let dir = repo_dir(db, &job.repo);
        fs::create_dir_all(&dir).map_err(|err| err.to_string())?;
        // Nothing gets its real name before every part is there: the model store scan would
        // register the first part of an unfinished split GGUF as a model.
        let mut parts = Vec::new();
        let mut result = Ok(());
        for file in &job.request.files {
            let destination = dir.join(sanitize_model_file_name(&file.name)?);
            let partial = part_path(&destination);
            result = self.fetch(job, file, &partial).await;
            if result.is_err() {
                break;
            }
            parts.push((partial, destination));
        }
        let mut note = None;
        let mut mmproj_path = None;
        if let (Ok(()), Some(file)) = (&result, &job.request.mmproj) {
            match self.fetch_once(job, file, dir.join(sanitize_model_file_name(&file.name)?)).await {
                Ok(path) => mmproj_path = Some(path.to_string_lossy().to_string()),
                Err(err) if err == CANCELLED => result = Err(err),
                Err(err) => note = Some(format!("The model reads text only, because its vision projector is missing. {err}")),
            }
        }
        for file in &job.request.extras {
            if result.is_err() {
                break;
            }
            match self.fetch_once(job, file, dir.join(&file.name)).await {
                Err(err) if err == CANCELLED => result = Err(err),
                // The model runs without these files.
                Err(err) => tracing::warn!(id = job.id, "extra file skipped: {err}"),
                Ok(_) => {}
            }
        }
        for (partial, destination) in &parts {
            if result.is_ok() {
                result = fs::rename(partial, destination).map_err(|err| format!("Unable to move the downloaded model into place: {err}"));
            }
        }
        if let Err(err) = result {
            for (partial, _) in &parts {
                let _ = fs::remove_file(partial);
            }
            return Err(err);
        }
        let pipeline_tag = self.pipeline_tag(&job.repo).await;
        // A split GGUF is registered once, as its first part.
        let model = db.import_model_from_hf(parts[0].1.to_string_lossy().to_string(), job.repo.clone(), pipeline_tag.clone(), mmproj_path)?;

        let mut draft_model_id = None;
        if let Some(file) = &job.request.drafter {
            let draft = match downloaded(db, DownloadKind::Gguf, &job.repo, &file.name)? {
                Some(draft) => Ok(draft),
                None => self
                    .fetch_once(job, file, dir.join(sanitize_model_file_name(&file.name)?))
                    .await
                    .and_then(|path| db.import_model_from_hf(path.to_string_lossy().to_string(), job.repo.clone(), pipeline_tag, None)),
            };
            match draft {
                Ok(draft) => draft_model_id = Some(draft.id),
                Err(err) => note = Some([note, Some(format!("The speed-up drafter is missing. {err}"))].into_iter().flatten().collect::<Vec<_>>().join(" ")),
            }
        }
        Ok(Finished { model, draft_model_id, note })
    }

    /// Downloads an extra file unless another version of the model already brought it.
    async fn fetch_once(&self, job: &DownloadJob, file: &HuggingFaceRepoFileRequest, destination: PathBuf) -> Result<PathBuf, String> {
        if let Ok(existing) = fs::metadata(&destination) {
            if file.size.is_none_or(|size| size == existing.len()) {
                self.update(job.id, |job| job.downloaded_bytes += existing.len());
                return Ok(destination);
            }
        }
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent).map_err(|err| err.to_string())?;
        }
        let partial = part_path(&destination);
        self.fetch(job, file, &partial).await?;
        fs::rename(&partial, &destination).map_err(|err| format!("Unable to move '{}' into place: {err}", file.name))?;
        Ok(destination)
    }

    async fn snapshot(&self, job: &DownloadJob, dir: &Path) -> Result<(), String> {
        for file in &job.request.files {
            let destination = dir.join(&file.name);
            if let Some(parent) = destination.parent() {
                fs::create_dir_all(parent).map_err(|err| err.to_string())?;
            }
            let partial = part_path(&destination);
            self.fetch(job, file, &partial).await?;
            fs::rename(&partial, &destination).map_err(|err| format!("Unable to move '{}' into place: {err}", file.name))?;
        }
        Ok(())
    }

    async fn mlx(&self, db: &Db, job: &DownloadJob) -> Result<Finished, String> {
        // A fresh snapshot avoids overwriting weights of a currently loaded model.
        let snapshot = hf_cache_dir(db).join("mlx").join(crate::auth::generate_secret("snapshot-"));
        let dir = snapshot.join(job.repo.split('/').next_back().unwrap_or("model"));
        let model = match self.snapshot(job, &dir).await {
            Ok(()) => db.import_mlx_from_hf(&dir, &job.repo),
            Err(err) => Err(err),
        };
        if model.is_err() {
            let _ = fs::remove_dir_all(&snapshot);
        }
        Ok(Finished { model: model?, draft_model_id: None, note: None })
    }

    async fn convert(&self, db: &Db, job: &DownloadJob) -> Result<Finished, String> {
        let script = converter_script(db)?;
        let dir = hf_cache_dir(db).join(sanitize_storage_id(&job.repo.replace('/', "-"), "hf-model"));
        self.snapshot(job, &dir).await?;
        self.update(job.id, |job| job.status = DownloadStatus::Converting);
        let destination = unique_download_path(&db.model_store_dir(), &converted_name(&job.repo)?);
        let env_dir = db.data_dir().join("python-envs").join("hf-to-gguf");
        let path = tokio::task::spawn_blocking(move || run_converter(&env_dir, &script, &dir, &destination).map(|()| destination))
            .await
            .map_err(|err| format!("GGUF converter failed: {err}"))??;
        let pipeline_tag = self.pipeline_tag(&job.repo).await;
        let model = db.import_model_from_hf(path.to_string_lossy().to_string(), job.repo.clone(), pipeline_tag, None)?;
        Ok(Finished { model, draft_model_id: None, note: None })
    }
}

fn run_converter(env_dir: &Path, script: &str, dir: &Path, destination: &Path) -> Result<(), String> {
    let python_bin = crate::ensure_converter_python_env(env_dir)?;
    crate::ensure_converter_python_requirements(&python_bin, Path::new(script))?;
    // Quitting stops the converter, so write to a name the model store scan ignores and
    // rename once the file is complete.
    let partial = part_path(destination);
    let converter = Command::new(python_bin)
        .arg(script)
        .arg(dir)
        .arg("--outfile")
        .arg(&partial)
        .arg("--outtype")
        .arg(CONVERT_TYPE)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("Unable to start GGUF converter: {err}"))?;
    let guard = crate::child_guard::ChildGuard::new(Some(converter.id()));
    let output = converter.wait_with_output().map_err(|err| format!("GGUF converter failed: {err}"))?;
    drop(guard);
    if !output.status.success() {
        let _ = fs::remove_file(&partial);
        return Err(format!(
            "GGUF conversion failed. {}\n{}",
            String::from_utf8_lossy(&output.stderr).trim(),
            String::from_utf8_lossy(&output.stdout).trim()
        ));
    }
    fs::rename(&partial, destination).map_err(|err| format!("Unable to save the converted GGUF: {err}"))
}

fn converter_script(db: &Db) -> Result<String, String> {
    let script = db
        .get_settings()?
        .hf_convert_script_path
        .filter(|value| !value.trim().is_empty())
        .ok_or("Set the llama.cpp convert_hf_to_gguf.py path in Server Settings first.")?;
    if !Path::new(&script).is_file() {
        return Err(format!("Converter script '{script}' was not found."));
    }
    Ok(script)
}

fn hf_cache_dir(db: &Db) -> PathBuf {
    db.data_dir().join("huggingface-cache")
}

fn repo_dir(db: &Db, repo: &str) -> PathBuf {
    repo.split('/').fold(db.model_store_dir(), |dir, segment| dir.join(segment))
}

fn part_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".part");
    name.into()
}

fn converted_name(repo: &str) -> Result<String, String> {
    sanitize_model_file_name(&format!("{}-{CONVERT_TYPE}.gguf", repo.split('/').next_back().unwrap_or("model")))
}

fn validate_gguf(name: &str) -> Result<(), String> {
    if !name.to_ascii_lowercase().ends_with(".gguf") || name.split('/').any(|part| part.is_empty() || part == "." || part == "..") {
        return Err(format!("'{name}' is not a GGUF file of a Hugging Face repo."));
    }
    Ok(())
}

/// The model this download would bring, when it is there already.
fn downloaded(db: &Db, kind: DownloadKind, repo: &str, first_file: &str) -> Result<Option<ModelRecord>, String> {
    let file = match kind {
        DownloadKind::Gguf => sanitize_model_file_name(first_file)?,
        DownloadKind::Convert => converted_name(repo)?,
        DownloadKind::Mlx => String::new(),
    };
    let path = repo_dir(db, repo).join(&file);
    Ok(db.list_models()?.into_iter().find(|model| {
        let model_path = Path::new(&model.path);
        let same_repo = model.hf_repo.as_deref().is_some_and(|other| other.eq_ignore_ascii_case(repo));
        let same = match kind {
            DownloadKind::Mlx => same_repo && model.format == "mlx",
            _ => model_path == path || (same_repo && model_path.file_name().is_some_and(|name| name.eq_ignore_ascii_case(&file))),
        };
        same && model_path.exists()
    }))
}

/// Deletes what LLMeter keeps on disk for a model: its weights, and what came with them unless
/// another model uses it. Files outside LLMeter's own folders belong to the user and stay.
pub fn delete_files(db: &Db, model: &ModelRecord) -> Result<(), String> {
    let remove_dir = |dir: &Path| match fs::remove_dir_all(dir) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(format!("Unable to delete '{}': {err}", dir.display())),
        _ => Ok(()),
    };
    let remove_file = |file: &Path| fs::remove_file(file).map_err(|err| format!("Unable to delete '{}': {err}", file.display()));
    let others: Vec<ModelRecord> = db.list_models()?.into_iter().filter(|other| other.id != model.id).collect();
    if model.format == "mlx" {
        // Its prompt cache on disk holds conversations; it goes with the model.
        let _ = fs::remove_dir_all(crate::omlx::base_dir(&db.omlx_dir(), &model.name));
    }
    // The file or folder is gone already, so only the record is left to remove.
    let Ok(path) = Path::new(&model.path).canonicalize() else { return Ok(()) };

    if path.is_dir() {
        let Ok(cache) = hf_cache_dir(db).join("mlx").canonicalize() else { return Ok(()) };
        let snapshot = path.strip_prefix(&cache).ok().and_then(|inside| inside.components().next()).map(|name| cache.join(name));
        return match snapshot {
            Some(snapshot) if !others.iter().any(|other| Path::new(&other.path).starts_with(&snapshot)) => remove_dir(&snapshot),
            _ => Ok(()),
        };
    }

    let Ok(store) = db.model_store_dir().canonicalize() else { return Ok(()) };
    let Some(dir) = path.parent().filter(|dir| dir.starts_with(&store)) else { return Ok(()) };
    let files = || -> Vec<PathBuf> { fs::read_dir(dir).into_iter().flatten().flatten().map(|entry| entry.path()).collect() };
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    for part in files() {
        let part_name = part.file_name().unwrap_or_default().to_string_lossy();
        if crate::db::is_later_split_part(&part_name) && version_name(&part_name) == version_name(&name) {
            remove_file(&part)?;
        }
    }
    remove_file(&path)?;

    let Some(repo) = &model.hf_repo else { return Ok(()) };
    if converted_name(repo).is_ok_and(|converted| converted == name) {
        // The original weights that were converted to this GGUF.
        remove_dir(&hf_cache_dir(db).join(sanitize_storage_id(&repo.replace('/', "-"), "hf-model")))?;
    }
    // The rest is shared by the versions of a repo, also by one that is still downloading.
    if repo_dir(db, repo).canonicalize().ok().as_deref() != Some(dir) || files().iter().any(|file| file.extension().is_some_and(|ext| ext == "part")) {
        return Ok(());
    }
    if let Some(mmproj) = model.mmproj_path.as_ref().filter(|mmproj| !others.iter().any(|other| other.mmproj_path.as_ref() == Some(*mmproj))) {
        if let Some(mmproj) = Path::new(mmproj).canonicalize().ok().filter(|mmproj| mmproj.parent() == Some(dir)) {
            remove_file(&mmproj)?;
        }
    }
    if !files().iter().any(|file| is_weights(&file.to_string_lossy())) {
        remove_dir(dir)?;
    }
    Ok(())
}

/// "dir/Model-Q4_K_M-00001-of-00003.gguf" is the version "Model-Q4_K_M".
fn version_name(file: &str) -> &str {
    let base = file.rsplit('/').next().unwrap_or(file);
    let stem = base.get(..base.len().saturating_sub(5)).unwrap_or(base);
    let digits = |s: &str| s.len() == 5 && s.bytes().all(|b| b.is_ascii_digit());
    match stem.rsplit_once("-of-").and_then(|(head, total)| Some((head.rsplit_once('-')?, total))) {
        Some(((name, index), total)) if digits(index) && digits(total) => name,
        _ => stem,
    }
}

/// GGUFs that do not run on their own; `isAuxiliaryGguf` in `Models.tsx` has the same list.
fn is_auxiliary(file: &str) -> bool {
    let lower = file.to_ascii_lowercase();
    lower.split(['/', '-', '_', '.', ' ']).any(|word| {
        matches!(word.trim_end_matches(|c: char| c.is_ascii_digit()), "dflash" | "eagle")
            || matches!(word, "draft" | "drafter" | "mtp" | "medusa" | "lora" | "adapter" | "imatrix")
    })
}

/// Model weights in any format, as opposed to the small files that come with them.
fn is_weights(file: &str) -> bool {
    let extension = file.rsplit('.').next().unwrap_or_default().to_ascii_lowercase();
    matches!(extension.as_str(), "gguf" | "safetensors" | "bin" | "pt" | "pth" | "ckpt" | "h5" | "msgpack" | "onnx" | "onnx_data" | "npz" | "tflite" | "ot")
}

/// Fills in what to download from Hugging Face's description of the repo.
fn choose_files(request: &mut DownloadRequest, info: &serde_json::Value) -> Result<(), String> {
    let mut files: Vec<HuggingFaceRepoFileRequest> = info["siblings"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|file| {
            let size = file["size"].as_u64().or(file["lfs"]["size"].as_u64());
            Some(HuggingFaceRepoFileRequest { name: file["rfilename"].as_str()?.to_string(), size })
        })
        .collect();
    files.sort_by(|a, b| a.name.cmp(&b.name));
    let is_gguf = |file: &HuggingFaceRepoFileRequest| file.name.to_ascii_lowercase().ends_with(".gguf");
    let is_mmproj = |file: &HuggingFaceRepoFileRequest| is_gguf(file) && file.name.to_ascii_lowercase().contains("mmproj");
    let mlx = info["tags"].as_array().is_some_and(|tags| tags.iter().any(|tag| tag == "mlx"));

    let whole_repo = match request.kind {
        Some(kind) => kind != DownloadKind::Gguf,
        None => mlx || !files.iter().any(is_gguf),
    };
    files.retain(|file| validate_hugging_face_repo_file(&file.name).is_ok());

    if whole_repo {
        if request.file.is_some() {
            return Err(format!("{} has no GGUF versions to choose from; leave out the file.", request.repo));
        }
        if !files.iter().any(|file| file.name.to_ascii_lowercase().ends_with(".safetensors")) {
            return Err(format!("{} has no model files LLMeter can use.", request.repo));
        }
        let kind = request.kind.unwrap_or(if mlx { DownloadKind::Mlx } else { DownloadKind::Convert });
        if kind == DownloadKind::Convert {
            // The converter reads the safetensors; the same weights in other formats only take space.
            files.retain(|file| !is_weights(&file.name) || file.name.to_ascii_lowercase().ends_with(".safetensors"));
        }
        request.kind = Some(kind);
        request.files = files;
        return Ok(());
    }

    request.kind = Some(DownloadKind::Gguf);
    request.extras = files.iter().filter(|file| !is_weights(&file.name)).cloned().collect();
    if !request.files.is_empty() {
        return Ok(());
    }
    if !request.no_mmproj && request.mmproj.is_none() {
        request.mmproj = files.iter().find(|file| is_mmproj(file)).cloned();
    }
    let wanted = request.file.as_deref().map(str::to_ascii_lowercase);
    let mut versions: BTreeMap<String, Vec<HuggingFaceRepoFileRequest>> = BTreeMap::new();
    for file in files.into_iter().filter(|file| is_gguf(file) && !is_mmproj(file)) {
        // A drafter or adapter is offered only when asked for by its full name.
        if is_auxiliary(&file.name) && wanted.as_deref() != Some(&file.name.to_ascii_lowercase()) {
            continue;
        }
        let folder = file.name.rsplit_once('/').map_or(String::new(), |(folder, _)| format!("{folder}/"));
        versions.entry(format!("{folder}{}", version_name(&file.name))).or_default().push(file);
    }
    if let Some(wanted) = &wanted {
        let wanted = wanted.trim_end_matches(".gguf");
        let named = |test: &dyn Fn(&str) -> bool| versions.keys().filter(|name| test(&name.to_ascii_lowercase())).cloned().collect::<Vec<_>>();
        // "Q4_K" must not be ambiguous because of Q4_K_M: an ending counts more than a part.
        let mut matches = named(&|name| name.ends_with(wanted));
        if matches.is_empty() {
            matches = named(&|name| name.contains(wanted));
        }
        if !matches.is_empty() {
            versions.retain(|name, _| matches.contains(name));
        } else {
            return Err(format!("{} has no version '{wanted}'. It has: {}", request.repo, versions.keys().cloned().collect::<Vec<_>>().join(", ")));
        }
    }
    if versions.len() > 1 {
        return Err(format!("{} has several versions. Choose one: {}", request.repo, versions.keys().cloned().collect::<Vec<_>>().join(", ")));
    }
    request.files = versions.into_values().next().ok_or_else(|| format!("{} has no GGUF that runs on its own.", request.repo))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{extract::Path as UrlPath, http::StatusCode, routing::get, Json, Router};

    fn info() -> serde_json::Value {
        serde_json::json!({ "pipeline_tag": "text-generation", "tags": ["gguf"], "siblings": [
            { "rfilename": "M-Q8_0.gguf", "size": 4 },
            { "rfilename": "M-Q4_K_M-00002-of-00002.gguf", "size": 4 },
            { "rfilename": "M-Q4_K_M-00001-of-00002.gguf", "size": 4 },
            { "rfilename": "M-Q4_K.gguf", "size": 4 },
            { "rfilename": "broken-Q2.gguf", "size": 4 },
            { "rfilename": "slow-Q1.gguf", "size": 4 },
            { "rfilename": "mmproj-F16.gguf", "size": 4 },
            { "rfilename": "M-draft.gguf", "size": 4 },
            { "rfilename": "README.md", "size": 4 },
            { "rfilename": "images/logo.png", "size": 4 },
            { "rfilename": "code.py", "size": 4 },
        ] })
    }

    fn request(file: &str) -> DownloadRequest {
        DownloadRequest { repo: "org/M".into(), file: Some(file.into()), ..Default::default() }
    }

    #[test]
    fn finds_the_files_of_a_version() {
        let choose = |mut request: DownloadRequest| choose_files(&mut request, &info()).map(|()| request);
        let names = |request: DownloadRequest| request.files.into_iter().map(|file| file.name).collect::<Vec<_>>();
        let split = choose(request("q4_k_m")).unwrap();
        assert_eq!(split.mmproj.as_ref().unwrap().name, "mmproj-F16.gguf");
        assert_eq!(names(split), ["M-Q4_K_M-00001-of-00002.gguf", "M-Q4_K_M-00002-of-00002.gguf"]);
        assert_eq!(names(choose(request("Q4_K")).unwrap()), ["M-Q4_K.gguf"]);
        assert_eq!(names(choose(request("M-draft.gguf")).unwrap()), ["M-draft.gguf"]);
        assert!(choose(request("Q5")).unwrap_err().contains("M-Q8_0"));
        let error = choose(DownloadRequest { file: None, ..request("") }).unwrap_err();
        assert!(error.contains("M-Q4_K_M,") && !error.contains("draft") && !error.contains("mmproj"), "{error}");

        // The whole repo, except programs; a conversion also leaves out other copies of the weights.
        let siblings = serde_json::json!([{ "rfilename": "chat_template.jinja" }, { "rfilename": "model.safetensors" }, { "rfilename": "pytorch_model.bin" },
            { "rfilename": "modeling.py" }, { "rfilename": "sub/vocab.xyz" }, { "rfilename": "../x" }]);
        let whole = |tags: &[&str]| {
            let mut wanted = DownloadRequest { repo: "org/M".into(), ..Default::default() };
            choose_files(&mut wanted, &serde_json::json!({ "tags": tags, "siblings": siblings })).unwrap();
            (wanted.kind.unwrap(), names(wanted))
        };
        assert_eq!(whole(&["mlx"]), (DownloadKind::Mlx, ["chat_template.jinja", "model.safetensors", "pytorch_model.bin", "sub/vocab.xyz"].map(String::from).to_vec()));
        assert_eq!(whole(&[]), (DownloadKind::Convert, ["chat_template.jinja", "model.safetensors", "sub/vocab.xyz"].map(String::from).to_vec()));
        // The app names the GGUF files itself; the small files are still added.
        let picked = choose(DownloadRequest { kind: Some(DownloadKind::Gguf), files: vec![HuggingFaceRepoFileRequest { name: "M-Q8_0.gguf".into(), size: Some(4) }], ..request("") }).unwrap();
        assert_eq!(picked.extras.iter().map(|file| file.name.as_str()).collect::<Vec<_>>(), ["README.md", "images/logo.png"]);
        assert_eq!(names(picked), ["M-Q8_0.gguf"]);
        assert!(validate_gguf("../x.gguf").is_err());
    }

    #[test]
    fn deleting_a_model_deletes_only_what_llmeter_stored() {
        let dir = std::env::temp_dir().join(crate::auth::generate_secret("llmeter-delete-test"));
        let db = Db::new(dir.join("test.db"), dir.join("models"));
        db.init().unwrap();
        let mlx_folder = |folder: PathBuf| {
            fs::create_dir_all(&folder).unwrap();
            for (name, text) in [("config.json", r#"{"model_type":"llama"}"#), ("tokenizer_config.json", "{}"), ("tokenizer.json", "{}"), ("model.safetensors", "x")] {
                fs::write(folder.join(name), text).unwrap();
            }
            folder
        };
        let cache = hf_cache_dir(&db);
        let ours = mlx_folder(cache.join("mlx/snapshot-1/M"));
        let other = mlx_folder(cache.join("mlx/snapshot-2/M"));
        let users = mlx_folder(dir.join("user/M"));
        for folder in [&ours, &users] {
            let model = db.import_mlx_from_hf(folder, "org/M").unwrap();
            fs::create_dir_all(crate::omlx::base_dir(&db.omlx_dir(), &model.name)).unwrap();
            db.delete_model(model.id).unwrap();
            assert!(!crate::omlx::base_dir(&db.omlx_dir(), &model.name).exists());
        }
        assert!(!cache.join("mlx/snapshot-1").exists() && other.exists() && users.join("model.safetensors").exists());

        // A converted model takes the weights it was made from; the user's own file stays.
        let (source, unrelated) = (cache.join("org-M"), cache.join("org-N"));
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(&unrelated).unwrap();
        fs::write(dir.join("M-q8_0.gguf"), "GGUF").unwrap();
        let model = db.import_model_from_hf(dir.join("M-q8_0.gguf").to_string_lossy().into(), "org/M".into(), None, None).unwrap();
        db.delete_model(model.id).unwrap();
        assert!(!Path::new(&model.path).exists() && !source.exists() && unrelated.exists() && dir.join("M-q8_0.gguf").exists());
        assert!(db.list_models().unwrap().is_empty() && dir.join("models").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    async fn wait(downloads: &DownloadQueue, done: impl Fn(&[DownloadJob]) -> bool) -> Vec<DownloadJob> {
        for _ in 0..500 {
            let jobs = downloads.list();
            if done(&jobs) {
                return jobs;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("timed out: {:?}", downloads.list());
    }

    #[tokio::test]
    async fn downloads_in_order_without_duplicates() {
        let hub = Router::new()
            .route("/api/models/org/M", get(|| async { Json(info()) }))
            .route("/org/M/resolve/main/{*file}", get(|UrlPath(file): UrlPath<String>| async move {
                if file.starts_with("broken") {
                    return Err(StatusCode::NOT_FOUND);
                }
                // The slow file sends one chunk and then nothing until it is cancelled.
                let chunks = futures_util::stream::unfold(0, move |n| {
                    let slow = file.starts_with("slow");
                    async move {
                        if n > 0 && !slow { return None; }
                        if n > 0 { tokio::time::sleep(Duration::from_millis(20)).await; }
                        Some((Ok::<_, std::io::Error>("GGUF"), n + 1))
                    }
                });
                Ok(axum::body::Body::from_stream(chunks))
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let downloads = DownloadQueue { hub: format!("http://{}", listener.local_addr().unwrap()), ..Default::default() };
        tokio::spawn(async move { axum::serve(listener, hub).await });
        let dir = std::env::temp_dir().join(crate::auth::generate_secret("llmeter-downloads-test"));
        let db = Db::new(dir.join("test.db"), dir.join("models"));
        db.init().unwrap();

        // Each waits for the one before it; the same version is refused, another is not.
        let slow = downloads.add(&db, request("slow-Q1")).await.unwrap();
        downloads.add(&db, request("broken-Q2")).await.unwrap();
        let with_drafter = DownloadRequest { drafter: Some(HuggingFaceRepoFileRequest { name: "M-draft.gguf".into(), size: Some(4) }), ..request("Q4_K_M") };
        let split = downloads.add(&db, with_drafter).await.unwrap();
        assert_eq!(split.total_bytes, Some(24));
        let waiting = downloads.add(&db, request("Q8_0")).await.unwrap();
        assert!(downloads.add(&db, request("Q4_K_M")).await.unwrap_err().contains("already in the download queue"));
        wait(&downloads, |jobs| jobs[0].downloaded_bytes > 0).await;
        assert!(downloads.list()[1..].iter().all(|job| job.status == DownloadStatus::Queued));

        // Cancelling and failing let the next one start.
        downloads.cancel(waiting.id).unwrap();
        downloads.cancel(slow.id).unwrap();
        let jobs = wait(&downloads, |jobs| jobs.iter().all(|job| !job.status.active())).await;
        assert_eq!(jobs.iter().map(|job| job.status).collect::<Vec<_>>(),
            [DownloadStatus::Cancelled, DownloadStatus::Failed, DownloadStatus::Done, DownloadStatus::Cancelled]);
        assert!(downloads.cancel(split.id).is_err());

        let model = db.get_model_by_id(jobs[2].model_id.unwrap()).unwrap().unwrap();
        assert!(model.path.ends_with("M-Q4_K_M-00001-of-00002.gguf") && model.mmproj_path.unwrap().ends_with("mmproj-F16.gguf"));
        assert!(jobs[2].draft_model_id.is_some() && jobs[2].error.is_none());
        let mut files: Vec<_> = fs::read_dir(dir.join("models/org/M")).unwrap().map(|file| file.unwrap().file_name().into_string().unwrap()).collect();
        files.sort();
        assert_eq!(files, ["M-Q4_K_M-00001-of-00002.gguf", "M-Q4_K_M-00002-of-00002.gguf", "M-draft.gguf", "README.md", "images", "mmproj-F16.gguf"]);
        assert!(dir.join("models/org/M/images/logo.png").is_file());

        // Downloaded models are refused; a cancelled one can be added again and replaces its entry.
        assert!(downloads.add(&db, request("Q4_K_M")).await.unwrap_err().contains("already downloaded"));
        downloads.add(&db, request("Q8_0")).await.unwrap();
        let jobs = wait(&downloads, |jobs| jobs.iter().all(|job| !job.status.active())).await;
        assert_eq!((jobs.len(), jobs[3].status), (4, DownloadStatus::Done));
        downloads.clear();
        assert!(downloads.list().is_empty());

        // Deleting a version takes all its parts, but leaves what the other version needs.
        let repo = dir.join("models/org/M");
        let q8 = jobs[3].model_id.unwrap();
        db.delete_model(jobs[2].model_id.unwrap()).unwrap();
        assert!(!repo.join("M-Q4_K_M-00001-of-00002.gguf").exists() && !repo.join("M-Q4_K_M-00002-of-00002.gguf").exists());
        assert!(repo.join("mmproj-F16.gguf").exists() && repo.join("README.md").exists());
        // A drafter is a model of its own, so the folder stays until that is deleted too.
        db.delete_model(q8).unwrap();
        assert!(!repo.join("mmproj-F16.gguf").exists() && repo.join("M-draft.gguf").exists());
        db.delete_model(jobs[2].draft_model_id.unwrap()).unwrap();
        assert!(!repo.exists() && dir.join("models").exists());
        fs::remove_dir_all(&dir).unwrap();
    }
}
