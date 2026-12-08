//! Admission for a complete output grid before allocating fusion state.

use crate::config::{AlignmentMode, JobSettings, Method};
use crate::registration::{Bounds, Coverage};
use crate::result_view::DepthEstimator;

/// Browsers keep their existing Wasm working-set ceiling on every adapter.
#[cfg(target_family = "wasm")]
pub(super) const BROWSER_WORKING_BYTES: usize = 3 * 1024 * 1024 * 1024;

/// Three simultaneous staging copies of one 1 MiB registration warp tile.
const WARP_SCRATCH_BYTES: u64 = 3 * 1024 * 1024 + 128;

/// Estimate a bracket using the same quarter/three-quarter partition as the stack plan.
///
/// The registration stage keeps two source copies plus one output. A slabbed
/// Parfait job holds both a slab accumulator and the final stack accumulator.
/// Attribution is optional and is admitted separately by the fusion engine.
/// # Errors
/// Returns invalid geometry or an unrepresentable working set.
pub(super) fn minimum_working_bytes(
    dimensions: [usize; 2],
    count: usize,
    settings: JobSettings,
    frame_bytes: usize,
    fusion_bytes: usize,
    preview_depth: bool,
) -> Result<u64, String> {
    let [width, height] = dimensions;
    let canvas = Bounds::new(0, 0, width, height)?;
    let uses_slabs = settings.method == Method::Parfait
        && settings.slab_size != 0
        && usize::try_from(settings.slab_size).is_ok_and(|size| size < count);
    let fusion = u64::try_from(fusion_bytes).map_err(|error| error.to_string())?;
    let fusion_budget = fusion
        .checked_mul(if uses_slabs { 8 } else { 4 })
        .ok_or("Fusion working set exceeds address space.")?
        .div_ceil(3);
    let registration_budget =
        if settings.alignment == AlignmentMode::Off && settings.alignment_correction.is_none() {
            0
        } else {
            let frame = u64::try_from(frame_bytes).map_err(|error| error.to_string())?;
            let coverage = u64::try_from(Coverage::working_bytes(canvas))
                .map_err(|error| error.to_string())?;
            frame
                .saturating_mul(3)
                .saturating_add(WARP_SCRATCH_BYTES)
                .saturating_add(coverage.saturating_mul(3))
                .saturating_mul(4)
        };
    let depth = if preview_depth {
        u64::try_from(DepthEstimator::working_bytes(canvas)).map_err(|error| error.to_string())?
    } else {
        0
    };
    fusion_budget
        .max(registration_budget)
        .checked_add(depth)
        .ok_or_else(|| "Stack working set exceeds address space.".into())
}

/// Resolve the standard or large native ceiling for the first-frame canvas.
/// # Errors
/// Returns a checked-capacity error before fusion when the large job cannot fit.
#[cfg(not(target_family = "wasm"))]
pub(super) fn native_budget(
    dimensions: [usize; 2],
    count: usize,
    settings: JobSettings,
    options: &super::Options,
) -> Result<usize, String> {
    if options.working_bytes != super::MAX_NATIVE_WORKING_BYTES {
        return Ok(options.working_bytes);
    }
    let estimate = super::MemoryEstimate::for_stack(dimensions, count, settings)?;
    let required = minimum_working_bytes(
        dimensions,
        count,
        settings,
        estimate.full_resolution_bytes,
        estimate.fusion_bytes,
        options.preview_depth,
    )?;
    let mut budget = usize::try_from(required)
        .map_err(|error| error.to_string())?
        .max(super::JOB_WORKING_BYTES);
    if budget > options.working_bytes {
        return Err(format!(
            "This full-resolution bracket needs {budget} bytes. The native job limit is {} bytes.",
            options.working_bytes
        ));
    }
    if budget > super::JOB_WORKING_BYTES
        && options.inspect_source
        && settings.method.supports_source_attribution()
        && (settings.slab_size == 0
            || usize::try_from(settings.slab_size).is_ok_and(|size| size >= count))
    {
        // For an unslabbed stack, the two attribution planes and packed
        // readback cost the same as one additional RGB float raster.
        let inspection = estimate
            .fusion_bytes
            .saturating_add(estimate.full_resolution_bytes);
        let wanted = minimum_working_bytes(
            dimensions,
            count,
            settings,
            estimate.full_resolution_bytes,
            inspection,
            options.preview_depth,
        )?;
        let wanted = usize::try_from(wanted).map_err(|error| error.to_string())?;
        budget = budget.max(wanted.min(options.working_bytes));
    }
    Ok(budget)
}

/// Check one capture against the browser's real buffer size and working budget.
///
/// Later captures receive a single-buffer check. The first establishes the
/// canvas and therefore the fusion footprint. Alignment-only reviews have no
/// fusion allocation.
/// # Errors
/// Returns an unsupported capture size or the resource needed to preserve its resolution.
#[cfg(target_family = "wasm")]
pub fn browser_capacity(
    dimensions: [usize; 2],
    count: usize,
    settings: JobSettings,
    first: bool,
    max_buffer_bytes: u64,
) -> Result<(), String> {
    let [width, height] = dimensions;
    let area = crate::image_io::checked_pixel_count(width, height)?;
    let packed = u64::try_from(area.saturating_mul(size_of::<[f32; 3]>()))
        .map_err(|error| error.to_string())?;
    if packed > max_buffer_bytes {
        return Err(format!(
            "{width} × {height} requires a {packed}-byte image buffer. This WebGPU adapter supports {max_buffer_bytes} bytes per buffer."
        ));
    }
    if first && !settings.check_frames {
        let estimate = super::MemoryEstimate::for_stack(dimensions, count, settings)?;
        let needed = minimum_working_bytes(
            dimensions,
            count,
            settings,
            estimate.full_resolution_bytes,
            estimate.fusion_bytes,
            true,
        )?;
        if needed > u64::try_from(BROWSER_WORKING_BYTES).map_err(|error| error.to_string())? {
            return Err(format!(
                "{width} × {height} needs {needed} bytes for this stack. The browser job limit is {BROWSER_WORKING_BYTES} bytes."
            ));
        }
    }
    Ok(())
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use super::native_budget;
    use crate::config::{AlignmentMode, JobSettings};
    use crate::job::{JOB_WORKING_BYTES, MAX_NATIVE_WORKING_BYTES, MemoryEstimate, Options};

    /// Capacity grows with the canvas, checked alignment, and concurrent slab states.
    /// # Errors
    /// Returns an unavailable native budget or an incorrect resource estimate.
    #[test]
    fn native_budget_adapts_without_loosening_an_explicit_limit() -> Result<(), String> {
        let options = Options::default();
        let default = JobSettings::default();
        let normal = [6_000, 4_000];
        let full_frame = [9_504, 6_336];
        let medium_format = [11_648, 8_736];
        let aligned = JobSettings {
            alignment: AlignmentMode::Translation,
            ..default
        };
        let slabs = JobSettings {
            slab_size: 2,
            ..aligned
        };
        let explicit = Options {
            working_bytes: 256 * 1024 * 1024,
            ..options.clone()
        };
        let full = native_budget(full_frame, 3, aligned, &options)?;
        let medium = native_budget(medium_format, 3, aligned, &options)?;
        let concurrent_slabs = native_budget(medium_format, 3, slabs, &options)?;
        let minimum = MemoryEstimate::for_stack(medium_format, 3, aligned)?;
        if native_budget(normal, 3, default, &options)? != JOB_WORKING_BYTES
            || full <= JOB_WORKING_BYTES
            || medium <= full
            || concurrent_slabs <= medium
            || concurrent_slabs > MAX_NATIVE_WORKING_BYTES
            || minimum.minimum_working_bytes != u64::try_from(medium).ok()
            || native_budget(full_frame, 3, aligned, &explicit)? != explicit.working_bytes
        {
            return Err(
                "Full-resolution budgets changed the base or exceeded a checked capacity.".into(),
            );
        }
        Ok(())
    }
}
