//! A comparison bound to the checked or applied geometry of one bracket.

use pancake::job::{FrameReview, StackReview};
use pancake::preview::AlignmentSample;
use slint::Image;
use slint_interpreter::ComponentInstance;

use crate::presentation::{UiResult, names, text, value};

/// One original in the report's processing order.
#[derive(Debug)]
pub struct Source<T> {
    /// Host-owned original identity.
    pub file: T,
    /// Display name of this original.
    pub name: String,
    /// Position in the current filmstrip when the original belongs to it.
    pub visible: Option<usize>,
}

/// Frozen report and sources for a deliberate comparison.
#[derive(Debug)]
pub struct Review<T> {
    /// Measurements for the sources below on a shared canvas.
    report: StackReview,
    /// Exact original identities matching the report's processing order.
    sources: Vec<Source<T>>,
}

/// A single bounded comparison to generate on the host's preview worker.
#[derive(Debug)]
pub struct Request<'a, T> {
    /// Only the current request in this workspace may change the canvas.
    pub id: i32,
    /// Original to decode.
    pub file: &'a T,
    /// Geometry computed by the earlier review or stack.
    pub sample: AlignmentSample,
}

impl<T> Review<T> {
    /// Open the report, including cases where the selected source cannot be previewed.
    /// # Errors
    /// Returns a source count or workspace binding mismatch.
    pub fn open(
        window: &ComponentInstance,
        report: StackReview,
        sources: Vec<Source<T>>,
        mode: &str,
        from_result: bool,
    ) -> UiResult<Self> {
        if sources.len() != report.frames.len() {
            return Err("The alignment report does not match its sources.".into());
        }
        names(
            window,
            "review-sources",
            sources
                .iter()
                .enumerate()
                .map(|(index, source)| {
                    format!("{} · {}", index.saturating_add(1), source.name).into()
                })
                .collect(),
        )?;
        let count = report.frame_warning_count();
        let summary = match count {
            0 => format!("{} frames reviewed", sources.len()),
            1 => "1 frame needs review".to_owned(),
            _ => format!("{count} frames need review"),
        };
        text(window, "review-summary", &format!("{mode} · {summary}"))?;
        let [width, height] = report.canvas;
        let [x, y, w, h] = report.crop.unwrap_or_default();
        for (property, number) in [
            ("review-width", width),
            ("review-height", height),
            ("review-crop-x", x),
            ("review-crop-y", y),
            ("review-crop-width", w),
            ("review-crop-height", h),
        ] {
            window.set_property(property, i32::try_from(number)?.into())?;
        }
        let crop = match report.crop {
            None => "Shared crop unavailable".to_owned(),
            Some(crop) if crop == [0, 0, width, height] => "Whole frame usable".to_owned(),
            Some([_, _, w, h]) => format!("Shared crop · {w} × {h} px"),
        };
        text(window, "review-crop-note", &crop)?;
        resources(window, &report)?;
        window.set_property("review-from-result", from_result.into())?;
        window.set_property("review-selection", (-1_i32).into())?;
        window.set_property("review-open", true.into())?;
        Ok(Self { report, sources })
    }

    /// Resolve a thumbnail against the immutable comparison list.
    #[must_use]
    pub fn position(&self, visible: usize) -> Option<usize> {
        self.sources
            .iter()
            .position(|source| source.visible == Some(visible))
    }

    /// Set the requested frame before dispatch so the old raster cannot carry a new label.
    /// # Errors
    /// Returns an unknown frame, exhausted identity, or invalid workspace binding.
    pub fn select(
        &self,
        window: &ComponentInstance,
        index: usize,
    ) -> UiResult<Option<Request<'_, T>>> {
        let selection = i32::try_from(index)?;
        if value::<i32>(window, "review-selection")? == selection {
            return Ok(None);
        }
        let source = self.sources.get(index).ok_or("Unknown alignment source.")?;
        let frame = self
            .report
            .frames
            .get(index)
            .ok_or("Missing alignment evidence.")?;
        let id = value::<i32>(window, "review-request")?
            .checked_add(1)
            .ok_or("Too many preview requests.")?;
        window.set_property("review-request", id.into())?;
        window.set_property("review-before", Image::default().into())?;
        window.set_property("review-aligned", Image::default().into())?;
        window.set_property("review-selection", selection.into())?;
        window.set_property(
            "review-source-index",
            source.visible.map_or(Ok(-1_i32), i32::try_from)?.into(),
        )?;
        let reference = frame
            .reference
            .and_then(|reference| self.sources.get(reference))
            .map(|reference| reference.name.as_str());
        let caption = reference.map_or_else(
            || source.name.clone(),
            |reference| format!("{} · Compared with {reference}", source.name),
        );
        text(window, "review-caption", &caption)?;
        text(
            window,
            "review-note",
            &frame_note(frame, self.report.canvas),
        )?;
        if frame.error.is_some() {
            text(
                window,
                "review-loading",
                "Preview unavailable for this file",
            )?;
            return Ok(None);
        }
        text(window, "review-loading", "Preparing alignment preview…")?;
        Ok(Some(Request {
            id,
            file: &source.file,
            sample: AlignmentSample {
                canvas: self.report.canvas,
                source: frame.size,
                transform: frame.transform,
            },
        }))
    }
}

/// Keep decoder details and per-frame placement evidence beside the comparison.
fn frame_note(frame: &FrameReview, canvas: [usize; 2]) -> String {
    if let Some(error) = &frame.error {
        return format!(
            "This frame could not be read. Relink or exclude it and try again. {error}"
        );
    }
    let placement = frame
        .fallback_issue()
        .map(|issue| {
            format!(
                "{} The preview uses original placement. {}",
                issue.description(),
                issue.advice()
            )
        })
        .or_else(|| match frame.status {
            pancake::job::RegistrationStatus::Reference => Some("Alignment reference frame".into()),
            pancake::job::RegistrationStatus::Stationary => {
                Some("The frame already lines up.".into())
            }
            _ => None,
        });
    let dimensions = (frame.size != canvas).then(|| {
        let [width, height] = frame.size;
        format!("This frame has different dimensions ({width} × {height} px).")
    });
    placement
        .into_iter()
        .chain(dimensions)
        .chain(frame.coverage_note(canvas))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Expose the meaning of both resource estimates for large originals.
/// # Errors
/// Returns a failed workspace binding.
fn resources(window: &ComponentInstance, report: &StackReview) -> UiResult {
    const MIB: usize = 1024 * 1024;
    let data = report
        .resources
        .filter(|estimate| estimate.full_resolution_bytes >= 128 * MIB)
        .map_or_else(String::new, |estimate| {
            format!(
                "Decoded image ~{} MiB · Minimum fusion memory ~{} MiB",
                estimate.full_resolution_bytes.div_ceil(MIB),
                estimate.fusion_bytes.div_ceil(MIB),
            )
        });
    text(window, "review-memory", &data)
}

/// Whether the selected comparison still owns a worker reply.
/// # Errors
/// Returns an invalid workspace binding.
pub fn accepts(window: &ComponentInstance, id: i32) -> UiResult<bool> {
    Ok(value::<bool>(window, "review-open")? && value::<i32>(window, "review-request")? == id)
}

/// Show ready pixels or a named error for the current comparison.
/// # Errors
/// Returns an invalid workspace binding.
pub fn deliver(
    window: &ComponentInstance,
    id: i32,
    images: Result<[Image; 2], String>,
) -> UiResult {
    if !accepts(window, id)? {
        return Ok(());
    }
    match images {
        Ok([before, aligned]) => {
            window.set_property("review-before", before.into())?;
            window.set_property("review-aligned", aligned.into())?;
            text(window, "review-loading", "")
        }
        Err(error) => {
            text(window, "review-loading", "Preview unavailable")?;
            text(window, "review-note", &error)
        }
    }
}
