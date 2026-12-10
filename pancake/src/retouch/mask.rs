//! Canonical image-space brush samples and sparse 16-bit masks.

use std::collections::BTreeMap;

use num_traits::ToPrimitive as _;
use serde::{Deserialize, Serialize};

use crate::registration::Bounds;

use super::{axes, domain, rect_values};

/// Number of fractional steps per image pixel.
const SUBPIXEL: f32 = 256.0;
/// One mask tile edge, in image pixels.
const TILE: usize = 64;
/// Exact value for full coverage.
pub const OPAQUE: u16 = u16::MAX;
/// Limit the number of samples in one pointer gesture.
const MAX_POINTS: usize = 32_768;
/// Limit the number of rasterization operations in one gesture.
const MAX_STAMPS: usize = 65_536;

/// A point in the reference canvas, quantized to 1/256 of an image pixel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dab {
    /// Horizontal fixed-point coordinate.
    x: i32,
    /// Vertical fixed-point coordinate.
    y: i32,
    /// Pressure from zero to full.
    pressure: u16,
}

impl Dab {
    /// Validate a sample and quantize it before storing or displaying it.
    ///
    /// # Errors
    /// Returns an error if a coordinate or pressure cannot be represented.
    pub fn at(x: f32, y: f32, pressure: f32) -> Result<Self, String> {
        if !(0.0..=1.0).contains(&pressure) {
            return Err("Brush pressure must be from zero to one.".into());
        }
        Ok(Self {
            x: coordinate(x)?,
            y: coordinate(y)?,
            pressure: coverage(pressure),
        })
    }

    /// Use the same decoded point during preview and replay.
    #[must_use]
    pub fn point(self) -> [f32; 2] {
        [fixed(self.x), fixed(self.y)]
    }
}

/// Convert a subpixel image point into the journal representation.
///
/// # Errors
/// Rejects nonfinite or unrepresentable brush coordinates.
pub(super) fn coordinate(value: f32) -> Result<i32, String> {
    (value * SUBPIXEL)
        .round()
        .to_i32()
        .ok_or_else(|| "Brush position exceeds the coordinate range.".into())
}

/// Decode a fixed-point position.
pub(super) fn fixed(value: i32) -> f32 {
    (f64::from(value) / f64::from(SUBPIXEL))
        .to_f32()
        .unwrap_or_default()
}

/// Encode mask alpha at the renderer's exact precision.
pub(super) fn coverage(value: f32) -> u16 {
    (value.clamp(0.0, 1.0) * f32::from(OPAQUE))
        .round()
        .to_u16()
        .unwrap_or_default()
}

/// Decode bounded coverage into a compositor weight.
pub(super) fn alpha(value: u16) -> f32 {
    f32::from(value) / f32::from(OPAQUE)
}

/// Paint settings fixed at the start of the gesture.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Brush {
    /// Diameter at nominal pressure, in image pixels.
    pub diameter: u16,
    /// Solid core as a fraction of radius.
    pub hardness: u16,
    /// Maximum contribution of the stroke.
    pub opacity: u16,
    /// Contribution of each stamp before the opacity cap.
    pub flow: u16,
    /// Stamp spacing as a fraction of diameter.
    pub spacing: u16,
    /// Map pen pressure to diameter.
    pub pressure_size: bool,
}

impl Brush {
    /// Maximum diameter admitted to the brush rasterizer.
    pub(super) const MAX_DIAMETER: u16 = 2048;

    /// Fully opaque and hard brush with ordinary stamp spacing.
    #[must_use]
    pub const fn hard(diameter: u16) -> Self {
        Self {
            diameter,
            hardness: OPAQUE,
            opacity: OPAQUE,
            flow: OPAQUE,
            spacing: 8_192,
            pressure_size: false,
        }
    }

    /// Rasterize a gesture in reference coordinates with event-independent spacing.
    ///
    /// # Errors
    /// Rejects an invalid brush, a path above the sample budget or an invalid region.
    pub fn rasterize(self, bounds: Bounds, points: &[Dab]) -> Result<Mask, String> {
        if !(1..=Self::MAX_DIAMETER).contains(&self.diameter) || self.spacing == 0 {
            return Err("Brush diameter or spacing is outside the permitted range.".into());
        }
        let (first, rest) = points
            .split_first()
            .ok_or("A stroke needs a starting point.")?;
        if points.len() > MAX_POINTS || points.iter().any(|point| !near_canvas(*point, bounds)) {
            return Err("Stroke coordinates exceed the permitted canvas or sample count.".into());
        }
        let mut mask = Mask::empty(bounds);
        let spacing = (f32::from(self.diameter) * alpha(self.spacing)).max(0.5);
        let mut cursor = first.point();
        let mut pressure = alpha(first.pressure);
        let mut remaining = spacing;
        let mut stamps = 1_usize;
        self.stamp(&mut mask, cursor, pressure)?;
        for &point in rest {
            let end = point.point();
            let end_pressure = alpha(point.pressure);
            let diff = [end[0] - cursor[0], end[1] - cursor[1]];
            let length = diff[0].hypot(diff[1]);
            let count = if remaining <= length {
                ((length - remaining) / spacing)
                    .floor()
                    .to_usize()
                    .ok_or("Stroke exceeds the brush stamp budget.")?
                    .saturating_add(1)
            } else {
                0
            };
            stamps = stamps.saturating_add(count);
            if stamps > MAX_STAMPS {
                return Err("Stroke exceeds the brush stamp budget.".into());
            }
            for _ in 0..count {
                let ratio = remaining / length;
                self.stamp(
                    &mut mask,
                    [
                        diff[0].mul_add(ratio, cursor[0]),
                        diff[1].mul_add(ratio, cursor[1]),
                    ],
                    (end_pressure - pressure).mul_add(ratio, pressure),
                )?;
                remaining += spacing;
            }
            remaining -= length;
            cursor = end;
            pressure = end_pressure;
        }
        Ok(mask)
    }

    /// Deposit one clipped dab, using smooth coverage at the feather.
    ///
    /// # Errors
    /// Rejects invalid mask coordinates or tiles.
    fn stamp(self, mask: &mut Mask, [cx, cy]: [f32; 2], pressure: f32) -> Result<(), String> {
        let radius = f32::from(self.diameter)
            * 0.5
            * if self.pressure_size {
                pressure.max(0.02)
            } else {
                1.0
            };
        let hard = radius * alpha(self.hardness);
        let x = domain(
            cx - radius,
            cx + radius,
            mask.bounds.x(),
            mask.bounds.width(),
        )?;
        let y = domain(
            cy - radius,
            cy + radius,
            mask.bounds.y(),
            mask.bounds.height(),
        )?;
        let cap = alpha(self.opacity);
        let flow = alpha(self.flow) * if self.pressure_size { 1.0 } else { pressure };
        for row in y {
            for col in x.clone() {
                let distance = (super::real(col)? - cx).hypot(super::real(row)? - cy);
                if distance <= radius {
                    let falloff = if distance <= hard {
                        1.0
                    } else {
                        let fraction = (radius - distance) / (radius - hard);
                        fraction * fraction * 2.0_f32.mul_add(-fraction, 3.0)
                    };
                    let before = alpha(mask.at(col, row));
                    let after = (1.0 - before).mul_add(falloff * flow, before).min(cap);
                    mask.set(col, row, coverage(after))?;
                }
            }
        }
        Ok(())
    }
}

/// Reject distant coordinates that could force useless interpolation.
fn near_canvas(point: Dab, bounds: Bounds) -> bool {
    let [x, y] = point.point();
    let regions: [std::ops::Range<usize>; 2] = axes(bounds).into();
    let margin = 2048.0;
    [x, y].into_iter().zip(regions).all(|(value, range)| {
        super::real(range.start).is_ok_and(|start| value >= start - margin)
            && super::real(range.end).is_ok_and(|end| value <= end + margin)
    })
}

/// One sparse coverage plane. The default permits inversion without materializing empty tiles.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Mask {
    /// Reference rectangle as origin and dimensions.
    #[serde(with = "super::rect_serde")]
    bounds: Bounds,
    /// Value in tiles that were never written.
    fill: u16,
    /// Materialized 64-square tiles, ordered by their packed reference origin.
    tiles: BTreeMap<u32, Box<[u16]>>,
}

impl Mask {
    /// Empty mask in the image's retained bounds.
    #[must_use]
    pub const fn empty(bounds: Bounds) -> Self {
        Self {
            bounds,
            fill: 0,
            tiles: BTreeMap::new(),
        }
    }

    /// Unfeathered fill throughout the retained image.
    #[must_use]
    pub const fn full(bounds: Bounds) -> Self {
        Self {
            bounds,
            fill: OPAQUE,
            tiles: BTreeMap::new(),
        }
    }

    /// Reference-space bounds for placement and validation.
    #[must_use]
    pub const fn bounds(&self) -> Bounds {
        self.bounds
    }

    /// Get coverage for a point, including the default for unallocated cells.
    #[must_use]
    pub fn at(&self, x: usize, y: usize) -> u16 {
        let (xs, ys) = axes(self.bounds);
        if !xs.contains(&x) || !ys.contains(&y) {
            return 0;
        }
        address(x, y)
            .and_then(|(key, offset)| self.tiles.get(&key).and_then(|tile| tile.get(offset)))
            .copied()
            .unwrap_or(self.fill)
    }

    /// Read whether a selection contains any nonzero coverage.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.fill == 0
            && self
                .tiles
                .values()
                .all(|tile| tile.iter().all(|&value| value == 0))
    }

    /// Region that may contain coverage, including whole-image default masks.
    pub(super) fn active_bounds(&self) -> Option<Bounds> {
        if self.fill != 0 {
            return Some(self.bounds);
        }
        let mut min_x = usize::MAX;
        let mut min_y = usize::MAX;
        let mut max_x = 0_usize;
        let mut max_y = 0_usize;
        for &key in self.tiles.keys() {
            let [x, y] = origin(key);
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x.saturating_add(TILE));
            max_y = max_y.max(y.saturating_add(TILE));
        }
        let (xs, ys) = axes(self.bounds);
        let x = xs.start.max(min_x);
        let y = ys.start.max(min_y);
        Bounds::new(
            x,
            y,
            max_x.min(xs.end).saturating_sub(x),
            max_y.min(ys.end).saturating_sub(y),
        )
        .ok()
    }

    /// Tight support for lossless raster interchange, computed from populated tiles.
    pub(super) fn occupied_bounds(&self) -> Option<Bounds> {
        if self.fill != 0 {
            return Some(self.bounds);
        }
        let pixels = self.tiles.iter().flat_map(|(&key, tile)| {
            let [x, y] = origin(key);
            tile.iter().enumerate().filter_map(move |(i, &coverage)| {
                (coverage != 0).then_some([x.saturating_add(i % TILE), y.saturating_add(i / TILE)])
            })
        });
        let [x, y, right, bottom] = pixels
            .map(|[x, y]| [x, y, x.saturating_add(1), y.saturating_add(1)])
            .reduce(|a, b| {
                [
                    a[0].min(b[0]),
                    a[1].min(b[1]),
                    a[2].max(b[2]),
                    a[3].max(b[3]),
                ]
            })?;
        let rect = Bounds::new(x, y, right.saturating_sub(x), bottom.saturating_sub(y)).ok()?;
        super::intersection(rect, self.bounds)
    }

    /// Return logical storage used by materialized mask samples.
    #[must_use]
    pub fn bytes(&self) -> usize {
        self.tiles
            .len()
            .saturating_mul(TILE.saturating_mul(TILE).saturating_mul(2))
    }

    /// Paint a single valid point into a materialized tile.
    ///
    /// # Errors
    /// Rejects a point outside the representable canvas or inconsistent tile storage.
    pub fn set(&mut self, x: usize, y: usize, value: u16) -> Result<(), String> {
        let (xs, ys) = axes(self.bounds);
        if !xs.contains(&x) || !ys.contains(&y) {
            return Err("Mask point is outside the retained canvas.".into());
        }
        let (key, offset) = address(x, y).ok_or("Mask point is out of range.")?;
        if value == self.fill && !self.tiles.contains_key(&key) {
            return Ok(());
        }
        let tile = self
            .tiles
            .entry(key)
            .or_insert_with(|| vec![self.fill; TILE.saturating_mul(TILE)].into_boxed_slice());
        *tile.get_mut(offset).ok_or("Invalid mask tile.")? = value;
        Ok(())
    }

    /// Reflect coverage between selected and unselected areas.
    pub fn invert(&mut self) {
        self.fill = OPAQUE.saturating_sub(self.fill);
        for tile in self.tiles.values_mut() {
            for value in tile {
                *value = OPAQUE.saturating_sub(*value);
            }
        }
    }

    /// Fill a clipped rectangle on the retained reference canvas.
    ///
    /// # Errors
    /// Rejects an invalid mask address.
    pub fn rectangle(bounds: Bounds, selection: Bounds) -> Result<Self, String> {
        let mut mask = Self::empty(bounds);
        if let Some(region) = super::intersection(bounds, selection) {
            let (xs, ys) = axes(region);
            for y in ys {
                for x in xs.clone() {
                    mask.set(x, y, OPAQUE)?;
                }
            }
        }
        Ok(mask)
    }

    /// Fill a closed freehand or polygonal selection using the even-odd rule.
    ///
    /// # Errors
    /// Rejects too few, too many, or invalid points.
    pub fn polygon(bounds: Bounds, points: &[Dab]) -> Result<Self, String> {
        if !(3..=512).contains(&points.len()) || points.iter().any(|&p| !near_canvas(p, bounds)) {
            return Err("Use 3 to 512 valid points to form a selection.".into());
        }
        let mut mask = Self::empty(bounds);
        let edges = points
            .iter()
            .zip(points.iter().cycle().skip(1))
            .map(|(&a, &b)| (a.point(), b.point()));
        let (xs, ys) = axes(bounds);
        let mut crossings = Vec::with_capacity(points.len());
        for y in ys {
            let row = super::real(y)?;
            crossings.clear();
            for ([ax, ay], [bx, by]) in edges.clone() {
                if (ay > row) != (by > row) {
                    crossings.push((bx - ax).mul_add((row - ay) / (by - ay), ax));
                }
            }
            crossings.sort_unstable_by(f32::total_cmp);
            for &[lo, hi] in crossings.as_chunks::<2>().0 {
                for x in domain(lo, hi, xs.start, bounds.width())? {
                    mask.set(x, y, OPAQUE)?;
                }
            }
        }
        Ok(mask)
    }

    /// Blend two masks with alpha-over or subtract the supplied coverage.
    ///
    /// # Errors
    /// Rejects incompatible canvases or invalid tile data.
    pub fn combine(&mut self, other: &Self, subtract: bool) -> Result<(), String> {
        if self.bounds != other.bounds {
            return Err("The masks use different canvas bounds.".into());
        }
        if self.fill != 0 || other.fill != 0 {
            let (xs, ys) = axes(self.bounds);
            for y in ys {
                for x in xs.clone() {
                    self.combine_pixel(other, x, y, subtract)?;
                }
            }
        } else {
            for (&key, tile) in &other.tiles {
                let [left, top] = origin(key);
                for (index, &value) in tile.iter().enumerate().filter(|(_, value)| **value != 0) {
                    let x = left.saturating_add(index % TILE);
                    let y = top.saturating_add(index / TILE);
                    if other.at(x, y) == value {
                        self.combine_pixel(other, x, y, subtract)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Intersect a sparse brush mask with a selection without scanning the canvas.
    /// # Errors
    /// Rejects incompatible bounds or a non-sparse brush mask.
    pub(super) fn clip_brush(&mut self, selection: &Self) -> Result<(), String> {
        if self.bounds != selection.bounds || self.fill != 0 {
            return Err("The brush and selection use incompatible masks.".into());
        }
        self.tiles.retain(|&key, tile| {
            let [left, top] = origin(key);
            let mut visible = false;
            for (index, value) in tile
                .iter_mut()
                .enumerate()
                .filter(|(_, value)| **value != 0)
            {
                let selected = selection.at(
                    left.saturating_add(index % TILE),
                    top.saturating_add(index / TILE),
                );
                *value = coverage(alpha(*value) * alpha(selected));
                visible |= *value != 0;
            }
            visible
        });
        Ok(())
    }

    /// Feather, grow, or contract a mask with a separable square neighborhood.
    ///
    /// # Errors
    /// Rejects an excessive radius or invalid tile storage.
    pub fn refine(&self, radius: u16, operation: Refinement) -> Result<Self, String> {
        if radius > 64 {
            return Err("Mask refinement supports up to 64 pixels.".into());
        }
        if radius == 0 {
            return Ok(self.clone());
        }
        let mut horizontal = Self::empty(self.bounds);
        let mut output = Self::empty(self.bounds);
        let (xs, ys) = axes(self.bounds);
        let distance = usize::from(radius);
        for y in ys.clone() {
            for x in xs.clone() {
                let value = reduce(
                    neighborhood(x, &xs, distance).map(|sample| self.at(sample, y)),
                    operation,
                );
                horizontal.set(x, y, value)?;
            }
        }
        for y in ys.clone() {
            for x in xs.clone() {
                let value = reduce(
                    neighborhood(y, &ys, distance).map(|sample| horizontal.at(x, sample)),
                    operation,
                );
                output.set(x, y, value)?;
            }
        }
        Ok(output)
    }

    /// Check storage before admitting a deserialized mask into a document.
    ///
    /// # Errors
    /// Rejects bounds or parameters outside their supported ranges.
    pub(super) fn validate(&self, bounds: Bounds) -> Result<(), String> {
        if self.bounds != bounds {
            return Err("Mask bounds differ from the project canvas.".into());
        }
        let (xs, ys) = axes(bounds);
        for (&key, tile) in &self.tiles {
            let [x, y] = origin(key);
            if tile.len() != TILE.saturating_mul(TILE)
                || x >= xs.end
                || y >= ys.end
                || x.saturating_add(TILE) <= xs.start
                || y.saturating_add(TILE) <= ys.start
            {
                return Err("The project contains an invalid mask tile.".into());
            }
        }
        Ok(())
    }

    /// Apply one mask value without rounding a partially edited pixel twice.
    ///
    /// # Errors
    /// Rejects invalid mask coordinates or storage.
    fn combine_pixel(
        &mut self,
        other: &Self,
        x: usize,
        y: usize,
        subtract: bool,
    ) -> Result<(), String> {
        let a = alpha(self.at(x, y));
        let b = alpha(other.at(x, y));
        let value = if subtract {
            a * (1.0 - b)
        } else {
            b.mul_add(1.0 - a, a)
        };
        self.set(x, y, coverage(value))
    }
}

/// Boundary treatment for a selection refinement.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Refinement {
    /// Smooth the transition.
    Feather,
    /// Grow toward unselected pixels.
    Grow,
    /// Contract away from unselected pixels.
    Contract,
}

/// Clip a one-dimensional neighborhood to the retained image.
fn neighborhood(
    point: usize,
    extent: &std::ops::Range<usize>,
    radius: usize,
) -> std::ops::Range<usize> {
    point.saturating_sub(radius).max(extent.start)
        ..point
            .saturating_add(radius)
            .saturating_add(1)
            .min(extent.end)
}

/// Reduce coverage along one mask axis.
fn reduce(values: impl Iterator<Item = u16>, operation: Refinement) -> u16 {
    match operation {
        Refinement::Grow => values.max().unwrap_or_default(),
        Refinement::Contract => values.min().unwrap_or_default(),
        Refinement::Feather => {
            let (sum, count) = values.fold((0_u32, 0_u32), |(sum, count), value| {
                (
                    sum.saturating_add(u32::from(value)),
                    count.saturating_add(1),
                )
            });
            sum.checked_div(count)
                .and_then(|result| u16::try_from(result).ok())
                .unwrap_or_default()
        }
    }
}

/// Resolve the tile address without indexing by pointer coordinates.
fn address(x: usize, y: usize) -> Option<(u32, usize)> {
    let column = x % TILE;
    let row = y % TILE;
    let x = u16::try_from(x.saturating_sub(column)).ok()?;
    let y = u16::try_from(y.saturating_sub(row)).ok()?;
    let [left, right] = x.to_le_bytes();
    let [low, high] = y.to_le_bytes();
    Some((
        u32::from_le_bytes([left, right, low, high]),
        row.saturating_mul(TILE).saturating_add(column),
    ))
}

/// Recover a tile origin from its packed coordinate pair.
fn origin(key: u32) -> [usize; 2] {
    let [a, b, c, d] = key.to_le_bytes();
    [
        usize::from(u16::from_le_bytes([a, b])),
        usize::from(u16::from_le_bytes([c, d])),
    ]
}

impl Mask {
    /// Export a grayscale 16-bit PNG with canvas placement.
    ///
    /// # Errors
    /// Returns invalid dimensions or an encoder or writer failure.
    pub fn write_png(&self, writer: impl std::io::Write) -> Result<(), String> {
        self.write_region_png(writer, self.bounds)
    }

    /// Export clipped coverage with the clipped region's reference placement.
    ///
    /// # Errors
    /// Returns out-of-bounds placement or an encoder or writer failure.
    pub(super) fn write_region_png(
        &self,
        writer: impl std::io::Write,
        region: Bounds,
    ) -> Result<(), String> {
        if super::intersection(region, self.bounds) != Some(region) {
            return Err("Mask export lies outside the retained canvas.".into());
        }
        let [x, y, width, height] = rect_values(region);
        let width = u32::try_from(width).map_err(|error| error.to_string())?;
        let height = u32::try_from(height).map_err(|error| error.to_string())?;
        let mut encoder = png::Encoder::new(writer, width, height);
        encoder.set_color(png::ColorType::Grayscale);
        encoder.set_depth(png::BitDepth::Sixteen);
        encoder
            .add_text_chunk("Pancake canvas origin".into(), format!("{x},{y}"))
            .map_err(|error| error.to_string())?;
        let mut writer = encoder.write_header().map_err(|error| error.to_string())?;
        let mut stream = writer.stream_writer().map_err(|error| error.to_string())?;
        let (columns, rows) = axes(region);
        for row in rows {
            for column in columns.clone() {
                std::io::Write::write_all(&mut stream, &self.at(column, row).to_be_bytes())
                    .map_err(|error| error.to_string())?;
            }
        }
        stream.finish().map_err(|error| error.to_string())?;
        writer.finish().map_err(|error| error.to_string())
    }

    /// Read a grayscale PNG at its recorded origin or the current crop's origin.
    ///
    /// # Errors
    /// Rejects unsupported encodings, invalid placement, or oversized masks.
    pub fn read_png(bytes: &[u8], crop: Bounds) -> Result<Self, String> {
        let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
        decoder.set_limits(png::Limits {
            bytes: super::MAX_HISTORY_BYTES,
        });
        let mut decoder = decoder.read_info().map_err(|error| error.to_string())?;
        let info = decoder.info();
        if info.color_type != png::ColorType::Grayscale
            || !matches!(
                info.bit_depth,
                png::BitDepth::Eight | png::BitDepth::Sixteen
            )
        {
            return Err("Choose an 8- or 16-bit grayscale PNG mask.".into());
        }
        let origin = if let Some(text) = info
            .uncompressed_latin1_text
            .iter()
            .find(|field| field.keyword == "Pancake canvas origin")
        {
            let (x, y) = text.text.split_once(',').ok_or("Invalid mask placement.")?;
            [
                x.parse().map_err(|_| "Invalid mask x origin.")?,
                y.parse().map_err(|_| "Invalid mask y origin.")?,
            ]
        } else {
            [crop.x(), crop.y()]
        };
        let width = usize::try_from(info.width).map_err(|error| error.to_string())?;
        let height = usize::try_from(info.height).map_err(|error| error.to_string())?;
        let [left, top] = origin;
        let bounds = Bounds::new(left, top, width, height)?;
        if super::intersection(bounds, crop) != Some(bounds) {
            return Err("The mask extends beyond the retained stack.".into());
        }
        let size = decoder.output_buffer_size().ok_or("Mask size overflow.")?;
        if size > super::MAX_HISTORY_BYTES {
            return Err("Mask exceeds the supported decoded size.".into());
        }
        let mut pixels = vec![0; size];
        let frame = decoder
            .next_frame(&mut pixels)
            .map_err(|error| error.to_string())?;
        let count = match frame.bit_depth {
            png::BitDepth::Eight => 1,
            png::BitDepth::Sixteen => 2,
            _ => return Err("Invalid retouch mask depth.".into()),
        };
        let mut mask = Self::empty(crop);
        for (index, sample) in pixels.chunks_exact(count).enumerate() {
            let value = match *sample {
                [pixel] => u16::from(pixel).saturating_mul(257),
                [hi, lo] => u16::from_be_bytes([hi, lo]),
                _ => return Err("Incomplete mask sample.".into()),
            };
            mask.set(
                left.saturating_add(index.checked_rem(width).ok_or("Missing mask width.")?),
                top.saturating_add(index.checked_div(width).ok_or("Missing mask width.")?),
                value,
            )?;
        }
        Ok(mask)
    }
}
