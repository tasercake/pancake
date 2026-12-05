//! Source membership, keyboard movement, and the bounded filmstrip working set.

use std::collections::BTreeSet;

#[cfg(target_family = "wasm")]
use wasm_bindgen::prelude::wasm_bindgen;

/// Number of ordinals at which the current thumbnail band advances.
pub const THUMBNAIL_GROUP: usize = 8;

/// Source selection independent of the displayed image and platform file identity.
#[cfg_attr(target_family = "wasm", wasm_bindgen)]
#[derive(Debug, Default)]
pub struct SourceSelection {
    /// Current catalog length.
    len: usize,
    /// Selected ordinals in processing order.
    indices: BTreeSet<usize>,
    /// Last non-range activation and whether it selected its frame.
    anchor: Option<(usize, bool)>,
    /// Membership before the current range gesture, restored as the range moves.
    range_base: Option<BTreeSet<usize>>,
}

#[cfg_attr(target_family = "wasm", wasm_bindgen)]
impl SourceSelection {
    /// Start with an empty catalog.
    #[cfg_attr(target_family = "wasm", wasm_bindgen(constructor))]
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Invalidate ordinals when the catalog changes.
    pub fn reset(&mut self, len: usize) {
        *self = Self {
            len,
            ..Self::default()
        };
    }

    /// Number of sources targeted by the sidebar's Remove action.
    #[must_use]
    pub fn count(&self) -> usize {
        self.indices.len()
    }

    /// Whether a row belongs to the current selection.
    #[must_use]
    pub fn contains(&self, index: usize) -> bool {
        self.indices.contains(&index)
    }

    /// Apply a pointer or keyboard activation to the shared membership.
    /// # Errors
    /// Rejects an ordinal outside the current catalog.
    pub fn activate(&mut self, index: usize, shift: bool, toggle: bool) -> Result<(), String> {
        if index >= self.len {
            return Err("Source no longer exists.".into());
        }
        if shift {
            self.indices = self.range(index, toggle);
        } else {
            let selected = if toggle {
                if self.indices.remove(&index) {
                    false
                } else {
                    self.indices.insert(index)
                }
            } else {
                self.indices = BTreeSet::from([index]);
                true
            };
            self.anchor = Some((index, selected));
            self.range_base = None;
        }
        Ok(())
    }

    /// Toggle all rows without changing the displayed image.
    pub fn toggle_all(&mut self) {
        self.indices = if self.indices.len() == self.len {
            BTreeSet::new()
        } else {
            (0..self.len).collect()
        };
        self.anchor = None;
        self.range_base = None;
    }
}

impl SourceSelection {
    /// Ordinals selected for an edit to the catalog.
    #[must_use]
    pub const fn indices(&self) -> &BTreeSet<usize> {
        &self.indices
    }

    /// Rebuild from the original anchor when a range extends, shrinks, or reverses.
    fn range(&mut self, index: usize, additive: bool) -> BTreeSet<usize> {
        let (anchor, selected) = *self.anchor.get_or_insert((index, true));
        let base = self.range_base.get_or_insert_with(|| self.indices.clone());
        let range = anchor.min(index)..=anchor.max(index);
        match (selected, additive) {
            (true, false) => range.collect(),
            (true, true) => base.iter().copied().chain(range).collect(),
            (false, _) => base
                .iter()
                .copied()
                .filter(|item| !range.contains(item))
                .collect(),
        }
    }
}

/// Move from the current source, using the first source when leaving a result.
#[cfg_attr(target_family = "wasm", wasm_bindgen)]
#[must_use]
pub fn source_step(index: i32, step: i32, count: usize) -> Option<usize> {
    let last = count.checked_sub(1)?;
    let next = usize::try_from(index.saturating_add(step)).unwrap_or(0);
    Some(next.min(last))
}

/// Prewarm the next and preceding source in capture order, when present.
#[cfg_attr(target_family = "wasm", wasm_bindgen)]
#[must_use]
pub fn neighboring_sources(index: usize, count: usize) -> Vec<usize> {
    [index.checked_add(1), index.checked_sub(1)]
        .into_iter()
        .flatten()
        .filter(|&neighbor| neighbor < count)
        .collect()
}

/// First thumbnail needed to reveal a working source with its recent neighbors.
#[cfg_attr(target_family = "wasm", wasm_bindgen)]
#[must_use]
#[expect(
    clippy::missing_const_for_fn,
    reason = "This signature is also exposed through wasm-bindgen"
)]
pub fn follow_start(frame: usize, visible: usize) -> usize {
    frame.saturating_sub(visible.saturating_sub(2))
}

/// Half-open thumbnail band around the visible filmstrip, coalesced by group.
#[must_use]
pub fn thumbnail_band(first: usize, count: usize, visible: usize) -> std::ops::Range<usize> {
    let start =
        (first.min(count.saturating_sub(1)) / THUMBNAIL_GROUP).saturating_mul(THUMBNAIL_GROUP);
    let length = visible.saturating_add(THUMBNAIL_GROUP).clamp(24, 96);
    start..start.saturating_add(length).min(count)
}

/// Return only the endpoints for the browser's thumbnail working set.
#[cfg(target_family = "wasm")]
#[wasm_bindgen(js_name = thumbnail_band)]
#[must_use]
pub fn thumbnail_band_web(first: usize, count: usize, visible: usize) -> Vec<usize> {
    let band = thumbnail_band(first, count, visible);
    vec![band.start, band.end]
}
