//! Content identities and the exact geometry used to reproduce a saved render.

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::{image_io::RgbImage, job::StackReview};

/// Content of the captures and full-precision fused pixels in a named render.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Provenance {
    /// SHA-256 digests of the encoded originals in processing order.
    pub sources: Vec<[u8; 32]>,
    /// SHA-256 of the little-endian RGB sample bits and their color profile.
    pub pixels: [u8; 32],
}

impl Provenance {
    /// Bind a rendered image to its source identities without copying the raster.
    #[must_use]
    pub fn new(sources: Vec<[u8; 32]>, image: &RgbImage) -> Self {
        let mut digest = Sha256::new();
        digest.update([u8::from(image.is_grayscale_array())]);
        if let Some(profile) = image.icc_profile() {
            digest.update(profile);
        }
        let mut block = [[0_u8; 4]; 1024];
        for samples in image.samples().chunks(block.len()) {
            let mut values = samples.iter().copied();
            for output in &mut block {
                let Some(value) = values.next() else { break };
                *output = value.to_le_bytes();
            }
            if let Some(bytes) = block.get(..samples.len()) {
                digest.update(bytes.as_flattened());
            }
        }
        Self {
            sources,
            pixels: digest.finalize().into(),
        }
    }
}

/// Pixel identity and actual delivery rectangle for an immutable rebuild.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExpectedRender {
    /// Crop in the full first-frame canvas.
    pub crop: [usize; 4],
    /// Encoded originals and exact fused pixels.
    pub provenance: Provenance,
}

/// Apply saved geometry. Corrections create a new result and omit the old pixel identity.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RenderReplay {
    /// Applied maps to use in place of running estimation again.
    pub review: StackReview,
    /// Required identity for reopening an immutable named result.
    pub expected: Option<ExpectedRender>,
    /// Original identities retained when the photographer changes only geometry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    known_sources: Option<Vec<[u8; 32]>>,
}

impl RenderReplay {
    /// Rebuild a manually corrected stack as a new variant.
    #[must_use]
    pub const fn corrected(review: StackReview, known_sources: Option<Vec<[u8; 32]>>) -> Self {
        Self {
            review,
            expected: None,
            known_sources,
        }
    }

    /// Rebuild archived geometry and verify the exact result.
    #[must_use]
    pub const fn saved(review: StackReview, expected: ExpectedRender) -> Self {
        Self {
            review,
            expected: Some(expected),
            known_sources: None,
        }
    }

    /// Verified original identities retained when a new result reuses these maps.
    #[must_use]
    pub fn known_sources(&self) -> Option<&[[u8; 32]]> {
        self.known_sources.as_deref()
    }

    /// Admit an original only if its content matches the named render.
    /// # Errors
    /// Returns a changed or missing source identity.
    pub fn verify_source(
        &self,
        index: usize,
        observed: [u8; 32],
        name: &str,
    ) -> Result<(), String> {
        let expected = self
            .expected
            .as_ref()
            .map(|record| &record.provenance.sources)
            .or(self.known_sources.as_ref());
        if expected.is_some_and(|sources| sources.get(index) != Some(&observed)) {
            return Err(format!(
                "{name} differs from the original in this saved render. Start a new render to use changed sources."
            ));
        }
        Ok(())
    }
}
