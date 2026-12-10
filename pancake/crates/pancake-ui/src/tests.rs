//! Exercise the workspace decisions independent of either rendering toolkit.

use std::collections::BTreeSet;

use super::{
    LiveAction, LiveMode, SourceSelection, actions, confirmation, covers_viewport, fit_scale,
    live_action, move_sources, neighboring_sources, source_step, sponsor_next, thumbnail_band,
};

/// Move a group without swapping its internal order or losing the active original.
/// # Errors
/// Returns an unexpected order, selection, or stale-index mutation.
#[test]
fn moving_selected_sources_preserves_order_and_membership() -> Result<(), String> {
    let mut sources = vec!['a', 'b', 'c', 'd', 'e'];
    let selected = BTreeSet::from([1, 3]);
    let (focus, selected) = move_sources(&mut sources, "earlier", 3, &selected)?;
    if sources != ['b', 'a', 'd', 'c', 'e'] || focus != 2 || selected != BTreeSet::from([0, 2]) {
        return Err("An earlier move must advance both selected sources as available.".into());
    }
    let (focus, selected) = move_sources(&mut sources, "last", focus, &selected)?;
    if sources != ['a', 'c', 'e', 'b', 'd'] || focus != 4 || selected != BTreeSet::from([3, 4]) {
        return Err("Moving a group to the end must keep its original order.".into());
    }
    let (focus, selected) = move_sources(&mut sources, "first", focus, &selected)?;
    if sources != ['b', 'd', 'a', 'c', 'e'] || focus != 1 || selected != BTreeSet::from([0, 1]) {
        return Err("Moving a group to the start must preserve the viewed original.".into());
    }
    let (focus, selected) = move_sources(&mut sources, "later", focus, &selected)?;
    if sources != ['a', 'b', 'd', 'c', 'e'] || focus != 2 || selected != BTreeSet::from([1, 2]) {
        return Err("Moving adjacent selected frames must move them together.".into());
    }
    let before = sources.clone();
    if move_sources(&mut sources, "later", focus, &BTreeSet::from([9])).is_ok() || sources != before
    {
        return Err("A stale selection must not touch the source list.".into());
    }
    Ok(())
}

/// A shrinking deselection restores membership outside its original anchor.
/// # Errors
/// Returns an invalid activation or selection regression.
#[test]
fn range_deselection_restores_outside_membership() -> Result<(), String> {
    let mut selection = SourceSelection::new();
    selection.reset(5);
    selection.toggle_all();
    selection.activate(1, false, true)?;
    selection.activate(4, true, false)?;
    selection.activate(2, true, true)?;
    if selection.count() != 3 || ![0, 3, 4].into_iter().all(|index| selection.contains(index)) {
        return Err("Contracting a deselection must restore frames outside its range.".into());
    }
    if selection.activate(5, false, false).is_ok() || selection.count() != 3 {
        return Err("A stale source must leave the selection intact.".into());
    }
    Ok(())
}

/// Navigation, prefetch and thumbnail retention share real catalog boundaries.
/// # Errors
/// Returns a mismatch at an empty catalog, edge or oversized viewport.
#[test]
fn filmstrip_respects_collection_and_viewport_boundaries() -> Result<(), &'static str> {
    if source_step(-1, 1, 0).is_some()
        || source_step(-1, 1, 4) != Some(0)
        || source_step(3, 1, 4) != Some(3)
        || neighboring_sources(0, 3) != [1]
        || neighboring_sources(1, 3) != [2, 0]
        || thumbnail_band(0, 0, 0) != (0..0)
        || thumbnail_band(usize::MAX, 28, usize::MAX) != (24..28)
        || thumbnail_band(17, 200, 100) != (16..112)
    {
        return Err("The filmstrip must preserve ordered, bounded source ordinals.");
    }
    Ok(())
}

/// Viewer fit and raster readiness enforce independent physical axes.
/// # Errors
/// Returns a zoom or raster availability mismatch.
#[test]
fn viewport_caps_fit_and_requires_samples_on_both_axes() -> Result<(), &'static str> {
    if fit_scale(600.0, 400.0, 120.0, 80.0, 0.5, 4.0).to_bits() != 0.5_f64.to_bits()
        || fit_scale(600.0, 400.0, 120.0, 1600.0, 0.5, 4.0).to_bits() != 0.25_f64.to_bits()
        || !covers_viewport(120, 80, 120, 80, 600, 400)
        || covers_viewport(120, 79, 120, 80, 600, 400)
        || covers_viewport(0, 0, 0, 0, 0, 0)
    {
        return Err("The viewer must preserve native pixels and reject unavailable rasters.");
    }
    Ok(())
}

/// Inspecting a live job admits viewer commands without exposing retained exports.
/// # Errors
/// Returns an action availability mismatch.
#[test]
fn live_and_retained_actions_follow_displayed_state() -> Result<(), &'static str> {
    let running = actions(2, 1, true, true, true);
    let held = actions(2, 1, true, false, true);
    let result = actions(2, 1, true, false, false);
    if running.edit
        || running.start
        || running.export
        || held.export
        || held.result_views
        || !result.start
        || !result.export
        || !result.result_views
        || live_action(LiveMode::Follow, false, false) != LiveAction::Wait
        || live_action(LiveMode::Follow, true, false) != LiveAction::Hold
        || live_action(LiveMode::Inspect, true, false) != LiveAction::Follow
        || live_action(LiveMode::Hold, true, true) != LiveAction::Finish
    {
        return Err("Live inspection and retained result controls must follow the visible state.");
    }
    Ok(())
}

/// Confirmation and sponsor decisions follow committed workspace state.
/// # Errors
/// Returns an incorrect transition or prompt count.
#[test]
fn prompts_follow_unsaved_results_and_committed_stacks() -> Result<(), &'static str> {
    if confirmation(true, false, false)
        || !confirmation(false, true, false)
        || !confirmation(true, false, true)
        || confirmation(false, false, true)
        || sponsor_next("3", 5)? != 4
        || sponsor_next("4", 5)? != 0
        || sponsor_next("5", 5).is_ok()
        || sponsor_next("4.0", 5).is_ok()
    {
        return Err("Unexpected workspace confirmation or sponsor cadence.");
    }
    Ok(())
}

/// Bounded live pixels remain eligible even when the viewer is larger than the preview.
/// # Errors
/// Returns a live raster quality mismatch.
#[test]
fn live_raster_quality_tracks_the_canvas_aspect() -> Result<(), &'static str> {
    if !crate::live_preview_ready(1_280, 960, 3_072, 2_304)
        || !crate::live_preview_ready(96, 64, 96, 64)
        || !crate::live_preview_ready(1_280, 26, 5_000, 100)
        || crate::live_preview_ready(1, 1, 3_072, 2_304)
        || crate::live_preview_ready(512, 1, 3_072, 2_304)
        || crate::live_preview_ready(512, 512, 0, 2_304)
    {
        return Err("Live samples must represent the canvas without depending on window size.");
    }
    Ok(())
}
