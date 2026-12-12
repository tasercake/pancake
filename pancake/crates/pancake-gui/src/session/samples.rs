//! Hosted sample catalog adapter. Only a complete, selected bracket becomes a project.

use super::{Session, UiResult, projects, view};
use pancake_workspace::gallery::{self, Entry};
use serde::Deserialize;
use slint::{ComponentHandle as _, Image, SharedPixelBuffer, SharedString, Weak};
use slint_interpreter::{ComponentInstance, Value};
use std::{
    collections::BTreeSet,
    io::Cursor,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

/// Same revision root used by the browser's public sample catalog.
const ROOT: &str = "https://pancake-demos.penukonda.me/pancake/v1/";

/// Validated stacks and the current download's cancellation signal.
#[derive(Debug, Default)]
pub(super) struct Samples {
    /// Populated by the catalog worker before enabling cards.
    stacks: Arc<Mutex<Vec<Stack>>>,
    /// Cancellation also suppresses queued UI events from an older download.
    cancelled: Arc<AtomicBool>,
}

/// Public catalog schema shared with sample-catalog.js.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Catalog {
    /// Only version one uses this path layout.
    schema_version: u32,
    /// Ordered focus sweeps.
    stacks: Vec<Stack>,
}

/// Metadata and relative asset paths for a single immutable revision.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stack {
    /// Stable sample selector.
    id: String,
    /// Project tab title.
    title: String,
    /// Versioned directory.
    path: String,
    /// JPEG thumbnail.
    cover: String,
    /// Frame width.
    width: u32,
    /// Frame height.
    height: u32,
    /// Exact byte budget across all captures.
    download_bytes: u32,
    /// Ordered JPEG paths.
    frames: Vec<String>,
}

impl Catalog {
    /// Enforce the public catalog's bounds before following any asset references.
    /// # Errors
    /// Returns malformed, unsupported, or ambiguous catalog data.
    fn parse(bytes: &[u8]) -> Result<Vec<Stack>, String> {
        let catalog: Self = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        let mut ids = BTreeSet::new();
        if catalog.schema_version != 1
            || catalog.stacks.len() > 24
            || catalog
                .stacks
                .iter()
                .any(|entry| !entry.valid() || !ids.insert(&entry.id))
        {
            return Err("Invalid sample catalog.".into());
        }
        Ok(catalog.stacks)
    }
}

impl Stack {
    /// Constrain the revision, filename and directory to the published schema.
    fn valid(&self) -> bool {
        let revision = self
            .path
            .strip_prefix(&format!("stacks/{}/r-", self.id))
            .and_then(|s| s.strip_suffix('/'));
        let mut names = BTreeSet::new();
        self.id.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        }) && revision.is_some_and(|r| {
            r.len() == 16
                && r.bytes()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        }) && !self.title.trim().is_empty()
            && self.cover == "cover.jpg"
            && (1..=2048).contains(&self.width)
            && (1..=2048).contains(&self.height)
            && (1..=50_331_648).contains(&self.download_bytes)
            && (2..=120).contains(&self.frames.len())
            && self.frames.iter().all(|name| {
                names.insert(name)
                    && name
                        .strip_prefix("frames/")
                        .and_then(|n| n.strip_suffix(".jpg"))
                        .is_some_and(|n| n.len() == 3 && n.bytes().all(|c| c.is_ascii_digit()))
            })
    }

    /// Describe the bracket before any frame download.
    fn card(&self) -> Entry {
        let mib = f64::from(self.download_bytes) / 1_048_576.0_f64;
        Entry {
            id: self.id.clone(),
            location: String::new(),
            project: false,
            title: self.title.clone(),
            detail: format!(
                "{} frames · {} × {}\n{mib:.1} MiB download",
                self.frames.len(),
                self.width,
                self.height
            ),
        }
    }

    /// Store the originals in the profile so a saved recipe can still resolve them.
    fn paths(&self, profile: &Path) -> Vec<PathBuf> {
        self.frames
            .iter()
            .map(|frame| profile.join("examples").join(&self.path).join(frame))
            .collect()
    }
}

/// Use finite, credential-free HTTPS requests to the catalog origin only.
fn client() -> ureq::Agent {
    ureq::Agent::config_builder()
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
        .into()
}

/// Read a limited response, including when no content length is supplied.
/// # Errors
/// Returns HTTP, content type or response budget failures.
fn fetch(agent: &ureq::Agent, path: &str, limit: u64) -> UiResult<Vec<u8>> {
    let mut response = agent.get(format!("{ROOT}{path}")).call()?;
    if !response.status().is_success()
        || (path != "catalog.json" && response.body().mime_type() != Some("image/jpeg"))
    {
        return Err("Invalid sample response.".into());
    }
    Ok(response
        .body_mut()
        .with_config()
        .limit(limit)
        .read_to_vec()?)
}

/// Publish the catalog independently of the individual JPEG covers.
/// # Errors
/// Returns worker startup or view binding errors.
pub(super) fn retry(session: &mut Session, window: &ComponentInstance, _: &[Value]) -> UiResult {
    let weak = window.as_weak();
    let stacks = Arc::clone(&session.samples.stacks);
    let _worker = std::thread::Builder::new()
        .name("pancake-catalog".into())
        .spawn(move || {
            let agent = client();
            let response =
                fetch(&agent, "catalog.json", 65_536).and_then(|data| Ok(Catalog::parse(&data)?));
            let message = match &response {
                Err(_) => "Could not load the sample stacks.",
                Ok(list) if list.is_empty() => "No sample stacks are currently available.",
                Ok(_) => "",
            };
            let entries = response.unwrap_or_default();
            let cards = entries.iter().map(Stack::card).collect();
            if let Ok(mut catalog) = stacks.lock() {
                catalog.clone_from(&entries);
            }
            let _posted = weak.upgrade_in_event_loop(move |window| {
                let _shown = gallery::samples(&window, cards, message);
            });
            for (index, entry) in entries.into_iter().enumerate() {
                if let Ok(bytes) = fetch(&agent, &format!("{}{}", entry.path, entry.cover), 524_288)
                    && let Ok(raster) = jpeg(&bytes, 480)
                {
                    let _posted = weak.upgrade_in_event_loop(move |window| {
                        let pixels = SharedPixelBuffer::clone_from_slice(
                            raster.as_raw(),
                            raster.width(),
                            raster.height(),
                        );
                        let _shown = gallery::cover(
                            &window,
                            "sample-options",
                            index,
                            &entry.id,
                            Image::from_rgba8(pixels),
                        );
                    });
                }
            }
        })?;
    view::text(window, "sample-catalog-status", "Loading samples…")?;
    window.set_property("sample-catalog-loading", true.into())?;
    Ok(())
}

/// Check JPEG dimensions before allocating pixels.
/// # Errors
/// Returns an invalid JPEG or a raster exceeding the sample budget.
fn jpeg(bytes: &[u8], limit: u32) -> UiResult<image::RgbaImage> {
    let reader = || image::ImageReader::with_format(Cursor::new(bytes), image::ImageFormat::Jpeg);
    let (width, height) = reader().into_dimensions()?;
    if width.max(height) > limit {
        return Err("Oversize sample image.".into());
    }
    Ok(reader().decode()?.into_rgba8())
}

/// Open the catalog from the File menu.
/// # Errors
/// Returns a missing binding.
pub(super) fn open(_: &mut Session, window: &ComponentInstance, _: &[Value]) -> UiResult {
    window.set_property("host-busy", true.into())?;
    window.set_property("samples-visible", true.into())?;
    Ok(())
}

/// Resolve an exact sample from the latest validated catalog.
/// # Errors
/// Returns an invalid or expired selector.
fn selected(session: &Session, args: &[Value]) -> UiResult<Stack> {
    let [Value::String(id)] = args else {
        return Err("Choose a sample.".into());
    };
    session
        .samples
        .stacks
        .lock()
        .map_err(|_| "Sample catalog unavailable.")?
        .iter()
        .find(|entry| entry.id == id.as_str())
        .cloned()
        .ok_or_else(|| "This sample is unavailable.".into())
}

/// Start a cancellable bracket download on a worker.
/// # Errors
/// Returns a missing sample, worker, or view binding.
pub(super) fn load(session: &mut Session, window: &ComponentInstance, args: &[Value]) -> UiResult {
    if view::value::<bool>(window, "sample-downloading")? {
        return Ok(());
    }
    let entry = selected(session, args)?;
    let paths = entry.paths(session.history.profile());
    let weak = window.as_weak();
    let cancelled = Arc::new(AtomicBool::new(false));
    session.samples.cancelled = Arc::clone(&cancelled);
    let _worker = std::thread::Builder::new()
        .name("pancake-sample".into())
        .spawn(move || {
            let success = download(&entry, &paths, &weak, &cancelled).is_ok();
            let _posted = weak.upgrade_in_event_loop(move |window| {
                if cancelled.load(Ordering::Relaxed) {
                    return;
                }
                if success {
                    let _opened =
                        window.invoke("sample-ready", &[SharedString::from(entry.id).into()]);
                } else {
                    let _shown = feedback(&window, "Could not download sample frames.");
                }
            });
        })?;
    window.set_property("host-busy", true.into())?;
    window.set_property("sample-downloading", true.into())?;
    view::text(window, "sample-status", "Opening sample…")
}

/// Validate every frame and the total before publishing a revision.
/// # Errors
/// Returns cancellation, bad frames or storage errors.
fn download(
    entry: &Stack,
    paths: &[PathBuf],
    weak: &Weak<ComponentInstance>,
    cancelled: &Arc<AtomicBool>,
) -> UiResult {
    let agent = client();
    let mut remaining = u64::from(entry.download_bytes);
    let mut frames = Vec::new();
    for name in &entry.frames {
        if cancelled.load(Ordering::Relaxed) {
            return Err("Cancelled".into());
        }
        let data = fetch(
            &agent,
            &format!("{}{name}", entry.path),
            remaining.min(6_291_456),
        )?;
        if jpeg(&data, 2048)?.dimensions() != (entry.width, entry.height) {
            return Err("Invalid sample dimensions.".into());
        }
        remaining = remaining
            .checked_sub(u64::try_from(data.len())?)
            .ok_or("Oversize sample.")?;
        frames.push(data);
        let status = format!(
            "Downloading {} of {} frames…",
            frames.len(),
            entry.frames.len()
        );
        let stop = Arc::clone(cancelled);
        weak.upgrade_in_event_loop(move |window| {
            if !stop.load(Ordering::Relaxed) {
                let _shown = view::text(&window, "sample-status", &status);
            }
        })?;
    }
    if remaining != 0 || cancelled.load(Ordering::Relaxed) {
        return Err("Incomplete sample.".into());
    }
    for (path, bytes) in paths.iter().zip(frames) {
        std::fs::create_dir_all(path.parent().ok_or("Missing sample directory.")?)?;
        pancake::project::write_document(path, &bytes, true)?;
    }
    Ok(())
}

/// Complete on the event thread after the last frame has been committed.
/// # Errors
/// Returns invalid sample or project errors.
pub(super) fn ready(session: &mut Session, window: &ComponentInstance, args: &[Value]) -> UiResult {
    let entry = selected(session, args)?;
    let paths = entry.paths(session.history.profile());
    close(session, window, args)?;
    projects::sample(session, window, entry.title, paths)
}

/// Release the modal and invalidate outstanding work.
/// # Errors
/// Returns a missing workspace binding.
pub(super) fn close(session: &mut Session, window: &ComponentInstance, _: &[Value]) -> UiResult {
    session.samples.cancelled.store(true, Ordering::Relaxed);
    window.set_property("samples-visible", false.into())?;
    feedback(window, "")
}

/// Restore local controls after an error or cancellation.
/// # Errors
/// Returns a missing workspace binding.
fn feedback(window: &ComponentInstance, message: &str) -> UiResult {
    window.set_property("sample-downloading", false.into())?;
    window.set_property(
        "host-busy",
        view::value::<bool>(window, "samples-visible")?.into(),
    )?;
    view::text(window, "sample-status", message)
}

#[cfg(test)]
mod tests {
    use super::Catalog;
    use serde_json::json;

    /// Reject redirected asset paths, duplicate frames and unreasonable sizes.
    /// # Errors
    /// Returns invalid fixture data or acceptance of a malformed catalog.
    #[test]
    fn scoped_catalog_paths_and_download_limits() -> Result<(), String> {
        let mut data = json!({"schemaVersion":1_u32, "stacks":[{
            "id":"fern", "title":"Fern", "path":"stacks/fern/r-0123456789abcdef/",
            "width":32_u32, "height":32_u32, "cover":"cover.jpg","downloadBytes":200_u32,
            "frames":["frames/002.jpg","frames/001.jpg"]}]});
        let parse = |value: &serde_json::Value| Catalog::parse(value.to_string().as_bytes());
        let entries = parse(&data)?;
        if entries
            .first()
            .and_then(|entry| entry.frames.first())
            .map(String::as_str)
            != Some("frames/002.jpg")
        {
            return Err("Catalog order changed".into());
        }
        for (field, invalid) in [
            ("path", json!("stacks/fern/../../")),
            ("frames", json!(["frames/001.jpg", "frames/001.jpg"])),
            ("frames", json!(["frames/001.jpg", "../other.jpg"])),
            ("downloadBytes", json!(50_331_649_u32)),
        ] {
            let value = data
                .pointer_mut(&format!("/stacks/0/{field}"))
                .ok_or("Missing fixture field")?;
            let previous = std::mem::replace(value, invalid);
            if parse(&data).is_ok() {
                return Err(format!("Accepted invalid {field}"));
            }
            *data
                .pointer_mut(&format!("/stacks/0/{field}"))
                .ok_or("Missing fixture field")? = previous;
        }
        Ok(())
    }
}
