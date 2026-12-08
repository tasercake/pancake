//! Shared Slint bindings for settings, worker status, and viewer state.

use std::error::Error;
use std::ops::Range;
use std::time::Duration;

use pancake::config::recipe::StackRecipe;
use pancake::config::{
    AlignmentMode, AlignmentReference, BitDepth, DevicePreference, JobSettings, Method,
};
use pancake::job::{SourcePixel, StackReview};
use pancake::registration::Transform;
use pancake_ui::{Accent, LiveMode, follow_start, thumbnail_band};
use serde::Deserialize;
use slint::{Color, Image, ModelRc, SharedString, VecModel};
use slint_interpreter::{ComponentInstance, Struct, Value};

use crate::contract::{self, Format};

/// Recoverable errors at the workspace boundary.
pub type UiResult<T = ()> = Result<T, Box<dyn Error>>;

/// Read one property and reject a mismatched binding.
/// # Errors
/// Reports a missing property or unexpected value type.
pub fn value<T: TryFrom<Value>>(window: &ComponentInstance, name: &str) -> UiResult<T> {
    T::try_from(window.get_property(name)?).map_err(|_| format!("Invalid value for {name}.").into())
}

/// Read a nonnegative source, result, or settings ordinal.
/// # Errors
/// Returns a missing, mistyped or negative index.
pub fn ordinal(argument: Option<&Value>) -> UiResult<usize> {
    let argument = argument.cloned().ok_or("Missing selection index.")?;
    let index = i32::try_from(argument).map_err(|_| "Selection must be an integer.")?;
    Ok(usize::try_from(index)?)
}

/// Set an authored workspace string without selecting its platform storage.
/// # Errors
/// Returns a dynamic binding error.
pub fn text(window: &ComponentInstance, name: &str, message: &str) -> UiResult {
    window.set_property(name, SharedString::from(message).into())?;
    Ok(())
}

/// Capture the same form values from either instance of the workspace.
/// # Errors
/// Returns an invalid choice or stack field.
pub fn settings(window: &ComponentInstance, device: DevicePreference) -> UiResult<JobSettings> {
    settings_with_base(
        window,
        JobSettings {
            device,
            ..JobSettings::default()
        },
    )
}

/// Apply the shared controls over the current project's or imported recipe's settings.
/// # Errors
/// Returns an invalid choice or stack field.
pub(super) fn settings_with_base(
    window: &ComponentInstance,
    base: JobSettings,
) -> UiResult<JobSettings> {
    let contract = contract::load()?;
    let method = contract
        .methods
        .get(ordinal(Some(&window.get_property("method-index")?))?)
        .ok_or("Invalid stacking method.")?
        .id
        .parse()?;
    let alignment = contract
        .alignments
        .get(ordinal(Some(&window.get_property("alignment-index")?))?)
        .ok_or("Invalid alignment mode.")?
        .id
        .parse()?;
    let recipe = value::<SharedString>(window, "stack-recipe")?;
    let defaults = if recipe.is_empty() {
        base
    } else {
        StackRecipe::read(recipe.as_bytes())?.settings
    };
    let mut settings = JobSettings {
        method,
        alignment,
        alignment_reference: {
            let reference: SharedString = value(window, "alignment-reference")?;
            if reference.trim().is_empty() {
                if alignment == AlignmentMode::Auto {
                    AlignmentReference::Auto
                } else {
                    AlignmentReference::First
                }
            } else {
                reference.trim().parse()?
            }
        },
        alignment_region: {
            let input: SharedString = value(window, "alignment-region")?;
            pancake::config::parse_alignment_region(&input)?
        },
        alignment_correction: {
            let input: SharedString = value(window, "alignment-correction")?;
            (!input.trim().is_empty())
                .then(|| input.parse())
                .transpose()?
        },
        max_precision: value(window, "alignment-precision")?,
        kernel_size: contract.number(
            "kernel_size",
            &value::<SharedString>(window, "kernel-size")?,
        )?,
        pyramid_levels: contract.number(
            "pyramid_levels",
            &value::<SharedString>(window, "pyramid-levels")?,
        )?,
        auto_crop: value(window, "crop-enabled")?,
        review_policy: if value(window, "require-delivery-review")? {
            pancake::config::ReviewPolicy::RequireReview
        } else {
            pancake::config::ReviewPolicy::AllowWarnings
        },
        slab_size: 0,
        slab_overlap: 0,
        device: base.device,
        gpu_id: base.gpu_id,
        ..defaults
    };
    if method == Method::Parfait && value::<bool>(window, "slab-enabled")? {
        settings.slab_size =
            contract.number("slab_size", &value::<SharedString>(window, "slab-size")?)?;
        settings.slab_overlap = contract.number(
            "slab_overlap",
            &value::<SharedString>(window, "slab-overlap")?,
        )?;
        if settings.slab_overlap >= settings.slab_size {
            return Err("Slab overlap must be smaller than the number of frames per slab.".into());
        }
    }
    settings.validate()?;
    Ok(settings)
}

/// Translate a visible original to the active processing order, with a non-anchor default.
#[must_use]
pub fn review_frame(included: &[bool], chosen: i32) -> Option<u32> {
    let chosen = usize::try_from(chosen).ok();
    let active = included.iter().enumerate().filter(|(_, keep)| **keep);
    let ordinal = chosen
        .and_then(|chosen| active.clone().position(|(index, _)| index == chosen))
        .unwrap_or(1);
    u32::try_from(ordinal).ok()
}

/// Open the same recipe against the originals already loaded by the workspace.
/// # Errors
/// Returns a malformed recipe or invalid view binding.
pub fn apply_stack_recipe(window: &ComponentInstance, recipe: &StackRecipe) -> UiResult {
    let contract = contract::load()?;
    let settings = recipe.settings;
    let method = contract
        .methods
        .iter()
        .position(|choice| choice.id.parse() == Ok(settings.method))
        .ok_or("The recipe's stacking method is unavailable.")?;
    let alignment = contract
        .alignments
        .iter()
        .position(|choice| choice.id.parse() == Ok(settings.alignment))
        .ok_or("The recipe's alignment model is unavailable.")?;
    let encoded = String::from_utf8(recipe.bytes()?)?;
    window.set_property("method-index", i32::try_from(method)?.into())?;
    window.set_property("alignment-index", i32::try_from(alignment)?.into())?;
    text(
        window,
        "alignment-reference",
        &settings.alignment_reference.to_string(),
    )?;
    let region = settings
        .alignment_region
        .map_or_else(String::new, |[left, top, right, bottom]| {
            format!("{left},{top},{right},{bottom}")
        });
    text(window, "alignment-region", &region)?;
    text(
        window,
        "alignment-correction",
        &settings
            .alignment_correction
            .map_or_else(String::new, |shift| shift.to_string()),
    )?;
    window.set_property("alignment-precision", settings.max_precision.into())?;
    window.set_property("crop-enabled", settings.auto_crop.into())?;
    window.set_property(
        "require-delivery-review",
        (settings.review_policy == pancake::config::ReviewPolicy::RequireReview).into(),
    )?;
    window.set_property("slab-enabled", (settings.slab_size > 0).into())?;
    let slab = if settings.slab_size == 0 {
        pancake::config::options::SLAB_SIZE
            .enabled_default
            .ok_or("Missing enabled slab default.")?
    } else {
        settings.slab_size
    };
    for (field, value) in [
        ("kernel-size", settings.kernel_size),
        ("pyramid-levels", settings.pyramid_levels),
        ("slab-size", slab),
        ("slab-overlap", settings.slab_overlap),
    ] {
        text(window, field, &value.to_string())?;
    }
    text(window, "stack-recipe", &encoded)?;
    text(window, "stack-recipe-status", "Stack recipe loaded.")
}

/// Capture visible stack settings and carry forward delivery choices from a loaded recipe.
///
/// # Errors
/// Returns invalid controls, paths, or an invalid saved recipe.
pub fn capture_stack_recipe(
    window: &ComponentInstance,
    paths: Vec<String>,
    device: DevicePreference,
) -> UiResult<StackRecipe> {
    let recipe = value::<SharedString>(window, "stack-recipe")?;
    let (outputs, project) = if recipe.is_empty() {
        (Vec::new(), None)
    } else {
        let previous = StackRecipe::read(recipe.as_bytes())?;
        (previous.outputs, previous.project)
    };
    let mut recipe = StackRecipe::new(paths, settings(window, device)?, outputs)?;
    recipe.project = project;
    Ok(recipe)
}

/// Put the recipe's originals first and retain unlisted originals as excluded.
#[must_use]
pub fn ordered_membership(count: usize, order: Vec<usize>) -> Vec<(usize, bool)> {
    let included: std::collections::BTreeSet<_> = order.iter().copied().collect();
    order
        .into_iter()
        .map(|index| (index, true))
        .chain(
            (0..count)
                .filter(|index| !included.contains(index))
                .map(|index| (index, false)),
        )
        .collect()
}

/// Drop a loaded recipe when the original set changes.
///
/// # Errors
/// Returns an invalid Slint binding.
pub fn clear_stack_recipe(window: &ComponentInstance) -> UiResult {
    text(window, "stack-recipe", "")?;
    text(window, "stack-recipe-status", "")
}

/// Describe the optional review mode independently of the real stack setting.
#[must_use]
pub const fn review_mode(alignment: AlignmentMode) -> &'static str {
    if matches!(alignment, AlignmentMode::Off) {
        "Translation preview · Stack alignment Off"
    } else {
        "Alignment preview"
    }
}

/// Read the shared format and precision controls.
/// # Errors
/// Returns an invalid format or bit-depth choice.
pub fn export_options(args: &[Value]) -> UiResult<(&'static Format, BitDepth)> {
    let format = contract::load()?
        .formats
        .get(ordinal(args.first())?)
        .ok_or("Invalid export format.")?;
    let depth = if !format.bit_depth || ordinal(args.get(1))? == 0 {
        BitDepth::Eight
    } else {
        BitDepth::Sixteen
    };
    Ok((format, depth))
}

/// Publish names without leaking paths or file handles to the view.
/// # Errors
/// Returns an invalid model binding.
pub fn names(window: &ComponentInstance, name: &str, rows: Vec<SharedString>) -> UiResult {
    window.set_property(name, ModelRc::new(VecModel::from(rows)).into())?;
    Ok(())
}

/// Apply a reversible change to the explicit capture sequence.
/// # Errors
/// Returns an unknown action or stale source ordinal.
pub fn move_source<T>(sources: &mut [T], action: &str, index: usize) -> Result<usize, String> {
    let last = sources
        .len()
        .checked_sub(1)
        .ok_or("There are no source frames.")?;
    if index > last {
        return Err("The source selection changed.".into());
    }
    match action {
        "earlier" | "later" => {
            let next = if action == "earlier" {
                index.saturating_sub(1)
            } else {
                index.saturating_add(1).min(last)
            };
            sources.swap(index, next);
            Ok(next)
        }
        "reverse" => {
            sources.reverse();
            Ok(last.saturating_sub(index))
        }
        _ => Err("Invalid source order command.".into()),
    }
}

/// Publish membership and mark evidence for the changed bracket stale.
/// # Errors
/// Returns a Slint property binding failure.
pub fn source_membership(window: &ComponentInstance, included: Vec<bool>) -> UiResult {
    let count = included.iter().filter(|&&selected| selected).count();
    window.set_property("included-count", i32::try_from(count)?.into())?;
    window.set_property(
        "included-sources",
        ModelRc::new(VecModel::from(included)).into(),
    )?;
    window.set_property("review-open", false.into())?;
    text(window, "alignment-correction", "")?;
    names(window, "review-labels", Vec::new())
}

/// Attach registration evidence to the actual visible originals.
/// # Errors
/// Returns an invalid Slint property binding.
pub fn frame_review(
    window: &ComponentInstance,
    review: &StackReview,
    indices: &[usize],
) -> UiResult {
    use pancake::job::RegistrationStatus;
    let count = value::<i32>(window, "frame-count")?;
    let mut rows = vec![SharedString::default(); usize::try_from(count)?];
    for (&index, frame) in indices.iter().zip(&review.frames) {
        let Some(label) = rows.get_mut(index) else {
            continue;
        };
        if let Some(error) = &frame.error {
            *label = format!("Unreadable · {error}").into();
            continue;
        }
        *label = if frame.status == RegistrationStatus::Uncertain {
            "Alignment uncertain".into()
        } else if frame.size != review.canvas {
            "Different dimensions".into()
        } else {
            match frame.status {
                RegistrationStatus::Reference => "Reference",
                RegistrationStatus::Stationary => "Stationary",
                RegistrationStatus::Aligned => "Aligned",
                _ => "",
            }
            .into()
        };
    }
    let warnings = review.frame_warning_count();
    let resources = review
        .resources
        .filter(|estimate| estimate.full_resolution_bytes >= 128 * 1024 * 1024);
    let memory = resources.map_or_else(String::new, |estimate| {
        let mib = 1024 * 1024;
        format!(
            "Full-size render ~{} MiB · Fusion starts at ~{} MiB",
            estimate.full_resolution_bytes.div_ceil(mib),
            estimate.fusion_bytes.div_ceil(mib)
        )
    });
    text(window, "review-resources", &memory)?;
    text(
        window,
        "review-status",
        &match warnings {
            0 => String::from("Frames reviewed"),
            1 => String::from("1 frame needs review"),
            _ => format!("{warnings} frames need review"),
        },
    )?;
    names(window, "review-labels", rows)
}

/// Publish only the affected frames of the selected immutable result.
///
/// # Errors
/// Returns an invalid ordinal or workspace model binding.
pub fn alignment(
    window: &ComponentInstance,
    review: Option<&StackReview>,
    name: impl Fn(usize) -> Option<String>,
) -> UiResult {
    crate::quality_review::publish(window, review, false, &name)?;
    let mut rows = Vec::<Value>::new();
    let mut hint = String::new();
    let mut mixed_sizes = false;
    let crop_limited = review.is_some_and(|review| review.crop_limited);
    let failures = review.map_or(0, |review| {
        review
            .frames
            .iter()
            .filter(|frame| frame.fallback_issue().is_some())
            .count()
    });
    for (index, frame, canvas) in review.into_iter().flat_map(|review| {
        review
            .frames
            .iter()
            .enumerate()
            .map(move |(index, frame)| (index, frame, review.canvas))
    }) {
        let issue = frame.fallback_issue();
        let coverage = frame.coverage_note(canvas);
        if !frame.needs_attention(canvas) {
            continue;
        }
        let title = frame_label(&name, index);
        let mut message = match (issue, coverage) {
            (Some(issue), Some(note)) => format!(
                "{} Used at its original position in the stack. {note}",
                issue.description()
            ),
            (Some(issue), None) => format!(
                "{} Used at its original position in the stack.",
                issue.description()
            ),
            (None, coverage) => coverage.unwrap_or_default(),
        };
        if frame.size != canvas {
            use std::fmt::Write as _;
            let [width, height] = frame.size;
            let [base_width, base_height] = canvas;
            write!(
                message,
                " This frame has different dimensions ({width} × {height} px, canvas {base_width} × {base_height} px)."
            )?;
            mixed_sizes = true;
        }
        let message = message.trim();
        if hint.is_empty() && (failures == 0 || issue.is_some()) {
            hint = format!("{title}. {message}");
        }
        let reference_text = frame.reference.map_or_else(String::new, |index| {
            format!("Reference · {}.", frame_label(&name, index))
        });
        let fields = [
            ("frame", i32::try_from(index)?.into()),
            (
                "reference",
                frame.reference.map_or(Ok(-1_i32), i32::try_from)?.into(),
            ),
            ("title", SharedString::from(title).into()),
            ("message", SharedString::from(message).into()),
            ("reference-text", SharedString::from(reference_text).into()),
            (
                "advice",
                SharedString::from(issue.map_or("", pancake::registration::AlignmentIssue::advice))
                    .into(),
            ),
        ];
        rows.push(Struct::from_iter(fields.map(|(key, value)| (key.to_owned(), value))).into());
    }
    let label = match failures {
        0 if crop_limited => {
            "Pancake kept the full frame because a usable common crop could not be found."
                .clone_into(&mut hint);
            "Crop limited".to_owned()
        }
        0 if mixed_sizes && rows.len() == 1 => "1 frame needs review".to_owned(),
        0 if mixed_sizes => format!("{} frames need review", rows.len()),
        0 if !rows.is_empty() => "Partial coverage".to_owned(),
        0 => String::new(),
        1 => "1 frame unaligned".to_owned(),
        count => format!("{count} frames unaligned"),
    };
    if rows.len() > 1 {
        use std::fmt::Write as _;
        write!(hint, " {} more.", rows.len().saturating_sub(1))?;
    }
    text(window, "alignment-warning-label", &label)?;
    text(window, "alignment-warning-hint", &hint)?;
    window.set_property("alignment-crop-limited", crop_limited.into())?;
    window.set_property("alignment-retry-available", (failures > 0).into())?;
    window.set_property(
        "alignment-warning-rows",
        ModelRc::new(VecModel::from(rows)).into(),
    )?;
    Ok(())
}

/// Identify a source within the stack even when two source basenames agree.
fn frame_label(name: &impl Fn(usize) -> Option<String>, frame: usize) -> String {
    let number = frame.saturating_add(1);
    name(frame).map_or_else(
        || format!("Frame {number}"),
        |name| format!("Frame {number} · {name}"),
    )
}

/// Expose the renderer's viewport in physical pixels.
/// # Errors
/// Returns invalid or missing physical dimensions.
pub fn viewport(window: &ComponentInstance) -> Result<[u32; 2], String> {
    let Value::Struct(size) = window
        .get_property("preview-viewport")
        .map_err(|error| error.to_string())?
    else {
        return Err("The preview viewport is unavailable.".into());
    };
    let axis = |name| {
        size.get_field(name)
            .cloned()
            .and_then(|value| u32::try_from(value).ok())
            .ok_or_else(|| format!("The preview viewport {name} is unavailable."))
    };
    Ok([axis("width")?, axis("height")?])
}

/// Read the rail's current viewport and prefetch the band the live stack will reveal.
/// # Errors
/// Returns an invalid Slint viewport binding.
pub fn thumbnail_bands(window: &ComponentInstance, sources: usize) -> UiResult<[Range<usize>; 2]> {
    let viewport: Struct = value(window, "thumbnail-viewport")?;
    let first = ordinal(viewport.get_field("first"))?;
    let count = ordinal(viewport.get_field("count"))?;
    let working = i32::try_from(
        viewport
            .get_field("working")
            .cloned()
            .ok_or("Missing working frame.")?,
    )
    .map_err(|_| "Invalid working frame.")?;
    let working = usize::try_from(working).map_or(0..0, |frame| {
        thumbnail_band(follow_start(frame, count), sources, count)
    });
    Ok([thumbnail_band(first, sources, count), working])
}

/// Visit visible thumbnails first, then look ahead without requesting a source twice.
pub fn thumbnail_rows([visible, working]: &[Range<usize>; 2]) -> impl Iterator<Item = usize> + '_ {
    visible
        .clone()
        .chain(working.clone().filter(|row| !visible.contains(row)))
}

/// Photo samples and original geometry for thumbnails and source previews.
#[must_use]
pub fn photo(picture: Image, width: u32, height: u32, index: i32, failed: bool) -> Value {
    let fields = [
        ("failed".into(), failed.into()),
        ("picture".into(), picture.into()),
        ("width".into(), width.into()),
        ("height".into(), height.into()),
        ("index".into(), index.into()),
    ];
    Value::Struct(fields.into_iter().collect::<Struct>())
}

/// Reuse the matching hover raster or keep the last confirmed selection during navigation.
/// # Errors
/// Returns an invalid Slint source binding.
pub fn preview_for_source(window: &ComponentInstance, index: i32) -> UiResult<Value> {
    let selected = value::<i32>(window, "selected-source")?;
    if selected == index {
        return Ok(window.get_property("source-preview")?);
    }
    let hover = window.get_property("hover-preview")?;
    if matches!(&hover, Value::Struct(picture) if picture.get_field("index") == Some(&index.into()))
        && value::<bool>(window, "showing-hover")?
    {
        return Ok(hover);
    }
    if selected >= 0 {
        Ok(window.get_property("source-preview")?)
    } else {
        Ok(photo(Image::default(), 0, 0, -1, false))
    }
}

/// Read the hovered canvas pixel. A negative pair clears the inspector.
/// # Errors
/// Returns a malformed coordinate.
pub fn inspection_point(args: &[Value]) -> UiResult<Option<[usize; 2]>> {
    if args == [Value::from(-1_i32), Value::from(-1_i32)] {
        return Ok(None);
    }
    let [x, y] = args else {
        return Err("Source inspection requires two canvas coordinates.".into());
    };
    Ok(Some([ordinal(Some(x))?, ordinal(Some(y))?]))
}

/// Read editable coordinates before dispatching a lookup through either host.
///
/// # Errors
/// Rejects malformed input outside the addressable image canvas.
pub fn typed_inspection_point(args: &[Value]) -> UiResult<[Value; 2]> {
    let [column, row] = args else {
        return Err("Enter a pixel column and row.".into());
    };
    let read = |value: &Value| -> UiResult<Value> {
        let text =
            SharedString::try_from(value.clone()).map_err(|_| "Enter a whole pixel coordinate.")?;
        let coordinate: u16 = text
            .trim()
            .parse()
            .map_err(|_| "Enter a nonnegative whole pixel coordinate.")?;
        Ok(i32::from(coordinate).into())
    };
    Ok([read(column)?, read(row)?])
}

/// Show the contribution and original-space marker. Returns whether the frame changed.
/// # Errors
/// Returns an out-of-range frame or a workspace binding error.
pub fn inspect_sample(
    window: &ComponentInstance,
    name: &str,
    sample: SourcePixel,
    transform: impl Into<Transform>,
) -> UiResult<bool> {
    let index = i32::try_from(sample.frame)?;
    let changed = value::<i32>(window, "inspect-frame")? != index;
    let number = sample.frame.saturating_add(1);
    if changed {
        text(
            window,
            "inspect-source-label",
            &format!("Frame {number} · {name}"),
        )?;
        let [[xx, xy, tx], [yx, yy, ty], [wx, wy, _]] = transform.into().rows();
        let fields = [
            ("a", xx),
            ("b", xy),
            ("tx", tx),
            ("c", yx),
            ("d", yy),
            ("ty", ty),
            ("p", wx),
            ("q", wy),
        ];
        let transform =
            Struct::from_iter(fields.map(|(name, value)| (name.to_owned(), value.into())));
        window.set_property("inspect-transform", transform.into())?;
    }
    let caption = format!(
        "Frame {number} · {:.1}% blend weight · {name}",
        sample.weight * 100.0
    );
    text(window, "inspect-caption", &caption)?;
    let [x, y] = sample.position;
    window.set_property("inspect-x", x.into())?;
    window.set_property("inspect-y", y.into())?;
    window.set_property("inspect-frame", index.into())?;
    Ok(changed)
}

/// Publish a confirmed original with its own label and registration geometry.
/// # Errors
/// Returns a workspace binding error.
pub fn show_inspect_preview(window: &ComponentInstance, raster: Value) -> UiResult {
    window.set_property(
        "inspect-preview-label",
        window.get_property("inspect-source-label")?,
    )?;
    window.set_property(
        "inspect-preview-transform",
        window.get_property("inspect-transform")?,
    )?;
    window.set_property("inspect-preview", raster)?;
    Ok(())
}

/// Clear the cursor sample, retaining the last original until the mode closes.
/// # Errors
/// Returns a workspace binding error.
pub fn clear_inspect_sample(window: &ComponentInstance) -> UiResult {
    window.set_property("inspect-frame", (-1_i32).into())?;
    if !value::<bool>(window, "inspecting-source")? {
        window.set_property("inspect-preview", photo(Image::default(), 0, 0, -1, false))?;
    }
    Ok(())
}

/// Leave the inspector and release the displayed original.
/// # Errors
/// Returns a workspace binding error.
pub(crate) fn close_inspection(window: &ComponentInstance) -> UiResult {
    window.set_property("inspecting-source", false.into())?;
    clear_inspect_sample(window)
}

/// Geometry shared by stacked, cropped, and original preview layers.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Geometry {
    /// Width of the current image or crop in original pixels.
    pub width: u32,
    /// Height of the current image or crop in original pixels.
    pub height: u32,
    /// Width of the first frame's canvas.
    pub base_width: u32,
    /// Height of the first frame's canvas.
    pub base_height: u32,
    /// Crop offset from the first frame, in pixels.
    pub x: u32,
    /// Vertical crop offset from the first frame.
    pub y: u32,
    /// Retained depth data, when the method supports it.
    #[serde(default)]
    pub depth_bytes: u64,
    /// Retained per-pixel source information.
    #[serde(default)]
    pub inspection_bytes: u64,
}

/// Show the result's placement, depth capability, and method across both builds.
/// # Errors
/// Returns a geometry or Slint binding error.
pub fn result(
    window: &ComponentInstance,
    index: usize,
    method: &str,
    geometry: Geometry,
) -> UiResult {
    close_inspection(window)?;
    window.set_property("preview-width", geometry.width.into())?;
    window.set_property("preview-height", geometry.height.into())?;
    window.set_property("preview-x", geometry.x.into())?;
    window.set_property("preview-y", geometry.y.into())?;
    window.set_property("base-width", geometry.base_width.into())?;
    window.set_property("base-height", geometry.base_height.into())?;
    text(window, "selected-result-method", method)?;
    window.set_property("selected-source", (-1_i32).into())?;
    window.set_property("selected-result", i32::try_from(index)?.into())?;
    window.set_property(
        "result-cropped",
        (geometry.width != geometry.base_width || geometry.height != geometry.base_height).into(),
    )?;
    window.set_property(
        "has-source-inspection",
        (geometry.inspection_bytes > 0).into(),
    )?;
    result_view(window, geometry.depth_bytes > 0)
}

/// Leave retained-result mode when the user selects an original.
/// # Errors
/// Returns an invalid binding.
pub fn original(window: &ComponentInstance) -> UiResult {
    close_inspection(window)?;
    text(window, "selected-result-method", "")?;
    window.set_property("selected-result", (-1_i32).into())?;
    window.set_property("result-cropped", false.into())?;
    window.set_property("has-source-inspection", false.into())?;
    result_view(window, false)
}

/// Restore the ordinary stacked view and set its available effects.
/// # Errors
/// Returns an invalid result view binding.
pub fn result_view(window: &ComponentInstance, depth: bool) -> UiResult {
    window.set_property("result-view", 0_i32.into())?;
    window.set_property("has-result-depth", depth.into())?;
    Ok(())
}

/// Reset the viewer to an empty workspace.
/// # Errors
/// Returns an invalid image or selection binding.
pub fn clear_image(window: &ComponentInstance) -> UiResult {
    window.set_property("preview", Image::default().into())?;
    window.set_property("preview-width", 0_i32.into())?;
    window.set_property("preview-height", 0_i32.into())?;
    window.set_property("selected-source", (-1_i32).into())?;
    original(window)
}

/// Publish the real worker's state and acknowledged controls.
/// # Errors
/// Returns invalid worker metadata or a Slint binding error.
pub fn job_status(
    window: &ComponentInstance,
    details: &serde_json::Value,
    elapsed: Duration,
) -> UiResult {
    /// Fields common to the engine's native and browser progress stream.
    #[derive(Deserialize)]
    #[serde(default)]
    struct Status {
        #[serde(rename = "status")]
        label: String,
        blend_count: String,
        completed: u32,
        frame_warnings: i32,
        frame_finding: Option<String>,
        total: u32,
        frame: Option<i32>,
        can_pause: bool,
        can_resume: bool,
        can_cancel: bool,
    }
    impl Default for Status {
        fn default() -> Self {
            Self {
                label: "Idle".into(),
                blend_count: String::new(),
                completed: 0,
                frame_warnings: 0,
                frame_finding: None,
                total: 0,
                frame: None,
                can_pause: false,
                can_resume: false,
                can_cancel: false,
            }
        }
    }
    let status = Status::deserialize(details)?;
    let operation = match details.get("stage").and_then(serde_json::Value::as_str) {
        Some("Decode") => "Reading",
        Some("Register") => "Aligning",
        Some("Fuse") => "Blending",
        _ => "",
    };
    text(window, "stack-operation", operation)?;
    if value::<bool>(window, "review-running")? {
        let label = match details.get("state").and_then(serde_json::Value::as_str) {
            Some("Pausing") => "Pausing preview…",
            Some("Paused") => "Alignment preview paused",
            Some("Cancelling" | "Idle") => "Cancelling preview…",
            _ if details.get("stop_requested") == Some(&serde_json::Value::Bool(true)) => {
                "Cancelling preview…"
            }
            _ => "Checking alignment…",
        };
        text(window, "stack-status", label)?;
        text(
            window,
            "blend-count",
            &format!("{} of {} checked", status.completed, status.total),
        )?;
    } else {
        text(window, "stack-status", &status.label)?;
        text(window, "blend-count", &status.blend_count)?;
    }
    let seconds = u32::try_from(elapsed.as_secs()).unwrap_or(u32::MAX);
    text(window, "elapsed-time", &pancake_ui::elapsed_label(seconds))?;
    text(window, "stack-details", &details.to_string())?;
    window.set_property("frames-blended", status.completed.into())?;
    window.set_property("frame-warnings", status.frame_warnings.into())?;
    text(
        window,
        "frame-finding",
        status.frame_finding.as_deref().unwrap_or_default(),
    )?;
    window.set_property("frames-total", status.total.into())?;
    window.set_property("working-frame", status.frame.unwrap_or(-1_i32).into())?;
    window.set_property("can-pause", status.can_pause.into())?;
    window.set_property("can-resume", status.can_resume.into())?;
    window.set_property("can-cancel", status.can_cancel.into())?;
    Ok(())
}

/// Leave a finished job's progress controls disabled.
/// # Errors
/// Returns an invalid Slint binding.
pub fn settle(window: &ComponentInstance) -> UiResult {
    window.set_property("running", false.into())?;
    window.set_property("review-running", false.into())?;
    window.set_property("can-pause", false.into())?;
    window.set_property("can-resume", false.into())?;
    window.set_property("can-cancel", false.into())?;
    window.set_property("working-frame", (-1_i32).into())?;
    Ok(())
}

/// Apply the held, following, pinned, or inactive state to the same Slint view.
/// # Errors
/// Returns an invalid view binding.
pub fn live_mode(window: &ComponentInstance, mode: Option<LiveMode>) -> UiResult {
    text(window, "live-mode", mode.map_or("", LiveMode::name))?;
    if mode.is_none() {
        window.set_property("live-finished", false.into())?;
        window.set_property("live-picture", Image::default().into())?;
        window.set_property("live-width", 0_i32.into())?;
        window.set_property("live-height", 0_i32.into())?;
    }
    Ok(())
}

/// Apply an accent and its readable text color from the shared theme palette.
/// # Errors
/// Returns an invalid palette color or a Slint binding failure.
pub fn appearance(window: &ComponentInstance, dark: bool, accent: Accent) -> UiResult {
    let ([red, green, blue], [ink_red, ink_green, ink_blue]) = accent_colors(dark, accent)?;
    window.set_property("theme-index", i32::from(dark).into())?;
    text(window, "accent-value", &accent.hex())?;
    window.set_property(
        "accent-surface",
        Color::from_rgb_u8(red, green, blue).into(),
    )?;
    window.set_property(
        "accent-ink",
        Color::from_rgb_u8(ink_red, ink_green, ink_blue).into(),
    )?;
    Ok(())
}

/// Resolve an accent against the shared field color in the selected theme.
/// # Errors
/// Returns a missing or invalid field color.
pub fn accent_colors(dark: bool, accent: Accent) -> UiResult<([u8; 3], [u8; 3])> {
    let [dark_field, light_field] = contract::load()?
        .palette
        .get("field")
        .ok_or("Missing workspace field color.")?;
    let field = Accent::parse(if dark { dark_field } else { light_field })?;
    Ok(accent.presentation(field, dark))
}
