//! Backup and restore. A backup is one SQLite file: a copy of LLMeter's database plus the saved
//! chats in a `backup_files` table. Models, runtimes and this computer's HTTPS certificate are
//! left out: the first two can be downloaded again, and the certificate belongs to the computer.

use crate::db::Db;
use crate::types::BackupRecord;
use rusqlite::{params, Connection, OpenFlags};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

const EXTENSION: &str = "llmeter-backup";
const NOT_A_BACKUP: &str = "This file is not an LLMeter backup, or it is damaged.";

pub fn default_dir(db: &Db) -> PathBuf {
    db.data_dir().join("backups")
}

/// The backups in a folder, newest first.
pub fn list(dir: &Path) -> Result<Vec<BackupRecord>, String> {
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut backups: Vec<_> = fs::read_dir(dir)
        .map_err(|err| format!("Cannot open {}: {err}", dir.display()))?
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == EXTENSION))
        .filter_map(|entry| record(&entry.path()).ok())
        .collect();
    backups.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(b.name.cmp(&a.name)));
    Ok(backups)
}

/// Save a backup in `dir` while LLMeter keeps running.
pub fn create(db: &Db, dir: &Path) -> Result<BackupRecord, String> {
    create_named(db, dir, "llmeter")
}

fn create_named(db: &Db, dir: &Path, prefix: &str) -> Result<BackupRecord, String> {
    if !dir.is_absolute() {
        return Err("Enter the full path of the backup folder.".into());
    }
    fs::create_dir_all(dir).map_err(|err| format!("Cannot create {}: {err}", dir.display()))?;
    let conn = db.connect()?;
    let time: String = conn
        .query_row("SELECT strftime('%Y-%m-%d-%H%M%S', 'now', 'localtime')", [], |row| row.get(0))
        .map_err(|err| err.to_string())?;
    let path = dir.join(format!("{prefix}-{time}.{EXTENSION}"));
    if path.exists() {
        return Err(format!("{} already exists. Try again in a second.", path.display()));
    }
    let part = path.with_extension("part");
    let written = write(&conn, &part, &db.data_dir().join("sessions"));
    if let Err(err) = written.and_then(|()| fs::rename(&part, &path).map_err(|err| err.to_string())) {
        let _ = fs::remove_file(&part);
        return Err(format!("The backup failed: {err}"));
    }
    record(&path)
}

fn write(conn: &Connection, part: &Path, sessions: &Path) -> Result<(), String> {
    let _ = fs::remove_file(part);
    // It holds password hashes and chats, so only this account may read it from the start.
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(part).map_err(|err| err.to_string())?;
    let sql = |err: rusqlite::Error| err.to_string();
    conn.execute("VACUUM INTO ?1", params![part.to_string_lossy()]).map_err(sql)?;
    let mut copy = Connection::open(part).map_err(sql)?;
    let tx = copy.transaction().map_err(sql)?;
    tx.execute("CREATE TABLE backup_files (path TEXT PRIMARY KEY, content BLOB NOT NULL)", []).map_err(sql)?;
    let mut folders = vec![sessions.to_path_buf()];
    while let Some(folder) = folders.pop() {
        if !folder.exists() {
            continue;
        }
        for entry in fs::read_dir(&folder).map_err(|err| err.to_string())? {
            let entry = entry.map_err(|err| err.to_string())?;
            let (path, kind) = (entry.path(), entry.file_type().map_err(|err| err.to_string())?);
            if kind.is_dir() {
                folders.push(path);
            } else if kind.is_file() {
                let name: Vec<_> = path.strip_prefix(sessions).unwrap().iter().map(|part| part.to_string_lossy()).collect();
                let content = match fs::read(&path) {
                    Ok(content) => content,
                    // A chat deleted while the backup runs.
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(err) => return Err(format!("{}: {err}", path.display())),
                };
                tx.execute("INSERT INTO backup_files (path, content) VALUES (?1, ?2)", params![name.join("/"), content]).map_err(sql)?;
            }
        }
    }
    tx.commit().map_err(sql)
}

/// Replace all current data with a backup's. The data being replaced is first saved as a backup
/// in the default folder, which is returned. LLMeter has to restart afterwards.
pub fn restore(db: &Db, source: &Path) -> Result<BackupRecord, String> {
    let backup = Connection::open_with_flags(source, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| format!("Cannot open {}.", source.display()))?;
    let intact: String = backup.query_row("PRAGMA quick_check(1)", [], |row| row.get(0)).map_err(|_| NOT_A_BACKUP)?;
    let admins: i64 = backup
        .query_row("SELECT COUNT(*) FROM users WHERE id > 0 AND role = 'admin' AND enabled = 1 AND EXISTS (SELECT 1 FROM settings)", [], |row| row.get(0))
        .map_err(|_| NOT_A_BACKUP)?;
    if intact != "ok" {
        return Err(NOT_A_BACKUP.into());
    }
    if admins == 0 {
        return Err("This backup has no admin account, so nobody could sign in after restoring it.".into());
    }

    // Everything that can fail on a bad file or a full disk comes before the data is replaced.
    let sessions = db.data_dir().join("sessions");
    let (incoming, replaced) = (sessions.with_extension("restoring"), sessions.with_extension("replaced"));
    for leftover in [&incoming, &replaced] {
        if leftover.exists() {
            fs::remove_dir_all(leftover).map_err(|err| err.to_string())?;
        }
    }
    let result = unpack(&backup, &incoming).and_then(|()| create_named(db, &default_dir(db), "before-restore")).and_then(|saved| {
        let mut live = db.connect()?;
        rusqlite::backup::Backup::new(&backup, &mut live)
            .and_then(|copy| copy.run_to_completion(10_000, Duration::from_millis(20), None))
            .map_err(|err| format!("The restore failed: {err}"))?;
        live.execute("DROP TABLE backup_files", []).map_err(|err| err.to_string())?;
        drop(live);
        // Adds what the backup lacks when an older LLMeter made it.
        db.init()?;
        if sessions.exists() {
            fs::rename(&sessions, &replaced).map_err(|err| err.to_string())?;
        }
        fs::rename(&incoming, &sessions).map_err(|err| err.to_string())?;
        let _ = fs::remove_dir_all(&replaced);
        Ok(saved)
    });
    if result.is_err() {
        let _ = fs::remove_dir_all(&incoming);
    }
    result
}

fn unpack(backup: &Connection, dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|err| err.to_string())?;
    let mut stmt = backup.prepare("SELECT path, content FROM backup_files").map_err(|_| NOT_A_BACKUP)?;
    let mut rows = stmt.query([]).map_err(|err| err.to_string())?;
    while let Some(row) = rows.next().map_err(|err| err.to_string())? {
        let (path, content): (String, Vec<u8>) = (row.get(0).map_err(|_| NOT_A_BACKUP)?, row.get(1).map_err(|_| NOT_A_BACKUP)?);
        // Never write outside the folder, whatever the file says.
        if path.is_empty() || !Path::new(&path).components().all(|part| matches!(part, Component::Normal(_))) {
            return Err(NOT_A_BACKUP.into());
        }
        let target = dir.join(path);
        fs::create_dir_all(target.parent().unwrap()).map_err(|err| err.to_string())?;
        fs::write(&target, content).map_err(|err| err.to_string())?;
    }
    Ok(())
}

fn record(path: &Path) -> Result<BackupRecord, String> {
    let meta = fs::metadata(path).map_err(|err| err.to_string())?;
    let modified = meta.modified().ok().and_then(|time| time.duration_since(UNIX_EPOCH).ok());
    Ok(BackupRecord {
        path: path.to_string_lossy().into(),
        name: path.file_name().unwrap_or_default().to_string_lossy().into(),
        size_bytes: meta.len() as i64,
        created_at: modified.map_or(0, |time| time.as_secs() as i64),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::generate_secret;
    use crate::types::*;

    fn new_db(name: &str) -> (PathBuf, Db) {
        let dir = std::env::temp_dir().join(generate_secret(name));
        let db = Db::new(dir.join("llmeter.sqlite"), dir.join("models"));
        db.init().unwrap();
        (dir, db)
    }

    #[test]
    fn a_backup_brings_back_accounts_keys_and_chats_on_another_computer() {
        let (dir, db) = new_db("llmeter-backup-test");
        let admin = SetupAdminRequest { username: "ann".into(), display_name: "Ann".into(), password: "Str0ng!Passw0rd".into() };
        let ann = db.setup_admin(admin).unwrap();
        let key = db.create_api_key(ann.id, "laptop".into()).unwrap().secret;
        let chat = dir.join("sessions").join("user_x").join("work").join("chat.json");
        fs::create_dir_all(chat.parent().unwrap()).unwrap();
        fs::write(&chat, "hello").unwrap();
        let saved = create(&db, &dir.join("out")).unwrap();
        assert_eq!(list(&dir.join("out")).unwrap().len(), 1);
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&fs::metadata(&saved.path).unwrap().permissions()) & 0o777, 0o600);

        let (other_dir, other) = new_db("llmeter-restore-test");
        other.setup_admin(SetupAdminRequest { username: "temp".into(), display_name: "T".into(), password: "Str0ng!Passw0rd".into() }).unwrap();
        fs::create_dir_all(other_dir.join("sessions").join("user_old")).unwrap();
        let before = restore(&other, Path::new(&saved.path)).unwrap();
        assert_eq!(other.list_users().unwrap()[0].username, "ann");
        assert!(other.resolve_api_key(&key).unwrap().is_some());
        assert_eq!(fs::read_to_string(other_dir.join("sessions/user_x/work/chat.json")).unwrap(), "hello");
        assert!(!other_dir.join("sessions/user_old").exists());
        // The restored database can be backed up again, and the restore can be undone.
        create(&other, &other_dir.join("again")).unwrap();
        // File names are unique to the second.
        std::thread::sleep(Duration::from_millis(1_100));
        restore(&other, Path::new(&before.path)).unwrap();
        assert_eq!(other.list_users().unwrap()[0].username, "temp");
        fs::remove_dir_all(&dir).unwrap();
        fs::remove_dir_all(&other_dir).unwrap();
    }

    #[test]
    fn a_wrong_or_malicious_file_changes_nothing() {
        let (dir, db) = new_db("llmeter-bad-backup-test");
        db.setup_admin(SetupAdminRequest { username: "ann".into(), display_name: "Ann".into(), password: "Str0ng!Passw0rd".into() }).unwrap();
        let text = dir.join("notes.txt");
        fs::write(&text, "not a database, but long enough to look like something").unwrap();
        assert!(restore(&db, &text).is_err());
        assert!(restore(&db, &dir.join("missing")).is_err());
        assert!(restore(&db, &dir.join("llmeter.sqlite")).is_err(), "a plain database has no chats table");
        let saved = create(&db, &dir.join("out")).unwrap();
        Connection::open(&saved.path).unwrap().execute("INSERT INTO backup_files VALUES ('../escaped.json', x'00')", []).unwrap();
        assert_eq!(restore(&db, Path::new(&saved.path)).unwrap_err(), NOT_A_BACKUP);
        assert!(!dir.join("escaped.json").exists() && !dir.join("sessions.restoring").exists());
        assert_eq!(db.list_users().unwrap()[0].username, "ann");
        assert!(create(&db, Path::new("relative")).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }
}
