//! Shared interpretation of capture RGB and conversion to the sRGB display space.

use std::{borrow::Cow, sync::Arc};

use moxcms::{
    ColorProfile, DataColorSpace, Layout, ToneReprCurve, TransformF32Executor, TransformOptions,
};

use crate::image_io::{Original, RgbImage, SampleEncoding};

/// Bound ICC inputs before handing metadata to the color engine.
const MAX_PROFILE_BYTES: usize = 4 * 1024 * 1024;

/// Serialized reference profiles used to avoid changing identity samples.
static STANDARD_RGB: std::sync::OnceLock<Option<Vec<u8>>> = std::sync::OnceLock::new();
/// The common scene-linear profile used for float delivery.
static STANDARD_LINEAR: std::sync::OnceLock<Option<Vec<u8>>> = std::sync::OnceLock::new();

/// The first accepted frame supplies the working RGB space.
#[derive(Debug)]
pub(super) struct WorkingColor {
    /// First frame's embedded profile when one was supplied.
    source: Option<Vec<u8>>,
    /// Whether untagged samples use a linear transfer.
    linear: bool,
    /// Validated target for inputs that need a conversion.
    profile: ColorProfile,
}

impl WorkingColor {
    /// The working profile for live display, including the inferred linear transfer.
    pub(super) fn display_profile(&self) -> Option<&[u8]> {
        self.source.as_deref().or_else(|| {
            self.linear
                .then(|| {
                    STANDARD_LINEAR
                        .get_or_init(|| encode_standard(&linear_srgb()).ok())
                        .as_deref()
                })
                .flatten()
        })
    }
    /// Interpret the reference's RGB values without altering its samples.
    /// # Errors
    /// Returns an invalid or unsupported embedded reference profile.
    pub(super) fn new(reference: &RgbImage) -> Result<Self, String> {
        let source = reference.icc_profile().map(<[u8]>::to_vec);
        let linear = reference.sample_encoding() == SampleEncoding::Float;
        let profile = resolve(source.as_deref(), linear)?;
        Ok(Self {
            source,
            linear,
            profile,
        })
    }

    /// Normalize only sources that differ from the working space.
    /// # Errors
    /// Returns unsupported geometry, invalid samples, or an unavailable ICC transform.
    pub(super) fn normalize(&self, original: Original) -> Result<Original, String> {
        let source = original.icc_profile();
        let linear = original.sample_encoding() == SampleEncoding::Float;
        if source == self.source.as_deref() && (source.is_some() || linear == self.linear) {
            return Ok(original);
        }
        let profile = resolve(source, linear)?;
        let convert = converter(&profile, &self.profile)?;
        let mut image = original.into_rgb()?;
        transform_in_place(convert.as_ref(), image.samples_mut())?;
        image.set_icc_profile(self.source.clone());
        Ok(Original::Rgb(image))
    }

    /// Preserve the exact reference profile bytes or declare the inferred RGB space.
    /// # Errors
    /// Returns a failure to serialize the reference profile.
    pub(super) fn tag(self) -> Result<Vec<u8>, String> {
        self.source
            .map_or_else(|| encode_standard(&self.profile), Ok)
    }
}

/// Convert a color-managed image to the linear sRGB encoding used by `OpenEXR` delivery.
/// # Errors
/// Returns a profile, conversion, or output allocation error.
pub(super) fn exr_samples(image: &RgbImage) -> Result<Cow<'_, [f32]>, String> {
    let embedded = image.icc_profile();
    let linear = image.sample_encoding() == SampleEncoding::Float;
    if image.is_grayscale_array()
        || (embedded.is_none() && linear)
        || embedded.is_some_and(|profile| {
            STANDARD_LINEAR
                .get_or_init(|| encode_standard(&linear_srgb()).ok())
                .as_deref()
                == Some(profile)
        })
    {
        return Ok(Cow::Borrowed(image.samples()));
    }
    let mut samples = Vec::new();
    samples
        .try_reserve_exact(image.samples().len())
        .map_err(|error| error.to_string())?;
    samples.resize(image.samples().len(), 0.0);
    let source = resolve(embedded, linear)?;
    converter(&source, &linear_srgb())?
        .transform(image.samples(), &mut samples)
        .map_err(|error| error.to_string())?;
    Ok(Cow::Owned(samples))
}

/// Prepare a display transform when the samples do not already use sRGB code values.
/// # Errors
/// Returns an invalid or unsupported display profile transform.
pub(super) fn display_transform(
    icc: Option<&[u8]>,
) -> Result<Option<Arc<TransformF32Executor>>, String> {
    let Some(icc) = icc else {
        return Ok(None);
    };
    let standard = STANDARD_RGB.get_or_init(|| encode_standard(&ColorProfile::new_srgb()).ok());
    if standard.as_deref() == Some(icc) {
        return Ok(None);
    }
    converter(&resolve(Some(icc), false)?, &ColorProfile::new_srgb()).map(Some)
}

/// Encode a built-in profile using a fixed creation date for reproducible delivery.
/// # Errors
/// Returns a failed encoder or an incomplete ICC header.
fn encode_standard(profile: &ColorProfile) -> Result<Vec<u8>, String> {
    let mut bytes = profile.encode().map_err(|error| error.to_string())?;
    // The ICC.1 header stores six big-endian date and time components at bytes 24–35.
    let date = bytes
        .get_mut(24..36)
        .ok_or("The generated ICC header is incomplete.")?;
    for (target, field) in date
        .as_chunks_mut::<2>()
        .0
        .iter_mut()
        .zip([2000_u16, 1, 1, 0, 0, 0])
    {
        *target = field.to_be_bytes();
    }
    Ok(bytes)
}

/// Convert samples with bounded scratch storage while retaining float precision.
/// # Errors
/// Returns an invalid chunk or profile conversion error.
pub(super) fn transform_in_place(
    transform: &TransformF32Executor,
    samples: &mut [f32],
) -> Result<(), String> {
    let mut buffer = [0.0; 3 * 1024];
    for samples in samples.chunks_mut(buffer.len()) {
        let target = buffer
            .get_mut(..samples.len())
            .ok_or("Invalid RGB conversion chunk.")?;
        transform
            .transform(samples, target)
            .map_err(|error| error.to_string())?;
        samples.copy_from_slice(target);
    }
    Ok(())
}

/// Convert one filtered pixel before its channels are quantized.
/// # Errors
/// Returns a profile conversion error.
pub(super) fn display_sample(
    display: Option<&TransformF32Executor>,
    sample: [f32; 3],
) -> Result<[f32; 3], String> {
    let Some(transform) = display else {
        return Ok(sample);
    };
    let mut converted = [0.0; 3];
    transform
        .transform(&sample, &mut converted)
        .map_err(|error| error.to_string())?;
    Ok(converted)
}

/// Resolve the documented encoding convention for untagged captures.
/// # Errors
/// Returns malformed or non-RGB embedded profile data.
pub(super) fn resolve(icc: Option<&[u8]>, linear: bool) -> Result<ColorProfile, String> {
    let Some(icc) = icc else {
        return Ok(if linear {
            linear_srgb()
        } else {
            ColorProfile::new_srgb()
        });
    };
    if icc.len() > MAX_PROFILE_BYTES {
        return Err("The embedded RGB profile exceeds the supported size.".into());
    }
    let profile = ColorProfile::new_from_slice(icc)
        .map_err(|error| format!("Cannot interpret the embedded RGB profile: {error}"))?;
    if profile.color_space != DataColorSpace::Rgb {
        return Err("The embedded color profile does not describe RGB samples.".into());
    }
    Ok(profile)
}

/// D50-adapted sRGB primaries with an identity transfer for scene-linear samples.
pub(super) fn linear_srgb() -> ColorProfile {
    let mut profile = ColorProfile::new_srgb();
    let identity = ToneReprCurve::Parametric(vec![1.0]);
    profile.red_trc = Some(identity.clone());
    profile.green_trc = Some(identity.clone());
    profile.blue_trc = Some(identity);
    profile.cicp = None;
    profile
}

/// Prepare one shared RGB transform for the whole raster.
/// # Errors
/// Returns unsupported input and output color-space combinations.
pub(super) fn converter(
    source: &ColorProfile,
    destination: &ColorProfile,
) -> Result<Arc<TransformF32Executor>, String> {
    source
        .create_transform_f32(
            Layout::Rgb,
            destination,
            Layout::Rgb,
            TransformOptions::default(),
        )
        .map_err(|error| format!("Cannot convert the RGB profile: {error}"))
}
