//! Full-canvas display pixels published at confirmed blend boundaries.

use crate::registration::Bounds;

use super::JobSnapshot;

/// Small, transient composite belonging to one accepted job.
#[derive(Debug)]
pub struct LivePreview {
    /// Source count and optional slab represented in these pixels.
    pub snapshot: JobSnapshot,
    /// Registration extent in original pixel coordinates.
    pub canvas: Bounds,
    /// Width and height of the bounded raster.
    pub size: [usize; 2],
    /// Packed display codes. Never used for the finished result.
    pub pixels: Vec<[u8; 4]>,
}

impl LivePreview {
    /// Name the exact blend boundary shown in the raster.
    #[must_use]
    pub fn caption(&self) -> String {
        if let Some([group, total]) = self.snapshot.activity.slab {
            format!("Preview through group {group} of {total}")
        } else {
            format!("Preview through frame {}", self.snapshot.completed)
        }
    }
}
