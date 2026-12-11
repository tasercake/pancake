//! Shared project-tab, queue, and stack recipe presentation.

use std::{
    collections::{BTreeMap, VecDeque},
    path::Path,
};

use pancake::config::JobSettings;
use pancake::project::{Batch, Recipe};
use slint::{ModelRc, SharedString, VecModel};
use slint_interpreter::{ComponentInstance, Struct, Value};

use crate::{
    contract,
    presentation::{UiResult, text, value},
};

mod batch;
pub use batch::{BatchView, begin_progress, show_progress};

/// Upper bound on the saved drafts retained for undo in one open project.
const MAX_RESTORE_HISTORY: usize = 32;

/// Stack recipes replaced by confirmed restores, kept independently for each project.
#[derive(Debug, Default)]
pub struct RestoreHistory(BTreeMap<u32, VecDeque<Recipe>>);

impl RestoreHistory {
    /// Record the replaced draft if the restore changed it.
    pub fn record(&mut self, project: u32, previous: Recipe, restored: &Recipe) {
        if previous != *restored {
            let history = self.0.entry(project).or_default();
            if history.len() == MAX_RESTORE_HISTORY {
                let _oldest = history.pop_front();
            }
            history.push_back(previous);
        }
    }

    /// Inspect the draft that an undo would restore before committing the change.
    #[must_use]
    pub fn previous(&self, project: u32) -> Option<&Recipe> {
        self.0.get(&project)?.back()
    }

    /// Consume the undo entry once its draft has been restored.
    pub fn undo(&mut self, project: u32) {
        if let Some(history) = self.0.get_mut(&project) {
            let _used = history.pop_back();
        }
    }

    /// Return whether a live file handle is still needed by an undo entry.
    #[must_use]
    pub fn references(&self, project: u32, path: &Path) -> bool {
        self.0
            .get(&project)
            .into_iter()
            .flatten()
            .any(|draft| draft.frames.iter().any(|capture| capture.path == path))
    }

    /// Release the history of a project that has left the workspace.
    pub fn discard(&mut self, project: u32) {
        let _forgotten = self.0.remove(&project);
    }
}

/// Invalid text stays editable when the photographer visits another project.
#[derive(Debug, Default)]
pub struct SettingsDrafts(BTreeMap<u32, Vec<(&'static str, Value)>>);

impl SettingsDrafts {
    /// Use validated settings for the durable recipe while preserving unfinished input.
    ///
    /// # Errors
    /// Returns a missing workspace binding or a validation failure.
    pub fn capture(
        &mut self,
        window: &ComponentInstance,
        project: u32,
        base: JobSettings,
    ) -> UiResult<JobSettings> {
        if value::<bool>(window, "stack-settings-valid")? {
            let _previous = self.0.remove(&project);
            return crate::presentation::settings(window, base);
        }
        let fields = [
            "method-index",
            "alignment-enabled",
            "crop-enabled",
            "unaligned-crop-enabled",
            "slab-enabled",
            "kernel-size",
            "pyramid-levels",
            "slab-size",
            "slab-overlap",
        ];
        let draft = fields
            .into_iter()
            .map(|name| Ok((name, window.get_property(name)?)))
            .collect::<UiResult<Vec<_>>>()?;
        let _previous = self.0.insert(project, draft);
        Ok(base)
    }

    /// Restore the working text after installing the project's durable settings.
    ///
    /// # Errors
    /// Returns a missing workspace binding.
    pub fn restore(&self, window: &ComponentInstance, project: u32) -> UiResult {
        if let Some(draft) = self.0.get(&project) {
            for (name, input) in draft {
                window.set_property(name, input.clone())?;
            }
            window.set_property("advanced-visible", true.into())?;
        }
        Ok(())
    }

    /// Forget a closed project's unfinished form.
    pub fn discard(&mut self, project: u32) {
        let _discarded = self.0.remove(&project);
    }
}

/// Report a bad editable field before an operation that depends on the current settings.
///
/// # Errors
/// Returns an unfinished form or an invalid workspace binding.
pub fn require_valid_settings(window: &ComponentInstance) -> UiResult {
    if value::<bool>(window, "stack-settings-valid")? {
        Ok(())
    } else {
        Err("Review the highlighted stack settings first.".into())
    }
}

/// Draw the selected project and the persistent state of each batch submission.
/// # Errors
/// Returns an invalid stored entry or failed Slint binding.
pub fn show(window: &ComponentInstance, batch: &Batch, inspector: &BatchView) -> UiResult {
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
    window.set_property("project-tabs", ModelRc::new(VecModel::from(tabs)).into())?;
    window.set_property("selected-project-tab", selected.into())?;
    window.set_property("projects-enabled", true.into())?;
    inspector.show(window, batch)
}

/// Publish every saved variant, with an image ordinal only when its pixels are available.
/// # Errors
/// Returns an unrepresentable image ordinal or a failed Slint binding.
pub fn show_results(
    window: &ComponentInstance,
    batch: &Batch,
    retained: impl Iterator<Item = (usize, usize)>,
    history: &RestoreHistory,
) -> UiResult {
    let images: BTreeMap<_, _> = retained.collect();
    let active = batch.active().and_then(|id| batch.tab(id).ok());
    let rows = active
        .into_iter()
        .flat_map(|tab| &tab.document.variants)
        .enumerate()
        .map(|(index, variant)| {
            let image = images
                .get(&index)
                .copied()
                .map(i32::try_from)
                .transpose()?
                .unwrap_or(-1_i32);
            Ok(row([
                ("name", SharedString::from(variant.name.as_str()).into()),
                (
                    "settings",
                    SharedString::from(describe(&variant.recipe)?).into(),
                ),
                ("image", image.into()),
                ("can-rebuild", variant.frozen_geometry().is_ok().into()),
            ]))
        })
        .collect::<UiResult<Vec<_>>>()?;
    window.set_property("project-results", ModelRc::new(VecModel::from(rows)).into())?;
    window.set_property(
        "stack-undo-available",
        batch
            .active()
            .is_some_and(|id| history.previous(id).is_some())
            .into(),
    )?;
    Ok(())
}

/// Describe what the saved render used without changing the editable bracket.
/// # Errors
/// Returns an invalid processing method or workspace contract.
fn describe(recipe: &Recipe) -> UiResult<String> {
    use pancake::config::{AlignmentMode, Method};
    let settings = recipe.settings;
    let method = &contract::load()?.method(settings.method)?.label;
    let included = recipe.included_paths().count();
    let excluded = recipe.frames.len().saturating_sub(included);
    let framing = if settings.auto_crop {
        "Trim to shared area"
    } else {
        "Full frame"
    };
    let alignment = match settings.alignment {
        AlignmentMode::Auto => "Automatic alignment",
        AlignmentMode::Off => "Alignment off",
    };
    let method_settings = match settings.method {
        Method::Parfait => format!("Kernel size {}", settings.kernel_size),
        Method::ExposureFusion => format!("Pyramid levels {}", settings.pyramid_levels),
    };
    let slabs = if settings.slab_size > 0 {
        format!(
            " · {} frames per slab, {} overlap",
            settings.slab_size, settings.slab_overlap
        )
    } else {
        " · Slabs off".to_owned()
    };
    let first_source = recipe
        .included_paths()
        .next()
        .and_then(|path| path.file_name())
        .map_or_else(|| "Unavailable".into(), std::ffi::OsStr::to_string_lossy);
    Ok(format!(
        "{method} · {included} frames ({excluded} excluded)\n{alignment} · {framing}\n{method_settings}{slabs}\nFirst source: {first_source}"
    ))
}

/// Restore the inspector controls from the exact recipe.
/// # Errors
/// Returns an unknown contract setting or invalid Slint binding.
pub fn restore(window: &ComponentInstance, recipe: JobSettings) -> UiResult {
    let contract = contract::load()?;
    let method = contract
        .methods
        .iter()
        .position(|choice| choice.id.parse() == Ok(recipe.method))
        .ok_or("Unknown stack method in the project.")?;
    window.set_property("method-index", i32::try_from(method)?.into())?;
    crate::presentation::apply_alignment(window, recipe)?;
    window.set_property("slab-enabled", (recipe.slab_size > 0).into())?;
    for (property, number) in [
        ("kernel-size", recipe.kernel_size),
        ("pyramid-levels", recipe.pyramid_levels),
        ("slab-size", recipe.slab_size.max(2)),
        ("slab-overlap", recipe.slab_overlap),
    ] {
        text(window, property, &number.to_string())?;
    }
    Ok(())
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

/// Move a surviving row's ordinal after a result is removed.
#[must_use]
pub fn result_after_delete(index: usize, deleted: usize) -> Option<usize> {
    match index.cmp(&deleted) {
        std::cmp::Ordering::Less => Some(index),
        std::cmp::Ordering::Equal => None,
        std::cmp::Ordering::Greater => index.checked_sub(1),
    }
}

/// Retain the viewed result or choose the nearest result if it was deleted.
#[must_use]
pub fn selection_after_delete(index: usize, deleted: usize, remaining: usize) -> Option<usize> {
    result_after_delete(index, deleted)
        .or_else(|| remaining.checked_sub(1).map(|last| index.min(last)))
}

/// Convert each stable row to the shared Slint input struct.
fn row<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::Struct(Struct::from_iter(
        fields
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value)),
    ))
}
