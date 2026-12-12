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
