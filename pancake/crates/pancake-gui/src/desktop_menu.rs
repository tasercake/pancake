//! Native source reveal and the Linux source context menu.

use std::borrow::Cow;
use std::path::Path;

/// Convert an internal canonical path to the spelling the shell expects.
#[cfg(target_os = "windows")]
pub(crate) fn shell_path(path: &Path) -> Cow<'_, Path> {
    use std::ffi::OsString;
    use std::path::{Component, PathBuf, Prefix};

    let mut components = path.components();
    let Some(Component::Prefix(prefix)) = components.next() else {
        return Cow::Borrowed(path);
    };
    let mut ordinary = match prefix.kind() {
        Prefix::VerbatimDisk(letter) => PathBuf::from(format!("{}:\\", char::from(letter))),
        Prefix::VerbatimUNC(server, share) => {
            let mut network = OsString::from(r"\\");
            network.push(server);
            network.push(r"\");
            network.push(share);
            PathBuf::from(network)
        }
        _ => return Cow::Borrowed(path),
    };
    ordinary.extend(components.filter(|part| !matches!(part, Component::RootDir)));
    Cow::Owned(ordinary)
}

/// Preserve canonical spelling on hosts without a separate verbatim prefix.
#[cfg(not(target_os = "windows"))]
pub(crate) const fn shell_path(path: &Path) -> Cow<'_, Path> {
    Cow::Borrowed(path)
}

/// Reveal the actual source in the platform's file manager.
///
/// # Errors
///
/// Returns an inaccessible source path or desktop service error.
pub fn reveal(path: &Path) -> Result<(), String> {
    let full = path
        .canonicalize()
        .map_err(|error| format!("Could not locate {}: {error}", path.display()))?;
    reveal_native(shell_path(&full).as_ref())
}

/// Use the Linux file-manager service and fall back to the directory handler.
///
/// # Errors
///
/// Returns an error if neither native route can open the folder.
#[cfg(target_os = "linux")]
fn reveal_native(path: &Path) -> Result<(), String> {
    use gtk::gio::{self, prelude::FileExt as _};
    use gtk::glib::variant::ToVariant as _;

    let uri = gio::File::for_path(path).uri();
    if let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)
        && bus
            .call_sync(
                Some("org.freedesktop.FileManager1"),
                "/org/freedesktop/FileManager1",
                "org.freedesktop.FileManager1",
                "ShowItems",
                Some(&(vec![uri.as_str()], "").to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                3_000,
                gio::Cancellable::NONE,
            )
            .is_ok()
    {
        return Ok(());
    }
    let parent = path.parent().ok_or("Source has no containing folder.")?;
    let folder = gio::File::for_path(parent).uri();
    gio::AppInfo::launch_default_for_uri(&folder, gio::AppLaunchContext::NONE)
        .map_err(|error| format!("Could not open {}: {error}", parent.display()))
}

/// Ask Finder to select the actual source.
///
/// # Errors
///
/// Returns an open command failure or rejected Finder request.
#[cfg(target_os = "macos")]
fn reveal_native(path: &Path) -> Result<(), String> {
    let status = std::process::Command::new("open")
        .arg("-R")
        .arg(path)
        .status()
        .map_err(|error| format!("Could not open Finder: {error}"))?;
    if !status.success() {
        return Err(format!(
            "Finder did not reveal {}: {status}",
            path.display()
        ));
    }
    Ok(())
}

/// Ask Explorer to select the actual source.
///
/// # Errors
///
/// Returns an error if the native file manager could not launch.
#[cfg(target_os = "windows")]
fn reveal_native(path: &Path) -> Result<(), String> {
    let mut select = std::ffi::OsString::from("/select,");
    select.push(path);
    let _explorer = std::process::Command::new("explorer.exe")
        .arg(select)
        .spawn()
        .map_err(|error| format!("Could not launch File Explorer: {error}"))?;
    Ok(())
}

#[cfg(target_os = "linux")]
pub use linux::{SourceAction, open_source};

/// Same-process GTK menu implementation for Linux.
#[cfg(target_os = "linux")]
mod linux {
    use std::cell::RefCell;
    use std::rc::Rc;

    use atk::prelude::AtkObjectExt as _;
    use gtk::gdk::{
        self,
        prelude::{DeviceExt as _, SeatExt as _},
    };
    use gtk::glib::idle_add_local_once;
    use gtk::prelude::{GtkMenuExt as _, GtkMenuItemExt as _, MenuShellExt as _, WidgetExt as _};
    use gtk::{Menu, MenuItem};

    /// Commands for the source beneath the pointer.
    #[derive(Clone, Copy, Debug)]
    pub enum SourceAction {
        /// Remove the selected source from the workspace.
        Remove,
        /// Reveal this source in the file manager.
        Reveal,
    }

    /// Open the source context menu and deliver one selected action.
    ///
    /// # Errors
    ///
    /// Returns an unavailable GTK desktop or pointer.
    pub fn open_source(
        completion: impl FnOnce(Option<SourceAction>) + 'static,
    ) -> Result<(), String> {
        let popup = build_source_popup()?;
        popup.present(&Anchor::pointer()?, completion);
        Ok(())
    }

    /// Build the actual action rows for one selected source.
    ///
    /// # Errors
    ///
    /// Returns a GTK initialization error.
    fn build_source_popup() -> Result<Popup<SourceAction>, String> {
        let popup = Popup::new()?;
        popup.action(
            "Show in File Manager",
            "frames.reveal",
            SourceAction::Reveal,
        );
        popup.action("Remove Source", "frames.remove_one", SourceAction::Remove);
        Ok(popup)
    }

    /// The native pointer location and GDK context used to place a menu.
    struct Anchor {
        /// Root native window whose screen coordinates the rectangle uses.
        root: gdk::Window,
        /// Pointer position in native screen coordinates.
        rect: gdk::Rectangle,
        /// GDK device context for the native popup grab.
        context: gdk::Event,
    }

    impl Anchor {
        /// Find the pointer on the current GTK desktop.
        ///
        /// # Errors
        ///
        /// Returns an unavailable native display or pointer.
        fn pointer() -> Result<Self, String> {
            let pointer = gdk::Display::default()
                .and_then(|display| display.default_seat())
                .and_then(|seat| seat.pointer())
                .ok_or("Could not locate the desktop pointer.")?;
            let (screen, x, y) = pointer.position();
            let root = screen
                .root_window()
                .ok_or("Could not locate the desktop window.")?;
            let mut context = gdk::Event::new(gdk::EventType::ButtonRelease);
            context.set_device(Some(&pointer));
            context.set_screen(Some(&screen));
            Ok(Self {
                root,
                rect: gdk::Rectangle::new(x, y, 1, 1),
                context,
            })
        }

        /// Present a real native menu at the pointer through GTK.
        fn popup(&self, menu: &Menu) {
            menu.show_all();
            menu.popup_at_rect(
                &self.root,
                &self.rect,
                gdk::Gravity::SouthWest,
                gdk::Gravity::NorthWest,
                Some(&self.context),
            );
        }
    }

    /// A native GTK menu and the single action selected in its local event loop.
    struct Popup<Action> {
        /// Menu that owns the visible GTK items.
        menu: Menu,
        /// Application command chosen by one real GTK activation.
        action: Rc<RefCell<Option<Action>>>,
    }

    impl<Action: Clone + 'static> Popup<Action> {
        /// Build a desktop menu on the current UI thread.
        ///
        /// # Errors
        ///
        /// Returns an unavailable GTK desktop error.
        fn new() -> Result<Self, String> {
            gtk::init().map_err(|error| format!("Could not initialize desktop menu: {error}"))?;
            Ok(Self {
                menu: Menu::new(),
                action: Rc::new(RefCell::new(None)),
            })
        }

        /// Add an action to the native source menu.
        fn action(&self, label: &str, id: &str, action: Action) {
            let row = item(label, id);
            let result = Rc::clone(&self.action);
            let _activation = row.connect_activate(move |_| {
                *result.borrow_mut() = Some(action.clone());
            });
            self.menu.append(&row);
        }

        /// Present the popup without entering a nested GTK main loop.
        fn present(self, anchor: &Anchor, completion: impl FnOnce(Option<Action>) + 'static) {
            // Keep the native widget alive through deactivation, then release
            // the reference once after the final activation event has finished.
            let pending = Rc::new(RefCell::new(Some((self.menu.clone(), completion))));
            let release = Rc::clone(&pending);
            let selected = Rc::clone(&self.action);
            let _handler = self.menu.connect_deactivate(move |_| {
                if let Some((menu, complete)) = release.borrow_mut().take() {
                    let selection = Rc::clone(&selected);
                    let _delivery = idle_add_local_once(move || {
                        let chosen = selection.borrow_mut().take();
                        drop(menu);
                        if let Some(display) = gdk::Display::default() {
                            display.sync();
                        }
                        complete(chosen);
                    });
                }
            });
            anchor.popup(&self.menu);
            if !self.menu.is_mapped()
                && let Some((_, complete)) = pending.borrow_mut().take()
            {
                let _delivery = idle_add_local_once(move || complete(None));
            }
        }
    }

    /// Give the native menu row a stable accessibility ID and a readable label.
    fn item(label: &str, id: &str) -> MenuItem {
        let row = MenuItem::with_label(label);
        if !id.is_empty()
            && let Some(accessible) = row.accessible()
        {
            accessible.set_accessible_id(id);
        }
        row
    }
}

#[cfg(test)]
mod tests {
    use super::reveal;

    /// Windows shell surfaces receive normal drive and network path spellings.
    /// # Errors
    /// Returns a path with a retained verbatim prefix or missing path component.
    #[cfg(target_os = "windows")]
    #[test]
    fn shell_path_preserves_drive_and_network_components() -> Result<(), &'static str> {
        use super::{Path, shell_path};

        let examples = [
            (r"\\?\D:\Stacks\stack.tif", r"D:\Stacks\stack.tif"),
            (
                r"\\?\UNC\Studio\Photos\Stacks\stack.tif",
                r"\\Studio\Photos\Stacks\stack.tif",
            ),
        ];
        for (canonical, expected) in examples {
            if shell_path(Path::new(canonical)).as_ref() != Path::new(expected) {
                return Err("The Windows shell expects an ordinary drive or UNC path.");
            }
        }
        Ok(())
    }

    /// Reject a missing source before dispatching to a desktop service.
    /// # Errors
    /// Returns a temporary-directory or source-path diagnostic failure.
    #[test]
    fn reveal_reports_a_missing_source() -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("missing-source.tif");
        let Err(error) = reveal(&path) else {
            return Err("Revealing a missing source reported success.".into());
        };
        if !error.starts_with(&format!("Could not locate {}:", path.display())) {
            return Err(format!("Reveal lost the failing source path: {error}").into());
        }
        Ok(())
    }
}
