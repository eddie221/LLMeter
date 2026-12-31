//! Files attached to chats, each written once in its original form to a folder next to the
//! chat's JSON (`<chat>.files/<hash>.<ext>`). The JSON only names them, because Chat saves the
//! whole JSON on every change and reads all of them every few seconds.

use crate::types::ChatAttachmentFile;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use sha2::{Digest, Sha256};
use std::path::{Component, Path, PathBuf};

fn folder(chat_json: &Path) -> PathBuf {
    chat_json.with_extension("files")
}

/// Stores one attachment and returns its file name. `content` is plain text for the kind
/// "text", and a base64 data URL for everything else.
pub fn save(chat_json: &Path, attachment: &ChatAttachmentFile) -> Result<String, String> {
    let bytes = if attachment.kind == "text" {
        attachment.content.as_bytes().to_vec()
    } else {
        let encoded = attachment.content.split_once(";base64,").ok_or("The attachment is not base64 data.")?.1;
        STANDARD.decode(encoded).map_err(|err| format!("The attachment is not valid base64: {err}"))?
    };
    let extension = Path::new(&attachment.name)
        .extension()
        .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
        .filter(|ext| ext.len() <= 8 && ext.chars().all(|c| c.is_ascii_alphanumeric()))
        .unwrap_or_else(|| "bin".into());
    let name = format!("{:x}.{extension}", Sha256::digest(&bytes));
    let dir = folder(chat_json);
    let target = dir.join(&name);
    if !target.exists() {
        std::fs::create_dir_all(&dir).map_err(|err| err.to_string())?;
        // Renamed when complete, so a file that exists is never half written.
        let part = dir.join(crate::auth::generate_secret("part"));
        std::fs::write(&part, bytes).and_then(|()| std::fs::rename(&part, &target)).map_err(|err| {
            let _ = std::fs::remove_file(&part);
            format!("Could not store {}: {err}", attachment.name)
        })?;
    }
    Ok(name)
}

/// Reads a stored attachment: as a data URL when `mime` is given, else as text.
pub fn load(chat_json: &Path, file: &str, mime: Option<&str>) -> Result<String, String> {
    // The name comes from the client: never read outside the chat's own folder.
    let mut parts = Path::new(file).components();
    if !matches!((parts.next(), parts.next()), (Some(Component::Normal(_)), None)) {
        return Err("Invalid attachment name.".into());
    }
    let bytes = std::fs::read(folder(chat_json).join(file)).map_err(|err| format!("Could not read the attachment: {err}"))?;
    match mime {
        Some(mime) => Ok(format!("data:{mime};base64,{}", STANDARD.encode(bytes))),
        None => String::from_utf8(bytes).map_err(|err| err.to_string()),
    }
}

/// Deletes all attachments of a chat.
pub fn delete(chat_json: &Path) -> Result<(), String> {
    match std::fs::remove_dir_all(folder(chat_json)) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err.to_string()),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachments_are_stored_once_as_original_files_and_deleted_with_the_chat() {
        let dir = std::env::temp_dir().join(crate::auth::generate_secret("llmeter-chat-files"));
        let (chat, other) = (dir.join("chat_1.json"), dir.join("chat_2.json"));
        let file = |name: &str, kind: &str, content: &str| ChatAttachmentFile { name: name.into(), mime: "image/png".into(), size: 4, kind: kind.into(), content: content.into() };
        let image = file("My Photo.PNG", "image", "data:image/png;base64,AAECAw==");
        let name = save(&chat, &image).unwrap();
        assert_eq!(save(&chat, &image).unwrap(), name);
        assert!(name.ends_with(".png"));
        assert_eq!(std::fs::read(dir.join("chat_1.files").join(&name)).unwrap(), [0, 1, 2, 3]);
        assert_eq!(std::fs::read_dir(dir.join("chat_1.files")).unwrap().count(), 1);
        assert_eq!(load(&chat, &name, Some("image/png")).unwrap(), image.content);
        // Text stays text, also when it looks like a data URL.
        let text = file("a/../../x.sh/..", "text", "data:x;base64,中文");
        let text_name = save(&other, &text).unwrap();
        assert_eq!(load(&other, &text_name, None).unwrap(), text.content);
        assert!(save(&chat, &file("a.png", "image", "nonsense")).is_err());
        for outside in ["../chat_2.json", "/etc/hosts", "..", "", "a/b"] {
            assert_eq!(load(&chat, outside, None).unwrap_err(), "Invalid attachment name.", "{outside}");
        }
        delete(&chat).unwrap();
        delete(&chat).unwrap();
        assert!(load(&chat, &name, None).is_err() && load(&other, &text_name, None).is_ok());
        let _ = std::fs::remove_dir_all(dir);
    }
}
