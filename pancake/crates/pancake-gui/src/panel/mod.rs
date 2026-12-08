//! Platform-owned file selection for the native workspace.

use std::path::PathBuf;

use slint_interpreter::ComponentInstance;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
mod pointer;
#[cfg(target_os = "linux")]
pub use pointer::PointerHandoff;

/// File selection purpose.
#[derive(Clone, Debug)]
pub enum Picker {
    /// Input images, selected individually or as a group.
    Files,
    /// A source or destination directory.
    Folder,
    /// Folder containing one subfolder per bracket.
    Brackets,
    /// One project recipe destination.
    SaveProject(String),
    /// Destination folder, initially focused on the current export location.
    ExportFolder(Option<PathBuf>),
    /// One JSON stack recipe to open.
    OpenRecipe,
    /// Destination for a JSON stack recipe.
    SaveRecipe,
}

/// Present the native Linux file panel on the GTK event thread.
///
/// # Errors
///
/// Returns a desktop setup error before registering the completion.
#[cfg(target_os = "linux")]
pub fn open(
    window: &ComponentInstance,
    kind: Picker,
    completion: impl FnOnce(Result<Vec<PathBuf>, String>) + Send + Clone + 'static,
) -> Result<(), String> {
    use slint::ComponentHandle as _;
    let owner = x11_owner(window.window());
    dispatch(move || {
        let failed = completion.clone();
        if let Err(error) = linux::open(owner, &kind, completion) {
            failed(Err(error));
        }
    })
}

/// Obtain the actual managed workspace's X11 owner for native transience.
#[cfg(target_os = "linux")]
fn x11_owner(window: &slint::Window) -> Option<std::ffi::c_ulong> {
    use slint::winit_030::winit::raw_window_handle::{HasWindowHandle as _, RawWindowHandle};

    let workspace = window.window_handle();
    match workspace.window_handle().ok()?.as_raw() {
        RawWindowHandle::Xlib(raw) => Some(raw.window).filter(|&id| id != 0),
        RawWindowHandle::Xcb(raw) => Some(raw.window.get().into()),
        _ => None,
    }
}

/// Present the platform dialog with native window parenting.
///
/// # Errors
///
/// Returns an error if the platform picker reports a setup failure.
/// The current system picker represents cancellation as an empty selection.
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub fn open(
    window: &ComponentInstance,
    kind: Picker,
    completion: impl FnOnce(Result<Vec<PathBuf>, String>) + 'static,
) -> Result<(), String> {
    use slint::ComponentHandle as _;

    let panel = rfd::FileDialog::new().set_parent(&window.window().window_handle());
    let selected = match kind {
        Picker::Files => panel
            .set_title("Open images")
            .pick_files()
            .unwrap_or_default(),
        Picker::Folder => panel
            .set_title("Choose folder")
            .pick_folder()
            .into_iter()
            .collect(),
        Picker::Brackets => panel
            .set_title("Choose a folder with one subfolder per bracket")
            .pick_folder()
            .into_iter()
            .collect(),
        Picker::SaveProject(name) => panel
            .set_title("Save stack project")
            .set_file_name(name)
            .add_filter("Pancake project", &["pancake"])
            .save_file()
            .into_iter()
            .collect(),
        Picker::ExportFolder(initial) => {
            let panel = panel.set_title("Choose export folder");
            let panel = if let Some(path) = initial {
                panel.set_directory(crate::desktop_menu::shell_path(&path).as_ref())
            } else {
                panel
            };
            panel.pick_folder().into_iter().collect()
        }
        Picker::OpenRecipe => panel
            .set_title("Open stack recipe")
            .add_filter("Stack recipe", &["json"])
            .pick_file()
            .into_iter()
            .collect(),
        Picker::SaveRecipe => panel
            .set_title("Save stack recipe")
            .add_filter("Stack recipe", &["json"])
            .set_file_name("stack.json")
            .save_file()
            .into_iter()
            .collect(),
    };
    completion(Ok(selected));
    Ok(())
}

/// Give Linux GTK its own event loop and send it a native operation.
///
/// Only owned paths, window IDs and completion callbacks cross between GTK
/// and Slint. GTK widgets and their accessibility events stay on this thread.
///
/// # Errors
/// Returns a startup or GTK desktop initialization error.
#[cfg(target_os = "linux")]
pub fn dispatch(action: impl FnOnce() + Send + 'static) -> Result<(), String> {
    use std::sync::{OnceLock, mpsc};

    /// The platform process initializes just one GTK thread.
    static DESKTOP: OnceLock<Result<(), String>> = OnceLock::new();

    let context = DESKTOP.get_or_init(|| {
        let (ready, result) = mpsc::sync_channel(1);
        let _worker = std::thread::Builder::new()
            .name("pancake-gtk".into())
            .spawn(move || match gtk::init() {
                Ok(()) => {
                    if ready.send(Ok(())).is_ok() {
                        gtk::main();
                    }
                }
                Err(error) => {
                    let _sent =
                        ready.send(Err(format!("Could not initialize the desktop: {error}")));
                }
            })
            .map_err(|error| error.to_string())?;
        result.recv().map_err(|error| error.to_string())?
    });
    context.clone()?;
    let _scheduled = gtk::glib::idle_add_once(action);
    Ok(())
}
