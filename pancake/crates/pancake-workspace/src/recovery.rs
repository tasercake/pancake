//! Shared recovery language for typed file failures and existing operation diagnostics.

use crate::presentation::UiResult;
use serde::Deserialize;
use slint::SharedString;
use slint_interpreter::ComponentInstance;

/// File access and project validation are independent of thumbnail decoding.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Problem {
    /// No entry at the saved location.
    Missing,
    /// Read access needs to be renewed.
    Permission,
    /// A volume or network endpoint is unreachable.
    Offline,
    /// A placeholder has not been downloaded.
    Cloud,
    /// The file has an unsupported schema.
    Version,
    /// Project decoding failed.
    Invalid,
    /// The directory contains no supported originals.
    Empty,
    /// The directory contains child brackets.
    Subfolders,
    /// Only known exports were found.
    Exports,
    /// No more specific reason is known.
    Unavailable,
}

impl Problem {
    /// Keep the OS classification until the UI boundary.
    #[must_use]
    pub fn from_io(error: &std::io::Error) -> Self {
        use std::io::ErrorKind as Kind;
        // Windows cloud provider unavailable, cloud network unavailable, file offline.
        if cfg!(windows) && matches!(error.raw_os_error(), Some(362_i32 | 388_i32 | 4_350_i32)) {
            return Self::Cloud;
        }
        match error.kind() {
            Kind::NotFound | Kind::NotADirectory => Self::Missing,
            Kind::PermissionDenied => Self::Permission,
            Kind::NetworkUnreachable
            | Kind::NetworkDown
            | Kind::HostUnreachable
            | Kind::NotConnected
            | Kind::TimedOut
            | Kind::ConnectionReset => Self::Offline,
            _ => Self::Unavailable,
        }
    }

    /// Short accessible card label, also used by the recovery surface.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Missing => "Location missing",
            Self::Permission => "Access required",
            Self::Offline => "Storage offline",
            Self::Cloud => "Download required",
            Self::Version => "Update required",
            Self::Invalid => "Invalid project",
            Self::Empty | Self::Subfolders | Self::Exports => "No source photos",
            Self::Unavailable => "Unavailable",
        }
    }

    /// Explain what can be done without guessing whether the user deleted a file.
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self {
            Self::Missing => {
                "Can’t find this item. It may have moved or been renamed. Check the drive or choose its current location."
            }
            Self::Permission => {
                "Pancake needs read access. Grant permission or select the item again."
            }
            Self::Offline => "Reconnect the drive or network, then try again.",
            Self::Cloud => "Download the original to this device, then try again.",
            Self::Version => pancake::project::NEWER_PROJECT,
            Self::Invalid => {
                "Pancake couldn’t read this project. The original is unchanged. Try a backup or another copy."
            }
            Self::Empty => {
                "No supported source images in this folder. Choose a folder containing photos."
            }
            Self::Subfolders => {
                "No supported source images at this level. Import the subfolders as separate brackets."
            }
            Self::Exports => "Only previous exports were found. Use Open files to include them.",
            Self::Unavailable => {
                "Couldn’t open this item. Check its location and access, then try again."
            }
        }
    }
}

/// Keep authored workflow instructions and move technical causes into expandable details.
fn summary(message: &str, delivery: bool) -> Option<&'static str> {
    if message.starts_with("Could not read preferences:") {
        return Some("Could not read preferences: using defaults. Check the saved settings.");
    }
    if message.starts_with("Could not save preferences:") && !message.contains("Enter an accent") {
        return Some("Could not save preferences: check storage and permissions, then try again.");
    }
    if message.starts_with("Could not read the stack document:") {
        return Some(Problem::Invalid.message());
    }
    if let Some((_, details)) = message.split_once("Relink or exclude this frame and retry.")
        && !details.is_empty()
    {
        return Some("Pancake couldn’t read a photo. Relink or exclude this frame and retry.");
    }
    let lower = message.to_ascii_lowercase();
    if lower.contains("volume is full") {
        return Some("Volume is full. Free up space or choose another location, then try again.");
    }
    if lower.contains("no space left")
        || lower.contains("quotaexceeded")
        || lower.contains("disk full")
    {
        Some("Storage is full. Free up space or choose another location, then try again.")
    } else if lower.contains("permission denied")
        || lower.contains("notallowederror")
        || lower.contains("access is denied")
    {
        Some(if delivery {
            "Can’t write here. Check permissions or choose another destination."
        } else {
            "Access was denied. Check permissions and try again."
        })
    } else if lower.contains("no such file") || lower.contains("notfounderror") {
        Some(Problem::Missing.message())
    } else if lower.contains("unsupported stack project format") {
        Some("This project format or size isn’t supported. Check for an update or open a backup.")
    } else if lower.contains("os error ")
        || lower.contains("exception:")
        || lower.contains(" at line ")
        || lower.contains("typeerror:")
        || lower.contains("aborterror:")
        || lower.contains("syntaxerror:")
        || lower.contains("operation failed")
        || lower.contains("error: ")
    {
        Some(if delivery {
            "Couldn’t complete the export. Check the destination and try again."
        } else {
            "Couldn’t complete this action. Check the details and try again."
        })
    } else {
        None
    }
}

/// Replace stale diagnostics on every new failure or dismissal.
/// # Errors
/// Returns a missing workspace binding.
pub fn report(window: &ComponentInstance, field: &str, message: &str) -> UiResult {
    let delivery = field == "delivery-error";
    if !delivery {
        window.set_property("recovery-action", SharedString::default().into())?;
    }
    let details = if delivery {
        "delivery-details"
    } else {
        "error-details"
    };
    let brief = summary(message, delivery);
    let frame = message
        .split_once("Relink or exclude this frame and retry.")
        .map(|(prefix, _)| format!("{prefix}Relink or exclude this frame and retry."));
    let diagnostic = if brief.is_some() { message } else { "" };
    window.set_property(details, SharedString::from(diagnostic).into())?;
    window.set_property(
        field,
        SharedString::from(frame.as_deref().or(brief).unwrap_or(message)).into(),
    )?;
    Ok(())
}

/// Preserve the draft on both hosts and distinguish a failed save from cancellation.
/// # Errors
/// Returns a missing action or diagnostic binding.
pub fn save_failed(window: &ComponentInstance, cause: &str, edit: bool) -> UiResult {
    use crate::presentation::text;
    let reason = summary(cause, true)
        .filter(|s| !s.contains("export"))
        .unwrap_or("Check the destination and try again.");
    let message = format!("Project save failed. Your changes are still open. {reason}");
    text(window, "error-message", &message)?;
    text(window, "error-details", cause)?;
    text(
        window,
        "recovery-action",
        if edit { "save-as" } else { "save" },
    )?;
    text(window, "stack-status", "Project save failed")
}

/// Offer the actions already supported by the folder and batch workflows.
/// # Errors
/// Returns a missing command binding.
pub fn empty_folder(
    window: &ComponentInstance,
    skips: &crate::presentation::FolderSkips,
) -> UiResult {
    use crate::presentation::text;
    text(window, "error-message", &skips.message(true))?;
    let action = if skips.subfolders > 0 {
        "brackets"
    } else if skips.exports > 0 {
        "files"
    } else {
        "folder"
    };
    text(window, "recovery-action", action)
}

#[cfg(test)]
mod tests {
    use super::{Problem, summary};

    /// Recovery preserves the concrete action and hides OS diagnostics.
    /// # Errors
    /// Returns a lost action or an exposed diagnostic.
    #[test]
    fn actionable_messages() -> Result<(), String> {
        for (kind, category) in [
            (std::io::ErrorKind::NotFound, Problem::Missing),
            (std::io::ErrorKind::PermissionDenied, Problem::Permission),
        ] {
            if Problem::from_io(&std::io::Error::from(kind)) != category {
                return Err(format!("Misclassified {kind:?}"));
            }
        }
        for (raw, action) in [
            (
                "Could not save preferences: /private/dir (os error 21)",
                "Could not save preferences:",
            ),
            ("QuotaExceededError", "space"),
            (
                "Could not read frame.png. Relink or exclude this frame and retry. /private (os error 2)",
                "Relink",
            ),
        ] {
            if !summary(raw, false).is_some_and(|s| s.contains(action) && !s.contains("private")) {
                return Err(format!("Lost action {action}"));
            }
        }
        if summary("Choose a destination folder.", true).is_some() {
            return Err("Replaced authored guidance".into());
        }
        Ok(())
    }
}
