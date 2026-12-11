//! Shared configuration checks that do not depend on filesystem or device state.

use std::str::FromStr;

use super::{AlignmentMode, AlignmentReference, BitDepth, DevicePreference, JobSettings, Method};

/// Assert both directions of the documented spelling checks.
///
/// # Errors
/// Returns a mismatch or an unexpected successful parse.
fn names<T>(values: &[(&str, T)]) -> Result<(), String>
where
    T: Copy + std::fmt::Debug + PartialEq + FromStr<Err = &'static str>,
{
    for &(name, expected) in values {
        let actual = T::from_str(name)?;
        if actual != expected {
            return Err(format!(
                "{name}: expected {expected:?}, received {actual:?}"
            ));
        }
    }
    if T::from_str("unsupported").is_ok() {
        return Err("unknown spelling must fail".into());
    }
    Ok(())
}

/// Public flags expand to specific program settings.
///
/// # Errors
/// Returns a mismatch in a documented flag spelling.
#[test]
fn configuration_names() -> Result<(), String> {
    names(&[
        ("parfait", Method::Parfait),
        ("exposure_fusion", Method::ExposureFusion),
    ])?;
    names(&[("off", AlignmentMode::Off), ("auto", AlignmentMode::Auto)])?;
    names(&[
        ("first", AlignmentReference::First),
        ("middle", AlignmentReference::Middle),
        ("previous", AlignmentReference::Previous),
    ])?;
    names(&[
        ("auto", DevicePreference::Auto),
        ("cpu", DevicePreference::Cpu),
        ("gpu", DevicePreference::Gpu),
    ])?;
    names(&[("8", BitDepth::Eight), ("16", BitDepth::Sixteen)])
}

/// New stacks default to automatic alignment, anchor selection, and cropping.
///
/// # Errors
/// Returns an unexpected default or a selectable retired mode.
#[test]
fn automatic_alignment_is_the_default() -> Result<(), String> {
    let defaults = JobSettings::default();
    if defaults.alignment != AlignmentMode::Auto
        || defaults.alignment_reference != AlignmentReference::Auto
        || !defaults.auto_crop
    {
        return Err("new stacks should use automatic alignment, anchor selection, and crop".into());
    }
    if !super::options::ids(&AlignmentMode::CHOICES).eq(["off", "auto"]) {
        return Err("only Off and Auto should be selectable".into());
    }
    Ok(())
}

/// Opening saved settings from an older file produces an ordinary project.
///
/// # Errors
/// Returns a rejected file or an unexpected mode, anchor, or frame order.
#[test]
fn older_settings_migrate_to_an_editable_project() -> Result<(), String> {
    let region = [20_u8, 20, 80, 80];
    for (stored, current) in [
        ("translation", "auto"),
        ("euclidean", "auto"),
        ("similarity", "auto"),
        ("affine", "auto"),
        ("breathing", "auto"),
        ("perspective", "auto"),
        ("auto", "auto"),
        ("off", "off"),
    ] {
        for precision in [false, true] {
            let bytes = serde_json::to_vec(&serde_json::json!({
                "version": 1_u8,
                "inputs": ["near.tif", "far.tif"],
                "settings": {
                    "alignment": stored,
                    "alignment_reference": "previous",
                    "alignment_region": region,
                    "max_scale_step": 0.05_f64,
                    "max_precision": precision,
                    "review_frame": null
                }
            }))
            .map_err(|error| error.to_string())?;
            let project = crate::project::Project::decode(&bytes)?;
            if project.recipe.settings.auto_crop {
                return Err("a legacy project without a crop choice should keep its canvas".into());
            }
            let exported = project.encode()?;
            let reopened = crate::project::Project::decode(&exported)?;
            let saved =
                serde_json::to_value(&reopened.recipe).map_err(|error| error.to_string())?;
            let settings = saved
                .get("settings")
                .ok_or("Missing settings in the saved project.")?;
            if settings
                .get("alignment")
                .and_then(serde_json::Value::as_str)
                != Some(current)
                || reopened.recipe.settings.alignment_reference != AlignmentReference::Previous
                || reopened.recipe.settings.alignment_region != Some(region)
                || !reopened
                    .recipe
                    .included_paths()
                    .eq(["near.tif", "far.tif"].map(std::path::Path::new))
                || settings.get("max_scale_step").is_some()
                || settings.get("max_precision").is_some()
                || settings.get("review_frame").is_some()
            {
                return Err(format!(
                    "unexpected settings after migrating {stored}: {saved}"
                ));
            }
        }
    }
    Ok(())
}

/// The explicit Parfait option and the default must select the same method.
/// # Errors
/// Returns a missing option or an inconsistent default.
#[test]
fn parfait_is_the_default_focus_method() -> Result<(), String> {
    let parfait = Method::from_str("parfait")?;
    if parfait != JobSettings::default().method {
        return Err("Parfait should be the default method".into());
    }
    Ok(())
}

/// Reject retired methods at the shared settings boundary.
/// # Errors
/// Returns a retired method that still reaches the engine.
#[test]
fn retired_fusion_methods_are_rejected() -> Result<(), String> {
    for name in ["laplacian", "hybrid", "weighted_average", "depth_map"] {
        if Method::from_str(name) != Err("expected parfait or exposure_fusion") {
            return Err(format!("unexpected response for retired method {name}"));
        }
    }
    Ok(())
}

/// Check valid and invalid ranges before filesystem access.
///
/// # Errors
/// Returns an incorrect acceptance or a missing diagnostic.
#[test]
fn settings_reject_invalid_values() -> Result<(), String> {
    let defaults = JobSettings::default();
    defaults.validate()?;
    JobSettings {
        slab_size: 40,
        slab_overlap: 4,
        ..defaults
    }
    .validate()?;
    JobSettings {
        device: DevicePreference::Gpu,
        gpu_id: Some(0),
        ..defaults
    }
    .validate()?;
    JobSettings {
        device: DevicePreference::Cpu,
        ..defaults
    }
    .validate()?;
    JobSettings {
        kernel_size: 63,
        pyramid_levels: 32,
        scale_factor: 128,
        slab_size: 4096,
        slab_overlap: 4095,
        quality: 100,
        ..defaults
    }
    .validate()?;
    invalid_settings(defaults)
}

/// Test all invalid bounds in isolation.
///
/// # Errors
/// Returns the invalid setting that reached execution.
fn invalid_settings(defaults: JobSettings) -> Result<(), String> {
    for (settings, flag) in [
        (
            JobSettings {
                kernel_size: 0,
                ..defaults
            },
            "--kernel-size",
        ),
        (
            JobSettings {
                kernel_size: 64,
                ..defaults
            },
            "--kernel-size",
        ),
        (
            JobSettings {
                pyramid_levels: 33,
                ..defaults
            },
            "--pyramid-levels",
        ),
        (
            JobSettings {
                scale_factor: 0,
                ..defaults
            },
            "--scale-factor",
        ),
        (
            JobSettings {
                quality: 101,
                ..defaults
            },
            "--quality",
        ),
        (
            JobSettings {
                slab_size: 1,
                ..defaults
            },
            "--slab-size",
        ),
        (
            JobSettings {
                slab_size: 4097,
                ..defaults
            },
            "--slab-size",
        ),
        (
            JobSettings {
                slab_size: 2,
                slab_overlap: 2,
                ..defaults
            },
            "--slab-overlap",
        ),
        (
            JobSettings {
                device: DevicePreference::Cpu,
                gpu_id: Some(0),
                ..defaults
            },
            "--gpu-id",
        ),
    ] {
        if !settings
            .validate()
            .err()
            .is_some_and(|error| error.contains(flag))
        {
            return Err(format!("expected diagnostic for {flag} in {settings:?}"));
        }
    }
    Ok(())
}

/// An interrupted directory stream must identify the directory and return an error.
///
/// # Errors
/// Returns a parser or missing diagnostic error.
#[test]
fn failed_directory_read_keeps_its_path() -> Result<(), String> {
    let directory = std::path::Path::new("failed-directory");
    let matcher = glob::Pattern::new("*.png").map_err(|error| error.to_string())?;
    let error = std::io::Error::other("directory read interrupted");
    let mut output = Vec::new();
    let outcome = super::paths::scan_entries(
        &mut std::iter::once(Err(error)),
        directory,
        &matcher,
        &mut std::iter::repeat_n((), 1),
        &mut output,
    );
    let expected = Err("cannot access input failed-directory: directory read interrupted".into());
    if outcome != expected || !output.is_empty() {
        return Err(format!("directory iterator error was lost: {outcome:?}"));
    }
    Ok(())
}
