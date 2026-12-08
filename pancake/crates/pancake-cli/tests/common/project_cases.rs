//! Headless use of the same persistent recipes and batch semantics.

use std::path::Path;
use std::process::Command;

use pancake::{
    config::BitDepth,
    image_io::{RgbImage, export},
};

/// Import two folders, then process both queue entries from a new process.
/// # Errors
/// Returns a filesystem, fixture, CLI or durable queue failure.
#[test]
fn project_import_and_queue_can_resume_in_a_new_process() -> Result<(), Box<dyn std::error::Error>>
{
    let root = tempfile::tempdir()?;
    let sources = root.path().join("captures");
    for name in ["moss", "fern"] {
        let directory = sources.join(name);
        std::fs::create_dir_all(&directory)?;
        let image = RgbImage::new(32, 24, [0.13, 0.52, 0.24].repeat(32 * 24))?;
        for file in ["near.png", "far.png"] {
            export(&directory.join(file), &image, BitDepth::Eight, 95, &[])?;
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
