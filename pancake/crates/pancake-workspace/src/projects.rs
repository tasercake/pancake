//! Shared project-tab, queue, and stack recipe presentation.

use pancake::config::{AlignmentReference, JobSettings};
use pancake::project::{Batch, Phase};
use slint::{ModelRc, SharedString, VecModel};
use slint_interpreter::{ComponentInstance, Struct, Value};

use crate::{
    contract,
    presentation::{UiResult, settings, text, value},
};

/// Draw the selected project and the persistent state of each batch submission.
/// # Errors
/// Returns an invalid stored entry or failed Slint binding.
pub fn show(window: &ComponentInstance, batch: &Batch, running: bool) -> UiResult {
    let tabs = batch
        .tabs()
        .iter()
        .map(|tab| {
            Ok(row([
                ("id", i32::try_from(tab.id)?.into()),
                (
                    "title",
                    SharedString::from(tab.document.name.as_str()).into(),
                ),
                ("selected", (batch.active() == Some(tab.id)).into()),
            ]))
        })
        .collect::<UiResult<Vec<_>>>()?;
    let jobs = batch
        .jobs()
        .iter()
        .map(|job| {
            let tab = batch.tab(job.project)?;
            let status = match &job.phase {
                Phase::Waiting => "Waiting",
                Phase::Running => "Stacking",
                Phase::Complete => "Ready to review",
                Phase::Failed(message) => message,
            };
            Ok(row([
                ("id", i32::try_from(job.project)?.into()),
                (
                    "title",
                    SharedString::from(tab.document.name.as_str()).into(),
                ),
                ("status", SharedString::from(status).into()),
                ("retry", matches!(job.phase, Phase::Failed(_)).into()),
                ("removable", (job.phase != Phase::Running).into()),
            ]))
        })
        .collect::<UiResult<Vec<_>>>()?;
    let active = batch.active().and_then(|id| batch.tab(id).ok());
    let selected = batch
        .tabs()
        .iter()
        .position(|tab| Some(tab.id) == batch.active())
        .map(i32::try_from)
        .transpose()?
        .unwrap_or(-1_i32);
    window.set_property(
        "project-has-recipe",
        active
            .is_some_and(|tab| !tab.document.recipe.frames.is_empty())
            .into(),
    )?;
    let variants = active
        .into_iter()
        .flat_map(|tab| tab.document.variants.iter())
        .map(|variant| SharedString::from(variant.name.as_str()))
        .collect::<Vec<_>>();
    let waiting = batch
        .jobs()
        .iter()
        .filter(|job| job.phase == Phase::Waiting)
        .count();
    window.set_property("project-tabs", ModelRc::new(VecModel::from(tabs)).into())?;
    window.set_property("selected-project-tab", selected.into())?;
    window.set_property("queue-jobs", ModelRc::new(VecModel::from(jobs)).into())?;
    window.set_property(
        "project-variants",
        ModelRc::new(VecModel::from(variants)).into(),
    )?;
    window.set_property("queue-waiting", i32::try_from(waiting)?.into())?;
    window.set_property("queue-running", running.into())?;
    window.set_property("projects-enabled", true.into())?;
    Ok(())
}

/// Take editable controls from the inspector while retaining advanced parameters
/// that are present in the saved recipe but have no graphical controls.
/// # Errors
/// Returns an invalid inspector field.
pub fn capture(window: &ComponentInstance, previous: JobSettings) -> UiResult<JobSettings> {
    let editable = settings(window, previous.device)?;
    let settings = JobSettings {
        method: editable.method,
        alignment: editable.alignment,
        alignment_reference: editable.alignment_reference,
        alignment_region: editable.alignment_region,
        max_precision: editable.max_precision,
        kernel_size: editable.kernel_size,
        pyramid_levels: editable.pyramid_levels,
        slab_size: editable.slab_size,
        slab_overlap: editable.slab_overlap,
        auto_crop: editable.auto_crop,
        ..previous
    };
    settings.validate()?;
    Ok(settings)
}

/// Restore visible numerical controls from the exact recipe.
/// # Errors
/// Returns an unknown contract setting or invalid Slint binding.
pub fn restore(window: &ComponentInstance, recipe: JobSettings) -> UiResult {
    let contract = contract::load()?;
    let method = contract
        .methods
        .iter()
        .position(|choice| choice.id.parse() == Ok(recipe.method))
        .ok_or("Unknown stack method in the project.")?;
    let alignment = contract
        .alignments
        .iter()
        .position(|choice| choice.id.parse() == Ok(recipe.alignment))
        .ok_or("Unknown alignment mode in the project.")?;
    window.set_property("method-index", i32::try_from(method)?.into())?;
    window.set_property("alignment-index", i32::try_from(alignment)?.into())?;
    window.set_property("crop-enabled", recipe.auto_crop.into())?;
    window.set_property("alignment-precision", recipe.max_precision.into())?;
    window.set_property("slab-enabled", (recipe.slab_size > 0).into())?;
    for (property, number) in [
        ("kernel-size", recipe.kernel_size),
        ("pyramid-levels", recipe.pyramid_levels),
        ("slab-size", recipe.slab_size.max(2)),
        ("slab-overlap", recipe.slab_overlap),
    ] {
        text(window, property, &number.to_string())?;
    }
    let reference = if recipe.alignment_reference == AlignmentReference::First {
        String::new()
    } else {
        recipe.alignment_reference.to_string()
    };
    text(window, "alignment-reference", &reference)?;
    let region = recipe
        .alignment_region
        .map_or_else(String::new, |[left, top, right, bottom]| {
            format!("{left},{top},{right},{bottom}")
        });
    text(window, "alignment-region", &region)
}

/// Whether closing this tab would remove an unfinished submission.
#[must_use]
pub fn is_queued(batch: &Batch, id: u32) -> bool {
    batch.jobs().iter().any(|entry| {
        entry.project == id && matches!(entry.phase, Phase::Waiting | Phase::Failed(_))
    })
}

/// Interpret an active project control without dropping its stable identity.
/// # Errors
/// Returns an invalid action payload.
pub fn command(args: &[Value]) -> UiResult<(SharedString, u32)> {
    let [action, id] = args else {
        return Err("Invalid project command.".into());
    };
    let action = SharedString::try_from(action.clone()).map_err(|_| "Invalid project command.")?;
    let id = i32::try_from(id.clone()).map_err(|_| "Invalid project identity.")?;
    Ok((action, u32::try_from(id)?))
}

/// Modal platform operations and active render/edit jobs own the current view.
/// # Errors
/// Returns an invalid busy-state binding.
pub fn can_switch(window: &ComponentInstance) -> UiResult<bool> {
    Ok(!value::<bool>(window, "running")?
        && !value::<bool>(window, "retouch-busy")?
        && !value::<bool>(window, "delivery-visible")?
        && !value::<bool>(window, "host-busy")?
        && value::<SharedString>(window, "prompt")?.is_empty())
}

/// Convert each stable row to the shared Slint input struct.
fn row<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::Struct(Struct::from_iter(
        fields
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value)),
    ))
}
