//! Source membership, keyboard movement, and the bounded filmstrip working set.

use std::collections::BTreeSet;

/// Number of ordinals at which the current thumbnail band advances.
pub const THUMBNAIL_GROUP: usize = 8;

/// Source selection independent of the displayed image and platform file identity.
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

impl SourceSelection {
    /// Start with an empty catalog.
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

    /// Select the same sources after their processing ordinals change.
    /// # Errors
    /// Returns an ordinal outside the current catalog.
    pub fn replace(&mut self, indices: BTreeSet<usize>) -> Result<(), String> {
        if indices.last().is_some_and(|&index| index >= self.len) {
            return Err("The source selection changed.".into());
        }
        self.indices = indices;
        self.anchor = None;
        self.range_base = None;
        Ok(())
    }

    /// The selected group can move toward the first processing position.
    #[must_use]
    pub fn can_move_earlier(&self) -> bool {
        self.indices.iter().copied().ne(0..self.indices.len())
    }

    /// The selected group can move toward the last processing position.
    #[must_use]
    pub fn can_move_later(&self) -> bool {
        self.indices
            .iter()
            .copied()
            .ne(self.len.saturating_sub(self.indices.len())..self.len)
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

/// Move selected sources and return the new focus and selection ordinals.
///
/// An adjacent move crosses one unselected source. Moves to either end keep
/// selected and unselected sources in their relative orders.
/// # Errors
/// Returns an unknown action or stale source ordinal without changing the catalog.
pub fn move_sources<T>(
    sources: &mut Vec<T>,
    action: &str,
    focused: usize,
    selected: &BTreeSet<usize>,
) -> Result<(usize, BTreeSet<usize>), String> {
    if focused >= sources.len() || selected.last().is_some_and(|&index| index >= sources.len()) {
        return Err("The source selection changed.".into());
    }
    if !matches!(action, "earlier" | "later" | "first" | "last" | "reverse") {
        return Err("Unknown source order command.".into());
    }
    let mut rows: Vec<_> = sources.drain(..).enumerate().collect();
    match action {
        "reverse" => rows.reverse(),
        "first" | "last" => {
            rows.sort_by_key(|(index, _)| selected.contains(index) == (action == "last"));
        }
        _ => {
            let earlier = action == "earlier";
            for offset in 1..rows.len() {
                let boundary = if earlier {
                    offset
                } else {
                    rows.len().saturating_sub(offset)
                };
                let before = boundary.saturating_sub(1);
                let left = rows
                    .get(before)
                    .is_some_and(|(index, _)| selected.contains(index));
                let right = rows
                    .get(boundary)
                    .is_some_and(|(index, _)| selected.contains(index));
                if left != right && right == earlier {
                    rows.swap(before, boundary);
                }
            }
        }
    }
    let mut new_focus = focused;
    let mut new_selection = BTreeSet::new();
    for (destination, (origin, source)) in rows.into_iter().enumerate() {
        if origin == focused {
            new_focus = destination;
        }
        if selected.contains(&origin) {
            let _inserted = new_selection.insert(destination);
        }
        sources.push(source);
    }
    Ok((new_focus, new_selection))
}

/// Move from the current source, using the first source when leaving a result.
#[must_use]
pub fn source_step(index: i32, step: i32, count: usize) -> Option<usize> {
    let last = count.checked_sub(1)?;
    let next = usize::try_from(index.saturating_add(step)).unwrap_or(0);
    Some(next.min(last))
}

/// Prewarm the next and preceding source in capture order, when present.
#[must_use]
pub fn neighboring_sources(index: usize, count: usize) -> Vec<usize> {
    [index.checked_add(1), index.checked_sub(1)]
        .into_iter()
        .flatten()
        .filter(|&neighbor| neighbor < count)
        .collect()
}

/// First thumbnail needed to reveal a working source with its recent neighbors.
#[must_use]
pub const fn follow_start(frame: usize, visible: usize) -> usize {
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
