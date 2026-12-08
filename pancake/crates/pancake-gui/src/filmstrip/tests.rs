//! Bounded filmstrip request contracts independent of native event dispatch.

use std::path::PathBuf;

use pancake_ui::thumbnail_band as view_band;

use super::Mailbox;

/// Long stacks keep only an active band, and an empty strip has no request.
/// # Errors
/// Returns a violated selection bound.
#[test]
fn visible_band_is_bounded_and_contains_the_first_visible_frame() -> Result<(), &'static str> {
    let at_start = view_band(0, 4_096, 0);
    let middle = view_band(2_047, 4_096, 12);
    let wide = view_band(43, 4_096, 74);
    let capped = view_band(0, 4_096, 4_096);
    let last = view_band(4_096, 4_096, 12);
    if at_start != (0..24)
        || !middle.contains(&2_047)
        || middle.len() > 24
        || !wide.contains(&116)
        || capped.len() != 96
        || !last.contains(&4_095)
        || last.end != 4_096
        || !view_band(0, 0, 0).is_empty()
    {
        return Err("Filmstrip request escaped its visible resource bound.");
    }
    Ok(())
}

/// Moving the strip must keep a valid in-flight decode, and replacing files revokes it.
/// # Errors
/// Returns synchronization or stale-queue errors.
#[test]
fn movement_preserves_an_in_flight_decode_for_the_current_catalog() -> Result<(), &'static str> {
    let mailbox = Mailbox::default();
    mailbox.submit([0..4, 8..12], vec![(3, PathBuf::from("frame3.tif"))])?;
    let current = mailbox.receive().ok_or("No initial filmstrip request.")?;
    mailbox.submit([2..6, 10..15], vec![(10, PathBuf::from("frame10.tif"))])?;
    if !mailbox.accepts(current.revision, 3) || mailbox.accepts(current.revision, 0) {
        return Err("Moving the strip rejected a useful thumbnail or accepted an evicted one.");
    }
    let next = mailbox.receive().ok_or("No current filmstrip request.")?;
    if next.ordinal != 10 || next.revision != current.revision {
        return Err("Scrolling must keep the source catalog and prioritize the new band.");
    }
    mailbox.reset()?;
    mailbox.submit([0..4, 0..0], vec![(3, PathBuf::from("replacement.tif"))])?;
    if mailbox.accepts(current.revision, 3) {
        return Err("A thumbnail from a replaced catalog was accepted for a reused ordinal.");
    }
    mailbox.close();
    if mailbox.receive().is_some() {
        return Err("Closing a filmstrip must invalidate undelivered work.");
    }
    Ok(())
}
