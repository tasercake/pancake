//! Native CPU coverage of every real stack method, reports, references and crop.

use std::path::{Path, PathBuf};

use pancake::config::{
    AlignmentMode, AlignmentReference, BitDepth, DevicePreference, JobConfig, JobSettings, Method,
};
use pancake::fusion::{automatic_parameters, slab_ranges};
use pancake::image_io::{RgbImage, decode, export};
use pancake::job::{Generation, JobControl, Options, StackResult, run, run_controlled};
use pancake::registration::Affine;
use pancake::runtime::Backend;

/// Recover perspective across the full image and report the map used for fusion.
/// # Errors
/// Returns a fixture, registration or landmark residual error.
#[test]
fn perspective_recovers_a_well_constrained_plane() -> Result<(), String> {
    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
    let render = |moving| {
        let pixels = (0_u16..144)
            .flat_map(|row| {
                (0_u16..192).flat_map(move |column| {
                    let (u, v) = (f32::from(column), f32::from(row));
                    let x = if moving {
                        (u - 4.0) / 0.000_67_f32.mul_add(-u, 1.0)
                    } else {
                        u
                    };
                    let y = if moving {
                        v.mul_add(0.000_67_f32.mul_add(x, 1.0), 2.0)
                    } else {
                        v
                    };
                    let wave = (0.17_f32.mul_add(x, 0.13 * y) + (0.07 * y).sin()).sin()
                        + 0.014_f32.mul_add(x, 0.000_8_f32.mul_add(x, 0.53) * y).cos()
                        + (0.27_f32.mul_add(x, 0.06 * y) + (0.06 * x).cos()).sin();
                    [0.15_f32.mul_add(wave, 0.5); 3]
                })
            })
            .collect::<Vec<_>>();
        RgbImage::new(192, 144, pixels)
    };
    let files = create_sources(directory.path(), [&render(false)?, &render(true)?])?;
    let settings = JobSettings {
        alignment: "perspective".parse()?,
        device: DevicePreference::Cpu,
        max_precision: true,
        ..JobSettings::default()
    };
    let result = run(
        JobConfig::new(&files, None, settings)?,
        &Options::default(),
        |_| {},
    )
    .map_err(|error| error.to_string())?;
    let report: serde_json::Value =
        serde_json::from_str(&result.frame_review().json()?).map_err(|error| error.to_string())?;
    let frame = report
        .get("frames")
        .and_then(|frames| frames.get(1))
        .ok_or("Missing moving frame evidence.")?;
    let Some(map) = frame.get("projective_transform") else {
        return Err(format!(
            "Perspective fit did not record the applied projective map: {frame}"
        ));
    };
    let [x_row, y_row, w_row]: [[f64; 3]; 3] =
        serde_json::from_value(map.clone()).map_err(|error| error.to_string())?;
    let landmarks: [[f64; 2]; 4] = [
        [20.0_f64, 20.0],
        [161.0, 24.0],
        [32.0, 121.0],
        [164.0, 112.0],
    ];
    for [x, y] in landmarks {
        let at = |[a, b, c]: [f64; 3]| a.mul_add(x, b.mul_add(y, c));
        let w = at(w_row);
        let expected = 0.000_67_f64.mul_add(x, 1.0);
        let error =
            (at(x_row) / w - (x + 4.0) / expected).hypot(at(y_row) / w - (y - 2.0) / expected);
        require(
            error < 0.55_f64,
            &format!("Perspective residual {error} at ({x}, {y})."),
        )?;
    }
    Ok(())
}

/// Match the common part of an original with a narrower field of view.
/// # Errors
/// Returns source setup or a geometry and fallback mismatch.
#[test]
fn mixed_aspect_registration_uses_the_shared_scene() -> Result<(), String> {
    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
    let reference = textured(192, 144, 0)?;
    let mut samples = Vec::new();
    for row in reference.samples().as_chunks::<{ 192 * 3 }>().0 {
        samples.extend_from_slice(row.get(13 * 3..173 * 3).ok_or("Missing shared scene.")?);
    }
    let source = RgbImage::new(160, 144, samples)?;
    let files = create_sources(directory.path(), [&reference, &source])?;
    let settings = JobSettings {
        alignment: AlignmentMode::Translation,
        device: DevicePreference::Cpu,
        max_precision: true,
        ..JobSettings::default()
    };
    let result = run(
        JobConfig::new(&files, None, settings)?,
        &Options::default(),
        |_| {},
    )
    .map_err(|error| error.to_string())?;
    let map = result
        .source_transform(1)
        .ok_or("No affine map for mixed framing.")?;
    let [[a, _, tx], [_, d, ty]] = map.matrix();
    require(
        (tx + 13.0).abs() < 0.3
            && ty.abs() < 0.3
            && (a - 1.0).abs() < f32::EPSILON
            && (d - 1.0).abs() < f32::EPSILON
            && result
                .frame_review()
                .frames
                .get(1)
                .is_some_and(|frame| frame.fallback_issue().is_none()),
        &format!("Mixed framing lost the shared translation: {map:?}"),
    )
}

/// Track the shared scene when a moving foreground object dominates brightness.
/// # Errors
/// Returns a fixture, fusion, or independent geometry mismatch.
#[test]
fn auto_recovers_from_occlusion_using_independent_patches() -> Result<(), String> {
    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
    let expected = [5.3_f32, -3.4_f32];
    let render = |moving| {
        let pixels = (0_u16..192)
            .flat_map(|row| {
                (0_u16..256).flat_map(move |column| {
                    let [x, y] = if moving {
                        [
                            f32::from(column) - expected[0],
                            f32::from(row) - expected[1],
                        ]
                    } else {
                        [f32::from(column), f32::from(row)]
                    };
                    let broad = (0.16_f32.mul_add(x, 0.11 * y) + (0.08 * y).sin()).sin();
                    let cross = 0.012_f32.mul_add(x, 0.000_9_f32.mul_add(x, 0.23) * y).cos();
                    let fine = (0.23_f32.mul_add(x, 0.09 * y) + (0.05 * x).cos()).sin();
                    let detail = 0.7_f32.mul_add(fine, 0.8_f32.mul_add(cross, broad));
                    let value = if moving && (52..173).contains(&column) && (58..153).contains(&row)
                    {
                        0.96
                    } else {
                        0.065_f32.mul_add(detail, 0.29)
                    };
                    [value; 3]
                })
            })
            .collect::<Vec<_>>();
        RgbImage::new(256, 192, pixels)
    };
    let files = create_sources(directory.path(), [&render(false)?, &render(true)?])?;
    let settings = JobSettings {
        alignment: AlignmentMode::Auto,
        alignment_reference: AlignmentReference::First,
        device: DevicePreference::Cpu,
        max_precision: true,
        ..JobSettings::default()
    };
    let result = run(
        JobConfig::new(&files, None, settings)?,
        &Options::default(),
        |_| {},
    )
    .map_err(|error| error.to_string())?;
    let applied = result
        .source_mapping(1)
        .ok_or("Missing applied source map.")?;
    for [x, y] in [[22.0_f32, 32.0_f32], [201.0, 35.0], [218.0, 154.0]] {
        let [u, v] = applied
            .point(x, y)
            .ok_or("The map does not cover the landmark.")?;
        require(
            (u - x - expected[0]).hypot(v - y - expected[1]) < 0.4,
            &format!(
                "Occluded frame used {applied:?} at ({x}, {y}): {:?}",
                result.frame_review().frames.get(1)
            ),
        )?;
    }
    Ok(())
}

/// Prefer the observable background when a fixed foreground biases a nearby link.
/// # Errors
/// Returns a source, fusion, or independently measured geometry mismatch.
#[test]
fn auto_resolves_a_conflicting_occlusion_link_on_shared_anchor_detail() -> Result<(), String> {
    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
    let mut state = 29_u32;
    let mut random = || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let [_, _, low, high] = state.to_le_bytes();
        f32::from(u16::from_le_bytes([low, high])) / 65_535.0
    };
    let blobs: Vec<_> = (0_u16..145)
        .map(|_| {
            (
                [384.0 * random(), 288.0 * random()],
                [
                    22.0_f32.mul_add(random(), 3.0),
                    23.0_f32.mul_add(random(), 3.0),
                ],
                0.26_f32.mul_add(random(), -0.13),
            )
        })
        .collect();
    let render = |number: u16| {
        let displacement = f32::from(number);
        let pixels = (0_u16..288)
            .flat_map(|row| {
                let blobs = &blobs;
                (0_u16..384).flat_map(move |column| {
                    let x = (-3.25_f32).mul_add(displacement, f32::from(column));
                    let y = 2.2_f32.mul_add(displacement, f32::from(row));
                    let value = if number > 0
                        && (119..264).contains(&column)
                        && (104..178).contains(&row)
                    {
                        0.75
                    } else if (0.0..=383.0).contains(&x) && (0.0..=287.0).contains(&y) {
                        let tone =
                            blobs
                                .iter()
                                .fold(0.46_f32, |sum, &([cx, cy], [rx, ry], amplitude)| {
                                    let dx = (x - cx) / rx;
                                    let dy = (y - cy) / ry;
                                    amplitude.mul_add((-0.5 * dx.mul_add(dx, dy * dy)).exp(), sum)
                                });
                        let wave = 0.17_f32.mul_add(x, 0.11 * y) + (0.023 * x).cos();
                        0.04_f32.mul_add(wave.cos(), tone).clamp(0.04, 0.96)
                    } else {
                        0.0
                    };
                    [value; 3]
                })
            })
            .collect();
        RgbImage::new(384, 288, pixels)
    };
    let inputs = create_sources(directory.path(), [&render(0)?, &render(1)?, &render(2)?])?;
    let settings = JobSettings {
        alignment: AlignmentMode::Auto,
        alignment_reference: AlignmentReference::First,
        max_precision: true,
        device: DevicePreference::Cpu,
        ..JobSettings::default()
    };
    let result = run(
        JobConfig::ordered(&inputs, None, settings)?,
        &Options::default(),
        |_| {},
    )
    .map_err(|error| error.to_string())?;
    let map = result
        .source_mapping(2)
        .ok_or("Missing applied map for the occluded frame.")?;
    for [x, y] in [
        [48.0_f32, 48.0_f32],
        [291.0, 51.0],
        [51.0, 222.0],
        [324.0, 236.0],
    ] {
        let [u, v] = map
            .point(x, y)
            .ok_or("The landmark maps outside finite coordinates.")?;
        require(
            (u - x - 6.5).hypot(v - y + 4.4) <= 0.35,
            &format!("Shared background fits disagree at ({x}, {y}) with map {map:?}."),
        )?;
    }
    require(
        result.source_count() == 3,
        "The review omitted an original capture.",
    )
}

/// Auto selects an informative anchor while retaining a flat first capture.
/// # Errors
/// Returns a bad source, fusion failure or an unsupported anchor selection.
#[test]
fn automatic_reference_uses_the_observable_bracket() -> Result<(), String> {
    use pancake::job::RegistrationStatus;
    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
    let flat = RgbImage::new(96, 72, vec![0.25; 96 * 72 * 3])?;
    let images = [
        textured(96, 72, 0)?,
        textured(96, 72, 2)?,
        textured(96, 72, 4)?,
        textured(96, 72, 6)?,
    ];
    let [a, b, c, d] = &images;
    let paths = create_sources(directory.path(), [&flat, a, b, c, d])?;
    let settings = JobSettings {
        alignment: AlignmentMode::Auto,
        alignment_reference: AlignmentReference::Auto,
        device: DevicePreference::Cpu,
        ..JobSettings::default()
    };
    let result = run(
        JobConfig::new(&paths, None, settings)?,
        &Options::default(),
        |_| {},
    )
    .map_err(|error| error.to_string())?;
    let report = result.frame_review();
    let anchor = report
        .frames
        .iter()
        .position(|frame| frame.status == RegistrationStatus::Reference)
        .ok_or("Auto did not mark its reference.")?;
    require(
        anchor != 0 && result.source_count() == 5,
        "Auto used the flat first frame or omitted it.",
    )?;
    require(
        report
            .frames
            .first()
            .is_some_and(|frame| frame.fallback_issue().is_some())
            && result.source_transform(0) == Some(Affine::IDENTITY),
        "Auto failed to keep the flat frame at original placement.",
    )?;
    let offset = |index: usize| [0.0_f32, 0.0, 2.0, 4.0, 6.0].get(index).copied();
    for index in 1..report.frames.len() {
        let expected = offset(index).ok_or("Missing input shift.")?
            - offset(anchor).ok_or("Missing anchor shift.")?;
        let [[_, _, tx], [_, _, ty]] = result
            .source_transform(index)
            .ok_or("Missing automatic affine transform.")?
            .matrix();
        require(
            (tx - expected).abs() < 0.35 && ty.abs() < 0.35,
            &format!(
                "Auto frame {index} applied ({tx}, {ty}), expected ({expected}, 0) against {anchor}."
            ),
        )?;
    }
    let fixed = JobSettings {
        alignment_reference: AlignmentReference::First,
        ..settings
    };
    let fixed = run(
        JobConfig::new(&paths, None, fixed)?,
        &Options::default(),
        |_| {},
    )
    .map_err(|error| error.to_string())?;
    require(
        fixed
            .frame_review()
            .frames
            .first()
            .is_some_and(|frame| frame.status == RegistrationStatus::Reference),
        "Auto replaced the explicitly selected first reference.",
    )
}

/// Reuse the registered pixels in a slab overlap after the original has been consumed.
/// # Errors
/// Returns an input, fusion or replay mismatch.
#[test]
fn slab_reuses_the_warp_of_the_shared_frame() -> Result<(), String> {
    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
    let a = textured(63, 49, 0)?;
    let b = textured(63, 49, 3)?;
    let paths = create_sources(directory.path(), [&a, &b, &a])?;
    let shared = paths.get(1).ok_or("Missing shared original.")?;
    let settings = JobSettings {
        alignment: AlignmentMode::Translation,
        device: DevicePreference::Cpu,
        max_precision: true,
        slab_size: 2,
        slab_overlap: 1,
        ..JobSettings::default()
    };
    let mut removed = None;
    let result = run(
        JobConfig::new(&paths, None, settings)?,
        &Options::default(),
        |snapshot| {
            if snapshot.completed == 2 && removed.is_none() {
                removed = Some(std::fs::remove_file(shared));
            }
        },
    )
    .map_err(|error| error.to_string())?;
    removed
        .ok_or("The first slab did not finish.")?
        .map_err(|error| error.to_string())?;
    require(
        result.source_count() == 3
            && result
                .source_transform(1)
                .is_some_and(|map| map != Affine::IDENTITY),
        "The shared registered frame did not enter both slabs.",
    )
}

/// Exercise real in-memory results, exposure and focus streams, auto and slabs.
///
/// # Errors
///
/// Returns invalid resources, numerical results or public result metadata.
#[test]
fn every_method_preserves_a_textured_identity_stack() -> Result<(), String> {
    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
    let width = 23;
    let height = 17;
    let image = textured(width, height, 0)?;
    let sources = create_sources(directory.path(), [&image, &image, &image, &image, &image])?;
    let canonical_sources = sources
        .iter()
        .map(std::fs::canonicalize)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    let reference = decode(sources.first().ok_or("missing first input")?)?;
    for method in [Method::Parfait, Method::ExposureFusion] {
        let settings = JobSettings {
            method,
            auto: true,
            quality_report: true,
            slab_size: 3,
            slab_overlap: 1,
            device: DevicePreference::Cpu,
            ..JobSettings::default()
        };
        let request = JobConfig::new(&sources, None, settings)?;
        let mut completed = Vec::new();
        let result = run(request, &Options::default(), |snapshot| {
            completed.push(snapshot.completed);
        })
        .map_err(|error| error.to_string())?;
        require(
            completed == [1, 2, 3, 4, 5],
            "overlap counted an original more than once",
        )?;
        require(
            result.sources() == canonical_sources
                && result.settings() == &settings
                && result.backend() == Backend::Cpu
                && result.warnings().is_empty()
                && result.crop() == result.canvas()
                && result.safe_crop() == Some(result.canvas())
                && result.source_transform(5).is_none(),
            "in-memory result lost geometry or job metadata",
        )?;
        require(
            result
                .sharpness()
                .is_some_and(|value| value.is_finite() && value > 0.0),
            "textured output has no real sharpness report",
        )?;
        require(
            close_samples(result.image().samples(), reference.samples(), 0.000_015),
            "identity stack changed samples",
        )?;
    }
    Ok(())
}

/// Slabs cover ordered inputs and retain overlap, including a short final slab.
///
/// # Errors
/// Returns a slab or automatic-parameter validation error.
#[test]
fn slab_geometry_and_scale_aware_parameters() -> Result<(), String> {
    if slab_ranges(9, 4, 1)? != [0..4, 3..7, 6..9] {
        return Err("incorrect overlapping slabs".to_owned());
    }
    if slab_ranges(9, 0, 0)? != std::iter::once(0..9).collect::<Vec<_>>() {
        return Err("disabled slabs changed frame order".to_owned());
    }
    if !matches!(slab_ranges(9, 4, 4), Err(error) if error.contains("overlap")) {
        return Err("nonadvancing overlap was accepted".to_owned());
    }
    if !matches!(slab_ranges(1, 1, 0), Err(error) if error.contains("size")) {
        return Err("invalid one-frame slab size was accepted".to_owned());
    }
    let small = automatic_parameters(33, 19, 9)?;
    let large = automatic_parameters(6000, 4000, 50)?;
    if small.kernel_size >= large.kernel_size || small.pyramid_levels >= large.pyramid_levels {
        return Err("automatic tuning ignored stack dimensions".to_owned());
    }
    Ok(())
}

/// Run actual registration models on a shifted source series and crop the output.
///
/// # Errors
///
/// Returns source preparation, registration or retained-result errors.
#[test]
fn registration_preserves_all_reference_conventions_and_crop() -> Result<(), String> {
    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
    let original = textured(63, 49, 0)?;
    let shifted = textured(63, 49, 3)?;
    let inputs = create_sources(directory.path(), [&original, &shifted, &original])?;
    for (mode, reference) in [
        (AlignmentMode::Translation, AlignmentReference::First),
        (AlignmentMode::Euclidean, AlignmentReference::Middle),
        (AlignmentMode::Similarity, AlignmentReference::Previous),
        (AlignmentMode::Affine, AlignmentReference::First),
        (AlignmentMode::Breathing, AlignmentReference::Previous),
    ] {
        let settings = JobSettings {
            method: Method::Parfait,
            alignment: mode,
            alignment_reference: reference,
            bit_depth: BitDepth::Sixteen,
            device: DevicePreference::Cpu,
            auto_crop: true,
            max_precision: true,
            ..JobSettings::default()
        };
        let previous = reference == AlignmentReference::Previous;
        let output = directory.path().join(format!("{mode:?}.png"));
        let events = directory.path().join(format!("{mode:?}.jsonl"));
        let request = JobConfig::new(&inputs, previous.then(|| output.clone()), settings)?;
        let options = Options {
            events_path: previous.then(|| events.clone()),
            ..Options::default()
        };
        let result = run(request, &options, |_| {}).map_err(|error| error.to_string())?;
        let canvas = result.canvas();
        let crop = result.crop();
        let transform = result
            .source_transform(1)
            .ok_or("missing registered source")?;
        let matrix = transform.matrix();
        let [[_, _, shift_x], [_, _, shift_y]] = matrix;
        require(
            matrix.into_iter().flatten().all(f32::is_finite),
            "registered transform is not finite",
        )?;
        if reference == AlignmentReference::Middle {
            require(
                shift_x.abs() < 0.05 && shift_y.abs() < 0.05,
                "middle reference moved itself",
            )?;
        } else {
            require(
                (2.0..=4.0).contains(&shift_x) && shift_y.abs() < 1.0,
                "registration lost the independent three-pixel shift",
            )?;
        }
        require(
            crop.width() < canvas.width()
                && crop.width() == result.image().width()
                && crop.height() == result.image().height()
                && result.safe_crop() == Some(crop),
            "auto-crop lost the rectangle retained with the full-precision result",
        )?;
        if previous {
            check_previous_completion(&result, &events, &output)?;
        }
    }
    Ok(())
}

/// Verify the relative +3 and −3 steps independently of the common source maps.
///
/// # Errors
///
/// Returns observer, file, geometry or sample mismatch errors.
fn check_previous_completion(
    result: &StackResult,
    events: &Path,
    output: &Path,
) -> Result<(), String> {
    let line = std::fs::read_to_string(events).map_err(|error| error.to_string())?;
    let event: serde_json::Value =
        serde_json::from_str(&line).map_err(|error| error.to_string())?;
    require(
        event.get("event").and_then(serde_json::Value::as_str) == Some("stack_complete")
            && event.get("completed").and_then(serde_json::Value::as_bool) == Some(true)
            && event
                .get("actual_backend")
                .and_then(serde_json::Value::as_str)
                == Some("cpu"),
        "previous-reference observer did not describe a completed CPU export",
    )?;
    let steps = event
        .get("sequential_transforms")
        .ok_or("completion lost its sequential transforms")?;
    let [first, forward, backward]: [[[f32; 3]; 2]; 3] =
        serde_json::from_value(steps.clone()).map_err(|error| error.to_string())?;
    let [[_, _, forward_x], [_, _, forward_y]] = forward;
    let [[_, _, backward_x], [_, _, backward_y]] = backward;
    require(
        first == Affine::IDENTITY.matrix()
            && (2.0_f32..=4.0_f32).contains(&forward_x)
            && forward_y.abs() < 1.0_f32
            && (-4.0_f32..=-2.0_f32).contains(&backward_x)
            && backward_y.abs() < 1.0_f32,
        &format!("previous-reference sequential steps must track +3 then -3 pixels: {steps}"),
    )?;
    let [[_, _, common_x], [_, _, common_y]] = result
        .source_transform(2)
        .ok_or("missing common map for the returning source")?
        .matrix();
    require(
        result.source_transform(0) == Some(Affine::IDENTITY)
            && common_x.abs() < 1.0_f32
            && common_y.abs() < 1.0_f32,
        "returning source did not restore its original common-canvas position",
    )?;
    let exported = decode(output)?;
    require(
        exported.width() == result.image().width()
            && exported.height() == result.image().height()
            && close_samples(exported.samples(), result.image().samples(), 0.000_016_f32),
        "published sixteen-bit crop disagrees with the retained registration result",
    )
}

/// Keep a textureless frame in fusion and recover the trajectory across it.
///
/// # Errors
///
/// Returns a missing fit record, missing export, or unexpected recovered geometry.
#[test]
fn previous_reference_reports_a_flat_frame_and_recovers_after_it() -> Result<(), String> {
    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
    let first = textured(63, 49, 0)?;
    let flat = RgbImage::new(63, 49, vec![0.5; 63 * 49 * 3])?;
    let last = textured(63, 49, 3)?;
    let inputs = create_sources(directory.path(), [&first, &flat, &last])?;
    let output = directory.path().join("stack.png");
    let event_path = directory.path().join("stack.jsonl");
    let settings = JobSettings {
        method: Method::Parfait,
        alignment: AlignmentMode::Translation,
        alignment_reference: AlignmentReference::Previous,
        review_policy: pancake::config::ReviewPolicy::AllowWarnings,
        device: DevicePreference::Cpu,
        max_precision: true,
        ..JobSettings::default()
    };
    let result = run(
        JobConfig::new(&inputs, Some(output.clone()), settings)?,
        &Options {
            events_path: Some(event_path.clone()),
            ..Options::default()
        },
        |_| {},
    )
    .map_err(|error| error.to_string())?;
    let observation = std::fs::read_to_string(event_path).map_err(|error| error.to_string())?;
    let event: serde_json::Value =
        serde_json::from_str(&observation).map_err(|error| error.to_string())?;
    let rows = event
        .get("registration")
        .ok_or("missing per-frame alignment outcomes")?;
    let records: Vec<pancake::job::FrameReview> =
        serde_json::from_value(rows.clone()).map_err(|error| error.to_string())?;
    let [anchor, failed, recovered] = records.as_slice() else {
        return Err("completion omitted a source".into());
    };
    require(
        output.is_file()
            && anchor.status == pancake::job::RegistrationStatus::Reference
            && failed.fallback_issue() == Some(pancake::registration::AlignmentIssue::LowDetail)
            && failed.reference == Some(0)
            && recovered.status == pancake::job::RegistrationStatus::Aligned
            && recovered.reference == Some(0)
            && result.source_transform(1) == Some(Affine::IDENTITY),
        &format!("unexpected alignment outcomes: {records:?}"),
    )?;
    let [[_, _, dx], [_, _, dy]] = result
        .source_transform(2)
        .ok_or("missing final map")?
        .matrix();
    require(
        (2.0..=4.0).contains(&dx) && dy.abs() < 1.0,
        "a rejected frame broke the previous-reference trajectory",
    )
}

/// Choose an observable anchor and retain the captured order when a reference is flat.
///
/// # Errors
/// Returns an unrecognized reference mode, a failed stack, or incorrect applied maps.
#[test]
fn automatic_reference_uses_shared_detail_instead_of_a_flat_first_capture() -> Result<(), String> {
    use pancake::job::RegistrationStatus;

    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
    let original = textured(113, 95, 0)?;
    let shifted = textured(113, 95, 3)?;
    let flat = RgbImage::new(113, 95, vec![0.5; 113 * 95 * 3])?;
    let inputs = create_sources(directory.path(), [&flat, &original, &shifted, &original])?;
    let settings = JobSettings {
        alignment: AlignmentMode::Translation,
        alignment_reference: "auto".parse().map_err(str::to_owned)?,
        device: DevicePreference::Cpu,
        ..JobSettings::default()
    };
    let result = run(
        JobConfig::ordered(&inputs, None, settings)?,
        &Options::default(),
        |_| {},
    )
    .map_err(|error| error.to_string())?;
    let review = result.frame_review();
    let [flat, original, shifted, last] = review.frames.as_slice() else {
        return Err("Automatic reference changed capture order or membership.".into());
    };
    let delta = |frame: &pancake::job::FrameReview| [frame.transform[0][2], frame.transform[1][2]];
    let [ox, oy] = delta(original);
    let [sx, sy] = delta(shifted);
    let [lx, ly] = delta(last);
    require(
        flat.status == RegistrationStatus::Uncertain
            && [original, shifted, last]
                .iter()
                .any(|frame| frame.status == RegistrationStatus::Reference)
            && (sx - ox - 3.0).abs() < 0.5
            && (sy - oy).abs() < 0.5
            && (ox - lx).abs().max((oy - ly).abs()) < 0.5,
        &format!("Automatic reference lost three-pixel shared geometry: {review:?}"),
    )
}

/// Recover a frame whose visible detail matches a neighbor more strongly than the anchor.
///
/// # Errors
/// Returns an invalid stack or incorrect verified relative motion.
#[test]
fn automatic_reference_recovers_a_link_the_fixed_anchor_cannot_support() -> Result<(), String> {
    use pancake::job::RegistrationStatus;

    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
    let anchor = changing_texture(0.0, 0.0)?;
    let bridge = changing_texture(25.0, 3.0)?;
    let distant = changing_texture(50.0, 6.0)?;
    let inputs = create_sources(
        directory.path(),
        [&anchor, &anchor, &anchor, &bridge, &distant],
    )?;
    let check = |alignment_reference| -> Result<pancake::job::FrameReview, String> {
        let settings = JobSettings {
            alignment: AlignmentMode::Translation,
            alignment_reference,
            check_frames: true,
            device: DevicePreference::Cpu,
            ..JobSettings::default()
        };
        let result = run(
            JobConfig::ordered(&inputs, None, settings)?,
            &Options::default(),
            |_| {},
        )
        .map_err(|error| error.to_string())?;
        result
            .frame_review()
            .frames
            .pop()
            .ok_or_else(|| "Missing late capture outcome.".into())
    };
    let direct = check(AlignmentReference::Middle)?;
    let recovered = check(AlignmentReference::Auto)?;
    let [[_, _, horizontal], [_, _, vertical]] = recovered.transform;
    require(
        direct.status == RegistrationStatus::Uncertain
            && recovered.status == RegistrationStatus::Aligned
            && recovered.reference == Some(3)
            && (horizontal - 6.0).abs().max(vertical.abs()) < 0.5,
        &format!("Expected an alternate reference near six pixels: {direct:?}, {recovered:?}"),
    )
}

/// Blend two independent, nonrepeating texture fields under a known translation.
/// # Errors
/// Returns invalid fixture sample bounds.
fn changing_texture(angle: f32, translation: f32) -> Result<RgbImage, String> {
    let [width, height] = [187_u16, 149];
    let (mix_b, mix_a) = angle.to_radians().sin_cos();
    let mut values = Vec::new();
    for y in (0..height).map(f32::from) {
        for x in (0..width).map(f32::from) {
            let x = x - translation;
            let texture_a = 0.12_f32
                .mul_add(x, 0.13_f32.mul_add(y, 0.002 * x * y))
                .sin();
            let detail_a = 0.16_f32
                .mul_add(x, (-0.07_f32).mul_add(y, 0.004 * y * y))
                .sin();
            let texture_b = 0.05_f32
                .mul_add(x, (-0.18_f32).mul_add(y, 0.003 * x * x))
                .sin();
            let detail_b = 0.08_f32
                .mul_add(x, 0.19_f32.mul_add(y, 0.003 * y * y))
                .sin();
            let texture_a = 0.72_f32.mul_add(detail_a, texture_a);
            let texture_b = 0.72_f32.mul_add(detail_b, texture_b);
            let mixed = mix_a.mul_add(texture_a, mix_b * texture_b);
            let sample = 40.0_f32.mul_add(mixed, 128.0).round() / 255.0;
            values.extend([sample; 3]);
        }
    }
    RgbImage::new(usize::from(width), usize::from(height), values)
}

/// A failed warp uses the original pixels when the fusion buffer still fits.
///
/// # Errors
/// Returns an incorrect fallback, missing source, or failed stack.
#[test]
fn bounded_warp_failure_keeps_both_frames_in_fusion() -> Result<(), String> {
    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
    let first = textured(63, 49, 0)?;
    let shifted = textured(63, 49, 3)?;
    let inputs = create_sources(directory.path(), [&first, &shifted])?;
    let settings = JobSettings {
        alignment: AlignmentMode::Translation,
        device: DevicePreference::Cpu,
        max_precision: true,
        ..JobSettings::default()
    };
    // Both thumbnails and the working fusion accumulator fit within their
    // shares, but the full RGB warp does not fit its quarter of the budget.
    let options = Options {
        working_bytes: 640_000,
        ..Options::default()
    };
    let result = run(JobConfig::new(&inputs, None, settings)?, &options, |_| {})
        .map_err(|error| error.to_string())?;
    let control = run(
        JobConfig::new(
            &inputs,
            None,
            JobSettings {
                alignment: AlignmentMode::Off,
                ..settings
            },
        )?,
        &options,
        |_| {},
    )
    .map_err(|error| error.to_string())?;
    require(
        result
            .frame_review()
            .frames
            .get(1)
            .and_then(pancake::job::FrameReview::fallback_issue)
            == Some(pancake::registration::AlignmentIssue::WarpUnavailable)
            && result.source_transform(1) == Some(Affine::IDENTITY)
            && close_samples(result.image().samples(), control.image().samples(), 0.0),
        "fusion did not use the original frame after a bounded warp failed",
    )
}

/// Process differently sized originals both with and without registration.
///
/// # Errors
///
/// Returns invalid source, geometry or size-normalization error.
#[test]
fn mixed_inputs_use_the_first_frame_canvas() -> Result<(), String> {
    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
    let first = RgbImage::new(33, 25, [0.1, 0.5, 0.9].repeat(825))?;
    let second = RgbImage::new(31, 21, [0.1, 0.5, 0.9].repeat(651))?;
    let paths = create_sources(directory.path(), [&first, &second])?;
    for alignment in [AlignmentMode::Off, AlignmentMode::Translation] {
        let config = JobConfig::new(
            &paths,
            None,
            JobSettings {
                method: Method::Parfait,
                alignment,
                device: DevicePreference::Cpu,
                ..JobSettings::default()
            },
        )?;
        let stack = run(config, &Options::default(), |_| {}).map_err(|error| error.to_string())?;
        require(
            stack.image().width() == first.width() && stack.image().height() == first.height(),
            "mixed-source job lost its first-frame target dimensions",
        )?;
        require(
            close_samples(stack.image().samples(), first.samples(), 0.000_016),
            "constant mixed frames gained false edges",
        )?;
        let [[scale_x, _, _], [_, scale_y, _]] = stack
            .source_transform(1)
            .ok_or("missing resampled source transform")?
            .matrix();
        require(
            (0.93..0.95).contains(&scale_x) && (scale_x - scale_y).abs() < f32::EPSILON,
            "mixed frames must keep their original aspect ratio",
        )?;
    }
    Ok(())
}

/// A registered frame cannot vote with its clamped margin in either blend.
/// # Errors
/// Returns source, registration, or unsupported-margin failures.
#[test]
fn registered_margins_preserve_the_only_covering_source() -> Result<(), String> {
    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
    let reference = textured(63, 49, 0)?;
    let source = textured(63, 49, 3)?;
    let paths = create_sources(directory.path(), [&reference, &source])?;
    let expected = rgb_at(&decode(paths.first().ok_or("missing reference")?)?, 62, 24)?;
    for method in [Method::Parfait, Method::ExposureFusion] {
        let settings = JobSettings {
            method,
            alignment: AlignmentMode::Translation,
            device: DevicePreference::Cpu,
            max_precision: true,
            ..JobSettings::default()
        };
        let options = Options {
            inspect_source: true,
            preview_depth: true,
            ..Options::default()
        };
        let result = run(JobConfig::new(&paths, None, settings)?, &options, |_| {})
            .map_err(|error| error.to_string())?;
        let [[_, _, dx], _] = result
            .source_transform(1)
            .ok_or("missing source geometry")?
            .matrix();
        require(
            dx > 2.0,
            "the translated source must expose the reference margin",
        )?;
        require(
            close_samples(&rgb_at(result.image(), 62, 24)?, &expected, 0.000_016),
            "a clamped source margin changed the single-covered pixel",
        )?;
        if method == Method::Parfait {
            let donor = result
                .source_at([62, 24])
                .ok_or("missing margin attribution")?;
            require(
                donor.frame == 0 && (donor.weight - 1.0).abs() < f32::EPSILON,
                "unsupported margin claimed some of the Parfait contribution",
            )?;
        }
    }
    Ok(())
}

/// Keep original placements when exposure memory permits full but not partial coverage.
/// # Errors
/// Returns source, budget or fusion contract errors.
#[test]
fn exposure_coverage_budget_preserves_nonblocking_alignment() -> Result<(), String> {
    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
    let reference = textured(448, 352, 0)?;
    let source = textured(448, 352, 7)?;
    let paths = create_sources(directory.path(), [&reference, &source])?;
    let options = Options {
        // The reduced proxy fits its share. The exposure accumulator fits
        // with full coverage, but its extra per-pixel staging would not.
        working_bytes: 24_000_000,
        ..Options::default()
    };
    let base = JobSettings {
        method: Method::ExposureFusion,
        device: DevicePreference::Cpu,
        pyramid_levels: 3,
        max_precision: true,
        ..JobSettings::default()
    };
    let compute = |alignment| {
        let settings = JobSettings { alignment, ..base };
        run(JobConfig::new(&paths, None, settings)?, &options, |_| {})
            .map_err(|error| error.to_string())
    };
    let expected = compute(AlignmentMode::Off)?;
    let result = compute(AlignmentMode::Translation)?;
    let issue = result
        .frame_review()
        .frames
        .get(1)
        .and_then(pancake::job::FrameReview::fallback_issue);
    require(
        issue == Some(pancake::registration::AlignmentIssue::CoverageUnavailable)
            && result.source_transform(1) == Some(Affine::IDENTITY)
            && close_samples(
                result.image().samples(),
                expected.image().samples(),
                f32::EPSILON,
            ),
        &format!("expected original placement after the coverage budget fallback, got {issue:?}"),
    )
}

/// A partial frame cannot stretch or fill the uncovered area of a slab or batch.
/// # Errors
/// Returns a source, fusion, fit fallback, or attribution failure.
#[test]
fn partial_sources_do_not_dilute_a_covered_margin_across_groups() -> Result<(), String> {
    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
    let wide = RgbImage::new(64, 32, [0.05, 0.25, 0.7].repeat(2_048))?;
    let tall = RgbImage::new(16, 32, [0.7, 0.15, 0.05].repeat(512))?;
    let paths = create_sources(directory.path(), [&wide, &tall, &tall, &tall, &tall])?;
    let expected = rgb_at(&decode(paths.first().ok_or("missing reference")?)?, 2, 16)?;
    for (method, slab_size) in [
        (Method::Parfait, 0),
        (Method::Parfait, 2),
        (Method::ExposureFusion, 0),
    ] {
        let settings = JobSettings {
            method,
            slab_size,
            slab_overlap: u32::from(slab_size > 0),
            pyramid_levels: 3,
            alignment: AlignmentMode::Translation,
            device: DevicePreference::Cpu,
            ..JobSettings::default()
        };
        let options = Options {
            inspect_source: true,
            ..Options::default()
        };
        let result = run(JobConfig::new(&paths, None, settings)?, &options, |_| {})
            .map_err(|error| error.to_string())?;
        require(
            close_samples(&rgb_at(result.image(), 2, 16)?, &expected, 0.000_016),
            "an uncovered slab or exposure batch changed the wide frame's margin",
        )?;
        let center = rgb_at(result.image(), 32, 16)?;
        require(
            center[0] > 0.3,
            "the partially covered originals were discarded",
        )?;
        require(
            result
                .frame_review()
                .frames
                .iter()
                .skip(1)
                .all(|frame| frame.fallback_issue().is_some()),
            "unreliable mixed-framing fits lost their diagnostics",
        )?;
        if method == Method::Parfait {
            let donor = result
                .source_at([2, 16])
                .ok_or("missing margin attribution")?;
            require(
                donor.frame == 0 && (donor.weight - 1.0).abs() < f32::EPSILON,
                "source attribution crossed an unsupported slab margin",
            )?;
        }
    }
    Ok(())
}

/// Fetch a checked RGB pixel from a test result.
/// # Errors
/// Returns an out-of-bounds sample error.
fn rgb_at(image: &RgbImage, x: usize, y: usize) -> Result<[f32; 3], String> {
    image
        .samples()
        .as_chunks::<3>()
        .0
        .get(y.saturating_mul(image.width()).saturating_add(x))
        .copied()
        .ok_or_else(|| "missing RGB sample".to_owned())
}

/// Construct deterministic nonrepeating luminance with a horizontal shift.
///
/// # Errors
///
/// Returns validation failures while constructing the raster.
#[expect(
    clippy::arithmetic_side_effects,
    reason = "fixture axes and increments are small checked inputs"
)]
fn textured(width: u16, height: u16, offset: u16) -> Result<RgbImage, String> {
    let samples = (0..height)
        .flat_map(|y| {
            (0..width).flat_map(move |x| {
                let column = u32::from(x.saturating_sub(offset));
                let row = u32::from(y);
                let mixed = (column + 3).wrapping_mul(0x8d12_467b)
                    ^ (row + 1).wrapping_mul(0x42c3_7753)
                    ^ (column * row + 1).wrapping_mul(0x0313_bcf1);
                let [low, high, _, _] = mixed.to_le_bytes();
                [
                    f32::from(low) / 255.0,
                    f32::from(high) / 255.0,
                    f32::from(low ^ high) / 255.0,
                ]
            })
        })
        .collect();
    RgbImage::new(usize::from(width), usize::from(height), samples)
}

/// Save and return distinct immutable export sources in the expected input order.
///
/// # Errors
///
/// Returns an encoder or atomic publication error.
fn create_sources<const N: usize>(
    directory: &Path,
    images: [&RgbImage; N],
) -> Result<Vec<PathBuf>, String> {
    images
        .into_iter()
        .enumerate()
        .map(|(index, image)| {
            let path = directory.join(format!("source-{index}.png"));
            export(&path, image, BitDepth::Sixteen, 95, &[])?;
            Ok(path)
        })
        .collect()
}

/// Match all sample coordinates with the supplied absolute precision tolerance.
fn close_samples(actual: &[f32], expected: &[f32], tolerance: f32) -> bool {
    actual.len() == expected.len()
        && actual
            .iter()
            .zip(expected)
            .all(|(value, reference)| (value - reference).abs() <= tolerance)
}

/// Preserve a useful failure message for unmet native integration requirements.
///
/// # Errors
///
/// Returns the supplied diagnostic.
fn require(condition: bool, diagnostic: &str) -> Result<(), String> {
    condition.then_some(()).ok_or_else(|| diagnostic.to_owned())
}

/// One real active controller cannot admit a second executor.
///
/// # Errors
///
/// Returns stack or file errors and detects a second result replacing the first.
#[test]
fn shared_ticket_cannot_admit_a_second_stack() -> Result<(), String> {
    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
    let image = textured(13, 11, 0)?;
    let inputs = create_sources(directory.path(), [&image, &image])?;
    let original = directory.path().join("first-result.png");
    let contender = directory.path().join("second-result.png");
    let settings = JobSettings {
        method: Method::Parfait,
        device: DevicePreference::Cpu,
        ..JobSettings::default()
    };
    let eligible = JobConfig::new(&inputs, Some(original.clone()), settings)?;
    let mut duplicate = Some(JobConfig::new(&inputs, Some(contender.clone()), settings)?);
    let control = JobControl::new(Generation::from_counter(1), inputs.len())?;
    let options = Options::default();
    let mut second_error = None;
    let first = run_controlled(eligible, &options, &control, |progress| {
        if progress.completed == 1
            && let Some(config) = duplicate.take()
        {
            second_error = run_controlled(config, &options, &control, |_| {})
                .err()
                .map(|error| error.to_string());
        }
    });
    require(
        original.is_file() && !contender.exists(),
        "second executor could supersede the job's sole result publication",
    )?;
    let first = first.map_err(|error| error.to_string())?;
    require(
        first.image().width() == 13,
        "admitted executor lost its image",
    )?;
    require(
        second_error.is_some_and(|error| error.contains("already owns an execution")),
        "duplicate execution was not rejected at admission",
    )
}

/// A ticket for a different number of sources cannot claim this request.
///
/// # Errors
///
/// Returns setup errors or an acknowledgement after the mismatched job starts.
#[test]
fn ticket_input_count_must_match_before_processing() -> Result<(), String> {
    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
    let image = textured(13, 11, 0)?;
    let inputs = create_sources(directory.path(), [&image, &image])?;
    let output = directory.path().join("out.png");
    let request = JobConfig::new(
        &inputs,
        Some(output.clone()),
        JobSettings {
            method: Method::Parfait,
            device: DevicePreference::Cpu,
            ..JobSettings::default()
        },
    )?;
    let control = JobControl::new(Generation::from_counter(2), 1)?;
    let mut progress = 0;
    let failure = run_controlled(request, &Options::default(), &control, |snapshot| {
        progress = snapshot.completed;
    })
    .err()
    .ok_or("mismatched ticket ran to completion")?;
    require(
        progress == 0 && !output.exists() && failure.to_string().contains("input count"),
        "mismatched ticket reached numerical submission",
    )
}

/// An interactive crop is the exact rectangle used by automatic export.
///
/// # Errors
/// Returns source, registration, or result geometry errors.
#[test]
fn manual_and_automatic_crop_preserve_the_same_pixels() -> Result<(), String> {
    let directory = tempfile::tempdir().map_err(|error| error.to_string())?;
    let original = textured(63, 49, 0)?;
    let shifted = textured(63, 49, 3)?;
    let inputs = create_sources(directory.path(), [&original, &shifted, &original])?;
    let settings = JobSettings {
        method: Method::Parfait,
        alignment: AlignmentMode::Translation,
        device: DevicePreference::Cpu,
        max_precision: true,
        ..JobSettings::default()
    };
    let options = Options::default();
    let full = run(JobConfig::new(&inputs, None, settings)?, &options, |_| {})
        .map_err(|error| error.to_string())?;
    let interactive = full
        .manually_cropped()?
        .ok_or("shifted stack lacks a manual crop")?;
    let automatic = run(
        JobConfig::new(
            &inputs,
            None,
            JobSettings {
                auto_crop: true,
                ..settings
            },
        )?,
        &options,
        |_| {},
    )
    .map_err(|error| error.to_string())?;
    require(
        full.crop() == full.canvas()
            && automatic.crop() != automatic.canvas()
            && full.safe_crop() == Some(automatic.crop())
            && [interactive.width(), interactive.height()]
                == [automatic.image().width(), automatic.image().height()]
            && interactive.samples() == automatic.image().samples()
            && automatic.manually_cropped()?.is_none(),
        "manual cropping failed to retain the automatic crop's exact geometry and samples",
    )
}
