//! Reference color compositor and cropped preview sampling.

use std::sync::Arc;

use moxcms::{ColorProfile, Layout, ToneReprCurve, TransformF32Executor, TransformOptions};
use num_traits::ToPrimitive as _;

use super::{
    Asset, Document, Donor, Encoding, Layer, Mode, Settings, Tone, axes, intersection, mask, real,
};
use crate::image_io::RgbImage;
use crate::registration::Bounds;

/// Color in either the asset encoding or the renderer's declared linear RGB.
type Pixel = [f32; 3];

/// Bound one profile before opening it with the ICC parser.
const PROFILE_BYTES: usize = 4 * 1024 * 1024;

/// Requested display or diagnostic on the same canvas as the edit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    /// Composite all visible repair layers.
    Result,
    /// Show the automatic stack before the repairs.
    Original,
    /// Show one registered donor, transparent where its coverage is absent.
    Donor(Donor),
    /// Compare the result with an aligned donor.
    Difference(Donor),
    /// Inspect a donor with the current local repair offset.
    Aligned {
        /// The immutable source whose position is being refined.
        donor: Donor,
        /// The exact sampling settings of the prospective patch.
        settings: Settings,
        /// Show the difference against the edited result.
        difference: bool,
    },
    /// Show the grayscale coverage of an edit layer.
    Mask(usize),
    /// Show a binary mask of the donor's actual coverage.
    Coverage(Donor),
    /// Show an aligned donor on the left side of a vertical wipe.
    Wipe(Donor, usize),
    /// Show just one repair layer over the automatic stack.
    Solo(usize),
    /// Bake layers up to the given layer, including that layer when hidden.
    Through(usize),
    /// Inspect local texture strength of a donor.
    Sharpness(Donor),
    /// Estimated relative focus depth of the automatic stack.
    AutomaticDepth,
}

/// One correctly placed raster returned to the client.
#[derive(Debug)]
pub struct Region {
    /// Its first-frame placement and dimensions.
    pub bounds: Bounds,
    /// Full-precision RGB in the output encoding.
    pub image: RgbImage,
}

/// Bounded color decoder and encoder for one asset.
enum Color {
    /// Default piecewise sRGB transfer, extended outside SDR.
    Srgb,
    /// Identity transfer for scene-linear input.
    Linear,
    /// Profile-aware conversion to and from linear sRGB.
    Icc {
        /// Source RGB to linear sRGB.
        decode: Arc<TransformF32Executor>,
        /// Linear sRGB to the source RGB encoding.
        encode: Arc<TransformF32Executor>,
    },
}

impl Color {
    /// Build transform state once per participating asset, not per pixel.
    ///
    /// # Errors
    /// Rejects malformed, unsupported, or oversized profile data.
    fn new(asset: &Asset) -> Result<Self, String> {
        let Some(embedded) = asset.data.profile() else {
            return Ok(match asset.encoding {
                Encoding::Linear => Self::Linear,
                Encoding::Encoded => Self::Srgb,
            });
        };
        if embedded.len() > PROFILE_BYTES {
            return Err("The embedded RGB profile exceeds the retouch profile limit.".into());
        }
        let profile = ColorProfile::new_from_slice(embedded).map_err(|error| error.to_string())?;
        let mut linear = ColorProfile::new_srgb();
        let identity = ToneReprCurve::Parametric(vec![1.0]);
        linear.red_trc = Some(identity.clone());
        linear.green_trc = Some(identity.clone());
        linear.blue_trc = Some(identity);
        linear.cicp = None;
        let decode = profile
            .create_transform_f32(
                Layout::Rgb,
                &linear,
                Layout::Rgb,
                TransformOptions::default(),
            )
            .map_err(|error| format!("Cannot interpret the retouch input profile: {error}"))?;
        let encode = linear
            .create_transform_f32(
                Layout::Rgb,
                &profile,
                Layout::Rgb,
                TransformOptions::default(),
            )
            .map_err(|error| format!("Cannot encode the retouch output profile: {error}"))?;
        Ok(Self::Icc { decode, encode })
    }

    /// Convert an asset pixel to linear RGB.
    ///
    /// # Errors
    /// Returns a profile transform error.
    fn linear(&self, rgb: Pixel) -> Result<Pixel, String> {
        match self {
            Self::Srgb => Ok(rgb.map(decode_srgb)),
            Self::Linear => Ok(rgb),
            Self::Icc { decode, .. } => transform(decode.as_ref(), rgb),
        }
    }

    /// Convert a linear pixel back to its document encoding.
    ///
    /// # Errors
    /// Returns a profile transform error.
    fn encode(&self, rgb: Pixel) -> Result<Pixel, String> {
        match self {
            Self::Srgb => Ok(rgb.map(encode_srgb)),
            Self::Linear => Ok(rgb),
            Self::Icc { encode, .. } => transform(encode.as_ref(), rgb),
        }
    }
}

/// Use a checked profile conversion for the full RGB sample.
///
/// # Errors
/// Returns an ICC transform error.
fn transform(converter: &TransformF32Executor, rgb: Pixel) -> Result<Pixel, String> {
    let mut output = [0.0; 3];
    converter
        .transform(&rgb, &mut output)
        .map_err(|error| error.to_string())?;
    Ok(output)
}

/// Decode a tagged or assumed sRGB sample while allowing negative float values.
fn decode_srgb(value: f32) -> f32 {
    if value <= 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

/// Encode a linear sRGB sample without flattening extended values.
fn encode_srgb(value: f32) -> f32 {
    if value <= 0.003_130_8 {
        value * 12.92
    } else {
        value.powf(1.0 / 2.4).mul_add(1.055, -0.055)
    }
}

/// One contiguous work tile with a true reference-space origin.
struct Tile {
    /// Reference rectangle represented by the temporary raster.
    bounds: Bounds,
    /// RGB samples in the original document encoding.
    pixels: Vec<Pixel>,
}

impl Tile {
    /// Borrow a raster sample in checked coordinate space.
    fn at(&self, x: usize, y: usize) -> Option<Pixel> {
        index(self.bounds, x, y)
            .and_then(|offset| self.pixels.get(offset))
            .copied()
    }

    /// Apply a fully validated set of changes to distinct positions.
    ///
    /// # Errors
    /// Rejects inconsistent pixel addresses.
    fn change(&mut self, changes: Vec<(usize, Pixel)>) -> Result<(), String> {
        for (offset, pixel) in changes {
            *self
                .pixels
                .get_mut(offset)
                .ok_or("Retouch tile address is invalid.")? = pixel;
        }
        Ok(())
    }
}

impl Document {
    /// Composite a full-resolution image of the currently selected revision.
    ///
    /// # Errors
    /// Returns malformed source data, profile, or allocation errors.
    pub fn render(&self) -> Result<RgbImage, String> {
        self.render_region(self.crop, View::Result)
            .map(|region| region.image)
    }

    /// Composite or inspect a region in first-frame coordinates.
    ///
    /// # Errors
    /// Rejects invalid or uncovered bounds, unavailable donors or unsupported profiles.
    pub fn render_region(&self, bounds: Bounds, view: View) -> Result<Region, String> {
        if intersection(self.crop, bounds) != Some(bounds) {
            return Err("The requested region lies outside the retained stack.".into());
        }
        if view == View::AutomaticDepth {
            let depth = self.depth_raster(bounds, [bounds.width(), bounds.height()])?;
            let samples = depth
                .pixels
                .into_iter()
                .flat_map(|[r, g, b, _]| [r, g, b].map(|v| f32::from(v) / 255.0))
                .collect();
            return Ok(Region {
                bounds,
                image: RgbImage::new(bounds.width(), bounds.height(), samples)?,
            });
        }
        let base = self.asset(0)?;
        let mut samples = Vec::new();
        let count = bounds
            .width()
            .saturating_mul(bounds.height())
            .saturating_mul(3);
        samples
            .try_reserve_exact(count)
            .map_err(|error| error.to_string())?;
        let prepared = Preparation::new(self, view)?;
        let (xs, ys) = axes(bounds);
        for top in ys.clone().step_by(128) {
            let height = ys.end.saturating_sub(top).min(128);
            // Keep a row strip so final delivery stays in encoder order.
            let band = Bounds::new(xs.start, top, bounds.width(), height)?;
            let tile = prepared.region(self, band)?;
            samples.extend(tile.pixels.into_iter().flatten());
        }
        let mut image = RgbImage::new(bounds.width(), bounds.height(), samples)?;
        image.set_icc_profile(base.data.profile().map(<[u8]>::to_vec));
        Ok(Region { bounds, image })
    }

    /// Fetch an exact aligned pixel for the eyedropper and donor scoring.
    ///
    /// # Errors
    /// Rejects a missing donor.
    pub fn donor_sample(&self, donor: Donor, [x, y]: [f32; 2]) -> Result<Option<Pixel>, String> {
        bilinear(self.asset(donor)?, [x, y])
    }

    /// Return the last visible repair at a point, with its recorded donor and coverage.
    #[must_use]
    pub fn repair_at(&self, x: usize, y: usize) -> Option<(&str, Donor, u16)> {
        self.layers().iter().rev().find_map(|layer| {
            let coverage =
                mask::coverage(mask::alpha(layer.mask.at(x, y)) * mask::alpha(layer.opacity));
            let asset = self.assets.get(layer.donor)?;
            let point = source_point(layer.settings, [real(x).ok()?, real(y).ok()?]);
            (layer.visible
                && coverage > 0
                && (matches!(layer.mode, Mode::Tone | Mode::Restore)
                    || bilinear(asset, point).ok().flatten().is_some()))
            .then_some((layer.name.as_str(), layer.donor, coverage))
        })
    }
}

/// Precompute profiles and support once per viewport or export.
struct Preparation<'a> {
    /// Display or edit view selected by the presenter.
    view: View,
    /// Output encoding used by the automatic stack and edited result.
    output: Color,
    /// Layers participating in this render, in order.
    layers: Vec<PreparedLayer<'a>>,
    /// Donor needed by a comparison or diagnostic view.
    diagnostic: Option<(&'a Asset, Color)>,
    /// Total dependency radius required by participating layers.
    halo: usize,
}

impl<'a> Preparation<'a> {
    /// Resolve the render's layer sources and conversions before allocating pixels.
    ///
    /// # Errors
    /// Rejects malformed, unsupported, or oversized profile data.
    fn new(document: &'a Document, view: View) -> Result<Self, String> {
        let base = document.asset(0)?;
        let output = Color::new(base)?;
        let mut layers = Vec::new();
        let mut halo = 0_usize;
        for (index, layer) in document.layers().iter().enumerate() {
            let present = match view {
                View::Result
                | View::Difference(_)
                | View::Wipe(_, _)
                | View::Aligned {
                    difference: true, ..
                } => layer.visible,
                View::Solo(selected) => selected == index,
                View::Through(last) => index == last || index < last && layer.visible,
                _ => false,
            };
            if present && layer.opacity > 0 {
                halo = halo.saturating_add(radius(layer));
                let donor =
                    document.asset(if matches!(layer.mode, Mode::Restore | Mode::Tone) {
                        0
                    } else {
                        layer.donor
                    })?;
                let same_encoding =
                    donor.encoding == base.encoding && donor.data.profile() == base.data.profile();
                layers.push(PreparedLayer {
                    layer,
                    donor,
                    same_encoding,
                    color: if same_encoding {
                        None
                    } else {
                        Some(Color::new(donor)?)
                    },
                });
            }
        }
        let diagnostic = match view {
            View::Donor(id)
            | View::Difference(id)
            | View::Coverage(id)
            | View::Wipe(id, _)
            | View::Sharpness(id)
            | View::Aligned { donor: id, .. } => {
                let asset = document.asset(id)?;
                Some((asset, Color::new(asset)?))
            }
            _ => None,
        };
        Ok(Self {
            view,
            output,
            layers,
            diagnostic,
            halo,
        })
    }

    /// Process one band with the dependencies required at its tile edges.
    ///
    /// # Errors
    /// Returns out-of-range tile geometry, allocation, or conversion errors.
    fn region(&self, document: &Document, region: Bounds) -> Result<Tile, String> {
        let expanded = expand(region, document.crop, self.halo)?;
        let base = document.asset(0)?;
        let (xs, ys) = axes(expanded);
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(expanded.width().saturating_mul(expanded.height()))
            .map_err(|error| error.to_string())?;
        for y in ys {
            for x in xs.clone() {
                pixels.push(exact(base, document.crop, x, y)?);
            }
        }
        let mut tile = Tile {
            bounds: expanded,
            pixels,
        };
        for layer in &self.layers {
            layer.apply(&self.output, &mut tile)?;
        }
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(region.width().saturating_mul(region.height()))
            .map_err(|error| error.to_string())?;
        let (xs, ys) = axes(region);
        for y in ys {
            for x in xs.clone() {
                let current = tile.at(x, y).ok_or("Retouch output is missing a pixel.")?;
                pixels.push(self.display(document, current, x, y)?);
            }
        }
        Ok(Tile {
            bounds: region,
            pixels,
        })
    }

    /// Compose optional diagnostic display against the same retained crop.
    ///
    /// # Errors
    /// Returns an invalid layer, pixel coordinate, or profile transform.
    fn display(
        &self,
        document: &Document,
        current: Pixel,
        x: usize,
        y: usize,
    ) -> Result<Pixel, String> {
        if let View::Mask(index) = self.view {
            let layer = document
                .layers()
                .get(index)
                .ok_or("Choose a repair layer to inspect.")?;
            return Ok([mask::alpha(layer.mask.at(x, y)); 3]);
        }
        let Some((asset, color)) = &self.diagnostic else {
            return Ok(current);
        };
        let point = [real(x)?, real(y)?];
        let point = if let View::Aligned { settings, .. } = self.view {
            source_point(settings, point)
        } else {
            point
        };
        let donor = bilinear(asset, point)?;
        if matches!(self.view, View::Coverage(_)) {
            return Ok([if donor.is_some() { 1.0 } else { 0.0 }; 3]);
        }
        if matches!(self.view, View::Wipe(_, divider) if x >= divider) {
            return Ok(current);
        }
        let Some(donor) = donor else {
            return Ok([0.0; 3]);
        };
        if matches!(self.view, View::Sharpness(_)) {
            let mean = donor_mean(asset, color, point, 2.0)?.unwrap_or(donor);
            return Ok([(luminance(color.linear(donor)?) - luminance(mean))
                .abs()
                .sqrt(); 3]);
        }
        let donor = self.output.encode(color.linear(donor)?)?;
        if matches!(
            self.view,
            View::Difference(_)
                | View::Aligned {
                    difference: true,
                    ..
                }
        ) {
            Ok([
                difference(current[0], donor[0]),
                difference(current[1], donor[1]),
                difference(current[2], donor[2]),
            ])
        } else {
            Ok(donor)
        }
    }
}

/// Prepare the source and destination transform for one editable layer.
struct PreparedLayer<'a> {
    /// Description and sparse coverage.
    layer: &'a Layer,
    /// Immutable aligned source.
    donor: &'a Asset,
    /// Whether opaque donor samples can be transferred exactly.
    same_encoding: bool,
    /// Conversion when the donor color space differs from the output.
    color: Option<Color>,
}

impl PreparedLayer<'_> {
    /// Resolve every covered pixel against the unchanged prefix of this layer.
    ///
    /// # Errors
    /// Returns geometry, sample, or profile errors.
    fn apply(&self, output: &Color, tile: &mut Tile) -> Result<(), String> {
        let Some(bounds) = self
            .layer
            .mask
            .active_bounds()
            .and_then(|rect| intersection(tile.bounds, rect))
        else {
            return Ok(());
        };
        let (xs, ys) = axes(bounds);
        let mut changes = Vec::new();
        for y in ys {
            for x in xs.clone() {
                let coverage =
                    mask::alpha(self.layer.mask.at(x, y)) * mask::alpha(self.layer.opacity);
                if coverage == 0.0 {
                    continue;
                }
                let position = index(tile.bounds, x, y).ok_or("Invalid repair position.")?;
                let original = tile.at(x, y).ok_or("Invalid repair pixel.")?;
                let point = [real(x)?, real(y)?];
                if let Some(rgb) = self.pixel(output, tile, point, original, coverage)? {
                    changes.push((position, rgb));
                }
            }
        }
        tile.change(changes)
    }

    /// Compute a replacement pixel, or abstain for uncovered or protected data.
    ///
    /// # Errors
    /// Returns errors in the working-space color conversion.
    fn pixel(
        &self,
        output: &Color,
        tile: &Tile,
        point: [f32; 2],
        rgb: Pixel,
        coverage: f32,
    ) -> Result<Option<Pixel>, String> {
        let settings = self.layer.settings;
        let color_weight = protection(settings, rgb);
        if color_weight == 0.0 {
            return Ok(None);
        }
        let weight = coverage * color_weight;
        let mode = self.layer.mode;
        let source = if mode == Mode::Restore {
            point
        } else {
            source_point(settings, point)
        };
        let raw = if mode == Mode::Tone {
            Some(rgb)
        } else {
            bilinear(self.donor, source)?
        };
        let Some(raw) = raw else {
            return Ok(None);
        };
        if weight >= 1.0
            && self.same_encoding
            && settings.tone == Tone::default()
            && matches!(mode, Mode::Pixels | Mode::Clone | Mode::Restore)
        {
            return Ok(Some(raw));
        }
        let donor_color = self.color.as_ref().unwrap_or(output);
        let current = output.linear(rgb)?;
        let donor = donor_color.linear(raw)?;
        let mut replacement = match mode {
            Mode::Tone => current,
            Mode::Lighten if luminance(donor) <= luminance(current) => return Ok(None),
            Mode::Darken if luminance(donor) >= luminance(current) => return Ok(None),
            Mode::Detail | Mode::Seamless | Mode::Heal => {
                let extent = f32::from(settings.radius);
                let low = donor_mean(self.donor, donor_color, source, extent)?.unwrap_or(donor);
                let target = tile_mean(tile, output, point, extent)?.unwrap_or(current);
                let basis = if mode == Mode::Detail {
                    current
                } else {
                    target
                };
                adjusted_detail(basis, donor, low, mode)
            }
            Mode::Luminance => shift_color(current, luminance(donor) - luminance(current)),
            Mode::Color => shift_color(donor, luminance(current) - luminance(donor)),
            _ => donor,
        };
        if settings.tone != Tone::default() && mode != Mode::Restore {
            replacement = tone(replacement, settings.tone);
        }
        output.encode(mix(current, replacement, weight)).map(Some)
    }
}

/// Bounds expanded by the accumulated support, always clipped to the retained base.
///
/// # Errors
/// Rejects invalid or unaddressable expanded bounds.
fn expand(region: Bounds, clip: Bounds, radius: usize) -> Result<Bounds, String> {
    let (xs, ys) = axes(region);
    let (cx, cy) = axes(clip);
    let left = xs.start.saturating_sub(radius).max(cx.start);
    let top = ys.start.saturating_sub(radius).max(cy.start);
    let right = xs.end.saturating_add(radius).min(cx.end);
    let bottom = ys.end.saturating_add(radius).min(cy.end);
    Bounds::new(
        left,
        top,
        right.saturating_sub(left),
        bottom.saturating_sub(top),
    )
}

/// Neighborhood support for modes that read adjacent layer-input samples.
fn radius(layer: &Layer) -> usize {
    match layer.mode {
        Mode::Detail | Mode::Heal | Mode::Seamless => usize::from(layer.settings.radius),
        _ => 0,
    }
}

/// Return a row-major address within a retained rectangle.
fn index(bounds: Bounds, x: usize, y: usize) -> Option<usize> {
    let x = x.checked_sub(bounds.x())?;
    let y = y.checked_sub(bounds.y())?;
    if x >= bounds.width() || y >= bounds.height() {
        return None;
    }
    y.checked_mul(bounds.width())?.checked_add(x)
}

/// Read the base without resampling or doing an ICC round trip.
///
/// # Errors
/// Returns an inconsistent base sample offset.
fn exact(asset: &Asset, bounds: Bounds, x: usize, y: usize) -> Result<Pixel, String> {
    asset
        .data
        .pixel(index(bounds, x, y).ok_or("The original stack is missing a sample.")?)
}

/// Sample geometric donor coverage with no edge extension.
///
/// # Errors
/// Returns a failed storage read for a geometrically valid sample.
fn bilinear(asset: &Asset, [x, y]: [f32; 2]) -> Result<Option<Pixel>, String> {
    let [x, y] = asset.map.point(x, y);
    let [width, height] = asset.data.size();
    let (Some((left, rx)), Some((top, ry))) = (taps(x, width), taps(y, height)) else {
        return Ok(None);
    };
    let fetch = |column: usize, row: usize| {
        let index = row
            .checked_mul(width)
            .and_then(|index| index.checked_add(column))
            .ok_or("Donor sample coordinates exceed address space.")?;
        asset.data.pixel(index)
    };
    let upper_left = fetch(left, top)?;
    if rx == 0.0 && ry == 0.0 {
        return Ok(Some(upper_left));
    }
    let right = left.saturating_add(1).min(width.saturating_sub(1));
    let bottom = top.saturating_add(1).min(height.saturating_sub(1));
    let upper_right = fetch(right, top)?;
    let lower_left = fetch(left, bottom)?;
    let lower_right = fetch(right, bottom)?;
    Ok(Some(mix(
        mix(upper_left, upper_right, rx),
        mix(lower_left, lower_right, rx),
        ry,
    )))
}

/// Validate a fractional position and return the lower tap and blend fraction.
fn taps(position: f32, size: usize) -> Option<(usize, f32)> {
    let last = real(size.saturating_sub(1)).ok()?;
    if !(0.0..=last).contains(&position) {
        return None;
    }
    Some((position.floor().to_usize()?, position.fract()))
}

/// Offset or repeat the sampling coordinates without moving the destination mask.
fn source_point(settings: Settings, [x, y]: [f32; 2]) -> [f32; 2] {
    let [dx, dy] = settings.offset.map(mask::fixed);
    let shifted = [x + dx, y + dy];
    if let Some([left, top, width, height]) = settings.repeat
        && let [Ok(left), Ok(top), Ok(width), Ok(height)] = [left, top, width, height].map(real)
    {
        [
            reflect(shifted[0], left, width),
            reflect(shifted[1], top, height),
        ]
    } else {
        shifted
    }
}

/// Mirror a repeating swatch to keep boundary samples continuous.
fn reflect(value: f32, origin: f32, extent: f32) -> f32 {
    let span = (extent - 1.0).max(1.0);
    let phase = (value - origin).rem_euclid(span * 2.0);
    origin + (span - (phase - span).abs()).min(extent - 1.0)
}

/// Use a smooth threshold around a protection sample in document RGB.
fn protection(settings: Settings, rgb: Pixel) -> f32 {
    let Some(anchor) = settings.anchor_color else {
        return 1.0;
    };
    let delta = rgb
        .into_iter()
        .zip(anchor.map(mask::alpha))
        .map(|(actual, anchor)| (actual - anchor).abs())
        .fold(0.0_f32, f32::max);
    let limit = mask::alpha(settings.tolerance);
    let value = ((limit - delta) / limit.max(0.001)).clamp(0.0, 1.0);
    value * value * 2.0_f32.mul_add(-value, 3.0)
}

/// Luminance in the common linear RGB space.
fn luminance([r, g, b]: Pixel) -> f32 {
    r.mul_add(0.2126, g.mul_add(0.7152, b * 0.0722))
}

/// Add luminance without scaling chromatic differences.
fn shift_color(pixel: Pixel, shift: f32) -> Pixel {
    pixel.map(|value| value + shift)
}

/// Bounded neighborhood probe for texture transfer and local shading.
fn neighbors([x, y]: [f32; 2], step: f32) -> [[f32; 2]; 9] {
    [
        [x, y],
        [x - step, y],
        [x + step, y],
        [x, y - step],
        [x, y + step],
        [x - step, y - step],
        [x + step, y - step],
        [x - step, y + step],
        [x + step, y + step],
    ]
}

/// Average covered donor samples in the common working space.
///
/// # Errors
/// Returns a color conversion failure.
fn donor_mean(
    asset: &Asset,
    color: &Color,
    point: [f32; 2],
    step: f32,
) -> Result<Option<Pixel>, String> {
    let pixels = neighbors(point, step)
        .into_iter()
        .map(|point| bilinear(asset, point))
        .collect::<Result<Vec<_>, _>>()?;
    mean(pixels.into_iter().flatten(), color)
}

/// Average covered input samples in the common working space.
///
/// # Errors
/// Returns a color conversion failure.
fn tile_mean(
    tile: &Tile,
    color: &Color,
    point: [f32; 2],
    step: f32,
) -> Result<Option<Pixel>, String> {
    mean(
        neighbors(point, step)
            .into_iter()
            .filter_map(|[x, y]| tile.at(x.to_usize()?, y.to_usize()?)),
        color,
    )
}

/// Mean of eligible neighborhood samples. Values near saturation are excluded from matching.
///
/// # Errors
/// Returns a color conversion failure.
fn mean(pixels: impl Iterator<Item = Pixel>, color: &Color) -> Result<Option<Pixel>, String> {
    let mut totals = [0.0; 3];
    let mut count = 0.0;
    for rgb in pixels {
        if matches!(color, Color::Srgb | Color::Icc { .. })
            && rgb.iter().any(|&value| value >= 0.998)
        {
            continue;
        }
        for (sum, value) in totals.iter_mut().zip(color.linear(rgb)?) {
            *sum += value;
        }
        count += 1.0;
    }
    Ok((count >= 2.0).then(|| totals.map(|total| total / count)))
}

/// Recombine donor texture with the input's low-frequency color.
fn adjusted_detail(target: Pixel, donor: Pixel, low: Pixel, mode: Mode) -> Pixel {
    if mode == Mode::Detail {
        return shift_color(target, luminance(donor) - luminance(low));
    }
    [
        target[0] + (donor[0] - low[0]),
        target[1] + (donor[1] - low[1]),
        target[2] + (donor[2] - low[2]),
    ]
}

/// Apply the editor's masked numeric tone controls.
fn tone(pixel: Pixel, settings: Tone) -> Pixel {
    let exposure = (f32::from(settings.exposure) / 100.0).exp2();
    let contrast = 1.0 + f32::from(settings.contrast) / 1000.0;
    let warmth = f32::from(settings.warmth) / 1_000.0;
    let tint = f32::from(settings.tint) / 1_000.0;
    let saturation = 1.0 + f32::from(settings.saturation) / 1_000.0;
    let bias = [warmth, tint, -warmth];
    let input = pixel.map(|value| value * exposure);
    let brightness = luminance(input);
    let pivot = brightness.clamp(0.0, 1.0);
    let shadows = (1.0 - pivot) * f32::from(settings.shadows) / 1_000.0;
    let highlights = pivot * f32::from(settings.highlights) / 1_000.0;
    let [r, g, b] = input;
    let channel = |value: f32, color: f32| {
        let saturated = (value - brightness).mul_add(saturation, brightness);
        let contrasted = (saturated - 0.18).mul_add(contrast, 0.18);
        (contrasted * (shadows + highlights).exp2()) * color.exp2()
    };
    [
        channel(r, bias[0]),
        channel(g, bias[1]),
        channel(b, bias[2]),
    ]
}

/// Feather between two RGB triplets in their declared space.
fn mix(a: Pixel, b: Pixel, alpha: f32) -> Pixel {
    [
        blend(a[0], b[0], alpha),
        blend(a[1], b[1], alpha),
        blend(a[2], b[2], alpha),
    ]
}

/// Preserve exact endpoints and avoid overflow for opposite-sign float samples.
fn blend(a: f32, b: f32, alpha: f32) -> f32 {
    if alpha == 0.0 {
        a
    } else if alpha >= 1.0 {
        b
    } else {
        (1.0 - alpha).mul_add(a, alpha * b)
    }
}

/// Absolute change visualized against black.
fn difference(a: f32, b: f32) -> f32 {
    (a - b).abs().clamp(0.0, 1.0)
}

impl Document {
    /// Sample the automatic depth grid for a correctly aligned image view.
    ///
    /// # Errors
    /// Returns missing depth or an invalid view region.
    fn depth_raster(
        &self,
        bounds: Bounds,
        size: [usize; 2],
    ) -> Result<crate::preview::Raster, String> {
        let depth = self
            .depth
            .as_ref()
            .ok_or("No automatic depth estimate is available.")?;
        Ok(crate::preview::Raster {
            size,
            pixels: depth.preview_at(bounds, size)?,
        })
    }

    /// Sample the viewport while resolving only visible repair regions.
    ///
    /// # Errors
    /// Returns a geometry, conversion, or display allocation failure.
    pub(super) fn display_raster(
        &self,
        bounds: Bounds,
        view: View,
        viewport: [u32; 2],
        gain: f32,
    ) -> Result<crate::preview::Raster, String> {
        if intersection(self.crop, bounds) != Some(bounds) {
            return Err("The preview extends outside the retained stack.".into());
        }
        let [columns, rows] =
            viewport.map(|axis| usize::try_from(axis).unwrap_or(1).clamp(1, 8192));
        let step = bounds
            .width()
            .div_ceil(columns)
            .max(bounds.height().div_ceil(rows))
            .max(1);
        let width = bounds.width().div_ceil(step);
        let height = bounds.height().div_ceil(step);
        if view == View::AutomaticDepth {
            return self.depth_raster(bounds, [width, height]);
        }
        let mut pixels = vec![[0; 4]; width.saturating_mul(height)];
        let prepared = Preparation::new(self, view)?;
        let base = self.asset(0)?;
        for y in (0..height).step_by(64) {
            for x in (0..width).step_by(64) {
                let px = bounds.x().saturating_add(x.saturating_mul(step));
                let py = bounds.y().saturating_add(y.saturating_mul(step));
                let view_width = width.saturating_sub(x).min(64);
                let view_height = height.saturating_sub(y).min(64);
                let w = view_width
                    .saturating_sub(1)
                    .saturating_mul(step)
                    .saturating_add(1);
                let h = view_height
                    .saturating_sub(1)
                    .saturating_mul(step)
                    .saturating_add(1);
                let region = Bounds::new(px, py, w, h)?;
                let needs_layers = prepared.layers.iter().any(|layer| {
                    layer
                        .layer
                        .mask
                        .active_bounds()
                        .is_some_and(|mask| intersection(mask, region).is_some())
                });
                let exact_tile = needs_layers
                    .then(|| prepared.region(self, region))
                    .transpose()?;
                for row in 0..view_height {
                    for column in 0..view_width {
                        let cx = px.saturating_add(column.saturating_mul(step));
                        let cy = py.saturating_add(row.saturating_mul(step));
                        let color = if let Some(tile) = &exact_tile {
                            tile.at(cx, cy)
                                .ok_or("The preview tile has a missing sample.")?
                        } else {
                            prepared.display(self, exact(base, self.crop, cx, cy)?, cx, cy)?
                        };
                        let index = y
                            .saturating_add(row)
                            .saturating_mul(width)
                            .saturating_add(x.saturating_add(column));
                        let target = pixels.get_mut(index).ok_or("Invalid preview pixel.")?;
                        let [red, green, blue] = color.map(|value| {
                            ((value * gain).clamp(0.0, 1.0) * 255.0)
                                .round()
                                .to_u8()
                                .unwrap_or_default()
                        });
                        *target = [red, green, blue, 255];
                    }
                }
            }
        }
        Ok(crate::preview::Raster {
            size: [width, height],
            pixels,
        })
    }
}
