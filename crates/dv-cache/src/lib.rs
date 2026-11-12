//! Thumbnails and their index, on the laptop, never on the drive. Keyed by the drive's volume
//! serial and the file's path relative to the drive root; a row is valid only while the file's
//! size and modified time match.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use dv_preview::{ColorSlot, SLOTS, Thumb};
use rusqlite::{Connection, OptionalExtension, params};

#[derive(Debug)]
pub enum CacheError {
    Io(std::io::Error),
    Db(rusqlite::Error),
}

impl fmt::Display for CacheError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CacheError::Io(e) => write!(f, "cache io: {e}"),
            CacheError::Db(e) => write!(f, "cache db: {e}"),
        }
    }
}
impl std::error::Error for CacheError {}
impl From<std::io::Error> for CacheError {
    fn from(e: std::io::Error) -> Self {
        CacheError::Io(e)
    }
}
impl From<rusqlite::Error> for CacheError {
    fn from(e: rusqlite::Error) -> Self {
        CacheError::Db(e)
    }
}

pub struct FileKey<'a> {
    pub serial: u32,
    pub rel_path: &'a Path,
    pub size: u64,
    pub modified: SystemTime,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Lookup {
    Hit(PathBuf),
    Failed,
    Miss,
}

pub struct Cache {
    dir: PathBuf,
    db: Connection,
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS files (
    drive_serial   INTEGER NOT NULL,
    rel_path       TEXT    NOT NULL,
    size           INTEGER NOT NULL,
    modified_ns    INTEGER NOT NULL,
    state          TEXT    NOT NULL CHECK (state IN ('ok', 'failed')),
    width          INTEGER,
    height         INTEGER,
    reason         TEXT,
    updated_ns     INTEGER NOT NULL,
    PRIMARY KEY (drive_serial, rel_path)
);
CREATE TABLE IF NOT EXISTS stars (
    drive_serial   INTEGER NOT NULL,
    rel_key        TEXT    NOT NULL,
    rel_path       TEXT    NOT NULL,
    starred_ns     INTEGER NOT NULL,
    PRIMARY KEY (drive_serial, rel_key)
);
CREATE TABLE IF NOT EXISTS hashes (
    drive_serial   INTEGER NOT NULL,
    rel_key        TEXT    NOT NULL,
    size           INTEGER NOT NULL,
    modified_ns    INTEGER NOT NULL,
    hash           BLOB    NOT NULL,
    PRIMARY KEY (drive_serial, rel_key)
);
CREATE TABLE IF NOT EXISTS colors (
    drive_serial   INTEGER NOT NULL,
    rel_key        TEXT    NOT NULL,
    size           INTEGER NOT NULL,
    modified_ns    INTEGER NOT NULL,
    slot           INTEGER NOT NULL,
    l              REAL    NOT NULL,
    a              REAL    NOT NULL,
    b              REAL    NOT NULL,
    weight         REAL    NOT NULL,
    PRIMARY KEY (drive_serial, rel_key, slot)
);
CREATE TABLE IF NOT EXISTS settings (
    key            TEXT PRIMARY KEY,
    value          TEXT
);
";

/// Bumped whenever cached thumbnails made by older code are wrong in a way size and mtime
/// cannot detect. 2: ARW previews now honour the ARW's IFD0 orientation (portraits were
/// stored sideways).
const SCHEMA_VERSION: i64 = 2;

/// An index from an older `SCHEMA_VERSION` is emptied, thumbnails and all; a fresh database
/// only records the version. Runs under a write lock so workers opening the cache at the same
/// time migrate it once: the others wait on the busy timeout, then see the new version.
fn migrate(dir: &Path, db: &Connection) -> Result<(), CacheError> {
    let version: i64 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if version >= SCHEMA_VERSION {
        return Ok(());
    }
    db.execute_batch("BEGIN IMMEDIATE")?;
    let result = (|| -> Result<(), CacheError> {
        let version: i64 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version >= SCHEMA_VERSION {
            return Ok(());
        }
        let has_files: bool = db.query_row(
            "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'files')",
            [],
            |r| r.get(0),
        )?;
        if has_files {
            db.execute("DELETE FROM files", [])?;
            // Colors are made from the thumbnails, so they go with them (an older database may
            // not have the table yet; the schema below makes it again).
            db.execute("DROP TABLE IF EXISTS colors", [])?;
            let thumbs = dir.join("thumbs");
            match fs::remove_dir_all(&thumbs) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
            fs::create_dir_all(&thumbs)?;
        }
        db.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        Ok(())
    })();
    match result {
        Ok(()) => db.execute_batch("COMMIT")?,
        Err(_) => {
            let _ = db.execute_batch("ROLLBACK");
        }
    }
    result
}

fn ns(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as i64)
        .unwrap_or(0)
}

/// exFAT and NTFS are case-insensitive, so the key is too.
pub fn path_key(rel_path: &Path) -> String {
    rel_path.to_string_lossy().replace('/', "\\").to_lowercase()
}

impl Cache {
    /// `%LOCALAPPDATA%\DriveViewer` on Windows; the platform's local data dir elsewhere.
    pub fn default_dir() -> Option<PathBuf> {
        directories::BaseDirs::new().map(|b| b.data_local_dir().join("DriveViewer"))
    }

    pub fn open(dir: &Path) -> Result<Cache, CacheError> {
        fs::create_dir_all(dir.join("thumbs"))?;
        let db = Connection::open(dir.join("index.sqlite"))?;
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", "NORMAL")?;
        migrate(dir, &db)?;
        db.execute_batch(SCHEMA)?;
        Ok(Cache {
            dir: dir.to_path_buf(),
            db,
        })
    }

    /// `open`, retried for up to `within` while another connection holds the database
    /// ("database is locked" / busy): a first open on a fresh directory switches to WAL and
    /// migrates, and a concurrent open can fail even with the busy timeout. Any other error is
    /// returned at once.
    pub fn open_retrying(dir: &Path, within: std::time::Duration) -> Result<Cache, CacheError> {
        let deadline = std::time::Instant::now() + within;
        loop {
            match Cache::open(dir) {
                Err(CacheError::Db(rusqlite::Error::SqliteFailure(e, _)))
                    if matches!(
                        e.code,
                        rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
                    ) && std::time::Instant::now() < deadline =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                other => return other,
            }
        }
    }

    /// A stored setting, `None` when never set.
    pub fn setting_get(&self, key: &str) -> Option<String> {
        self.db
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                params![key],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()
            .ok()
            .flatten()
            .flatten()
    }

    pub fn setting_set(&mut self, key: &str, value: &str) -> Result<(), CacheError> {
        self.db.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// Total size in bytes of every file under the thumbs directory.
    pub fn thumbs_bytes(&self) -> u64 {
        fn walk(dir: &Path) -> u64 {
            let Ok(rd) = fs::read_dir(dir) else { return 0 };
            rd.flatten()
                .map(|e| match e.metadata() {
                    Ok(m) if m.is_dir() => walk(&e.path()),
                    Ok(m) => m.len(),
                    Err(_) => 0,
                })
                .sum()
        }
        walk(&self.dir.join("thumbs"))
    }

    pub fn thumb_path(&self, serial: u32, rel_path: &Path) -> PathBuf {
        let hash = blake3::hash(path_key(rel_path).as_bytes()).to_hex();
        self.dir
            .join("thumbs")
            .join(format!("{serial:08X}"))
            .join(format!("{hash}.jpg"))
    }

    pub fn lookup(&self, key: &FileKey) -> Result<Lookup, CacheError> {
        let row: Option<(i64, i64, String)> = self
            .db
            .query_row(
                "SELECT size, modified_ns, state FROM files WHERE drive_serial = ?1 AND rel_path = ?2",
                params![key.serial as i64, path_key(key.rel_path)],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((size, modified_ns, state)) = row else {
            return Ok(Lookup::Miss);
        };
        if size != key.size as i64 || modified_ns != ns(key.modified) {
            return Ok(Lookup::Miss);
        }
        if state == "failed" {
            return Ok(Lookup::Failed);
        }
        let path = self.thumb_path(key.serial, key.rel_path);
        if path.is_file() {
            Ok(Lookup::Hit(path))
        } else {
            Ok(Lookup::Miss)
        }
    }

    pub fn store(&mut self, key: &FileKey, thumb: &Thumb) -> Result<PathBuf, CacheError> {
        let path = self.thumb_path(key.serial, key.rel_path);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
        fs::write(&tmp, &thumb.jpeg)?;
        fs::rename(&tmp, &path)?;
        self.db.execute(
            "INSERT INTO files (drive_serial, rel_path, size, modified_ns, state, width, height, reason, updated_ns)
             VALUES (?1, ?2, ?3, ?4, 'ok', ?5, ?6, NULL, ?7)
             ON CONFLICT(drive_serial, rel_path) DO UPDATE SET
               size = excluded.size, modified_ns = excluded.modified_ns, state = 'ok',
               width = excluded.width, height = excluded.height, reason = NULL, updated_ns = excluded.updated_ns",
            params![key.serial as i64, path_key(key.rel_path), key.size as i64, ns(key.modified), thumb.width, thumb.height, ns(SystemTime::now())],
        )?;
        Ok(path)
    }

    pub fn record_failed(&mut self, key: &FileKey, reason: &str) -> Result<(), CacheError> {
        self.db.execute(
            "INSERT INTO files (drive_serial, rel_path, size, modified_ns, state, width, height, reason, updated_ns)
             VALUES (?1, ?2, ?3, ?4, 'failed', NULL, NULL, ?5, ?6)
             ON CONFLICT(drive_serial, rel_path) DO UPDATE SET
               size = excluded.size, modified_ns = excluded.modified_ns, state = 'failed',
               width = NULL, height = NULL, reason = excluded.reason, updated_ns = excluded.updated_ns",
            params![key.serial as i64, path_key(key.rel_path), key.size as i64, ns(key.modified), reason, ns(SystemTime::now())],
        )?;
        Ok(())
    }

    /// `(ok, failed)` rows for one drive.
    pub fn count(&self, serial: u32) -> Result<(u64, u64), CacheError> {
        let ok: i64 = self.db.query_row(
            "SELECT COUNT(*) FROM files WHERE drive_serial = ?1 AND state = 'ok'",
            params![serial as i64],
            |r| r.get(0),
        )?;
        let failed: i64 = self.db.query_row(
            "SELECT COUNT(*) FROM files WHERE drive_serial = ?1 AND state = 'failed'",
            params![serial as i64],
            |r| r.get(0),
        )?;
        Ok((ok as u64, failed as u64))
    }

    /// Stars (or unstars) a file. Starring an already-starred file keeps its original time.
    pub fn set_star(&mut self, serial: u32, rel_path: &Path, on: bool) -> Result<(), CacheError> {
        if on {
            self.db.execute(
                "INSERT OR IGNORE INTO stars (drive_serial, rel_key, rel_path, starred_ns)
                 VALUES (?1, ?2, ?3, ?4)",
                params![
                    serial as i64,
                    path_key(rel_path),
                    rel_path.to_string_lossy(),
                    ns(SystemTime::now())
                ],
            )?;
        } else {
            self.db.execute(
                "DELETE FROM stars WHERE drive_serial = ?1 AND rel_key = ?2",
                params![serial as i64, path_key(rel_path)],
            )?;
        }
        Ok(())
    }

    /// Starred paths on one drive in their original case, newest first.
    pub fn stars_for(&self, serial: u32) -> Result<Vec<PathBuf>, CacheError> {
        let mut stmt = self.db.prepare(
            "SELECT rel_path FROM stars WHERE drive_serial = ?1 ORDER BY starred_ns DESC, rowid DESC",
        )?;
        let rows = stmt.query_map(params![serial as i64], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(PathBuf::from(row?));
        }
        Ok(out)
    }

    pub fn star_count(&self, serial: u32) -> Result<u64, CacheError> {
        let n: i64 = self.db.query_row(
            "SELECT COUNT(*) FROM stars WHERE drive_serial = ?1",
            params![serial as i64],
            |r| r.get(0),
        )?;
        Ok(n as u64)
    }

    /// Every star on every drive, newest first, for the Starred view.
    pub fn all_stars(&self) -> Result<Vec<(u32, PathBuf)>, CacheError> {
        let mut stmt = self.db.prepare(
            "SELECT drive_serial, rel_path FROM stars ORDER BY starred_ns DESC, rowid DESC",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
        let mut out = Vec::new();
        for row in rows {
            let (serial, path) = row?;
            out.push((serial as u32, PathBuf::from(path)));
        }
        Ok(out)
    }

    /// The cached head-and-tail hash, only when the stored size and modified time match.
    pub fn hash_lookup(
        &self,
        serial: u32,
        rel_path: &Path,
        size: u64,
        modified: SystemTime,
    ) -> Result<Option<[u8; 32]>, CacheError> {
        let row: Option<(i64, i64, Vec<u8>)> = self
            .db
            .query_row(
                "SELECT size, modified_ns, hash FROM hashes WHERE drive_serial = ?1 AND rel_key = ?2",
                params![serial as i64, path_key(rel_path)],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((s, m, blob)) = row else {
            return Ok(None);
        };
        if s != size as i64 || m != ns(modified) {
            return Ok(None);
        }
        Ok(<[u8; 32]>::try_from(blob.as_slice()).ok())
    }

    pub fn hash_store(
        &mut self,
        serial: u32,
        rel_path: &Path,
        size: u64,
        modified: SystemTime,
        hash: [u8; 32],
    ) -> Result<(), CacheError> {
        self.db.execute(
            "INSERT INTO hashes (drive_serial, rel_key, size, modified_ns, hash)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(drive_serial, rel_key) DO UPDATE SET
               size = excluded.size, modified_ns = excluded.modified_ns, hash = excluded.hash",
            params![
                serial as i64,
                path_key(rel_path),
                size as i64,
                ns(modified),
                &hash[..]
            ],
        )?;
        Ok(())
    }

    /// Stores a file's five dominant colors, replacing any earlier ones.
    pub fn colors_store(
        &mut self,
        serial: u32,
        rel_path: &Path,
        size: u64,
        modified: SystemTime,
        slots: &[ColorSlot; SLOTS],
    ) -> Result<(), CacheError> {
        let key = path_key(rel_path);
        let tx = self.db.transaction()?;
        tx.execute(
            "DELETE FROM colors WHERE drive_serial = ?1 AND rel_key = ?2",
            params![serial as i64, key],
        )?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO colors (drive_serial, rel_key, size, modified_ns, slot, l, a, b, weight)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            )?;
            for (i, s) in slots.iter().enumerate() {
                stmt.execute(params![
                    serial as i64,
                    key,
                    size as i64,
                    ns(modified),
                    i as i64,
                    s.l as f64,
                    s.a as f64,
                    s.b as f64,
                    s.weight as f64
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// A file's cached colors, only when all five slots are there with the same size and
    /// modified time.
    pub fn colors_lookup(
        &self,
        serial: u32,
        rel_path: &Path,
        size: u64,
        modified: SystemTime,
    ) -> Result<Option<[ColorSlot; SLOTS]>, CacheError> {
        let mut stmt = self.db.prepare_cached(
            "SELECT slot, l, a, b, weight FROM colors
             WHERE drive_serial = ?1 AND rel_key = ?2 AND size = ?3 AND modified_ns = ?4",
        )?;
        let rows = stmt.query_map(
            params![serial as i64, path_key(rel_path), size as i64, ns(modified)],
            slot_row,
        )?;
        let mut out = [EMPTY_SLOT; SLOTS];
        let mut seen = 0usize;
        for row in rows {
            let (i, slot) = row?;
            if i < SLOTS {
                out[i] = slot;
                seen |= 1 << i;
            }
        }
        Ok((seen == (1 << SLOTS) - 1).then_some(out))
    }

    /// Every file's colors on one drive, keyed by `path_key` (lowercase, backslashes), with the
    /// size and modified time they were made for. Whether those still match is not checked
    /// here: the caller compares them with its current tree (`ColorRow::matches`).
    pub fn colors_for_drive(&self, serial: u32) -> Result<Vec<ColorRow>, CacheError> {
        let mut stmt = self.db.prepare(
            "SELECT rel_key, size, modified_ns, slot, l, a, b, weight FROM colors
             WHERE drive_serial = ?1 ORDER BY rel_key, slot",
        )?;
        let rows = stmt.query_map(params![serial as i64], |r| {
            let key: String = r.get(0)?;
            let size: i64 = r.get(1)?;
            let modified_ns: i64 = r.get(2)?;
            let (i, slot) = slot_row_at(r, 3)?;
            Ok((key, size as u64, modified_ns, i, slot))
        })?;
        let mut out: Vec<ColorRow> = Vec::new();
        let mut current: Option<(ColorRow, usize)> = None;
        let full = (1usize << SLOTS) - 1;
        for row in rows {
            let (key, size, modified_ns, i, slot) = row?;
            if i >= SLOTS {
                continue;
            }
            if current
                .as_ref()
                .is_some_and(|(c, _)| c.key.as_os_str() != key.as_str())
                && let Some((done, seen)) = current.take()
                && seen == full
            {
                out.push(done);
            }
            let entry = current.get_or_insert_with(|| {
                (
                    ColorRow {
                        key: PathBuf::from(&key),
                        size,
                        modified_ns,
                        slots: [EMPTY_SLOT; SLOTS],
                    },
                    0,
                )
            });
            entry.0.slots[i] = slot;
            entry.1 |= 1 << i;
        }
        if let Some((done, seen)) = current
            && seen == full
        {
            out.push(done);
        }
        Ok(out)
    }
}

/// One file's cached colors from `colors_for_drive`.
#[derive(Clone, Debug, PartialEq)]
pub struct ColorRow {
    /// `path_key` of the file's drive-relative path.
    pub key: PathBuf,
    /// The size and modified time (Unix ns) of the file the colors were made from.
    pub size: u64,
    pub modified_ns: i64,
    pub slots: [ColorSlot; SLOTS],
}

impl ColorRow {
    /// True when the row was made from a file of this size and modified time.
    pub fn matches(&self, size: u64, modified: SystemTime) -> bool {
        self.size == size && self.modified_ns == ns(modified)
    }
}

const EMPTY_SLOT: ColorSlot = ColorSlot {
    l: 0.0,
    a: 0.0,
    b: 0.0,
    weight: 0.0,
};

fn slot_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(usize, ColorSlot)> {
    slot_row_at(r, 0)
}

/// `(slot, l, a, b, weight)` starting at column `at`.
fn slot_row_at(r: &rusqlite::Row<'_>, at: usize) -> rusqlite::Result<(usize, ColorSlot)> {
    let i: i64 = r.get(at)?;
    let f = |c: usize| -> rusqlite::Result<f32> { Ok(r.get::<_, f64>(at + c)? as f32) };
    Ok((
        usize::try_from(i).unwrap_or(usize::MAX),
        ColorSlot {
            l: f(1)?,
            a: f(2)?,
            b: f(3)?,
            weight: f(4)?,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn thumb() -> Thumb {
        Thumb {
            width: 4,
            height: 3,
            jpeg: vec![0xFF, 0xD8, 1, 2, 3, 0xFF, 0xD9],
        }
    }

    fn key(rel: &Path, size: u64, secs: u64) -> FileKey<'_> {
        FileKey {
            serial: 0xF00D_CAFE,
            rel_path: rel,
            size,
            modified: UNIX_EPOCH + Duration::from_secs(secs),
        }
    }

    #[test]
    fn settings_round_trip_and_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        {
            let mut cache = Cache::open(dir.path()).unwrap();
            assert_eq!(cache.setting_get("autostart"), None);
            cache.setting_set("autostart", "true").unwrap();
            cache.setting_set("cache_cap_gb", "8").unwrap();
            cache.setting_set("autostart", "false").unwrap();
        }
        let cache = Cache::open(dir.path()).unwrap();
        assert_eq!(cache.setting_get("autostart").as_deref(), Some("false"));
        assert_eq!(cache.setting_get("cache_cap_gb").as_deref(), Some("8"));
    }

    #[test]
    fn thumbs_bytes_sums_nested_files_and_all_stars_lists_every_drive() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = Cache::open(dir.path()).unwrap();
        assert_eq!(cache.thumbs_bytes(), 0);
        fs::create_dir_all(dir.path().join("thumbs").join("0000000A")).unwrap();
        fs::write(dir.path().join("thumbs").join("a.jpg"), [0u8; 10]).unwrap();
        fs::write(
            dir.path().join("thumbs").join("0000000A").join("b.jpg"),
            [0u8; 5],
        )
        .unwrap();
        assert_eq!(cache.thumbs_bytes(), 15);
        cache.set_star(2, Path::new(r"B\x.jpg"), true).unwrap();
        cache.set_star(1, Path::new(r"A\Y.jpg"), true).unwrap();
        let mut stars = cache.all_stars().unwrap();
        stars.sort();
        assert_eq!(
            stars,
            vec![
                (1, PathBuf::from(r"A\Y.jpg")),
                (2, PathBuf::from(r"B\x.jpg"))
            ]
        );
    }

    #[test]
    fn open_creates_the_layout_and_an_empty_index() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path()).unwrap();
        assert!(dir.path().join("index.sqlite").is_file());
        assert!(dir.path().join("thumbs").is_dir());
        assert_eq!(cache.count(0xF00D_CAFE).unwrap(), (0, 0));
    }

    #[test]
    fn store_then_lookup_hits_with_the_same_size_and_mtime() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = Cache::open(dir.path()).unwrap();
        let rel = Path::new("Client Work\\2026.10.24 Dance Night\\RAW\\FR405485.ARW");
        let path = cache
            .store(&key(rel, 51_000_000, 1_700_000_000), &thumb())
            .unwrap();
        assert!(path.is_file());
        assert_eq!(fs::read(&path).unwrap(), thumb().jpeg);
        assert_eq!(
            cache.lookup(&key(rel, 51_000_000, 1_700_000_000)).unwrap(),
            Lookup::Hit(path.clone())
        );
        assert_eq!(cache.count(0xF00D_CAFE).unwrap(), (1, 0));
    }

    #[test]
    fn a_changed_size_or_mtime_is_a_miss() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = Cache::open(dir.path()).unwrap();
        let rel = Path::new("a.jpg");
        cache.store(&key(rel, 10, 100), &thumb()).unwrap();
        assert_eq!(cache.lookup(&key(rel, 11, 100)).unwrap(), Lookup::Miss);
        assert_eq!(cache.lookup(&key(rel, 10, 101)).unwrap(), Lookup::Miss);
        assert_eq!(
            cache.lookup(&key(Path::new("b.jpg"), 10, 100)).unwrap(),
            Lookup::Miss
        );
    }

    #[test]
    fn a_missing_thumb_file_is_a_miss_even_with_a_row() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = Cache::open(dir.path()).unwrap();
        let rel = Path::new("a.jpg");
        let path = cache.store(&key(rel, 10, 100), &thumb()).unwrap();
        fs::remove_file(&path).unwrap();
        assert_eq!(cache.lookup(&key(rel, 10, 100)).unwrap(), Lookup::Miss);
    }

    #[test]
    fn failed_is_remembered_until_the_file_changes() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = Cache::open(dir.path()).unwrap();
        let rel = Path::new("broken.arw");
        cache
            .record_failed(&key(rel, 10, 100), "no embedded JPEG")
            .unwrap();
        assert_eq!(cache.lookup(&key(rel, 10, 100)).unwrap(), Lookup::Failed);
        assert_eq!(cache.lookup(&key(rel, 10, 200)).unwrap(), Lookup::Miss);
        assert_eq!(cache.count(0xF00D_CAFE).unwrap(), (0, 1));
    }

    #[test]
    fn store_replaces_a_failed_row() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = Cache::open(dir.path()).unwrap();
        let rel = Path::new("a.jpg");
        cache.record_failed(&key(rel, 10, 100), "boom").unwrap();
        cache.store(&key(rel, 10, 100), &thumb()).unwrap();
        assert!(matches!(
            cache.lookup(&key(rel, 10, 100)).unwrap(),
            Lookup::Hit(_)
        ));
        assert_eq!(cache.count(0xF00D_CAFE).unwrap(), (1, 0));
    }

    #[test]
    fn thumb_paths_are_per_drive_and_case_insensitive() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path()).unwrap();
        let a = cache.thumb_path(1, Path::new("X\\Photo.JPG"));
        let b = cache.thumb_path(1, Path::new("x\\photo.jpg"));
        let c = cache.thumb_path(2, Path::new("X\\Photo.JPG"));
        assert_eq!(a, b, "exFAT and NTFS are case-insensitive");
        assert_ne!(a, c);
        assert!(a.starts_with(dir.path().join("thumbs").join("00000001")));
        assert_eq!(a.extension().unwrap(), "jpg");
    }

    #[test]
    fn reopening_sees_earlier_rows() {
        let dir = tempfile::tempdir().unwrap();
        let rel = Path::new("a.jpg");
        {
            let mut cache = Cache::open(dir.path()).unwrap();
            cache.store(&key(rel, 10, 100), &thumb()).unwrap();
        }
        let cache = Cache::open(dir.path()).unwrap();
        assert!(matches!(
            cache.lookup(&key(rel, 10, 100)).unwrap(),
            Lookup::Hit(_)
        ));
    }

    #[test]
    fn an_older_schema_version_empties_the_index_and_the_thumbs() {
        let dir = tempfile::tempdir().unwrap();
        let rel = Path::new("RAW\\portrait.arw");
        let thumb_path = {
            let mut cache = Cache::open(dir.path()).unwrap();
            cache.store(&key(rel, 10, 100), &thumb()).unwrap()
        };
        assert!(thumb_path.is_file());
        {
            let raw = Connection::open(dir.path().join("index.sqlite")).unwrap();
            raw.pragma_update(None, "user_version", 1).unwrap();
        }
        let cache = Cache::open(dir.path()).unwrap();
        assert_eq!(cache.count(0xF00D_CAFE).unwrap(), (0, 0));
        assert!(!thumb_path.exists(), "stale thumb removed");
        assert!(dir.path().join("thumbs").is_dir());
        assert_eq!(cache.lookup(&key(rel, 10, 100)).unwrap(), Lookup::Miss);
        let version: i64 = cache
            .db
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn reopening_at_the_current_version_keeps_rows() {
        let dir = tempfile::tempdir().unwrap();
        let rel = Path::new("a.jpg");
        let thumb_path = {
            let mut cache = Cache::open(dir.path()).unwrap();
            cache.store(&key(rel, 10, 100), &thumb()).unwrap()
        };
        let cache = Cache::open(dir.path()).unwrap();
        assert_eq!(cache.count(0xF00D_CAFE).unwrap(), (1, 0));
        assert!(thumb_path.is_file());
    }

    #[test]
    fn two_connections_can_write_concurrently() {
        let dir = tempfile::tempdir().unwrap();
        let mut handles = Vec::new();
        for t in 0..2 {
            let mut cache = Cache::open(dir.path()).unwrap();
            handles.push(std::thread::spawn(move || {
                for i in 0..50 {
                    let rel = PathBuf::from(format!("t{t}/f{i}.jpg"));
                    cache.store(&key(&rel, 10, 100), &thumb()).unwrap();
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        let cache = Cache::open(dir.path()).unwrap();
        assert_eq!(cache.count(0xF00D_CAFE).unwrap(), (100, 0));
    }

    #[test]
    fn stars_round_trip_case_insensitively_and_keep_original_case() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = Cache::open(dir.path()).unwrap();
        cache
            .set_star(7, Path::new("Client Work\\Dance Night\\RAW\\FR1.ARW"), true)
            .unwrap();
        cache
            .set_star(7, Path::new("client work\\dance night\\raw\\fr1.arw"), true)
            .unwrap();
        cache.set_star(7, Path::new("Gym\\a.jpg"), true).unwrap();
        cache.set_star(8, Path::new("x.jpg"), true).unwrap();
        assert_eq!(cache.star_count(7).unwrap(), 2);
        let stars = cache.stars_for(7).unwrap();
        assert_eq!(stars.len(), 2);
        assert!(stars.contains(&PathBuf::from("Client Work\\Dance Night\\RAW\\FR1.ARW")));
        cache.set_star(7, Path::new("GYM\\A.JPG"), false).unwrap();
        assert_eq!(cache.star_count(7).unwrap(), 1);
        assert_eq!(cache.all_stars().unwrap().len(), 2);
    }

    #[test]
    fn hash_round_trip_and_invalidation() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = Cache::open(dir.path()).unwrap();
        let t = UNIX_EPOCH + Duration::from_secs(1000);
        let p = Path::new("Trip\\A.ARW");
        assert_eq!(cache.hash_lookup(7, p, 10, t).unwrap(), None);
        cache.hash_store(7, p, 10, t, [9u8; 32]).unwrap();
        assert_eq!(cache.hash_lookup(7, p, 10, t).unwrap(), Some([9u8; 32]));
        assert_eq!(
            cache
                .hash_lookup(7, Path::new("trip/a.arw"), 10, t)
                .unwrap(),
            Some([9u8; 32]),
            "case-insensitive key"
        );
        assert_eq!(
            cache.hash_lookup(7, p, 11, t).unwrap(),
            None,
            "size changed"
        );
        assert_eq!(
            cache
                .hash_lookup(7, p, 10, t + Duration::from_secs(1))
                .unwrap(),
            None,
            "mtime changed"
        );
        assert_eq!(cache.hash_lookup(8, p, 10, t).unwrap(), None, "other drive");
        cache.hash_store(7, p, 11, t, [3u8; 32]).unwrap();
        assert_eq!(cache.hash_lookup(7, p, 11, t).unwrap(), Some([3u8; 32]));
    }

    fn slots(seed: f32) -> [ColorSlot; SLOTS] {
        std::array::from_fn(|i| ColorSlot {
            l: seed + i as f32 * 0.1,
            a: -0.05 * i as f32,
            b: 0.02,
            weight: 0.2,
        })
    }

    #[test]
    fn colors_round_trip_replace_and_invalidate() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = Cache::open(dir.path()).unwrap();
        let t = UNIX_EPOCH + Duration::from_secs(1000);
        let p = Path::new("Trip\\A.ARW");
        assert_eq!(cache.colors_lookup(7, p, 10, t).unwrap(), None);
        cache.colors_store(7, p, 10, t, &slots(0.1)).unwrap();
        assert_eq!(cache.colors_lookup(7, p, 10, t).unwrap(), Some(slots(0.1)));
        assert_eq!(
            cache
                .colors_lookup(7, Path::new("trip/a.arw"), 10, t)
                .unwrap(),
            Some(slots(0.1)),
            "case-insensitive key"
        );
        assert_eq!(cache.colors_lookup(7, p, 11, t).unwrap(), None, "size");
        assert_eq!(
            cache
                .colors_lookup(7, p, 10, t + Duration::from_secs(1))
                .unwrap(),
            None,
            "mtime"
        );
        assert_eq!(cache.colors_lookup(8, p, 10, t).unwrap(), None, "drive");
        cache.colors_store(7, p, 11, t, &slots(0.3)).unwrap();
        assert_eq!(cache.colors_lookup(7, p, 11, t).unwrap(), Some(slots(0.3)));
        assert_eq!(cache.colors_lookup(7, p, 10, t).unwrap(), None);
        cache
            .colors_store(7, Path::new("Trip\\B.JPG"), 5, t, &slots(0.5))
            .unwrap();
        cache
            .colors_store(8, Path::new("x.jpg"), 5, t, &slots(0.6))
            .unwrap();
        let all = cache.colors_for_drive(7).unwrap();
        let rows: Vec<(PathBuf, [ColorSlot; SLOTS])> =
            all.iter().map(|r| (r.key.clone(), r.slots)).collect();
        assert_eq!(
            rows,
            vec![
                (PathBuf::from("trip\\a.arw"), slots(0.3)),
                (PathBuf::from("trip\\b.jpg"), slots(0.5)),
            ]
        );
        // Each row carries what it was made for, so a caller can drop stale ones.
        assert!(all[0].matches(11, t));
        assert!(!all[0].matches(10, t), "size");
        assert!(!all[0].matches(11, t + Duration::from_secs(1)), "mtime");
        assert!(all[1].matches(5, t));
        drop(cache);
        let cache = Cache::open(dir.path()).unwrap();
        assert_eq!(cache.colors_lookup(7, p, 11, t).unwrap(), Some(slots(0.3)));
    }

    #[test]
    fn stars_survive_reopen() {
        let dir = tempfile::tempdir().unwrap();
        {
            let mut cache = Cache::open(dir.path()).unwrap();
            cache.set_star(7, Path::new("a.jpg"), true).unwrap();
        }
        let cache = Cache::open(dir.path()).unwrap();
        assert_eq!(cache.stars_for(7).unwrap(), vec![PathBuf::from("a.jpg")]);
    }
}
