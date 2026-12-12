//! Profile-local history. Only the File menu and visible gallery rows live in memory.

use std::fs::{self, File};
use std::io::{self, ErrorKind, Read};
use std::path::{Path, PathBuf};

use rusqlite::{Connection, params};

/// Limit unsupported legacy profiles before allocating for JSON parsing.
const MAX_BYTES: usize = 65_536;
/// The pre-gallery File menu store, migrated once.
const HISTORY: &str = "recent-folders.json";
/// Database shared by windows using this profile.
const DATABASE: &str = "recent.sqlite";

/// A destination and its two possible preview sources.
#[derive(Debug)]
pub(super) struct Visit {
    /// Stable until the next visit to this path.
    pub id: i64,
    /// Canonical folder or workfile.
    pub path: PathBuf,
    /// Whether to open the workfile instead of importing a directory.
    pub project: bool,
    /// First known source.
    pub source: Option<PathBuf>,
    /// Thumbnail sidecar of the most recent result.
    pub result: Option<PathBuf>,
}

/// Read paths without following links or touching potentially offline originals.
/// # Errors
/// Returns a malformed database row.
fn visit(row: &rusqlite::Row<'_>) -> rusqlite::Result<Visit> {
    Ok(Visit {
        id: row.get(0)?,
        path: PathBuf::from(row.get::<_, String>(1)?),
        project: row.get(2)?,
        source: row.get::<_, Option<String>>(3)?.map(PathBuf::from),
        result: row.get::<_, Option<String>>(4)?.map(PathBuf::from),
    })
}

/// Profile history and bounded recent folder menu.
#[derive(Debug)]
pub struct RecentFolders {
    /// Application storage directory.
    profile: PathBuf,
    /// Ordered, transactional history index.
    db: Connection,
    /// Compact menu, newest folder first.
    entries: Vec<PathBuf>,
}

impl RecentFolders {
    /// Migrate existing history transactionally and load only the menu.
    /// # Errors
    /// Returns invalid legacy data or profile storage errors.
    pub fn open(profile: &Path) -> io::Result<Self> {
        fs::create_dir_all(profile)?;
        let mut db = Connection::open(profile.join(DATABASE)).map_err(io::Error::other)?;
        let tx = db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(io::Error::other)?;
        if !tx.table_exists(None, "visits").map_err(io::Error::other)? {
            let paths = read(profile)?;
            tx.execute_batch(
                "CREATE TABLE visits(
                id INTEGER PRIMARY KEY AUTOINCREMENT, path TEXT UNIQUE NOT NULL,
                project INTEGER NOT NULL, source TEXT, result TEXT);
                CREATE INDEX folder_menu ON visits(project,id);",
            )
            .map_err(io::Error::other)?;
            for path in paths.iter().rev() {
                let _added = tx
                    .execute(
                        "INSERT INTO visits(path,project) VALUES(?1,0)",
                        [path.to_string_lossy()],
                    )
                    .map_err(io::Error::other)?;
            }
        }
        tx.commit().map_err(io::Error::other)?;
        let mut history = Self {
            profile: profile.to_owned(),
            db,
            entries: Vec::new(),
        };
        history.refresh()?;
        Ok(history)
    }

    /// Most recent folders for the File menu only.
    #[must_use]
    pub fn entries(&self) -> &[PathBuf] {
        &self.entries
    }

    /// Profile for recognizing previous exports.
    pub(super) fn profile(&self) -> &Path {
        &self.profile
    }

    /// Total scroll extent, independent of the menu limit.
    /// # Errors
    /// Returns an inaccessible or unrepresentable database count.
    pub(super) fn count(&self) -> io::Result<i32> {
        self.db
            .query_row("SELECT count(*) FROM visits", [], |row| row.get(0))
            .map_err(io::Error::other)
    }

    /// Fetch just one viewport, newest first.
    /// # Errors
    /// Returns invalid database rows.
    pub(super) fn page(&self, start: usize, count: usize) -> io::Result<Vec<Visit>> {
        let mut query = self.db.prepare(
            "SELECT id,path,project,source,result FROM visits ORDER BY id DESC LIMIT ?1 OFFSET ?2"
        ).map_err(io::Error::other)?;
        query
            .query_map(
                params![
                    i64::try_from(count).map_err(io::Error::other)?,
                    i64::try_from(start).map_err(io::Error::other)?
                ],
                visit,
            )
            .map_err(io::Error::other)?
            .collect::<Result<_, _>>()
            .map_err(io::Error::other)
    }

    /// Resolve an identity, never a potentially stale ordinal.
    /// # Errors
    /// Returns a missing or expired history item.
    pub(super) fn lookup(&self, id: i64) -> io::Result<Visit> {
        self.db
            .query_row(
                "SELECT id,path,project,source,result FROM visits WHERE id=?1",
                [id],
                visit,
            )
            .map_err(io::Error::other)
    }

    /// Remember a directory that supplied successfully opened source images.
    /// # Errors
    /// Returns inaccessible-folder or profile-write errors.
    pub fn remember(&mut self, folder: &Path) -> io::Result<()> {
        self.folder(folder, None)
    }

    /// Reuse the source already chosen during import without walking the folder again.
    /// # Errors
    /// Returns inaccessible-folder or profile-write errors.
    pub(super) fn folder(&mut self, folder: &Path, source: Option<&Path>) -> io::Result<()> {
        let path = folder.canonicalize()?;
        if !path.is_dir() {
            return Err(io::Error::new(
                ErrorKind::NotADirectory,
                "Recent folders must be directories.",
            ));
        }
        self.record(&path, false, source, None)
    }

    /// Record a confirmed workfile open or save.
    /// # Errors
    /// Returns a missing file or profile-write failure.
    pub(super) fn project(
        &mut self,
        path: &Path,
        source: Option<&Path>,
        result: Option<&Path>,
    ) -> io::Result<()> {
        self.record(&path.canonicalize()?, true, source, result)
    }

    /// A new row ID moves the entry to the front without renumbering other rows.
    /// # Errors
    /// Returns a database or path encoding failure.
    fn record(
        &mut self,
        path: &Path,
        project: bool,
        source: Option<&Path>,
        result: Option<&Path>,
    ) -> io::Result<()> {
        let path = path
            .to_str()
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidData, "Invalid history path."))?;
        let statement = "INSERT OR REPLACE INTO visits(path,project,source,result)
            VALUES(?1,?2,?3,CASE WHEN ?2 THEN ?4 ELSE (SELECT result FROM visits WHERE path=?1) END)";
        let _added = self
            .db
            .execute(
                statement,
                params![
                    path,
                    project,
                    source.and_then(Path::to_str),
                    result.and_then(Path::to_str)
                ],
            )
            .map_err(io::Error::other)?;
        self.refresh()
    }

    /// Update thumbnails without changing recency or adding unvisited folders.
    /// # Errors
    /// Returns a failed index update.
    pub(super) fn rendered(&self, source: &Path, result: &Path) -> io::Result<()> {
        let _changed = self
            .db
            .execute(
                "UPDATE visits SET result=?1 WHERE path=?2 AND project=0",
                params![result.to_str(), source.parent().and_then(Path::to_str)],
            )
            .map_err(io::Error::other)?;
        Ok(())
    }

    /// Clear both kinds of visit without touching the actual photos or projects.
    /// # Errors
    /// Returns profile-write errors without changing the menu on failure.
    pub fn clear(&mut self) -> io::Result<()> {
        let tx = self.db.transaction().map_err(io::Error::other)?;
        let _removed = tx
            .execute("DELETE FROM visits", [])
            .map_err(io::Error::other)?;
        if let Err(error) = fs::remove_file(self.profile.join(HISTORY))
            && error.kind() != ErrorKind::NotFound
        {
            return Err(error);
        }
        tx.commit().map_err(io::Error::other)?;
        self.entries.clear();
        Ok(())
    }

    /// Query the menu after each committed visit.
    /// # Errors
    /// Returns an invalid contract or inaccessible database.
    fn refresh(&mut self) -> io::Result<()> {
        let limit = crate::contract::load()
            .map_err(io::Error::other)?
            .history_limit;
        self.entries = self
            .db
            .prepare("SELECT path FROM visits WHERE project=0 ORDER BY id DESC LIMIT ?1")
            .map_err(io::Error::other)?
            .query_map([i64::try_from(limit).map_err(io::Error::other)?], |row| {
                row.get::<_, String>(0).map(PathBuf::from)
            })
            .map_err(io::Error::other)?
            .collect::<Result<_, _>>()
            .map_err(io::Error::other)?;
        Ok(())
    }
}

/// Read only an absolute, unique, bounded collection of paths.
///
/// # Errors
///
/// Returns read and invalid-profile errors.
fn read(profile: &Path) -> io::Result<Vec<PathBuf>> {
    let file = match File::open(profile.join(HISTORY)) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    let _count = file.take(65_537).read_to_end(&mut bytes)?;
    if bytes.len() > MAX_BYTES {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "Recent folders exceed 64 KiB.",
        ));
    }
    let entries: Vec<PathBuf> = serde_json::from_slice(&bytes)?;
    let unique = entries.iter().collect::<std::collections::BTreeSet<_>>();
    if entries.len()
        > crate::contract::load()
            .map_err(io::Error::other)?
            .history_limit
        || unique.len() != entries.len()
        || entries.iter().any(|entry| !entry.is_absolute())
    {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "Invalid recent folder list.",
        ));
    }
    Ok(entries)
}

/// Contracts for persistence across application launches.
#[cfg(test)]
mod tests {
    use super::{HISTORY, RecentFolders};
    use std::{fs, io};

    /// A successful folder visit moves that canonical directory to the front.
    ///
    /// # Errors
    ///
    /// Returns a profile I/O error or an unexpected persisted state.
    #[test]
    fn remember_and_clear_across_launches() -> io::Result<()> {
        let sandbox = tempfile::tempdir()?;
        let profile = sandbox.path().join("profile");
        let a = sandbox.path().join("输入 café");
        let b = sandbox.path().join("🌄");
        fs::create_dir(&a)?;
        fs::create_dir(&b)?;
        let mut history = RecentFolders::open(&profile)?;
        check(history.entries().is_empty(), "new profile starts clean")?;
        history.remember(&a)?;
        history.remember(&b)?;
        history.remember(&a.join("."))?;
        let mut reopened = RecentFolders::open(&profile)?;
        check(
            reopened.entries() == [a.canonicalize()?, b.canonicalize()?],
            "MRU order and canonical identity survive process restart",
        )?;
        reopened.clear()?;
        check(
            RecentFolders::open(&profile)?.entries().is_empty(),
            "explicit clear survives restart",
        )
    }

    /// A failed write keeps the previously committed in-memory history.
    ///
    /// # Errors
    ///
    /// Returns an I/O error or an unexpected change to committed history.
    #[test]
    fn write_failure_preserves_the_current_history() -> io::Result<()> {
        let sandbox = tempfile::tempdir()?;
        let profile = sandbox.path().join("profile");
        let first = sandbox.path().join("first");
        let second = sandbox.path().join("second");
        fs::create_dir(&first)?;
        fs::create_dir(&second)?;
        let mut history = RecentFolders::open(&profile)?;
        history.remember(&first)?;
        history
            .db
            .execute_batch("PRAGMA query_only=ON")
            .map_err(io::Error::other)?;
        check(
            history.remember(&second).is_err(),
            "read-only storage must reject new visits",
        )?;
        check(
            history.clear().is_err(),
            "clear also requires a successful write",
        )?;
        check(
            history.entries() == [first.canonicalize()?],
            "only committed history remains in memory",
        )
    }

    /// A profile cannot inject an unbounded or relative folder target.
    ///
    /// # Errors
    ///
    /// Returns an I/O error if the fixture fails or the history is altered.
    #[test]
    fn malformed_and_unbounded_lists_fail_without_editing_the_profile() -> io::Result<()> {
        let sandbox = tempfile::tempdir()?;
        let profile = sandbox.path();
        let data = profile.join("recent-folders.json");
        for bad in [
            b"not a list".to_vec(),
            b"[\"relative\"]".to_vec(),
            vec![b' '; 65_537],
        ] {
            fs::write(&data, &bad)?;
            check(
                RecentFolders::open(profile).is_err(),
                "bad serialized folder list must be diagnosed",
            )?;
            check(
                fs::read(&data)? == bad,
                "reading a malformed profile is nonmutating",
            )?;
        }
        Ok(())
    }

    /// Menu limits must never evict gallery entries or separate projects from folders.
    /// # Errors
    /// Returns a failed history write, migration or ordering check.
    #[test]
    fn gallery_migrates_and_pages_mixed_visits() -> io::Result<()> {
        let sandbox = tempfile::tempdir()?;
        let profile = sandbox.path();
        let old = profile.canonicalize()?;
        fs::write(profile.join(HISTORY), serde_json::to_vec(&[&old])?)?;
        let mut history = RecentFolders::open(profile)?;
        for i in 0_u32..32 {
            let folder = profile.join(format!("folder-{i}"));
            fs::create_dir(&folder)?;
            history.remember(&folder)?;
        }
        let project = profile.join("photo.pancake");
        fs::write(&project, [])?;
        history.project(&project, None, None)?;
        history.remember(&old)?;
        let mut history = RecentFolders::open(profile)?;
        check(
            history.count()? == 34_i32,
            "all unique destinations survive",
        )?;
        let page = history.page(0, 2)?;
        check(
            page.len() == 2
                && page
                    .first()
                    .is_some_and(|entry| !entry.project && entry.path == old)
                && page
                    .last()
                    .is_some_and(|entry| entry.project && entry.path == project),
            "mixed MRU order",
        )?;
        check(history.page(33, 3)?.len() == 1, "partial final page")?;
        history.clear()?;
        check(!profile.join(HISTORY).exists(), "legacy history cleared")?;
        check(
            RecentFolders::open(profile)?.count()? == 0,
            "cleared visits stay cleared",
        )
    }

    /// Adding many folders keeps the newest bounded list.
    ///
    /// # Errors
    ///
    /// Returns a profile I/O error or an unexpected set of retained folders.
    #[test]
    fn retains_only_the_newest_folders() -> io::Result<()> {
        let sandbox = tempfile::tempdir()?;
        let mut history = RecentFolders::open(&sandbox.path().join("profile"))?;
        let mut created = Vec::new();
        for index in 0_u8..20 {
            let directory = sandbox.path().join(format!("folder-{index}"));
            fs::create_dir(&directory)?;
            history.remember(&directory)?;
            created.push(directory.canonicalize()?);
        }
        let expected: Vec<_> = created.into_iter().rev().take(12).collect();
        check(
            history.entries() == expected,
            "the MRU list has twelve entries",
        )
    }

    /// Only a directory can replace the latest folder, even when a file exists.
    ///
    /// # Errors
    /// Returns a fixture failure or an unexpected history update.
    #[test]
    fn rejects_nonfolders_without_mutating_committed_history() -> io::Result<()> {
        let sandbox = tempfile::tempdir()?;
        let profile = sandbox.path().join("profile");
        let first = sandbox.path().join("first");
        let image = first.join("image.tif");
        fs::create_dir(&first)?;
        fs::write(&image, b"existing source file")?;
        let mut history = RecentFolders::open(&profile)?;
        history.remember(&first)?;
        let expected = [first.canonicalize()?];
        let committed = history.count()?;

        for (candidate, expected_error) in [
            (image, io::ErrorKind::NotADirectory),
            (
                sandbox.path().join("removed folder"),
                io::ErrorKind::NotFound,
            ),
        ] {
            let rejected = history.remember(&candidate);
            check(
                rejected.is_err_and(|error| error.kind() == expected_error),
                "an invalid folder visit must report the applicable storage error",
            )?;
            check(
                history.entries() == expected,
                "invalid folder changed the active MRU",
            )?;
            check(
                history.count()? == committed
                    && RecentFolders::open(&profile)?.entries() == expected,
                "invalid folder changed the committed MRU",
            )?;
        }
        Ok(())
    }

    /// Report a failed contract without a panic-only path in a fallible test.
    ///
    /// # Errors
    ///
    /// Returns the test's diagnostic when the predicate is false.
    fn check(condition: bool, message: &'static str) -> io::Result<()> {
        if condition {
            Ok(())
        } else {
            Err(io::Error::other(message))
        }
    }
}
