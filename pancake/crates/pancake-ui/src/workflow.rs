//! Workspace command availability and transitions.

#[cfg(target_family = "wasm")]
use wasm_bindgen::prelude::wasm_bindgen;

/// Actions with the same preconditions in either workspace.
#[cfg_attr(target_family = "wasm", wasm_bindgen)]
#[derive(Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "Each independent command publishes one enabled or visible property"
)]
pub struct Actions {
    /// Source editing and stack options are currently available.
    pub edit: bool,
    /// At least two sources can be stacked.
    pub start: bool,
    /// An original and a retained result can be compared.
    pub compare: bool,
    /// The selected retained result can be exported.
    pub export: bool,
    /// The selected result has removable aligned margins.
    pub crop: bool,
    /// The displayed viewport can be saved.
    pub save_view: bool,
    /// Source selection can be edited in the source list.
    pub select_all: bool,
    /// At least one selected source can be removed.
    pub remove: bool,
    /// Result view controls can be shown outside live inspection.
    pub result_views: bool,
}

/// Resolve shared actions from visible workspace state.
#[cfg_attr(target_family = "wasm", wasm_bindgen)]
#[must_use]
#[expect(
    clippy::fn_params_excessive_bools,
    reason = "The Slint and Wasm callbacks supply independent workspace properties"
)]
#[expect(
    clippy::missing_const_for_fn,
    reason = "This signature is also exposed through wasm-bindgen"
)]
pub fn actions(
    sources: usize,
    selection: usize,
    has_result: bool,
    has_preview: bool,
    can_crop: bool,
    running: bool,
    live: bool,
) -> Actions {
    let has_sources = sources > 0;
    let result_views = has_result && !live;
    let export = result_views && !running;
    Actions {
        edit: !running,
        start: sources > 1 && !running,
        compare: has_sources && result_views,
        export,
        crop: export && can_crop,
        save_view: has_preview && !running,
        select_all: has_sources && !running,
        remove: selection > 0 && !running,
        result_views,
    }
}

/// Whether the user's choice needs explicit confirmation before replacing state.
#[cfg_attr(target_family = "wasm", wasm_bindgen)]
#[must_use]
#[expect(
    clippy::missing_const_for_fn,
    reason = "This signature is also exposed through wasm-bindgen"
)]
pub fn confirmation(has_sources: bool, unsaved: bool, replacing: bool) -> bool {
    unsaved || (replacing && has_sources)
}

/// The view the photographer chose while a job progresses.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LiveMode {
    /// Show the latest suitable preview.
    Follow,
    /// Hold the last published preview.
    Hold,
    /// Inspect an explicitly selected source or retained result.
    Inspect,
}

impl LiveMode {
    /// Binding value for the native view.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Follow => "follow",
            Self::Hold => "hold",
            Self::Inspect => "inspect",
        }
    }
}

/// What the live-view button does on activation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LiveAction {
    /// No composite is available to hold yet.
    Wait,
    /// Freeze the displayed pixels.
    Hold,
    /// Catch up to the latest live composite.
    Follow,
    /// Switch to the retained final result.
    Finish,
}

/// Resolve Hold or Back to live independently of Pause and Stop.
#[must_use]
pub const fn live_action(mode: LiveMode, has_frame: bool, finished: bool) -> LiveAction {
    if finished {
        return LiveAction::Finish;
    }
    match mode {
        LiveMode::Follow if has_frame => LiveAction::Hold,
        LiveMode::Follow => LiveAction::Wait,
        LiveMode::Hold | LiveMode::Inspect => LiveAction::Follow,
    }
}

/// Adapt the stable live-view binding values to the browser's event handlers.
/// # Errors
/// Returns an unknown mode from the browser.
#[cfg(target_family = "wasm")]
#[wasm_bindgen(js_name = live_action)]
pub fn live_action_web(
    mode: &str,
    has_frame: bool,
    finished: bool,
) -> Result<String, &'static str> {
    let mode = [LiveMode::Follow, LiveMode::Hold, LiveMode::Inspect]
        .into_iter()
        .find(|value| value.name() == mode)
        .ok_or("Unknown live view mode.")?;
    Ok(match live_action(mode, has_frame, finished) {
        LiveAction::Wait => "wait",
        LiveAction::Hold => "hold",
        LiveAction::Follow => "follow",
        LiveAction::Finish => "finish",
    }
    .into())
}

/// Validate an unsigned integer field, including fields hidden by the chosen method.
/// # Errors
/// Returns an invalid number or one outside the supplied bounds.
#[cfg_attr(target_family = "wasm", wasm_bindgen)]
pub fn integer(value: &str, label: &str, min: u32, max: u32) -> Result<u32, String> {
    value
        .parse::<u32>()
        .ok()
        .filter(|number| (min..=max).contains(number))
        .ok_or_else(|| format!("{label} must be an integer from {min} to {max}."))
}

/// Advance an opted-in sponsor count, returning zero on the prompting stack.
/// # Errors
/// Returns an invalid persisted count.
#[cfg_attr(target_family = "wasm", wasm_bindgen)]
pub fn sponsor_next(state: &str, threshold: u8) -> Result<u8, &'static str> {
    let completed = state
        .parse::<u8>()
        .ok()
        .filter(|count| *count < threshold)
        .ok_or("Invalid prompt count.")?;
    let next = completed.saturating_add(1);
    Ok(if next == threshold { 0 } else { next })
}
