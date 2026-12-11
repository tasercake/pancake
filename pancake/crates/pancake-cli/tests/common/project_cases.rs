//! Headless use of the same persistent recipes and batch semantics.

use std::path::Path;
use std::process::Command;

use pancake::{
    config::{AlignmentMode, BitDepth},
    image_io::{RgbImage, export},
};

/// Save the alignment-dependent crop default and preserve an explicitly copied setting.
/// # Errors
/// Returns a fixture, CLI, or saved settings mismatch.
#[test]
fn project_create_saves_the_crop_choice() -> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    for name in ["near.png", "far.png"] {
        std::fs::write(root.path().join(name), [])?;
    }
    for (name, flags, alignment, crop) in [
        ("auto", &[][..], AlignmentMode::Auto, true),
        (
            "off",
            &["--alignment-mode", "off"][..],
            AlignmentMode::Off,
            false,
        ),
        ("full", &["--no-auto-crop"][..], AlignmentMode::Auto, false),
        (
            "copied",
            &["--settings-from", "full.pancake"][..],
            AlignmentMode::Auto,
            false,
        ),
    ] {
        let file = format!("{name}.pancake");
        let mut args = vec![
            "project", "create", "--input", "near.png", "far.png", "--output", &file,
        ];
        args.extend_from_slice(flags);
        call(root.path(), &args)?;
        let project = pancake::project::Project::decode(&std::fs::read(root.path().join(file))?)?;
        if project.recipe.settings.alignment != alignment
            || project.recipe.settings.auto_crop != crop
        {
            return Err(format!("Unexpected saved alignment or crop for {name}.").into());
        }
    }
    Ok(())
}

/// Edit a named result into a new stack project with its source order and relative paths resolved.
/// # Errors
/// Returns a filesystem, CLI, or recipe mismatch.
#[test]
fn project_edit_restores_settings_and_removes_the_named_result()
-> Result<(), Box<dyn std::error::Error>> {
    use pancake::config::JobSettings;
    use pancake::project::{Project, Recipe};
    let root = tempfile::tempdir()?;
    let sources = root.path().join("captures");
    std::fs::create_dir(&sources)?;
    let current = Recipe::new(
        ["near.png", "far.png"].map(std::path::PathBuf::from),
        JobSettings::default(),
    );
    let mut prior = Recipe::new(
        ["far.png", "middle.png", "near.png"].map(std::path::PathBuf::from),
        JobSettings {
            kernel_size: 13,
            ..JobSettings::default()
        },
    );
    prior
        .frames
        .get_mut(1)
        .ok_or("Expected the excluded capture.")?
        .included = false;
    let mut project = Project::new("Fern", current);
    project.add_variant("Prior".into(), prior.clone(), None)?;
    let original = sources.join("fern.pancake");
    let original_bytes = project.encode()?;
    std::fs::write(&original, &original_bytes)?;
    call(
        root.path(),
        &[
            "project",
            "edit",
            "captures/fern.pancake",
            "--output",
            "restored.pancake",
            "restore-settings",
            "Prior",
        ],
    )?;
    let restored = Project::decode(&std::fs::read(root.path().join("restored.pancake"))?)?;
    prior.resolve_sources_from(&sources.canonicalize()?);
    if restored.recipe != prior || restored.variants.len() != 1 {
        return Err("Restore must copy the complete recipe into the new workfile.".into());
    }
    call(
        root.path(),
        &[
            "project",
            "edit",
            "restored.pancake",
            "--output",
            "deleted.pancake",
            "delete-result",
            "Prior",
        ],
    )?;
    let deleted = Project::decode(&std::fs::read(root.path().join("deleted.pancake"))?)?;
    if deleted.recipe != prior
        || !deleted.variants.is_empty()
        || std::fs::read(original)? != original_bytes
    {
        return Err("Deleting the result changed the current recipe or the input workfile.".into());
    }
    Ok(())
}

/// Import two folders, then process both queue entries from a new process.
/// # Errors
/// Returns a filesystem, fixture, CLI or durable queue failure.
#[test]
fn project_import_and_queue_can_resume_in_a_new_process() -> Result<(), Box<dyn std::error::Error>>
{
    let root = tempfile::tempdir()?;
    let sources = root.path().join("captures");
    let source = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../assets/quickstart/focus-near.png"
    );
    for name in ["moss", "fern"] {
        let directory = sources.join(name);
        std::fs::create_dir_all(&directory)?;
        for file in ["near.png", "far.png"] {
            let _copied = std::fs::copy(source, directory.join(file))?;
        }
    }
    let projects = root.path().join("projects");
    call(
        root.path(),
        &[
            "project",
            "import",
            "captures",
            "--output-directory",
            "projects",
        ],
    )?;
    if std::fs::read_dir(&projects)?.count() != 2 {
        return Err("Expected one editable project for each bracket directory.".into());
    }
    call(
        root.path(),
        &[
            "project",
            "queue",
            "--file",
            "queue.json",
            "add",
            "projects/fern.pancake",
            "projects/moss.pancake",
        ],
    )?;
    call(
        root.path(),
        &[
            "project",
            "queue",
            "--file",
            "queue.json",
            "run",
            "--output-directory",
            "output",
            "--cpu",
            "--one",
        ],
    )?;
    let journal = root.path().join("queue.json");
    let queue = pancake::project::Batch::decode(&std::fs::read(&journal)?)?;
    let phases = queue
        .jobs()
        .iter()
        .map(|job| &job.phase)
        .collect::<Vec<_>>();
    if phases
        != [
            &pancake::project::Phase::Complete,
            &pancake::project::Phase::Waiting,
        ]
    {
        return Err("The batch did not stop between jobs.".into());
    }
    call(
        root.path(),
        &[
            "project",
            "queue",
            "--file",
            "queue.json",
            "run",
            "--output-directory",
            "output",
            "--cpu",
        ],
    )?;
    let queue = pancake::project::Batch::decode(&std::fs::read(journal)?)?;
    if queue.jobs().len() != 2
        || !queue.jobs().iter().all(|job| {
            job.phase == pancake::project::Phase::Complete
                && job.result.is_some()
                && job.output.as_deref().is_some_and(Path::is_file)
        })
        || std::fs::read_dir(root.path().join("output"))?.count() != 2
    {
        return Err("The queue failed to settle both persisted brackets.".into());
    }
    check_queue_output_names(&queue)
}

/// Check that new queue files identify the exact render and its first source.
/// # Errors
/// Returns an incomplete queue entry or an incorrect output filename.
fn check_queue_output_names(
    queue: &pancake::project::Batch,
) -> Result<(), Box<dyn std::error::Error>> {
    for job in queue.jobs() {
        let project = &queue.tab(job.project)?.document;
        let variant = project
            .variants
            .get(job.result.ok_or("Missing completed render.")?)
            .ok_or("Missing recorded render.")?;
        let name = job
            .output
            .as_deref()
            .and_then(Path::file_name)
            .and_then(std::ffi::OsStr::to_str)
            .ok_or("Missing output filename.")?;
        if !name.starts_with("far-")
            || !variant.name.contains(" UTC")
            || !name.ends_with(&format!("-job-{:02}.tif", job.id))
        {
            return Err(format!("The queue did not name the completed render: {name}").into());
        }
    }
    Ok(())
}

/// Invoke the actual command and preserve its diagnostics on failure.
/// # Errors
/// Returns a launch or unsuccessful-exit error.
fn call(root: &Path, args: &[&str]) -> Result<(), Box<dyn std::error::Error>> {
    let status = Command::new(env!("CARGO_BIN_EXE_pancake-cli"))
        .current_dir(root)
        .args(args)
        .output()?;
    if !status.status.success() {
        return Err(format!(
            "{args:?} failed: {}",
            String::from_utf8_lossy(&status.stderr)
        )
        .into());
    }
    Ok(())
}

/// Recover a committed TIFF using its prepared journal record after a restart.
/// # Errors
/// Returns a queue, fixture, or reconciliation error.
#[test]
fn committed_queue_delivery_is_reconciled_by_fingerprint() -> Result<(), Box<dyn std::error::Error>>
{
    let root = tempfile::tempdir()?;
    let queue = queue_fixture(root.path())?;
    call(
        root.path(),
        &[
            "project",
            "queue",
            "--file",
            "queue.json",
            "run",
            "--output-directory",
            "output",
            "--cpu",
        ],
    )?;
    let completed: serde_json::Value = serde_json::from_slice(&std::fs::read(&queue)?)?;
    let path = Path::new(
        completed
            .pointer("/jobs/0/output")
            .and_then(serde_json::Value::as_str)
            .ok_or("Missing delivery.")?,
    );
    let fingerprint = pancake::retouch::fingerprint_file(path)?;
    let mut pending = completed.clone();
    let entry = pending
        .pointer_mut("/jobs/0")
        .and_then(serde_json::Value::as_object_mut)
        .ok_or("Missing queue entry.")?;
    let variant = entry.remove("result").ok_or("Missing retained variant.")?;
    let _old_path = entry.remove("output").ok_or("Missing delivery path.")?;
    let staged = path.with_file_name(".pancake-queue-regression");
    let _old_phase = entry.insert("phase".into(), "running".into());
    let _old_delivery = entry.insert(
        "delivery".into(),
        serde_json::json!({
            "path": path, "staged": staged, "fingerprint": fingerprint, "variant": variant
        }),
    );
    std::fs::write(&queue, serde_json::to_vec(&pending)?)?;

    let unrelated = b"An unrelated existing file";
    let original = std::fs::read(path)?;
    std::fs::write(path, unrelated)?;
    let collision = invoke(
        root.path(),
        &[
            "project",
            "queue",
            "--file",
            "queue.json",
            "run",
            "--output-directory",
            "output",
            "--cpu",
        ],
    )?;
    if collision.status.success() || std::fs::read(path)? != unrelated {
        return Err("Recovery treated unrelated bytes as the job's exact result.".into());
    }
    std::fs::write(path, original)?;
    std::fs::write(&queue, serde_json::to_vec(&pending)?)?;

    // A resumed publication cannot re-render because the originals are offline.
    std::fs::remove_file(root.path().join("near.png"))?;
    call(
        root.path(),
        &[
            "project",
            "queue",
            "--file",
            "queue.json",
            "run",
            "--output-directory",
            "output",
            "--cpu",
        ],
    )?;
    let recovered: serde_json::Value = serde_json::from_slice(&std::fs::read(queue)?)?;
    if recovered.pointer("/jobs/0") != completed.pointer("/jobs/0")
        || pancake::retouch::fingerprint_file(path)? != fingerprint
    {
        return Err("Recovery changed the delivered artifact or its queue receipt.".into());
    }
    Ok(())
}

/// Older queue files can deliver their sealed bytes at the original destination on resume.
/// # Errors
/// Returns an unreadable queue, lost result, or changed delivery.
#[test]
fn queue_resumes_a_legacy_held_file() -> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let queue = queue_fixture(root.path())?;
    let args = [
        "project",
        "queue",
        "--file",
        "queue.json",
        "run",
        "--output-directory",
        "output",
        "--cpu",
    ];
    call(root.path(), &args)?;
    let mut legacy: serde_json::Value = serde_json::from_slice(&std::fs::read(&queue)?)?;
    let entry = legacy
        .pointer_mut("/jobs/0")
        .and_then(serde_json::Value::as_object_mut)
        .ok_or("Missing queue entry.")?;
    let path = entry.remove("output").ok_or("Missing delivery path.")?;
    let path = Path::new(path.as_str().ok_or("Invalid delivery path.")?);
    let staged = path.with_file_name(".pancake-queue-legacy");
    let fingerprint = pancake::retouch::fingerprint_file(path)?;
    let variant = entry
        .get("result")
        .cloned()
        .ok_or("Missing retained variant.")?;
    let _old_phase = entry.insert("phase".into(), "needs_review".into());
    let _old_delivery = entry.insert(
        "delivery".into(),
        serde_json::json!({
            "path": path, "staged": staged, "fingerprint": fingerprint, "variant": variant
        }),
    );
    let settings = legacy
        .pointer_mut("/jobs/0/recipe/settings")
        .and_then(serde_json::Value::as_object_mut)
        .ok_or("Missing settings.")?;
    let _old_policy = settings.insert("review_policy".into(), "require_review".into());
    std::fs::write(&queue, serde_json::to_vec(&legacy)?)?;
    std::fs::rename(path, &staged)?;
    std::fs::remove_file(root.path().join("near.png"))?;

    call(root.path(), &args)?;
    let updated = std::fs::read(queue)?;
    let completed = pancake::project::Batch::decode(&updated)?;
    let job = completed.jobs().first().ok_or("Missing completed job.")?;
    if job.phase != pancake::project::Phase::Complete
        || job.output.as_deref() != Some(path)
        || staged.exists()
        || pancake::retouch::fingerprint_file(path)? != fingerprint
        || std::str::from_utf8(&updated)?.contains("review_policy")
    {
        return Err("Resuming the legacy queue did not publish its original sealed file.".into());
    }
    Ok(())
}

/// A completed named render cannot be replayed through changed source bytes.
/// # Errors
/// Returns a queue, fixture, or replay error.
#[test]
fn named_render_replay_verifies_original_content() -> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let queue = queue_fixture(root.path())?;
    call(
        root.path(),
        &[
            "project",
            "queue",
            "--file",
            "queue.json",
            "run",
            "--output-directory",
            "output",
            "--cpu",
        ],
    )?;
    let batch = pancake::project::Batch::decode(&std::fs::read(queue)?)?;
    let job = batch.jobs().first().ok_or("Expected a completed job.")?;
    let project = &batch.tab(job.project)?.document;
    let variant = project.variants.first().ok_or("Missing named render.")?;
    std::fs::write(root.path().join("rendered.pancake"), project.encode()?)?;
    call(
        root.path(),
        &[
            "project",
            "run",
            "rendered.pancake",
            "--cpu",
            "--variant",
            &variant.name,
            "--output",
            "verified.tif",
        ],
    )?;

    let original = root.path().join("near.png");
    let source = RgbImage::new(32, 24, [0.83, 0.06, 0.2].repeat(32 * 24))?;
    export(&original, &source, BitDepth::Eight, 95, &[])?;
    let changed = invoke(
        root.path(),
        &[
            "project",
            "run",
            "rendered.pancake",
            "--cpu",
            "--variant",
            &variant.name,
            "--output",
            "changed.tif",
        ],
    )?;
    if changed.status.success()
        || root.path().join("changed.tif").exists()
        || !String::from_utf8_lossy(&changed.stderr).contains("near.png")
    {
        return Err("A named render accepted a changed source or omitted the source name.".into());
    }
    if std::fs::read(root.path().join("verified.tif"))?
        != std::fs::read(
            job.output
                .as_ref()
                .ok_or("The queued result was not exported.")?,
        )?
    {
        return Err("A verified replay changed the TIFF bytes.".into());
    }
    Ok(())
}

/// Set up a fresh journal for a real two-frame CPU render.
/// # Errors
/// Returns a fixture or project command error.
fn queue_fixture(root: &Path) -> Result<std::path::PathBuf, Box<dyn std::error::Error>> {
    for (file, color) in [("near.png", [0.4, 0.3, 0.2]), ("far.png", [0.4, 0.8, 0.6])] {
        let source = RgbImage::new(32, 24, color.repeat(32 * 24))?;
        export(&root.join(file), &source, BitDepth::Eight, 95, &[])?;
    }
    call(
        root,
        &[
            "project",
            "create",
            "--input",
            "near.png",
            "far.png",
            "--output",
            "scene.pancake",
            "--alignment-mode",
            "off",
        ],
    )?;
    call(
        root,
        &[
            "project",
            "queue",
            "--file",
            "queue.json",
            "add",
            "scene.pancake",
        ],
    )?;
    Ok(root.join("queue.json"))
}

/// Run one command without requiring it to succeed.
/// # Errors
/// Returns a process launch error.
fn invoke(root: &Path, args: &[&str]) -> std::io::Result<std::process::Output> {
    Command::new(env!("CARGO_BIN_EXE_pancake-cli"))
        .current_dir(root)
        .args(args)
        .output()
}

/// Publish the exact batch result even when alignment falls back.
/// # Errors
/// Returns malformed results, an unsafe publication, or an unavailable fixture.
#[test]
fn queue_delivers_alignment_fallback_with_a_warning() -> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let directory = root.path();
    let source = RgbImage::new(32, 24, [0.42, 0.52, 0.24].repeat(32 * 24))?;
    for file in ["near.png", "far.png"] {
        export(&directory.join(file), &source, BitDepth::Eight, 95, &[])?;
    }
    call(
        directory,
        &[
            "project",
            "create",
            "--input",
            "near.png",
            "far.png",
            "--output",
            "scene.pancake",
        ],
    )?;
    call(
        directory,
        &[
            "project",
            "queue",
            "--file",
            "queue.json",
            "add",
            "scene.pancake",
        ],
    )?;
    let run = invoke(
        directory,
        &[
            "project",
            "queue",
            "--file",
            "queue.json",
            "run",
            "--output-directory",
            "output",
            "--cpu",
        ],
    )?;
    let batch = pancake::project::Batch::decode(&std::fs::read(directory.join("queue.json"))?)?;
    let job = batch.jobs().first().ok_or("Missing submitted job.")?;
    if !run.status.success()
        || job.phase != pancake::project::Phase::Complete
        || job.result.is_none()
        || job.delivery.is_some()
        || !job.output.as_deref().is_some_and(Path::is_file)
        || !String::from_utf8(run.stderr)?.contains("warning:")
    {
        return Err("The batch failed to deliver the completed result with a warning.".into());
    }
    call(
        directory,
        &[
            "project",
            "run",
            "scene.pancake",
            "--output",
            "project.tif",
            "--cpu",
        ],
    )?;
    if !directory.join("project.tif").is_file() {
        return Err("The saved recipe failed to deliver its alignment fallback.".into());
    }
    Ok(())
}
