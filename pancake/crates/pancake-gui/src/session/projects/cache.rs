//! Profile-owned lossless files for native result eviction and re-opening.

use std::{
    cell::RefCell,
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Weak},
};

use pancake::{
    config::JobSettings,
    job::{StackResult, StackReview},
    project::Variant,
    registration::Bounds,
};

/// Compact metadata plus the ability to load one exact full-resolution render.
#[derive(Debug)]
pub(in crate::session) struct Cached {
    /// Immutable recipe used in variant labels and Retouch.
    settings: JobSettings,
    /// Linked originals, in processing order.
    sources: Vec<PathBuf>,
    /// Reference raster before registered cropping.
    canvas: Bounds,
    /// Exact extent of the rendered pixels.
    crop: Bounds,
    /// Registration evidence available independently of the raster.
    review: StackReview,
    /// Whether an optional depth grid accompanies the composite.
    depth: bool,
    /// Per-pixel focus attribution storage.
    attribution: usize,
    /// Whether the image's RGB profile is available for export.
    profile: bool,
    /// Persistent profile-local file for the immutable render.
    path: PathBuf,
    /// A visible preview or processor can share already-loaded exact pixels.
    loaded: RefCell<Weak<StackResult>>,
}

impl Cached {
    /// Capture an existing image reference or sealed backing path for a proof worker.
    pub(in crate::session) fn proof_source(&self) -> (Option<Arc<StackResult>>, PathBuf) {
        (self.loaded.borrow().upgrade(), self.path.clone())
    }

    /// Stable filename published with the retained render variant.
    pub(in crate::session) fn identity(&self) -> &str {
        self.path
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .unwrap_or_default()
    }

    /// Publish the immutable file before recording its project variant.
    /// # Errors
    /// Returns a cache directory, disk budget or I/O failure.
    pub(super) fn store(
        directory: &Path,
        stack: &Arc<StackResult>,
    ) -> Result<(Self, String), String> {
        fs::create_dir_all(directory).map_err(message)?;
        let mut file = tempfile::Builder::new()
            .prefix("render-")
            .tempfile_in(directory)
            .map_err(message)?;
        stack.write_cache(io::BufWriter::new(file.as_file_mut()))?;
        file.as_file().sync_all().map_err(message)?;
        let key = file
            .path()
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .ok_or("Could not allocate a result backing identifier.")?
            .to_owned();
        let (_file, path) = file.keep().map_err(message)?;
        Ok((
            Self {
                settings: *stack.settings(),
                sources: stack.sources().to_vec(),
                canvas: stack.canvas(),
                crop: stack.crop(),
                review: stack.frame_review(),
                depth: stack.depth().is_some(),
                attribution: stack.source_inspection_bytes(),
                profile: stack.image().icc_profile().is_some(),
                path,
                loaded: RefCell::new(Arc::downgrade(stack)),
            },
            key,
        ))
    }

    /// Reopen the lightweight render entry without loading its pixel planes.
    /// # Errors
    /// Returns an invalid project geometry record.
    pub(super) fn restore(directory: &Path, variant: &Variant) -> Result<Option<Self>, String> {
        let Some((key, geometry)) = variant.backing.as_ref().zip(variant.geometry.as_ref()) else {
            return Ok(None);
        };
        let path = directory.join(key);
        if !path.is_file() {
            return Ok(None);
        }
        let [width, height] = geometry.review.canvas;
        let [x, y, w, h] = geometry.crop;
        Ok(Some(Self {
            settings: variant.recipe.settings,
            sources: variant
                .recipe
                .included_paths()
                .map(Path::to_path_buf)
                .collect(),
            canvas: Bounds::new(0, 0, width, height)?,
            crop: Bounds::new(x, y, w, h)?,
            review: geometry.review.clone(),
            depth: geometry.depth_bytes > 0,
            attribution: geometry.attribution_bytes,
            profile: geometry.embedded_profile,
            path,
            loaded: RefCell::new(Weak::new()),
        }))
    }

    /// Read one full image and its diagnostics, sharing a currently resident copy.
    /// # Errors
    /// Returns unavailable, damaged or memory-limited backing.
    pub(in crate::session) fn load(&self) -> Result<Arc<StackResult>, String> {
        if let Some(stack) = self.loaded.borrow().upgrade() {
            return Ok(stack);
        }
        let source = fs::File::open(&self.path).map_err(message)?;
        let stack = Arc::new(StackResult::read_cache(io::BufReader::new(source))?);
        *self.loaded.borrow_mut() = Arc::downgrade(&stack);
        Ok(stack)
    }

    /// Settings for the exact render.
    pub(in crate::session) const fn settings(&self) -> &JobSettings {
        &self.settings
    }

    /// Original sources used by the render.
    pub(in crate::session) fn sources(&self) -> &[PathBuf] {
        &self.sources
    }

    /// Full reference canvas.
    pub(in crate::session) const fn canvas(&self) -> Bounds {
        self.canvas
    }

    /// Delivered rectangle in the original frame.
    pub(in crate::session) const fn crop(&self) -> Bounds {
        self.crop
    }

    /// Alignment evidence for the saved render.
    pub(in crate::session) const fn frame_review(&self) -> &StackReview {
        &self.review
    }

    /// Whether depth-dependent actions can open this render.
    pub(in crate::session) const fn has_depth(&self) -> bool {
        self.depth
    }

    /// Optional source attribution size.
    pub(in crate::session) const fn source_inspection_bytes(&self) -> usize {
        self.attribution
    }

    /// Whether fused exports can embed the retained RGB profile.
    pub(in crate::session) const fn has_profile(&self) -> bool {
        self.profile
    }
}

/// Preserve the native backing error in queue diagnostics.
fn message(error: impl std::fmt::Display) -> String {
    format!("Could not store or reopen the full-resolution render. {error}")
}
