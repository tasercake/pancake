//! Checked RGB geometry and shared tensor buffer helpers.

pub(super) use super::tensor::{elementwise, empty, read_image, upload, upload_owned};

/// Validated packed RGB dimensions, storing pre-checked element counts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct ImageShape {
    /// Width in pixels.
    pub(super) width: usize,
    /// Height in pixels.
    pub(super) height: usize,
    /// Number of spatial samples in a single channel.
    pub(super) area: usize,
    /// Number of f32 samples in an interleaved RGB image.
    pub(super) samples: usize,
}

impl ImageShape {
    /// Validate positive geometry and bounded device addressing.
    /// # Errors
    /// Returns an error for empty dimensions or an unaddressable sample count.
    pub(super) fn new([width, height]: [usize; 2]) -> Result<Self, String> {
        if width == 0 || height == 0 {
            return Err("image dimensions must be nonzero".to_owned());
        }
        let (area, samples) = width
            .checked_mul(height)
            .and_then(|area| area.checked_mul(3).map(|samples| (area, samples)))
            .ok_or("image area exceeds device addressing")?;
        let _addressable =
            u32::try_from(samples).map_err(|_| "image area exceeds u32 addressing")?;
        // Pixel midpoint arithmetic in resize must keep half-pixel precision.
        if width > 4_194_304 || height > 4_194_304 {
            return Err("image dimensions exceed exact sample-coordinate range".to_owned());
        }
        Ok(Self {
            width,
            height,
            area,
            samples,
        })
    }

    /// Reject malformed or nonfinite inputs before making a runtime submission.
    /// # Errors
    /// Returns an error for the wrong sample count or a nonfinite sample.
    pub(super) fn validate(self, samples: &[f32]) -> Result<(), String> {
        self.validate_count(samples.len())?;
        if samples.iter().any(|sample| !sample.is_finite()) {
            return Err("image contains a nonfinite sample".to_owned());
        }
        Ok(())
    }

    /// Match the packed layout of samples already known to be finite.
    /// # Errors
    /// Returns an error for a mismatched sample count.
    pub(super) fn validate_count(self, count: usize) -> Result<(), String> {
        if count != self.samples {
            return Err("sample count does not match packed RGB dimensions".to_owned());
        }
        Ok(())
    }
}
