use sha2::{Digest, Sha256};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

/// Downloads a .tar.gz or .zip, checks its SHA-256 and unpacks it to `dest`. Does nothing when
/// `dest` exists: it only appears once it is complete, so a stopped download starts over.
pub async fn install_archive(url: &str, sha256: &str, dest: &Path) -> Result<(), String> {
    if dest.is_dir() {
        return Ok(());
    }
    let parent = dest.parent().ok_or("Invalid install folder.")?;
    let name = dest.file_name().unwrap_or_default().to_string_lossy();
    // The process id keeps the desktop app and a daemon out of each other's way.
    let work = parent.join(format!(".{name}.{}.part", std::process::id()));
    let _ = tokio::fs::remove_dir_all(&work).await;
    let result = async {
        let files = work.join("files");
        tokio::fs::create_dir_all(&files).await.map_err(|e| format!("Cannot create {}: {e}", files.display()))?;
        let archive = work.join("archive");
        fetch(url, sha256, &archive).await?;
        unpack(&archive, &files).await?;
        match tokio::fs::rename(&files, dest).await {
            Err(_) if dest.is_dir() => Ok(()), // another process finished first
            other => other.map_err(|e| format!("Cannot create {}: {e}", dest.display())),
        }
    }
    .await;
    let _ = tokio::fs::remove_dir_all(&work).await;
    result
}

async fn fetch(url: &str, sha256: &str, to: &Path) -> Result<(), String> {
    let failed = |e: reqwest::Error| format!("Download of {url} failed: {}", error_chain(&e));
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(30))
        .read_timeout(Duration::from_secs(60))
        .build()
        .map_err(failed)?;
    let mut response = client.get(url).send().await.and_then(|r| r.error_for_status()).map_err(failed)?;
    let mut file = tokio::fs::File::create(to).await.map_err(|e| e.to_string())?;
    let mut hash = Sha256::new();
    while let Some(chunk) = response.chunk().await.map_err(failed)? {
        hash.update(&chunk);
        file.write_all(&chunk).await.map_err(|e| format!("Cannot save {url}: {e}"))?;
    }
    file.flush().await.map_err(|e| format!("Cannot save {url}: {e}"))?;
    let actual: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if actual != sha256 {
        return Err(format!("Download of {url} has the wrong checksum ({actual}); it was not installed."));
    }
    Ok(())
}

/// reqwest's own message leaves out the cause, such as a DNS or certificate error.
fn error_chain(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        text += &format!(": {cause}");
        source = cause.source();
    }
    text
}

async fn unpack(archive: &Path, to: &Path) -> Result<(), String> {
    // Windows' own tar reads .zip too; a GNU tar earlier in PATH (Git for Windows) does not.
    let tar = match std::env::var("SystemRoot") {
        Ok(root) if cfg!(windows) => format!("{root}\\System32\\tar.exe"),
        _ => "tar".into(),
    };
    let output = Command::new(tar)
        .arg("-xf")
        .arg(archive)
        .arg("-C")
        .arg(to)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|e| format!("Cannot run tar: {e}"))?;
    if !output.status.success() {
        return Err(format!("Cannot unpack the download: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn install_archive_checks_the_checksum_and_leaves_no_partial_files() {
        let root = std::env::temp_dir().join(format!("llmeter-download-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("runtimes")).unwrap();
        std::fs::write(root.join("tool"), "hello").unwrap();
        let made = std::process::Command::new("tar").args(["-czf", "a.tar.gz", "tool"]).current_dir(&root).status().unwrap();
        assert!(made.success());
        let bytes = std::fs::read(root.join("a.tar.gz")).unwrap();
        let sha256: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/a.tar.gz", listener.local_addr().unwrap());
        let app = axum::Router::new().route("/a.tar.gz", axum::routing::get(move || async move { bytes }));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let dest = root.join("runtimes").join("tool-1");
        let err = install_archive(&url, "00", &dest).await.unwrap_err();
        assert!(err.contains("wrong checksum"), "{err}");
        assert!(install_archive(&url.replace("a.tar", "b.tar"), &sha256, &dest).await.unwrap_err().contains("404"));
        assert_eq!(std::fs::read_dir(root.join("runtimes")).unwrap().count(), 0);

        install_archive(&url, &sha256, &dest).await.unwrap();
        assert_eq!(std::fs::read_to_string(dest.join("tool")).unwrap(), "hello");
        assert_eq!(std::fs::read_dir(root.join("runtimes")).unwrap().count(), 1);
        // Already installed: no download, so a dead address does not matter.
        install_archive("http://127.0.0.1:1/", &sha256, &dest).await.unwrap();
        std::fs::remove_dir_all(&root).unwrap();
    }
}
