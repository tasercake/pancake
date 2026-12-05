//! Local, release-independent funding prompt state.

use std::error::Error;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read as _, Write as _};
use std::path::{Path, PathBuf};

use slint_interpreter::{ComponentInstance, Value};

/// Permanent state for a user who has opted out.
const SUPPRESSED: &str = "suppressed";

/// Persisted state for one prompt in the active app profile.
#[derive(Debug)]
pub(crate) struct Prompt {
    /// Separate state and lock files for this prompt ID.
    path: PathBuf,
}

impl Prompt {
    /// Select the current prompt without replacing older opt-out records.
    /// # Errors
    /// Returns an invalid bundled workspace contract.
    pub(crate) fn active(profile: &Path) -> io::Result<Self> {
        let contract = crate::contract::load().map_err(io::Error::other)?;
        Ok(Self::new(profile, &contract.sponsor.id))
    }

    /// Locate a prompt without touching the user's profile.
    pub(crate) fn new(profile: &Path, id: &str) -> Self {
        Self {
            path: profile.join("prompts").join(id),
        }
    }

    /// Record one successful stack and report when the dialog is due.
    /// # Errors
    /// Returns profile access, malformed state, or persistence errors.
    pub(crate) fn completed(&self) -> io::Result<bool> {
        let threshold = crate::contract::load()
            .map_err(io::Error::other)?
            .sponsor
            .threshold;
        let _lock = self.lock()?;
        let mut state = String::new();
        match File::open(&self.path) {
            Ok(file) => {
                let _read = file.take(32).read_to_string(&mut state)?;
            }
            Err(error) if error.kind() == ErrorKind::NotFound => state.push('0'),
            Err(error) => return Err(error),
        }
        if state == SUPPRESSED {
            return Ok(false);
        }
        let completed = state
            .parse::<u8>()
            .ok()
            .filter(|count| *count < threshold)
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidData, "Invalid prompt count."))?;
        let incremented = completed.saturating_add(1);
        let next = if incremented == threshold {
            0
        } else {
            incremented
        };
        self.write(&next.to_string())?;
        Ok(next == 0)
    }

    /// Permanently opt out of this individual prompt.
    /// # Errors
    /// Returns profile access or persistence errors.
    pub(crate) fn suppress(&self) -> io::Result<()> {
        let _lock = self.lock()?;
        self.write(SUPPRESSED)
    }

    /// Apply the checkbox before hiding the prompt.
    /// # Errors
    /// Returns binding or persistence errors.
    pub(crate) fn dismiss(&self, window: &ComponentInstance) -> Result<(), Box<dyn Error>> {
        self.remember_opt_out(window)?;
        window.set_property("sponsor-open", false.into())?;
        Ok(())
    }

    /// Save a checked choice on dismissal or direct application shutdown.
    /// # Errors
    /// Returns binding or persistence errors.
    pub(crate) fn remember_opt_out(
        &self,
        window: &ComponentInstance,
    ) -> Result<(), Box<dyn Error>> {
        if matches!(window.get_property("sponsor-open")?, Value::Bool(true))
            && matches!(window.get_property("sponsor-opt-out")?, Value::Bool(true))
        {
            self.suppress()
                .map_err(|error| format!("Could not save your preference: {error}"))?;
        }
        Ok(())
    }

    /// Serialize updates among desktop processes sharing this profile.
    /// # Errors
    /// Returns profile directory or lock errors.
    fn lock(&self) -> io::Result<File> {
        fs::create_dir_all(self.directory()?)?;
        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.path.with_extension("lock"))?;
        lock.lock()?;
        Ok(lock)
    }

    /// Publish a replacement record after the file is ready.
    /// # Errors
    /// Returns errors writing or replacing the prompt record.
    fn write(&self, contents: &str) -> io::Result<()> {
        let mut pending = tempfile::NamedTempFile::new_in(self.directory()?)?;
        pending.write_all(contents.as_bytes())?;
        pending.as_file().sync_all()?;
        let _published = pending.persist(&self.path)?;
        Ok(())
    }

    /// Locate the parent shared by the record and its lock.
    /// # Errors
    /// Returns an error if the state path has no parent directory.
    fn directory(&self) -> io::Result<&Path> {
        self.path.parent().ok_or_else(|| {
            io::Error::new(ErrorKind::InvalidInput, "Missing prompt state directory.")
        })
    }
}

/// Open the sponsor page in the user's default browser.
/// # Errors
/// Returns an error if the desktop cannot open the URL.
#[cfg(target_os = "linux")]
pub(crate) fn open_page() -> Result<(), String> {
    use gtk::gio::{AppInfo, AppLaunchContext};
    let contract = crate::contract::load().map_err(ToString::to_string)?;
    AppInfo::launch_default_for_uri(&contract.sponsor.url, AppLaunchContext::NONE)
        .map_err(|error| format!("Could not open GitHub Sponsors: {error}"))
}

/// Open the sponsor page in the user's default browser.
/// # Errors
/// Returns an error if the operating system cannot start the URL handler.
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(crate) fn open_page() -> Result<(), String> {
    use std::process::Command;

    let contract = crate::contract::load().map_err(ToString::to_string)?;
    #[cfg(target_os = "macos")]
    let mut command = Command::new("open");
    #[cfg(target_os = "windows")]
    let mut command = {
        let mut command = Command::new("rundll32.exe");
        let _handler = command.arg("url.dll,FileProtocolHandler");
        command
    };
    let status = command
        .arg(&contract.sponsor.url)
        .status()
        .map_err(|error| format!("Could not open GitHub Sponsors: {error}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("Could not open GitHub Sponsors: {status}"))
    }
}
