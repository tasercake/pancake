//! Evidence that lets photographers verify registration before or after fusion.

use crate::preview::Raster;
use serde::{Deserialize, Serialize};

/// Registered and unregistered display samples on the same canvas.
#[derive(Debug)]
pub struct AlignmentPreview {
    /// Zero-based source ordinal.
    pub frame: usize,
    /// Image with only dimension normalization.
    pub before: Raster,
    /// Image with the estimated registration applied.
    pub aligned: Raster,
}

/// What the estimator could determine about a frame's pose.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RegistrationStatus {
    /// Alignment was disabled for this frame.
    Off,
    /// This frame was the fixed registration anchor.
    Reference,
    /// The measured structure already matches without moving the frame.
    Stationary,
    /// Registration measured and applied a non-identity transform.
    Aligned,
    /// The matching evidence was insufficient to choose a reliable transform.
    Uncertain,
    /// The codec could not read this frame during review.
    Unreadable,
}

/// Registration and source health information in processing order.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct FrameReview {
    /// Readable input dimensions in oriented pixels.
    pub size: [usize; 2],
    /// What registration could establish.
    pub status: RegistrationStatus,
    /// Registration evidence for a measured transform, in the range 0–1.
    pub confidence: f32,
    /// Full-canvas pixel centers mapped to the upright source.
    pub transform: [[f32; 3]; 2],
    /// Decoder or profile error, when the input could not be admitted.
    pub error: Option<String>,
}

/// Evidence and geometry for a bracket's alignment review.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct StackReview {
    /// First frame's width and height.
    pub canvas: [usize; 2],
    /// Symmetric rectangle valid in all readable frames, in canvas coordinates.
    pub crop: Option<[usize; 4]>,
    /// One entry per submitted capture.
    pub frames: Vec<FrameReview>,
}

impl StackReview {
    /// Encode the review for the CLI and browser worker.
    /// # Errors
    /// Returns a serialization failure.
    pub fn json(&self) -> Result<String, String> {
        serde_json::to_string(self).map_err(|error| error.to_string())
    }

    /// Describe sources that should be checked before unattended delivery.
    #[must_use]
    pub fn warnings(&self) -> Vec<String> {
        self.frames.iter().enumerate().filter_map(|(index, frame)| {
            let index = index.saturating_add(1);
            if let Some(error) = &frame.error {
                return Some(format!("Frame {index}: {error}"));
            }
            if frame.status == RegistrationStatus::Uncertain {
                Some(format!("Frame {index}: alignment could not be verified. Review or exclude this frame."))
            } else if frame.size != self.canvas {
                Some(format!("Frame {index}: source dimensions differ from the first frame."))
            } else {
                None
            }
        }).collect()
    }
}
