//! Delivery state and filesystem contracts that do not require a system dialog.

use std::{fs, io};

use pancake::config::BitDepth;
use pancake::image_io::ExportFormat;
use pancake::result_export::Artifact;

use super::{Queue, Receipts, collision, keep_both};

/// Report the failed contract through the test's ordinary error result.
/// # Errors
/// Returns the given diagnostic for an unexpected value.
fn check(holds: bool, diagnostic: &'static str) -> io::Result<()> {
    if holds {
        Ok(())
    } else {
        Err(io::Error::other(diagnostic))
    }
}

/// Keep-both naming preserves the requested extension and all previous files.
/// # Errors
/// Returns a fixture or name-resolution failure.
#[test]
fn keep_both_finds_a_free_sibling() -> io::Result<()> {
    let folder = tempfile::tempdir()?;
    let target = folder.path().join("specimen.TIFF");
    let second = folder.path().join("specimen (2).TIFF");
    fs::write(&target, b"prior stack")?;
    fs::write(&second, b"another stack")?;
    check(collision(&target)?, "an existing export needs a decision")?;
    let third = keep_both(&target)?;
    check(
        third == folder.path().join("specimen (3).TIFF") && !collision(&third)?,
        "keep both chooses an unused sibling with the original extension",
    )?;
    check(
        fs::read(target)? == b"prior stack" && fs::read(second)? == b"another stack",
        "choosing a sibling must preserve the existing files",
    )
}

/// A broken link is a directory entry even when its target cannot be resolved.
/// # Errors
/// Returns a fixture or collision check failure.
#[cfg(unix)]
#[test]
fn dangling_symlink_is_a_collision() -> io::Result<()> {
    let folder = tempfile::tempdir()?;
    let target = folder.path().join("stack.tif");
    std::os::unix::fs::symlink(folder.path().join("missing"), &target)?;
    check(
        collision(&target)?,
        "a dangling link must never be assumed free",
    )
}

/// Completing one result advances through the original delivery sequence.
/// # Errors
/// Returns an ordering or continuation failure.
#[test]
fn queue_preserves_the_requested_transition_and_remaining_results() -> io::Result<()> {
    let mut queue = Queue::new(vec![1, 4, 5], true);
    check(queue.current() == Some(1), "first pending result is frozen")?;
    check(queue.commit(1), "first result accepted")?;
    check(
        queue.current() == Some(4) && queue.continues_transition(),
        "the next result keeps the requested transition",
    )?;
    check(
        !queue.commit(5),
        "later result cannot consume the current turn",
    )?;
    check(
        queue.current() == Some(4),
        "stale completion preserves the queue",
    )?;
    check(
        queue.commit(4) && queue.commit(5),
        "all requested results complete",
    )?;
    check(
        queue.current().is_none() && queue.continues_transition(),
        "last confirmation keeps the continuation available",
    )
}

/// A specialist artifact is independently revealed and cannot satisfy image delivery.
/// # Errors
/// Returns an invalid receipt or ownership failure.
#[test]
fn replacing_an_image_receipt_does_not_remove_a_depth_receipt() -> io::Result<()> {
    let folder = tempfile::tempdir()?;
    let photo = folder.path().join("specimen.tif");
    let depth = folder.path().join("specimen-depth.png");
    let mut receipts = Receipts::default();
    receipts.record(Artifact::Depth, depth.clone());
    check(
        !receipts.has_image(),
        "depth is not an exported fused image",
    )?;
    receipts.record(
        Artifact::Image {
            format: ExportFormat::Tiff,
            depth: BitDepth::Sixteen,
            quality: 95,
        },
        photo.clone(),
    );
    check(
        receipts.has_image(),
        "a confirmed image satisfies the leave guard",
    )?;
    check(
        receipts.invalidate(&photo),
        "replaced file loses its image receipt",
    )?;
    check(
        !receipts.has_image() && receipts.latest() == Some(depth.as_path()),
        "the depth file remains independently available",
    )
}

/// Invalidate a receipt whose alias now resolves to the replacement's bytes.
/// # Errors
/// Returns a temporary-file or identity comparison failure.
#[cfg(unix)]
#[test]
fn replacement_invalidates_aliases_once_the_new_file_exists() -> io::Result<()> {
    use super::replaced_receipts;

    let folder = tempfile::tempdir()?;
    let destination = folder.path().join("stack.tif");
    let alias = folder.path().join("alias.tif");
    let hardlink = folder.path().join("previous-bytes.tif");
    fs::write(&destination, b"previous")?;
    std::os::unix::fs::symlink(&destination, &alias)?;
    fs::hard_link(&destination, &hardlink)?;

    let replacement = folder.path().join("ready.tif");
    fs::write(&replacement, b"replacement")?;
    fs::rename(replacement, &destination)?;
    let displaced = replaced_receipts(
        [destination.clone(), alias.clone(), hardlink.clone()],
        &destination,
    );
    check(
        displaced.contains(&destination)
            && displaced.contains(&alias)
            && !displaced.contains(&hardlink),
        "only receipts pointing at the new content should be invalidated",
    )
}
