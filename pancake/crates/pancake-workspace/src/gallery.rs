//! The shared gallery stores just the current band of recent cards and the small sample catalog.

use serde::Deserialize;
use slint::{Image, Model as _, ModelRc, SharedString, VecModel};
use slint_interpreter::{ComponentInstance, Struct, Value};

use crate::presentation::{UiResult, text};

/// One named item. Its identity, unlike its position, survives scrolling.
#[derive(Debug, Deserialize)]
pub struct Entry {
    /// Opaque host key for reopening this entry.
    pub id: String,
    /// Display name.
    pub title: String,
    /// Kind or sample dimensions and download size.
    pub detail: String,
    /// Host-provided display path, if available.
    #[serde(default)]
    pub location: String,
    /// Workfile or folder, independent of the localized caption.
    #[serde(default)]
    pub project: bool,
}

/// Build placeholders before any disk or network reads complete.
fn rows(entries: Vec<Entry>) -> ModelRc<Value> {
    let items = entries
        .into_iter()
        .map(|entry| {
            Struct::from_iter([
                ("id".into(), SharedString::from(entry.id).into()),
                ("title".into(), SharedString::from(entry.title).into()),
                ("detail".into(), SharedString::from(entry.detail).into()),
                ("cover".into(), Image::default().into()),
                ("location".into(), SharedString::from(entry.location).into()),
                ("project".into(), entry.project.into()),
                ("condition".into(), SharedString::default().into()),
                ("explanation".into(), SharedString::default().into()),
                ("diagnostic".into(), SharedString::default().into()),
            ])
            .into()
        })
        .collect::<Vec<Value>>();
    ModelRc::new(VecModel::from(items))
}

/// Publish an ordered catalog, including the empty and offline states.
/// # Errors
/// Returns a missing workspace binding.
pub fn samples(window: &ComponentInstance, entries: Vec<Entry>, message: &str) -> UiResult {
    window.set_property("sample-options", rows(entries).into())?;
    text(window, "sample-catalog-status", message)?;
    window.set_property("sample-catalog-loading", false.into())?;
    Ok(())
}

/// Replace a bounded band, retaining covers that overlap the previous band.
/// # Errors
/// Returns a missing binding or out-of-range position.
pub fn recents(window: &ComponentInstance, start: usize, entries: Vec<Entry>) -> UiResult {
    let previous = window.get_property("recent-options")?;
    // Keep the focused Slint controls alive on filesystem and activation events.
    if let Value::Model(old) = &previous
        && old.row_count() == entries.len()
        && old.iter().zip(&entries).all(|(row, entry)| {
            matches!(row, Value::Struct(item)
                if matches!(item.get_field("id"), Some(Value::String(id)) if id == &entry.id)
                    && matches!(item.get_field("detail"), Some(Value::String(detail)) if detail == &entry.detail))
        })
    {
        window.set_property("recent-start", i32::try_from(start)?.into())?;
        return Ok(());
    }
    let next = rows(entries);
    if let Value::Model(old) = previous {
        for (index, item) in next.iter().enumerate() {
            if let Value::Struct(mut row) = item
                && let Some(id) = row.get_field("id")
                && let Some(cover) = old.iter().find_map(|value| match value {
                    Value::Struct(other) if other.get_field("id") == Some(id) => {
                        other.get_field("cover").cloned()
                    }
                    _ => None,
                })
            {
                row.set_field("cover".into(), cover);
                next.set_row_data(index, row.into());
            }
        }
    }
    window.set_property("recent-start", i32::try_from(start)?.into())?;
    window.set_property("recent-options", next.into())?;
    Ok(())
}

/// An old response must never paint a different card after the viewport changes.
/// # Errors
/// Returns a missing gallery binding.
pub fn cover(
    window: &ComponentInstance,
    model: &str,
    index: usize,
    id: &str,
    image: Image,
) -> UiResult {
    if let Value::Model(items) = window.get_property(model)?
        && let Some(Value::Struct(mut row)) = items.row_data(index)
        && matches!(row.get_field("id"), Some(Value::String(key)) if key == id)
    {
        row.set_field("cover".into(), image.into());
        items.set_row_data(index, row.into());
    }
    Ok(())
}

/// Update only the matching visible shortcut. A preview failure never blocks opening.
/// # Errors
/// Returns an invalid model binding.
pub fn state(
    window: &ComponentInstance,
    id: &str,
    condition: &str,
    explanation: &str,
    diagnostic: &str,
) -> UiResult {
    let Value::Model(items) = window.get_property("recent-options")? else {
        return Ok(());
    };
    for (index, value) in items.iter().enumerate() {
        if let Value::Struct(mut row) = value
            && matches!(row.get_field("id"), Some(Value::String(key)) if key == id)
        {
            for (key, value) in [
                ("condition", condition),
                ("explanation", explanation),
                ("diagnostic", diagnostic),
            ] {
                row.set_field(key.into(), SharedString::from(value).into());
            }
            items.set_row_data(index, row.into());
            break;
        }
    }
    Ok(())
}

/// Present a failed explicit request beside its card, including any technical cause.
/// # Errors
/// Returns an absent recovery binding.
pub fn failed(
    window: &ComponentInstance,
    id: &str,
    problem: crate::recovery::Problem,
    details: &str,
) -> UiResult {
    state(window, id, problem.label(), problem.message(), details)?;
    let alternative = match problem {
        crate::recovery::Problem::Subfolders => "brackets",
        crate::recovery::Problem::Exports => "files",
        _ => "",
    };
    text(window, "recent-alternative", alternative)?;
    text(window, "recent-message", problem.message())?;
    text(window, "recent-details", details)?;
    text(window, "recent-panel", id)
}
