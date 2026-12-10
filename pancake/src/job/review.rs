//! Evidence that lets photographers verify a bracket before or after fusion.

use crate::preview::Raster;
use crate::registration::AlignmentIssue;
use serde::{Deserialize, Serialize};

use super::QualityReport;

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
    /// A user chose the frame's final displacement.
    Corrected,
    /// The matching evidence was insufficient to choose a reliable transform.
    Uncertain,
    /// A failed fit used the placement of a recently verified source in Auto.
    Provisional,
    /// The codec could not read this frame during review.
    Unreadable,
}

impl RegistrationStatus {
    /// Describe the geometry used after a rejected alignment fit.
    #[must_use]
    pub const fn fallback_placement(self) -> &'static str {
        if matches!(self, Self::Provisional) {
            "Used a nearby frame's verified placement."
        } else {
            "Used at its original position."
        }
    }
}

/// Registration and source health information in processing order.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct FrameReview {
    /// Readable input dimensions in oriented pixels.
    pub size: [usize; 2],
    /// What registration could establish.
    pub status: RegistrationStatus,
    /// Registration evidence for a measured transform, in the range 0–1.
    pub confidence: f32,
    /// Full-canvas pixel centers mapped to the upright source.
    pub transform: [[f32; 3]; 2],
    /// Applied homogeneous matrix when the affine compatibility rows are insufficient.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projective_transform: Option<[[f32; 3]; 3]>,
    /// Decoder or profile error, when the input could not be admitted.
    pub error: Option<String>,
    /// Zero-based original used as the reference for this fit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<usize>,
    /// Observed reason why a fallback placement was used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<AlignmentIssue>,
    /// Supported centers when this source covers only part of the full canvas.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub covered_pixels: Option<usize>,
}

/// Evidence and geometry for a bracket's alignment review.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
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
    /// Size estimates based on the decoded capture geometry and requested method.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resources: Option<MemoryEstimate>,
    /// Advisory sharpness, contribution and outlier evidence for this exact bracket.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality: Option<QualityReport>,
}

/// Core memory estimates available before the stack is blended.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct MemoryEstimate {
    /// Bytes of one full-resolution RGB float frame or uncropped render.
    pub full_resolution_bytes: usize,
    /// Minimum working bytes for one fusion accumulator without diagnostics.
    pub fusion_bytes: usize,
    /// Full bracket working budget, including simultaneous fusion and registration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minimum_working_bytes: Option<u64>,
}

impl MemoryEstimate {
    /// Estimate from the same dimensions and method parameters used by the accumulator.
    /// # Errors
    /// Returns an unsupported image or invalid parameter.
    pub fn for_stack(
        dimensions: [usize; 2],
        count: usize,
        settings: crate::config::JobSettings,
    ) -> Result<Self, String> {
        use crate::config::Method;
        use crate::fusion::{ParfaitAccumulator, automatic_parameters, exposure};
        let [width, height] = dimensions;
        let area = crate::image_io::checked_pixel_count(width, height)?;
        let (window, levels) = if settings.auto {
            let automatic = automatic_parameters(width, height, count)?;
            (
                u16::try_from(automatic.kernel_size),
                Ok(automatic.pyramid_levels),
            )
        } else {
            (
                u16::try_from(settings.kernel_size),
                usize::try_from(settings.pyramid_levels),
            )
        };
        let fusion_bytes = match settings.method {
            Method::Parfait => {
                ParfaitAccumulator::minimum_bytes(area, window.map_err(|error| error.to_string())?)
            }
            Method::ExposureFusion => {
                exposure::minimum_bytes(dimensions, levels.map_err(|error| error.to_string())?)?
            }
        };
        let full_resolution_bytes = area.saturating_mul(size_of::<[f32; 3]>());
        Ok(Self {
            full_resolution_bytes,
            fusion_bytes,
            minimum_working_bytes: Some(super::capacity::minimum_working_bytes(
                dimensions,
                count,
                settings,
                full_resolution_bytes,
                fusion_bytes,
                false,
            )?),
        })
    }
}

impl StackReview {
    /// Count affected frames once, separately from any bracket-level crop warning.
    #[must_use]
    pub fn frame_warning_count(&self) -> usize {
        self.frames
            .iter()
            .filter(|frame| frame.needs_attention(self.canvas))
            .count()
    }

    /// Encode the review for the CLI and browser worker.
    /// # Errors
    /// Returns a serialization failure.
    pub fn json(&self) -> Result<String, String> {
        serde_json::to_string(self).map_err(|error| error.to_string())
    }

    /// Describe alignment and coverage warnings for the result.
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
                let coverage = frame
                    .coverage_note(self.canvas)
                    .map_or_else(String::new, |note| format!(" {note}"));
                warnings.push(format!(
                    "{title}. {} {}{reference}{coverage} {}",
                    issue.description(),
                    frame.status.fallback_placement(),
                    issue.advice()
                ));
            } else if frame.covered_pixels == Some(0) {
                warnings.push(format!(
                    "{title} has no usable coverage on the full canvas."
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
    /// Restore the exact source map used to sample this frame.
    /// # Errors
    /// Returns invalid stored geometry.
    pub fn source_mapping(&self) -> Result<crate::registration::Transform, String> {
        crate::registration::Transform::restore(self.transform, self.projective_transform)
    }

    /// Describe partial coverage against the original canvas before any result crop.
    #[must_use]
    pub fn coverage_note(&self, [width, height]: [usize; 2]) -> Option<String> {
        let covered = u64::try_from(self.covered_pixels?).ok()?;
        let area = u64::try_from(width.checked_mul(height)?).ok()?;
        if covered >= area {
            return None;
        }
        if covered == 0 {
            return Some("No usable coverage on the full canvas.".to_owned());
        }
        let tenths = covered.saturating_mul(1_000).checked_div(area)?;
        if tenths == 0 {
            Some("Covers less than 0.1% of the full canvas.".to_owned())
        } else {
            Some(format!(
                "Covers {}.{}% of the full canvas.",
                tenths / 10,
                tenths % 10
            ))
        }
    }

    /// Whether this original has a read error, fallback, different size, or limited coverage.
    #[must_use]
    pub fn needs_attention(&self, canvas: [usize; 2]) -> bool {
        let [width, height] = canvas;
        self.error.is_some()
            || self.fallback_issue().is_some()
            || self.size != canvas
            || self
                .covered_pixels
                .zip(width.checked_mul(height))
                .is_some_and(|(covered, area)| covered < area)
    }

    /// A rejected alignment, including evidence written before reason codes existed.
    #[must_use]
    pub const fn fallback_issue(&self) -> Option<AlignmentIssue> {
        if matches!(
            self.status,
            RegistrationStatus::Uncertain | RegistrationStatus::Provisional
        ) {
            Some(match self.issue {
                Some(issue) => issue,
                None => AlignmentIssue::WeakMatch,
            })
        } else {
            None
        }
    }
}
