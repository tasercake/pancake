//! Durable stack recipes and one-at-a-time batch processing.

use std::path::PathBuf;

use pancake::config::{AlignmentMode, AlignmentReference, JobSettings};
use pancake::project::{Batch, Phase, Project, Recipe, group_brackets};

/// Batch import respects folder boundaries and capture order.
/// # Errors
/// Returns a grouping or capture-order mismatch.
#[test]
fn batch_groups_by_containing_folder() -> Result<(), String> {
    let inputs = [
        "specimens/fern/10.tif",
        "specimens/fern/2.tif",
        "specimens/moss/a.tif",
        "specimens/moss/b.tif",
        "specimens/loose.tif",
    ]
    .map(PathBuf::from);
    let groups = group_brackets(inputs);
    let fern = groups
        .first()
        .ok_or("Batch import lost the fern bracket.")?;
    if groups.len() != 2
        || fern.name != "fern"
        || fern.recipe.included_paths().ne([
            std::path::Path::new("specimens/fern/2.tif"),
            std::path::Path::new("specimens/fern/10.tif"),
        ])
    {
        return Err(format!("Incorrect batch groups: {groups:?}"));
    }
    Ok(())
}

/// Workfiles keep exclusions, literal order and all numerical settings.
/// # Errors
/// Returns an invalid recipe or a mismatch after reopening.
#[test]
fn stack_project_round_trip_keeps_the_full_recipe() -> Result<(), String> {
    let settings = JobSettings {
        alignment: AlignmentMode::Auto,
        alignment_reference: AlignmentReference::Frame(2),
        alignment_region: Some([13, 4, 88, 94]),
        max_precision: true,
        slab_size: 12,
        slab_overlap: 3,
        auto_crop: true,
        ..JobSettings::default()
    };
    let mut recipe = Recipe::new(["z.tif", "x.tif", "a.tif"].map(PathBuf::from), settings);
    recipe
        .frames
        .get_mut(1)
        .ok_or("missing test capture")?
        .included = false;
    let mut project = Project::new("Specimen 42", recipe);
    project.add_variant("Detail".into(), project.recipe.clone(), None)?;
    let restored = Project::decode(&project.encode()?)?;
    if project != restored {
        return Err("Reopening the workfile changed its stack recipe or variants.".into());
    }
    Ok(())
}

/// Restore a past recipe and delete its result without moving another job's output.
/// # Errors
/// Returns an invalid project, stale selection, or wrong result after reopening.
#[test]
fn result_edits_preserve_the_other_render_and_its_batch_link() -> Result<(), String> {
    let current = Recipe::new(
        ["one.png", "two.png"].map(PathBuf::from),
        JobSettings::default(),
    );
    let mut earlier = Recipe::new(
        ["two.png", "three.png", "one.png"].map(PathBuf::from),
        JobSettings {
            kernel_size: 17,
            ..JobSettings::default()
        },
    );
    earlier
        .frames
        .get_mut(1)
        .ok_or("Missing capture.")?
        .included = false;
    let mut project = Project::new("Fern", current.clone());
    project.add_variant("Earlier".into(), earlier.clone(), None)?;
    project.add_variant("Later".into(), current.clone(), None)?;
    project.restore_settings(0)?;
    if project.recipe != earlier
        || project.variants.get(1).map(|result| &result.recipe) != Some(&current)
    {
        return Err("Restore must apply the whole recipe and preserve the other result.".into());
    }
    let mut batch = Batch::default();
    let owner = batch.open(project)?;
    let first = batch.enqueue(owner)?;
    let _started = batch.start_next()?;
    batch.complete(first, 0, None)?;
    let second = batch.enqueue(owner)?;
    let _started = batch.start_next()?;
    batch.complete(second, 1, None)?;
    if batch.remove_result(owner, 2).is_ok() {
        return Err("An invalid result ordinal was accepted.".into());
    }
    batch.remove_result(owner, 0)?;
    let reopened = Batch::decode(&batch.encode()?)?;
    let project = &reopened.tab(owner)?.document;
    if project.recipe != earlier
        || project
            .variants
            .iter()
            .map(|result| result.name.as_str())
            .ne(["Later"])
        || reopened.job(first)?.result.is_some()
        || reopened.job(second)?.result != Some(0)
    {
        return Err("Deleting a render changed the draft or redirected an unrelated job.".into());
    }
    Ok(())
}

/// Queued recipes are frozen and interrupted work waits for an explicit resume.
/// # Errors
/// Returns a persistence or queue transition error.
#[test]
fn queue_recovers_interrupted_work_and_continues_after_failure() -> Result<(), String> {
    let mut batch = Batch::default();
    let example = |name| {
        Project::new(
            name,
            Recipe::new(
                ["one.png", "two.png"].map(PathBuf::from),
                JobSettings::default(),
            ),
        )
    };
    let first = batch.open(example("First"))?;
    let second = batch.open(example("Second"))?;
    let first_job = batch.enqueue(first)?;
    let second_job = batch.enqueue(second)?;
    batch.project_mut(first)?.recipe.settings.kernel_size = 17;
    let work = batch.start_next()?.ok_or("missing queued work")?;
    if work.project != first || work.recipe.settings.kernel_size != 3 {
        return Err("Queue did not store an immutable recipe in submission order.".into());
    }
    let mut recovered = Batch::decode(&batch.encode()?)?;
    let resumed = recovered.start_next()?.ok_or("work was lost on restart")?;
    if resumed.project != first {
        return Err("Restart skipped the interrupted bracket.".into());
    }
    recovered.finish(first_job, Phase::Failed("The original was moved.".into()))?;
    let remaining = recovered
        .start_next()?
        .ok_or("failure blocked the next bracket")?;
    if remaining.project != second {
        return Err("Queue ran the wrong bracket after failure.".into());
    }
    recovered.finish(second_job, Phase::Complete)?;
    recovered.retry(first_job)?;
    if recovered.start_next()?.map(|job| job.project) != Some(first) {
        return Err("Retry did not reschedule the failed bracket.".into());
    }
    Ok(())
}

/// Closing a tab preserves the submitted stack and its captured settings on restart.
/// # Errors
/// Returns a lost submission or incorrect project selection.
#[test]
fn a_submitted_bracket_outlives_its_tab() -> Result<(), String> {
    let mut batch = Batch::default();
    let recipe = Recipe::new(
        ["near.png", "far.png"].map(PathBuf::from),
        JobSettings::default(),
    );
    let project = batch.open(Project::new("Fern", recipe.clone()))?;
    let job = batch.enqueue(project)?;
    batch.close(project)?;
    let mut restored = Batch::decode(&batch.encode()?)?;
    let running = restored
        .start_next()?
        .ok_or("Closing the tab lost its submitted job.")?;
    if !restored.tabs().is_empty()
        || running.id != job
        || running.project != project
        || running.recipe != recipe
    {
        return Err("The background job changed its project or its frozen recipe.".into());
    }
    Ok(())
}

/// Distinguish earlier completed renders from later submissions of the same bracket.
/// # Errors
/// Returns a lost, misidentified or unrecoverable submission.
#[test]
fn batch_results_and_interruption_follow_job_identity() -> Result<(), String> {
    let mut batch = Batch::default();
    let recipe = Recipe::new(
        ["near.png", "far.png"].map(PathBuf::from),
        JobSettings::default(),
    );
    let project = batch.open(Project::new("Fern", recipe.clone()))?;
    let first = batch.enqueue(project)?;
    let _started = batch.start_next()?.ok_or("Missing first batch job.")?;
    batch
        .project_mut(project)?
        .add_variant("First".into(), recipe, None)?;
    batch.complete(first, 0, Some("fern-first.tif".into()))?;
    let second = batch.enqueue(project)?;
    let _started = batch.start_next()?.ok_or("Missing second batch job.")?;
    batch.close(project)?;
    let mut restored = Batch::decode(&batch.encode()?)?;
    if restored.job(first)?.result != Some(0)
        || restored.job(second)?.phase != Phase::Waiting
        || !restored.job(second)?.interrupted
        || first == second
    {
        return Err("Restoring a batch changed its result or interrupted job.".into());
    }
    restored.reopen(project)?;
    restored.remove_job(first)?;
    if restored.active() != Some(project) || restored.job(second)?.project != project {
        return Err("Removing one job changed another job or its project tab.".into());
    }
    Ok(())
}

/// Migrate existing saved queues while preserving their IDs and pending work.
/// # Errors
/// Returns an unreadable legacy manifest or changed job identity.
#[test]
fn legacy_batch_manifest_keeps_its_jobs() -> Result<(), String> {
    let recipe = Recipe::new(
        ["near.png", "far.png"].map(PathBuf::from),
        JobSettings::default(),
    );
    let manifest = serde_json::json!({
        "format": "pancake-stack-session/1",
        "next": 8_u32,
        "tabs": [{ "id": 8_u32, "document": Project::new("Fern", recipe.clone()), "location": null }],
        "active": 8_u32,
        "jobs": [{ "project": 8_u32, "recipe": recipe, "phase": "running" }],
    });
    let restored = Batch::decode(manifest.to_string().as_bytes())?;
    if restored.job(8)?.phase != Phase::Waiting || !restored.job(8)?.interrupted {
        return Err("Migration lost the saved running job's identity or status.".into());
    }
    Ok(())
}

/// Reopening an evicted image restores exact samples and its registered coordinates.
/// # Errors
/// Returns a fixture, stack, or cache round-trip error.
#[test]
fn spilled_result_restores_the_exact_raster_and_diagnostics() -> Result<(), String> {
    use pancake::config::{BitDepth, DevicePreference};
    use pancake::image_io::{RgbImage, export};
    use pancake::job::{Options, StackResult, run};
    let folder = tempfile::tempdir().map_err(|error| error.to_string())?;
    let inputs = ["near.tif", "far.tif"].map(|name| folder.path().join(name));
    let image = RgbImage::new(32, 24, [0.1, 0.63, 0.91].repeat(32 * 24))?;
    for input in &inputs {
        export(input, &image, BitDepth::Sixteen, 95, &[])?;
    }
    let recipe = Recipe::new(
        inputs,
        JobSettings {
            device: DevicePreference::Cpu,
            ..JobSettings::default()
        },
    );
    let options = Options {
        preview_depth: true,
        inspect_source: true,
        ..Options::default()
    };
    let result = run(recipe.job(None)?, &options, |_| {}).map_err(|error| error.to_string())?;
    let mut payload = Vec::new();
    result.write_cache(&mut payload)?;
    let reopened = StackResult::read_cache(payload.as_slice())?;
    if result
        .image()
        .samples()
        .iter()
        .zip(reopened.image().samples())
        .any(|(a, b)| a.to_bits() != b.to_bits())
        || result.frame_review() != reopened.frame_review()
        || result.sources() != reopened.sources()
        || result.source_at([9, 9]).map(|entry| entry.frame)
            != reopened.source_at([9, 9]).map(|entry| entry.frame)
        || result.depth().map(pancake::result_view::DepthMap::grid)
            != reopened.depth().map(pancake::result_view::DepthMap::grid)
    {
        return Err("Result spill changed pixels or diagnostics.".into());
    }
    let truncated = payload
        .get(..payload.len().saturating_sub(1))
        .ok_or("invalid cache fixture")?;
    if StackResult::read_cache(truncated).is_ok() {
        return Err("Truncated stack result was admitted.".into());
    }
    Ok(())
}

/// A large project donor can stay backed by the original workfile range.
/// # Errors
/// Returns invalid geometry, storage, or round-trip samples.
#[test]
fn edit_workfile_restores_recipe_and_pages_large_donor() -> Result<(), String> {
    use pancake::{
        image_io::RgbImage,
        registration::{Affine, Bounds},
        retouch::{Document, RasterBacking},
    };
    use std::sync::Arc;

    /// File bytes owned by a fake platform backing adapter.
    #[derive(Debug)]
    struct Pages {
        /// Portable little-endian workfile data.
        bytes: Arc<[u8]>,
        /// Offset of the donor's first RGB triplet.
        start: usize,
    }
    impl RasterBacking for Pages {
        /// Read only the page requested by the editor.
        fn read(&self, first: usize, pixels: &mut [[f32; 3]]) -> Result<(), String> {
            let start = self.start.saturating_add(first.saturating_mul(12));
            let end = start.saturating_add(pixels.len().saturating_mul(12));
            let bytes = self
                .bytes
                .get(start..end)
                .ok_or("Donor read outside stored image.")?;
            for (pixel, &[a, b, c, d, e, f, g, h, i, j, k, l]) in
                pixels.iter_mut().zip(bytes.as_chunks::<12>().0)
            {
                *pixel = [
                    f32::from_le_bytes([a, b, c, d]),
                    f32::from_le_bytes([e, f, g, h]),
                    f32::from_le_bytes([i, j, k, l]),
                ];
            }
            Ok(())
        }
    }

    let recipe = Recipe::new(
        ["first.tif", "second.tif"].map(PathBuf::from),
        JobSettings {
            kernel_size: 11,
            ..JobSettings::default()
        },
    );
    let project = Project::new("Render history", recipe);
    let mut document = Document::new(
        Arc::new(RgbImage::new(2, 2, vec![0.0; 12])?),
        Bounds::new(0, 0, 2, 2)?,
    )?;
    document.set_stack_project(project.clone())?;
    let donor = Arc::new(RgbImage::new(
        1500,
        1000,
        [0.125, 0.5, 0.75].repeat(1_500_000),
    )?);
    let id = document.add_donor("Large capture", donor, Affine::IDENTITY)?;
    let bytes: Arc<[u8]> = document.save()?.into();
    let mut page_ranges = Vec::new();
    let restored = Document::read_project_backed(bytes.as_ref(), |start, length| {
        page_ranges.push(length);
        Ok(Box::new(Pages {
            bytes: Arc::clone(&bytes),
            start: usize::try_from(start).map_err(|error| error.to_string())?,
        }))
    })?;
    if page_ranges != [18_000_000_u64]
        || restored.stack_project() != Some(&project)
        || restored
            .donor_sample(id, [1.0, 1.0])?
            .map(|sample| sample.map(f32::to_bits))
            != Some([0.125_f32, 0.5, 0.75].map(f32::to_bits))
    {
        return Err(
            "Opening the workfile changed its recipe, source placement or f32 samples.".into(),
        );
    }
    Ok(())
}
