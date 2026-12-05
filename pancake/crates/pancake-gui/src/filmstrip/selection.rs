//! Source membership and the anchor for modifier selections.

use std::collections::BTreeSet;
use std::error::Error;
use std::fmt;
use std::rc::Rc;

use slint::{Model as _, ModelRc, VecModel};
use slint_interpreter::ComponentInstance;

/// The selection change associated with a source activation.
#[derive(Clone, Copy, Debug)]
pub enum SelectionMode {
    /// Replace the selection with the clicked frame.
    Single,
    /// Toggle just the clicked frame.
    Toggle,
    /// Select or deselect an inclusive range from the last non-range click.
    Range {
        /// Retain a disjoint selection outside the range.
        additive: bool,
    },
}

/// Shared membership for the strip and source list, independent of the viewer.
pub struct Selection {
    /// Stable rows update only when their membership changes.
    model: Rc<VecModel<bool>>,
    /// Selected source ordinals in processing order.
    indices: BTreeSet<usize>,
    /// Last non-range click and whether it selected its frame.
    anchor: Option<(usize, bool)>,
    /// Selection before the first Shift click, restored as the range moves.
    range_base: Option<BTreeSet<usize>>,
}

impl fmt::Debug for Selection {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Selection")
            .field("indices", &self.indices)
            .field("anchor", &self.anchor)
            .finish_non_exhaustive()
    }
}

impl Selection {
    /// Attach the shared membership model.
    /// # Errors
    /// Returns a workspace binding error.
    pub fn new(window: &ComponentInstance) -> Result<Self, Box<dyn Error>> {
        let model = Rc::new(VecModel::default());
        window.set_property("selected-frames", ModelRc::from(Rc::clone(&model)).into())?;
        Ok(Self {
            model,
            indices: BTreeSet::new(),
            anchor: None,
            range_base: None,
        })
    }

    /// Clear ordinal state when the source list changes.
    /// # Errors
    /// Returns a workspace binding error.
    pub fn reset(&mut self, window: &ComponentInstance, len: usize) -> Result<(), Box<dyn Error>> {
        self.anchor = None;
        self.range_base = None;
        self.indices.clear();
        self.model.set_vec(vec![false; len]);
        window.set_property("selection-count", 0_i32.into())?;
        Ok(())
    }

    /// Source ordinals targeted by the sidebar's Remove action.
    #[must_use]
    pub const fn indices(&self) -> &BTreeSet<usize> {
        &self.indices
    }

    /// Apply one click or keyboard activation to the source membership.
    /// # Errors
    /// Returns a stale ordinal or workspace binding error.
    pub fn activate(
        &mut self,
        window: &ComponentInstance,
        index: usize,
        mode: SelectionMode,
    ) -> Result<(), Box<dyn Error>> {
        if index >= self.model.row_count() {
            return Err("Source no longer exists.".into());
        }
        let next = match mode {
            SelectionMode::Single => {
                self.anchor = Some((index, true));
                self.range_base = None;
                BTreeSet::from([index])
            }
            SelectionMode::Toggle => {
                let mut next = self.indices.clone();
                let selected = !next.remove(&index);
                if selected {
                    let _inserted = next.insert(index);
                }
                self.anchor = Some((index, selected));
                self.range_base = None;
                next
            }
            SelectionMode::Range { additive } => self.range(index, additive),
        };
        self.publish(window, next)
    }

    /// Recalculate the block from its anchor, including when it shrinks or reverses.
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

    /// Toggle all rows without changing the displayed image.
    /// # Errors
    /// Returns a selection count or workspace binding error.
    pub fn toggle_all(&mut self, window: &ComponentInstance) -> Result<(), Box<dyn Error>> {
        let count = self.model.row_count();
        let next = if self.indices.len() == count {
            BTreeSet::new()
        } else {
            (0..count).collect()
        };
        self.anchor = None;
        self.range_base = None;
        self.publish(window, next)
    }

    /// Notify only tiles whose membership changed.
    /// # Errors
    /// Returns a selection count or workspace binding error.
    fn publish(
        &mut self,
        window: &ComponentInstance,
        next: BTreeSet<usize>,
    ) -> Result<(), Box<dyn Error>> {
        for &index in self.indices.symmetric_difference(&next) {
            self.model.set_row_data(index, next.contains(&index));
        }
        window.set_property("selection-count", i32::try_from(next.len())?.into())?;
        self.indices = next;
        Ok(())
    }
}
