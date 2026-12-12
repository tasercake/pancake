//! Native delivery with one frozen result, staged writes, and per-artifact receipts.

use std::cell::RefCell;
use std::collections::{BTreeSet, VecDeque};
use std::fs::{self, File};
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use pancake::config::BitDepth;
use pancake::image_io::PreparedExport;
use pancake::result_export::{self, Artifact};
use pancake::retouch::delivery::Artifact as RetouchArtifact;
use pancake_workspace::delivery::{self, Draft};
use pancake_workspace::presentation::{self as view, UiResult, text};
use same_file::Handle;
use serde::{Deserialize, Serialize};
use slint::{ComponentHandle as _, SharedString, Weak};
use slint_interpreter::{ComponentInstance, Value};

use super::{
    Action, FileRequest, Picker, Session, apply_transition, contract, desktop_menu, projects,
    publish_desktop_action, set_prompt,
};

/// Destination and encoding defaults from the most recent confirmed writes.
const PREFERENCES: &str = "export-preferences.json";
/// Cancellation is acknowledged after the staged file has been discarded.
const CANCELLED: &str = "Export cancelled.";

pub(in crate::session) mod batch;
mod preview;
pub(super) use preview::PreviewRequest;
pub(super) use retouch::save_current as save_current_retouch;
mod retouch;
pub(super) use batch::open as open_batch;
pub(super) use retouch::{
    before_leave as before_leave_retouch, open as open_retouch, save_dirty as save_dirty_retouch,
};

/// One sequence of result ordinals fixed for the lifetime of the sheet.
#[derive(Debug)]
struct Queue {
    /// A result advances only after its corresponding write succeeds.
    remaining: VecDeque<usize>,
    /// Initial number of files used to show progress through the sequence.
    total: usize,
    /// The original workspace change resumes on the last successful write.
    continue_transition: bool,
}

impl Queue {
    /// Freeze result indices as an ordered queue.
    fn new(indices: Vec<usize>, continue_transition: bool) -> Self {
        Self {
            total: indices.len(),
            remaining: indices.into(),
            continue_transition,
        }
    }

    /// Identify the first uncommitted result.
    fn current(&self) -> Option<usize> {
        self.remaining.front().copied()
    }

    /// Match one completion to the outstanding queue entry.
    fn commit(&mut self, index: usize) -> bool {
        if self.current() != Some(index) {
            return false;
        }
        let _published = self.remaining.pop_front();
        true
    }

    /// Whether the last successful write should continue the original action.
    const fn continues_transition(&self) -> bool {
        self.continue_transition
    }

    /// A batch consists of fused photos so every result remains eligible.
    const fn requires_image(&self) -> bool {
        self.continue_transition || self.total > 1
    }

    /// Stop the sequence while the current worker winds down.
    fn stop_after_current(&mut self) {
        self.continue_transition = false;
        self.remaining.truncate(1);
    }
}

/// Each supported artifact retains the latest successfully written path.
#[derive(Debug, Default)]
pub(super) struct Receipts {
    /// Most recent first, with at most one path per artifact type.
    files: Vec<(Artifact, PathBuf)>,
}

impl Receipts {
    /// A written fused image satisfies the unsaved-work guard.
    pub(super) fn has_image(&self) -> bool {
        self.files
            .iter()
            .any(|(artifact, _)| matches!(artifact, Artifact::Image { .. }))
    }

    /// The last available output path for reveal and the result row.
    fn latest(&self) -> Option<&Path> {
        self.files.first().map(|(_, path)| path.as_path())
    }

    /// Drop receipts for a path replaced by a later confirmed write.
    pub(in crate::session) fn invalidate(&mut self, path: &Path) -> bool {
        let previous = self.files.len();
        self.files.retain(|(_, written)| written != path);
        self.files.len() != previous
    }

    /// Record one written artifact independently of the other outputs.
    pub(in crate::session) fn record(&mut self, artifact: Artifact, path: PathBuf) {
        self.files.retain(|(previous, _)| {
            std::mem::discriminant(previous) != std::mem::discriminant(&artifact)
        });
        self.files.insert(0, (artifact, path));
    }
}

/// Last confirmed fused-photo encoding choices.
#[derive(Clone, Debug, Deserialize, Serialize)]
struct PhotoRecipe {
    /// Format is stored by canonical suffix so inspector ordering can change.
    suffix: String,
    /// Position of the effective integer precision in the shared selector.
    depth: i32,
    /// Lossy quality percentage, when relevant to the format.
    quality: u8,
}

impl PhotoRecipe {
    /// A completed specialist export leaves the last photo recipe intact.
    fn from_artifact(artifact: Artifact) -> Option<Self> {
        let Artifact::Image { depth, quality, .. } = artifact else {
            return None;
        };
        Some(Self {
            suffix: artifact.suffix().into(),
            depth: i32::from(depth == BitDepth::Sixteen),
            quality,
        })
    }

    /// Project the persisted recipe onto the shared export controls.
    /// # Errors
    /// Returns an invalid profile choice or a dynamic property error.
    fn show(&self, window: &ComponentInstance) -> UiResult {
        let format = contract::load()?
            .formats
            .iter()
            .position(|candidate| candidate.extension == self.suffix)
            .ok_or("The saved export format is unavailable.")?;
        window.set_property("delivery-format", i32::try_from(format)?.into())?;
        window.set_property("delivery-depth", self.depth.into())?;
        window.set_property("delivery-quality", i32::from(self.quality).into())?;
        Ok(())
    }
}

/// Persisted destination and photo encoding defaults for the active profile.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
struct Defaults {
    /// Last folder in which the desktop confirmed a file write.
    folder: Option<PathBuf>,
    /// Last successful recipe for the fused image.
    photo: Option<PhotoRecipe>,
}

impl Defaults {
    /// Use the supported parts of a bounded local profile or reset to defaults.
    fn load(profile: &Path) -> Self {
        let Some(mut current) = File::open(profile.join(PREFERENCES))
            .ok()
            .and_then(|file| serde_json::from_reader::<_, Self>(file.take(65_536)).ok())
        else {
            return Self::default();
        };
        current.folder = current
            .folder
            .filter(|folder| folder.is_absolute() && folder.is_dir());
        current.photo = current.photo.filter(|photo| {
            (0_i32..=1_i32).contains(&photo.depth)
                && (1..=100).contains(&photo.quality)
                && contract::load().is_ok_and(|contract| {
                    contract
                        .formats
                        .iter()
                        .any(|format| format.extension == photo.suffix)
                })
        });
        current
    }

    /// Commit the last accepted preferences independently of the output file.
    /// # Errors
    /// Returns a profile directory, write or atomic publication error.
    fn store(&self, profile: &Path) -> io::Result<()> {
        fs::create_dir_all(profile)?;
        let mut staged = tempfile::NamedTempFile::new_in(profile)?;
        staged.write_all(&serde_json::to_vec(self)?)?;
        staged.as_file().sync_all()?;
        let _written = staged.persist(profile.join(PREFERENCES))?;
        Ok(())
    }
}

/// A plan bound to a result and validated final destination.
#[derive(Debug)]
struct WritePlan {
    /// The frozen result or editor and its typed encoder.
    output: Output,
    /// Exact named output after picker selection and validation.
    path: PathBuf,
    /// Existing copy that must remain identical before automatic replacement.
    prior: Option<Arc<super::retouch::WorkfileStamp>>,
}

/// Publication is tied to precisely one retained result or edited revision.
#[derive(Clone, Copy, Debug)]
enum Output {
    /// Immutable result pixels or diagnostics.
    Stack(usize, Artifact),
    /// Retouch document owned by its editing worker.
    Retouch(usize, usize, RetouchArtifact),
}

impl Output {
    /// Record photographic encoding preferences for either photo source.
    fn photo_recipe(self) -> Option<PhotoRecipe> {
        match self {
            Self::Stack(_, artifact) => PhotoRecipe::from_artifact(artifact),
            Self::Retouch(
                _,
                _,
                RetouchArtifact::Image {
                    format,
                    depth,
                    quality,
                },
            ) => PhotoRecipe::from_artifact(Artifact::Image {
                format,
                depth,
                quality,
            }),
            Self::Retouch(..) => None,
        }
    }
}

/// Flow of delivered observations for one native export worker.
#[derive(Debug)]
enum Update {
    /// A meaningful encoder checkpoint, expressed as percent complete.
    Encoding(u64),
    /// Staging is complete and the final file is about to be committed.
    Publishing,
    /// The final write outcome and any independent profile-save error.
    Finished(Result<Written, String>),
}

/// Successful delivery as observed on the filesystem.
#[derive(Debug)]
struct Written {
    /// Canonical absolute path of the completed file.
    path: PathBuf,
    /// Earlier receipts whose names now resolve to the newly written file.
    displaced: BTreeSet<PathBuf>,
    /// Exact worker save point if the written file is an editable project.
    project_checkpoint: Option<[usize; 4]>,
    /// Defaults updated from the actual output.
    defaults: Defaults,
    /// A profile failure leaves the successful output available.
    profile_error: Option<io::Error>,
}

/// UI-thread handle for one outstanding write operation.
#[derive(Debug)]
struct Work {
    /// Result and artifact captured before writing.
    plan: WritePlan,
    /// Manual cancellation between encoding checkpoints and before commit.
    cancelled: Arc<AtomicBool>,
    /// Newest progress or terminal item, dispatched through the desktop event.
    events: Arc<Mutex<Option<Update>>>,
}

/// State local to a running application window.
#[derive(Debug)]
pub(super) struct State {
    /// Active profile for persisted last-successful defaults.
    profile: PathBuf,
    /// Last confirmed native output options.
    defaults: Defaults,
    /// Queue with the result frozen before any picker or file operation.
    queue: Option<Queue>,
    /// Edited revision selected independently of the result queue.
    editor: Option<retouch::Draft>,
    /// Last successful outputs for each native editing document.
    editor_receipts: std::collections::BTreeMap<usize, Vec<(RetouchArtifact, PathBuf)>>,
    /// Actual desired destination folder for the draft.
    folder: Option<PathBuf>,
    /// A pending conflict awaiting explicit keep-both or replace.
    conflict: Option<WritePlan>,
    /// Only one operation owns a worker and output at a time.
    work: Option<Work>,
    /// Completed submissions selected for one shared folder and photo recipe.
    batch: Option<batch::Draft>,
    /// Cancellable publication of that snapshot, acquiring one image at a time.
    batch_work: Option<batch::Work>,
    /// Reusable background preview renderer for the currently frozen export target.
    preview: Option<std::sync::mpsc::Sender<preview::Request>>,
    /// Result displayed before the user navigated to source or live previews.
    pub(super) recent_result: Option<usize>,
}

impl State {
    /// Load defaults without holding a writable profile handle.
    pub(super) fn new(profile: &Path) -> Self {
        Self {
            profile: profile.into(),
            defaults: Defaults::load(profile),
            queue: None,
            editor: None,
            editor_receipts: std::collections::BTreeMap::new(),
            folder: None,
            conflict: None,
            work: None,
            batch: None,
            batch_work: None,
            preview: None,
            recent_result: None,
        }
    }

    /// Whether an active atomic write needs to settle before a window change.
    pub(super) const fn writing(&self) -> bool {
        self.work.is_some() || self.batch_work.is_some()
    }

    /// Whether a Retouch revision is held for delivery.
    pub(super) const fn editing_locked(&self) -> bool {
        self.editor.is_some()
    }

    /// Drop receipts for documents released by a workspace transition.
    pub(super) fn clear_documents(&mut self) {
        self.recent_result = None;
        self.editor_receipts.clear();
    }

    /// A standalone workfile can replace the document using its identifier.
    pub(super) fn forget_editor(&mut self, document: usize) {
        let _old = self.editor_receipts.remove(&document);
    }
}

/// Bind the export workflows to the shared workspace controls.
/// # Errors
/// Returns an unsupported shared callback or property.
pub(super) fn configure(window: &ComponentInstance, session: &Rc<RefCell<Session>>) -> UiResult {
    let actions: &[(&str, Action)] = &[
        ("export-save", legacy_sheet),
        ("delivery-open", open),
        ("delivery-open-retouch", retouch::open),
        ("delivery-save", save),
        ("delivery-preview-request", preview::request),
        ("delivery-choose-folder", choose_folder),
        ("delivery-dismiss", dismiss),
        ("delivery-collision", choose_collision),
        ("delivery-reveal", reveal),
    ];
    for &(name, action) in actions {
        super::register(window, session, name, action)?;
    }
    window.set_property("delivery-enabled", true.into())?;
    window.set_property("delivery-retouch-enabled", true.into())?;
    window.set_property("delivery-can-choose-folder", true.into())?;
    Ok(())
}

/// True for any occupied directory entry, including a dangling symbolic link.
/// # Errors
/// Returns a directory error other than an absent entry.
fn collision(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// Reserve the next suggested sibling name for a future no-replace operation.
/// # Errors
/// Returns invalid file names, inaccessible entries or exhausted naming space.
fn keep_both(path: &Path) -> io::Result<PathBuf> {
    let stem = path
        .file_stem()
        .ok_or_else(|| io::Error::other("Missing file name."))?;
    let suffix = path
        .extension()
        .ok_or_else(|| io::Error::other("Missing file extension."))?;
    for index in 2_u32..=1_000 {
        let mut name = stem.to_os_string();
        name.push(format!(" ({index})."));
        name.push(suffix);
        let next = path.with_file_name(name);
        if !collision(&next)? {
            return Ok(next);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "Choose a new export name.",
    ))
}

/// Expose a named result and current receipt without adjusting the preview.
/// # Errors
/// Returns missing result information or a dynamic binding error.
fn present(session: &Session, window: &ComponentInstance) -> UiResult {
    let queue = session
        .delivery
        .queue
        .as_ref()
        .ok_or("Open export first.")?;
    let index = queue.current().ok_or("The export sequence has finished.")?;
    let entry = session
        .results
        .get(index)
        .ok_or("Result is no longer available.")?;
    text(window, "delivery-preview-target", entry.stack.identity())?;
    let crop = entry.stack.crop();
    let summary = format!(
        "{} × {} · {} frames{}",
        crop.width(),
        crop.height(),
        entry.stack.sources().len(),
        if crop == entry.stack.canvas() {
            ""
        } else {
            " · Cropped"
        }
    );
    let source = entry
        .stack
        .sources()
        .first()
        .ok_or("The result has no original sources.")?;
    text(window, "delivery-title", &entry.name)?;
    text(window, "delivery-summary", &summary)?;
    text(
        window,
        "delivery-name",
        &delivery::render_stem(source, &entry.name),
    )?;
    if queue.total > 1 {
        let current = queue
            .total
            .saturating_sub(queue.remaining.len())
            .saturating_add(1);
        text(
            window,
            "delivery-queue-label",
            &format!("Result {current} of {}", queue.total),
        )?;
    } else {
        text(window, "delivery-queue-label", "")?;
    }
    window.set_property(
        "delivery-has-depth",
        (entry.stack.has_depth() && !queue.requires_image()).into(),
    )?;
    window.set_property(
        "delivery-has-attribution",
        (entry.stack.source_inspection_bytes() > 0 && !queue.requires_image()).into(),
    )?;
    window.set_property("delivery-has-profile", entry.stack.has_profile().into())?;
    window.set_property("delivery-revealable", false.into())?;
    Ok(())
}

/// Show the selected folder before final confirmation, including on the initial draft.
/// # Errors
/// Returns a dynamic binding error.
fn present_folder(session: &Session, window: &ComponentInstance) -> UiResult {
    window.set_property(
        "delivery-destination-ready",
        session.delivery.folder.is_some().into(),
    )?;
    let Some(folder) = &session.delivery.folder else {
        return text(
            window,
            "delivery-destination",
            "Choose a destination folder",
        );
    };
    text(
        window,
        "delivery-destination",
        &desktop_menu::shell_path(folder).to_string_lossy(),
    )
}

/// Publish actual paths on every result row after a write or result admission.
/// # Errors
/// Returns a dynamic binding error.
pub(super) fn refresh_receipts(session: &Session, window: &ComponentInstance) -> UiResult {
    let receipts = session.results.iter().map(|result| {
        result
            .receipts
            .latest()
            .map_or_else(SharedString::default, |path| {
                let name = path
                    .file_name()
                    .map_or_else(|| path.to_string_lossy(), |name| name.to_string_lossy());
                SharedString::from(format!("Saved · {name}"))
            })
    });
    view::names(window, "delivery-receipts", receipts.collect())
}

/// Open a known result or an ordered queue without changing viewer selection.
/// # Errors
/// Returns an unavailable result or a dynamic binding error.
pub(super) fn begin(
    session: &mut Session,
    window: &ComponentInstance,
    indices: Vec<usize>,
    leave: bool,
) -> UiResult {
    if session.delivery.writing() || session.file_panel.is_some() {
        return Ok(());
    }
    let first = indices
        .first()
        .copied()
        .ok_or("No finished result is available.")?;
    if session.results.get(first).is_none() {
        return Err("Result is no longer available.".into());
    }
    session.delivery.folder = session
        .delivery
        .defaults
        .folder
        .clone()
        .filter(|folder| folder.is_dir());
    session.delivery.queue = Some(Queue::new(indices, leave));
    session.delivery.batch = None;
    session.delivery.editor = None;
    session.delivery.conflict = None;
    show_recipe(session, window)?;
    text(window, "delivery-scope", "result")?;
    window.set_property("delivery-kind", 0_i32.into())?;
    window.set_property("delivery-has-selection", false.into())?;
    window.set_property("delivery-conflict", false.into())?;
    present(session, window)?;
    show_sheet(session, window)
}

/// Restore the last successful photo options before opening a draft.
/// # Errors
/// Returns an unavailable format or a dynamic workspace binding error.
fn show_recipe(session: &Session, window: &ComponentInstance) -> UiResult {
    if let Some(recipe) = &session.delivery.defaults.photo {
        recipe.show(window)?;
    } else {
        let format = contract::load()?
            .formats
            .iter()
            .position(|format| format.id == "tiff")
            .ok_or("TIFF is unavailable.")?;
        window.set_property("delivery-format", i32::try_from(format)?.into())?;
        window.set_property(
            "delivery-depth",
            i32::from(BitDepth::PHOTO_DEFAULT == BitDepth::Sixteen).into(),
        )?;
        window.set_property("delivery-quality", 95_i32.into())?;
    }
    Ok(())
}

/// Reset transient feedback before displaying a new draft.
/// # Errors
/// Returns a dynamic workspace binding error.
fn show_sheet(session: &Session, window: &ComponentInstance) -> UiResult {
    present_folder(session, window)?;
    text(window, "delivery-status", "")?;
    text(window, "delivery-error", "")?;
    window.set_property("delivery-visible", true.into())?;
    Ok(())
}

/// Entry points select one stable result or all completed results.
/// # Errors
/// Returns invalid entry-point data or a missing result.
pub(super) fn open(session: &mut Session, window: &ComponentInstance, args: &[Value]) -> UiResult {
    let [index] = args else {
        return Err("Missing export result.".into());
    };
    let selection = i32::try_from(index.clone()).map_err(|_| "Invalid export result.")?;
    if selection == -1_i32 && super::retouch::target(session).is_some() {
        return retouch::open(session, window, &[0_i32.into()]);
    }
    let indices = match selection {
        -2_i32 => return batch::open_project(session, window),
        -1_i32 => session.selected.into_iter().collect(),
        chosen => vec![usize::try_from(chosen)?],
    };
    begin(session, window, indices, false)
}

/// Keep the former callback within the same safe flow while it is still declared.
/// # Errors
/// Returns a missing result or invalid option bindings.
pub(super) fn legacy_sheet(
    session: &mut Session,
    window: &ComponentInstance,
    args: &[Value],
) -> UiResult {
    let _validated = view::export_options(args)?;
    let [format, depth] = args else {
        return Err("Missing export settings.".into());
    };
    open(session, window, &[(-1_i32).into()])?;
    window.set_property("delivery-format", format.clone())?;
    window.set_property("delivery-depth", depth.clone())?;
    Ok(())
}

/// Open the native destination-folder chooser for an existing draft.
/// # Errors
/// Returns a picker setup or dynamic property error.
pub(super) fn choose_folder(
    session: &mut Session,
    window: &ComponentInstance,
    _: &[Value],
) -> UiResult {
    if session.delivery.writing()
        || (session.delivery.queue.is_none()
            && session.delivery.editor.is_none()
            && session.delivery.batch.is_none())
        || session.file_panel.is_some()
    {
        return Ok(());
    }
    session.open_file_panel(
        window,
        Picker::ExportFolder(session.delivery.folder.clone()),
        FileRequest::ExportFolder,
    )
}

/// Accept only an actual folder and preserve the draft on cancellation.
/// # Errors
/// Returns a dynamic binding error.
pub(super) fn folder_result(
    session: &mut Session,
    window: &ComponentInstance,
    paths: Result<Vec<PathBuf>, String>,
) -> UiResult {
    if session.delivery.queue.is_none()
        && session.delivery.editor.is_none()
        && session.delivery.batch.is_none()
    {
        return Ok(());
    }
    let paths = match paths {
        Ok(paths) => paths,
        Err(error) => return text(window, "delivery-error", &error),
    };
    if let Some(path) = paths.first() {
        match path.canonicalize() {
            Ok(folder) if folder.is_dir() => session.delivery.folder = Some(folder),
            Ok(_) => return text(window, "delivery-error", "Choose a destination folder."),
            Err(error) => {
                return text(
                    window,
                    "delivery-error",
                    &format!("Cannot open {}: {error}", path.display()),
                );
            }
        }
        text(window, "delivery-error", "")?;
        present_folder(session, window)?;
    }
    Ok(())
}

/// Resolve the name against the frozen artifact and explicitly surface collisions.
/// # Errors
/// Returns a dynamic binding error.
pub(super) fn save(session: &mut Session, window: &ComponentInstance, args: &[Value]) -> UiResult {
    if session.delivery.writing() || session.file_panel.is_some() {
        return Ok(());
    }
    window.set_property("delivery-revealable", false.into())?;
    if session.delivery.batch.is_some() {
        return match batch::start(session, window, args) {
            Ok(()) => Ok(()),
            Err(error) => fail(window, &error.to_string()),
        };
    }
    match save_impl(session, window, args) {
        Ok(()) => Ok(()),
        Err(error) => fail(window, &error.to_string()),
    }
}

/// Resolve and validate the full native path before any encoding starts.
/// # Errors
/// Returns a missing destination, invalid recipe or existing-entry inspection error.
fn save_impl(session: &mut Session, window: &ComponentInstance, args: &[Value]) -> UiResult {
    let (output, file_name) = if let Some(draft) = session.delivery.editor {
        retouch::resolve(window, args, draft)?
    } else {
        resolve_stack(session, window, args)?
    };
    let folder = session
        .delivery
        .folder
        .as_ref()
        .ok_or("Choose a destination folder.")?;
    let path = folder.join(file_name);
    let path = result_export::validate_destination(&path, &protected_sources(session))?;
    let plan = WritePlan {
        output,
        path,
        prior: None,
    };
    text(window, "delivery-error", "")?;
    if collision(&plan.path)? {
        text(
            window,
            "delivery-status",
            &format!(
                "{} already exists.",
                desktop_menu::shell_path(&plan.path).display()
            ),
        )?;
        window.set_property("delivery-conflict", true.into())?;
        session.delivery.conflict = Some(plan);
        return Ok(());
    }
    start(session, window, plan, false)
}

/// Validate the stack recipe against its current queue.
/// # Errors
/// Returns a missing result, invalid recipe or unsupported specialist file in a photo queue.
fn resolve_stack(
    session: &Session,
    window: &ComponentInstance,
    args: &[Value],
) -> UiResult<(Output, String)> {
    let queue = session
        .delivery
        .queue
        .as_ref()
        .ok_or("Open export first.")?;
    let index = queue.current().ok_or("The export sequence has finished.")?;
    let Draft {
        artifact,
        file_name,
    } = delivery::request(window, args)?;
    if queue.requires_image() && !matches!(artifact, Artifact::Image { .. }) {
        return Err("The export sequence requires a fused image file for each result.".into());
    }
    Ok((Output::Stack(index, artifact), file_name))
}

/// Apply one explicit decision to the occupied name.
/// # Errors
/// Returns a dynamic binding error.
pub(super) fn choose_collision(
    session: &mut Session,
    window: &ComponentInstance,
    args: &[Value],
) -> UiResult {
    let [decision] = args else {
        return fail(window, "Missing collision decision.");
    };
    let Ok(replace) = bool::try_from(decision.clone()) else {
        return fail(window, "Invalid collision decision.");
    };
    let Some(mut plan) = session.delivery.conflict.take() else {
        return Ok(());
    };
    window.set_property("delivery-conflict", false.into())?;
    if !replace {
        match keep_both(&plan.path) {
            Ok(path) => plan.path = path,
            Err(error) => return fail(window, &error.to_string()),
        }
    }
    if let Err(error) = start(session, window, plan, replace) {
        return fail(window, &error.to_string());
    }
    Ok(())
}

/// Schedule a cancellable encode and atomic publication on the worker thread.
/// # Errors
/// Returns a removed result, thread creation or dynamic binding error.
fn start(
    session: &mut Session,
    window: &ComponentInstance,
    plan: WritePlan,
    replace: bool,
) -> UiResult {
    let cancelled = Arc::new(AtomicBool::new(false));
    let events = Arc::new(Mutex::new(None));
    let publication = Publication {
        owner: window.as_weak(),
        path: plan.path.clone(),
        output: plan.output,
        replace,
        prior: plan.prior.clone(),
        profile: session.delivery.profile.clone(),
        defaults: session.delivery.defaults.clone(),
        sources: protected_sources(session),
        receipts: if replace {
            receipt_paths(session)
        } else {
            Vec::new()
        },
        cancelled: Arc::clone(&cancelled),
        events: Arc::clone(&events),
    };
    session.clear_effect();
    match plan.output {
        Output::Stack(index, artifact) => {
            let stack = session
                .results
                .get(index)
                .ok_or("Result is no longer available.")?
                .stack
                .load()?;
            let _worker = std::thread::Builder::new()
                .name("pancake-export".into())
                .spawn(move || {
                    let outcome = publication.stage(|path, progress| {
                        result_export::prepare(&stack, artifact, path, progress)
                    });
                    publication.finish(outcome, None);
                })?;
        }
        Output::Retouch(document, revision, artifact) => {
            session
                .retouch
                .deliver(window, document, revision, artifact, publication)?;
        }
    }
    session.delivery.work = Some(Work {
        plan,
        cancelled,
        events,
    });
    window.set_property("delivery-busy", true.into())?;
    text(window, "delivery-error", "")?;
    text(window, "delivery-status", "Preparing export…")
}

/// Protect originals for all currently imported sources and every retained result.
fn protected_sources(session: &Session) -> Vec<PathBuf> {
    session
        .sources
        .paths()
        .iter()
        .chain(
            session
                .results
                .iter()
                .flat_map(|result| result.stack.sources()),
        )
        .chain(session.retouch.original_paths())
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// Snapshot actual prior output paths before a worker publishes a replacement.
fn receipt_paths(session: &Session) -> Vec<PathBuf> {
    session
        .results
        .iter()
        .flat_map(|result| &result.receipts.files)
        .map(|(_, path)| path)
        .chain(
            session
                .delivery
                .editor_receipts
                .values()
                .flatten()
                .map(|(_, path)| path),
        )
        .chain(session.retouch.project_paths())
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .chain(projects::batch_output_paths(session))
        .collect()
}

/// Match both the path and filesystem aliases of the newly written entry.
fn replaced_receipts(
    receipts: impl IntoIterator<Item = PathBuf>,
    destination: &Path,
) -> BTreeSet<PathBuf> {
    let written = Handle::from_path(destination).ok();
    receipts
        .into_iter()
        .filter(|old| {
            old == destination
                || written
                    .as_ref()
                    .is_some_and(|id| Handle::from_path(old).ok().as_ref() == Some(id))
        })
        .collect()
}

/// Native atomic write used by both the image and Retouch worker threads.
pub(super) struct Publication {
    /// Destination validation and replacement policy fixed by the sheet.
    path: PathBuf,
    /// Options needed to update the confirmed recipe after a write.
    output: Output,
    /// The photographer explicitly chose replacement for this path.
    replace: bool,
    /// Identity required for ordinary Save to an existing project.
    prior: Option<Arc<super::retouch::WorkfileStamp>>,
    /// Native profile for the remembered folder and photo recipe.
    profile: PathBuf,
    /// Preferences from the last accepted delivery.
    defaults: Defaults,
    /// Sources owned by the whole workspace, in addition to each worker's originals.
    sources: Vec<PathBuf>,
    /// Previous output paths whose receipts may need invalidating after replacement.
    receipts: Vec<PathBuf>,
    /// Stop at an encoder boundary or before publication.
    cancelled: Arc<AtomicBool>,
    /// Latest progress or completion awaiting the Slint callback.
    events: Arc<Mutex<Option<Update>>>,
    /// Only the dispatcher updates the actual native workspace.
    owner: Weak<ComponentInstance>,
}

impl std::fmt::Debug for Publication {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        output
            .debug_struct("Publication")
            .field("path", &self.path)
            .field("output", &self.output)
            .field("replace", &self.replace)
            .finish_non_exhaustive()
    }
}

impl Publication {
    /// Check the user's cancellation before costly preparation or final publication.
    /// # Errors
    /// Returns an acknowledged cancellation.
    pub(super) fn check_cancelled(&self) -> Result<(), String> {
        if self.cancelled.load(Ordering::Acquire) {
            return Err(CANCELLED.into());
        }
        Ok(())
    }

    /// Encode beside the final destination and atomically publish, honoring conflicts.
    /// # Errors
    /// Returns cancellation, validation, encoding, or publication errors.
    pub(super) fn stage(
        &self,
        encode: impl FnOnce(&Path, &mut dyn FnMut(u32, u32) -> bool) -> Result<PreparedExport, String>,
    ) -> Result<PathBuf, String> {
        self.check_cancelled()?;
        let mut previous = 0;
        let mut staged = encode(&self.path, &mut |done, total| {
            let percent = u64::from(done)
                .saturating_mul(100)
                .checked_div(u64::from(total))
                .unwrap_or(0);
            if percent > previous {
                publish_desktop_action(&self.owner, &self.events, Update::Encoding(percent));
                previous = percent;
            }
            !self.cancelled.load(Ordering::Acquire)
        })?;
        staged.protect_sources(&self.sources)?;
        self.check_cancelled()?;
        if self
            .prior
            .as_ref()
            .is_some_and(|stamp| !stamp.matches(staged.destination()))
        {
            return Err("This project file changed outside Pancake. Use Save As to choose a new destination.".into());
        }
        publish_desktop_action(&self.owner, &self.events, Update::Publishing);
        if self.replace {
            let actual = staged.destination().to_path_buf();
            staged.publish()?;
            Ok(actual)
        } else {
            staged.publish_no_replace()
        }
    }

    /// Deliver the filesystem outcome and update defaults after a confirmed write.
    pub(super) fn finish(
        mut self,
        result: Result<PathBuf, String>,
        project_checkpoint: Option<[usize; 4]>,
    ) {
        let outcome = result.map(|path| {
            self.defaults.folder = path.parent().map(Path::to_path_buf);
            if let Some(photo) = self.output.photo_recipe() {
                self.defaults.photo = Some(photo);
            }
            let profile_error = self.defaults.store(&self.profile).err();
            if !matches!(self.output, Output::Retouch(_, _, RetouchArtifact::Project)) {
                let _recorded = crate::sources::remember_export(&self.profile, &path);
            }
            let displaced = if self.replace {
                replaced_receipts(self.receipts, &path)
            } else {
                BTreeSet::new()
            };
            Written {
                path,
                displaced,
                project_checkpoint,
                defaults: self.defaults,
                profile_error,
            }
        });
        publish_desktop_action(&self.owner, &self.events, Update::Finished(outcome));
    }
}

/// Apply worker observations exactly once on the Slint event thread.
/// # Errors
/// Returns a dynamic binding or an authorized transition error.
pub(super) fn advance(session: &mut Session, window: &ComponentInstance) -> UiResult {
    if session.delivery.batch_work.is_some() {
        return batch::advance(session, window);
    }
    let update = session
        .delivery
        .work
        .as_ref()
        .and_then(|work| work.events.lock().ok()?.take());
    if session
        .delivery
        .work
        .as_ref()
        .is_some_and(|work| work.cancelled.load(Ordering::Acquire))
        && matches!(update, Some(Update::Encoding(_) | Update::Publishing))
    {
        return Ok(());
    }
    match update {
        Some(Update::Encoding(percent)) => {
            text(window, "delivery-status", &format!("Encoding… {percent}%"))
        }
        Some(Update::Publishing) => text(window, "delivery-status", "Writing file…"),
        Some(Update::Finished(outcome)) => {
            let work = session
                .delivery
                .work
                .take()
                .ok_or("The export job is unavailable.")?;
            window.set_property("delivery-busy", false.into())?;
            let direct = session.delivery.editor.is_some_and(|draft| draft.direct);
            let result = match outcome {
                Ok(written) => complete(session, window, &work.plan, written),
                Err(error) if error == CANCELLED => text(window, "delivery-status", CANCELLED),
                Err(error) if work.plan.prior.is_some() => {
                    text(window, "retouch-status", "Project save failed")?;
                    pancake_workspace::recovery::save_failed(window, &error, true)
                }
                Err(error) => fail(window, &error),
            };
            if direct {
                session.delivery.editor = None;
            }
            result
        }
        None => Ok(()),
    }
}

/// Attach a receipt, advance the same sequence, and resume any original action.
/// # Errors
/// Returns an unavailable result, transition or dynamic binding error.
fn complete(
    session: &mut Session,
    window: &ComponentInstance,
    plan: &WritePlan,
    written: Written,
) -> UiResult {
    for result in &mut session.results {
        for path in &written.displaced {
            let _invalidated = result.receipts.invalidate(path);
        }
    }
    projects::forget_replaced_batch_outputs(session, window, &written.displaced)?;
    for receipts in session.delivery.editor_receipts.values_mut() {
        receipts.retain(|(_, path)| !written.displaced.contains(path));
    }
    session
        .retouch
        .invalidate_project_copies(&written.displaced);
    session.delivery.defaults = written.defaults;
    text(
        window,
        "delivery-status",
        &format!(
            "Saved {}",
            desktop_menu::shell_path(&written.path).display()
        ),
    )?;
    if let Some(error) = written.profile_error {
        text(
            window,
            "delivery-error",
            &format!("Could not remember export preferences: {error}"),
        )?;
    }
    match plan.output {
        Output::Stack(index, artifact) => {
            complete_stack(session, window, index, artifact, written.path)
        }
        Output::Retouch(document, _, artifact) => retouch::complete(
            session,
            window,
            document,
            artifact,
            written.path,
            written.project_checkpoint,
        ),
    }
}

/// Record a result receipt and advance an export sequence when needed.
/// # Errors
/// Returns a stale result, continuation, or workspace binding error.
fn complete_stack(
    session: &mut Session,
    window: &ComponentInstance,
    index: usize,
    artifact: Artifact,
    path: PathBuf,
) -> UiResult {
    let result = session
        .results
        .get_mut(index)
        .ok_or("Result is no longer available.")?;
    result.receipts.record(artifact, path);
    refresh_receipts(session, window)?;
    let queue = session
        .delivery
        .queue
        .as_mut()
        .ok_or("The export sequence is unavailable.")?;
    if queue.total == 1 && !queue.continues_transition() {
        window.set_property("delivery-revealable", true.into())?;
        return Ok(());
    }
    if !queue.commit(index) {
        return Err("An export completed for the wrong result.".into());
    }
    if queue.current().is_some() {
        return present(session, window);
    }
    let leaving = queue.continues_transition();
    if leaving {
        if session.retouch.dirty()
            && let Some(action) = session.pending.take()
        {
            return super::transition(session, window, action);
        }
        let remaining = session.unsaved_indices();
        if !remaining.is_empty() {
            begin(session, window, remaining, true)?;
            text(
                window,
                "delivery-error",
                "A previous export was replaced. Save the remaining results to continue.",
            )?;
            return Ok(());
        }
    }
    close_sheet(session, window)?;
    if leaving && let Some(action) = session.pending.take() {
        set_prompt(window, "")?;
        apply_transition(session, window, action)?;
    }
    Ok(())
}

/// Keep operational failures on the sheet alongside the unchanged choices.
/// # Errors
/// Returns a dynamic binding error.
fn fail(window: &ComponentInstance, message: &str) -> UiResult {
    text(window, "delivery-status", "Export failed.")?;
    text(window, "delivery-error", message)
}

/// Dismiss the current draft, conflict, or in-progress write without discarding work.
/// # Errors
/// Returns a dynamic binding error.
pub(super) fn dismiss(session: &mut Session, window: &ComponentInstance, _: &[Value]) -> UiResult {
    if let Some(work) = &session.delivery.batch_work {
        work.cancel();
        return text(window, "delivery-status", "Cancelling export…");
    }
    if let Some(work) = &session.delivery.work {
        work.cancelled.store(true, Ordering::Release);
        if let Some(queue) = &mut session.delivery.queue {
            queue.stop_after_current();
        }
        if let Some(editor) = &mut session.delivery.editor {
            editor.continue_transition = false;
        }
        session.pending = None;
        return text(window, "delivery-status", "Cancelling export…");
    }
    if session.delivery.conflict.take().is_some() {
        window.set_property("delivery-conflict", false.into())?;
        return text(window, "delivery-status", "");
    }
    if session
        .delivery
        .queue
        .as_ref()
        .is_some_and(Queue::continues_transition)
        || session
            .delivery
            .editor
            .is_some_and(|editor| editor.continue_transition)
    {
        session.pending = None;
        set_prompt(window, "")?;
    }
    close_sheet(session, window)
}

/// Drop only the export draft and leave its result and receipts available.
/// # Errors
/// Returns an invalid shared sheet binding.
pub(super) fn close_sheet(session: &mut Session, window: &ComponentInstance) -> UiResult {
    session.delivery.queue = None;
    session.delivery.batch = None;
    session.delivery.editor = None;
    session.delivery.conflict = None;
    window.set_property("delivery-visible", false.into())?;
    window.set_property("delivery-conflict", false.into())?;
    Ok(())
}

/// Reveal the actual file recorded by a confirmed write.
/// # Errors
/// Returns a dynamic binding error.
pub(super) fn reveal(session: &mut Session, window: &ComponentInstance, _: &[Value]) -> UiResult {
    if !view::value::<bool>(window, "delivery-revealable")? {
        return Ok(());
    }
    let output = session
        .delivery
        .queue
        .as_ref()
        .and_then(Queue::current)
        .and_then(|index| session.results.get(index))
        .and_then(|result| result.receipts.latest())
        .or_else(|| retouch::latest(session));
    if let Some(path) = output
        && let Err(error) = desktop_menu::reveal(path)
    {
        text(window, "delivery-error", &error)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
