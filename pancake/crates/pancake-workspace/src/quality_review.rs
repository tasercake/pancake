//! Presentation for the retained bracket and spatial quality evidence.

use pancake::job::{FrameQuality, QualityIssue, QualityRegion, StackReview};
use slint::{ModelRc, SharedString, VecModel};
use slint_interpreter::{ComponentInstance, Struct, Value};

use crate::presentation::UiResult;

/// Publish advisory rows from one exact result or an independent preflight report.
///
/// # Errors
/// Returns an invalid workspace binding or a report that exceeds its bounded coordinate space.
pub fn publish(
    window: &ComponentInstance,
    review: Option<&StackReview>,
    preflight: bool,
    original: impl Fn(usize) -> Option<String>,
) -> UiResult {
    let quality = review.and_then(|review| {
        review
            .quality
            .as_ref()
            .filter(|quality| quality.frames.len() == review.frames.len())
    });
    let mut frames = Vec::new();
    let mut regions = Vec::new();
    let mut warnings = 0_usize;
    if let Some(quality) = quality {
        for (index, metrics) in quality.frames.iter().enumerate() {
            frames.push(frame_row(index, &title(&original, index), metrics)?);
            warnings = warnings.saturating_add(usize::from(metrics.exposure_deviation.is_some()));
        }
        for (index, region) in quality.regions.iter().enumerate() {
            regions.push(region_row(index, region, &original)?);
        }
    }
    let count = i32::try_from(warnings.saturating_add(regions.len()))?;
    let [frame_model, region_model, finding_count] = if preflight {
        [
            "quality-preview-frames",
            "quality-preview-regions",
            "quality-preview-count",
        ]
    } else {
        ["quality-frames", "quality-regions", "quality-count"]
    };
    window.set_property(frame_model, ModelRc::new(VecModel::from(frames)).into())?;
    window.set_property(region_model, ModelRc::new(VecModel::from(regions)).into())?;
    window.set_property(finding_count, count.into())?;
    Ok(())
}

/// Resolve an action against the same report that created its row.
///
/// # Errors
/// Returns an unavailable region or invalid saved bounds.
pub fn area(review: Option<&StackReview>, index: usize) -> UiResult<[usize; 4]> {
    let review = review.ok_or("The stack quality report is unavailable.")?;
    let &QualityRegion {
        bounds: [x, y, width, height],
        ..
    } = review
        .quality
        .as_ref()
        .and_then(|quality| quality.regions.get(index))
        .ok_or("That quality finding is no longer available.")?;
    let [canvas_width, canvas_height] = review.canvas;
    if width == 0
        || height == 0
        || x.saturating_add(width) > canvas_width
        || y.saturating_add(height) > canvas_height
    {
        return Err("The quality finding is outside the retained canvas.".into());
    }
    Ok([x, y, width, height])
}

/// Pair filenames with the immutable, one-based order of the report.
fn title(original: &impl Fn(usize) -> Option<String>, index: usize) -> String {
    let number = index.saturating_add(1);
    original(index).map_or_else(
        || format!("Frame {number}"),
        |name| format!("{number} · {name}"),
    )
}

/// Format available evidence while preserving the difference between zero and unavailable.
///
/// # Errors
/// Returns a frame ordinal which cannot be represented by Slint.
fn frame_row(index: usize, title: &str, frame: &FrameQuality) -> UiResult<Value> {
    let mut metrics = Vec::new();
    if let Some(sharpness) = frame.sharpness {
        metrics.push(format!("Sharpness {:.0}", sharpness * 100.0));
    }
    if let Some(share) = frame.dominant_share {
        metrics.push(format!("{:.0}% dominant", share * 100.0));
    }
    if metrics.is_empty() {
        metrics.push("Insufficient detail for a measurement.".into());
    }
    let exposure = frame
        .exposure_deviation
        .map_or_else(String::new, |deviation| {
            format!(
                "Brightness change ({:+.0}% against adjacent frames)",
                deviation * 100.0
            )
        });
    Ok(row([
        ("index", i32::try_from(index)?.into()),
        ("title", SharedString::from(title).into()),
        ("metrics", SharedString::from(metrics.join(" · ")).into()),
        ("advisory", SharedString::from(exposure).into()),
    ]))
}

/// Format a spatial finding with bounds and an original worth inspecting.
///
/// # Errors
/// Returns coordinates which cannot be represented by Slint.
fn region_row(
    index: usize,
    region: &QualityRegion,
    original: &impl Fn(usize) -> Option<String>,
) -> UiResult<Value> {
    let [x, y, width, height] = region.bounds;
    let evidence = match region.issue {
        QualityIssue::WeakFocus => "Fine detail was weak throughout the sweep.",
        QualityIssue::PossibleMotion => "The sampled pattern changed between nearby frames.",
        QualityIssue::LocalBrightnessChange => "The light changed while the sampled pattern held.",
    };
    Ok(row([
        ("index", i32::try_from(index)?.into()),
        ("title", SharedString::from(region.issue.label()).into()),
        (
            "place",
            SharedString::from(format!("Column {x}, row {y}, {width} × {height} px")).into(),
        ),
        (
            "detail",
            SharedString::from(format!("{evidence} Try {}.", title(original, region.donor))).into(),
        ),
        ("x", i32::try_from(x)?.into()),
        ("y", i32::try_from(y)?.into()),
        ("width", i32::try_from(width)?.into()),
        ("height", i32::try_from(height)?.into()),
    ]))
}

/// Construct the model row without guessing how the window stores its fields.
fn row<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Struct::from_iter(fields.map(|(name, value)| (name.to_owned(), value))).into()
}
