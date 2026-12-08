//! Evidence that lets photographers verify registration before or after fusion.

use crate::preview::Raster;
use crate::registration::AlignmentIssue;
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
    /// Zero-based original used as the reference for this fit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<usize>,
    /// Observed reason why original placement was used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<AlignmentIssue>,
}

/// Evidence and geometry for a bracket's alignment review.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct StackReview {
    /// First frame's width and height.
    pub canvas: [usize; 2],
    /// Common rectangle valid in all readable frames, in canvas coordinates.
    pub crop: Option<[usize; 4]>,
    /// One entry per submitted capture.
    pub frames: Vec<FrameReview>,
    /// Auto-crop retained the full frame because the sources lack common coverage.
    #[serde(default)]
    pub crop_limited: bool,
}

impl StackReview {
    /// Encode the review for the CLI and browser worker.
    /// # Errors
    /// Returns a serialization failure.
    pub fn json(&self) -> Result<String, String> {
        serde_json::to_string(self).map_err(|error| error.to_string())
    }

    /// Describe sources that need attention before delivery.
    #[must_use]
    pub fn warnings(&self) -> Vec<String> {
        self.named_warnings(|_| None)
    }

    /// Produce actionable fallbacks with the result's immutable source names.
    pub(super) fn named_warnings(&self, name: impl Fn(usize) -> Option<String>) -> Vec<String> {
        let mut warnings = Vec::new();
        for (index, frame) in self.frames.iter().enumerate() {
            let ordinal = index.saturating_add(1);
            let title = name(index).map_or_else(
                || format!("Frame {ordinal}"),
                |name| format!("Frame {ordinal} · {name}"),
            );
            if let Some(error) = &frame.error {
                warnings.push(format!("{title} could not be read. {error}"));
            } else if let Some(issue) = frame.fallback_issue() {
                let reference = frame.reference.map_or_else(String::new, |index| {
                    format!(" Reference frame {}.", index.saturating_add(1))
                });
                warnings.push(format!(
                    "{title}. {} Used at its original position.{reference} {}",
                    issue.description(),
                    issue.advice()
                ));
            } else if frame.size != self.canvas {
                warnings.push(format!(
                    "{title} has different dimensions from the reference canvas."
                ));
            }
        }
        if self.crop_limited {
            warnings.push(
                "A usable common crop could not be found. The stack kept its full canvas."
                    .to_owned(),
            );
        }
        warnings
    }
}

impl FrameReview {
    /// A rejected alignment, including evidence written before reason codes existed.
    #[must_use]
    pub const fn fallback_issue(&self) -> Option<AlignmentIssue> {
        if matches!(self.status, RegistrationStatus::Uncertain) {
            Some(match self.issue {
                Some(issue) => issue,
                None => AlignmentIssue::WeakMatch,
            })
        } else {
            None
        }
    }
}
