//! View bindings shared by the native and browser retouch workers.

use pancake::retouch::{Brush, Input, Settings};
use serde::Deserialize;
use slint::{Image, ModelRc, SharedString, VecModel};
use slint_interpreter::{ComponentInstance, Struct, Value};

use crate::presentation::{UiResult, names, text};

/// Metadata published with a completed display and command availability.
#[derive(Debug, Deserialize)]
struct State {
    /// Known descriptions of original captures after a project save or reopen.
    captures: Vec<String>,
    /// Source shown beside the edit and reused by the brush.
    #[serde(default)]
    pinned_donor: Option<String>,
    /// Position of a pinned original in capture order.
    #[serde(default)]
    active_capture: Option<i32>,
    /// Available admitted sources, including regional variants.
    #[serde(default)]
    donors: Vec<String>,
    /// Layer display names and visibility.
    layers: Vec<Layer>,
    /// Selected layer ordinal.
    layer: Option<i32>,
    /// Saved history branch labels.
    versions: std::collections::BTreeMap<String, i32>,
    /// Brush settings, with the outline diameter in screen pixels.
    brush: Brush,
    /// Navigation available at the committed revision.
    #[serde(flatten)]
    history: History,
    /// Ready status, action outcome, or provenance.
    status: String,
    /// Toolbar tool and the selected effect for stack painting.
    workspace_tool: String,
    /// Which view of the edited image to display.
    workspace_view: String,
    /// Compositing mode of the brush.
    mode: String,
    /// Brush, tone and texture settings.
    settings: Settings,
    /// Down on the edited pane will choose a sample.
    sampling: bool,
    /// A region is available to rebuild.
    selection: bool,
    /// Previews awaiting a decision.
    #[serde(flatten)]
    previews: Previews,
    /// Canvas point from which Clone or Heal sampled pixels.
    #[serde(default)]
    sample_point: Option<[f32; 2]>,
    /// Opacity of the selected layer.
    layer_opacity: u16,
}

/// History controls follow the current project revision.
#[derive(Debug, Deserialize)]
struct History {
    /// Whether an earlier revision can be restored.
    undo: bool,
    /// Whether a later revision can be restored.
    redo: bool,
}

/// Temporary changes rendered before they enter the project history.
#[derive(Debug, Deserialize)]
struct Previews {
    /// A smoothing preview awaits a decision.
    background_preview: bool,
    /// Pending tone changes ready to apply.
    #[serde(default)]
    tone_preview: bool,
}

/// Single selectable layer label.
#[derive(Debug, Deserialize)]
struct Layer {
    /// Stable identity from the project history.
    #[serde(default)]
    id: Option<u32>,
    /// User-editable title.
    name: String,
    /// Whether the layer is visible.
    visible: bool,
}

/// Present a 16-bit mask value as a slider percentage.
fn percent(value: u16) -> f32 {
    f32::from(value) / f32::from(u16::MAX) * 100.0
}

/// Decode the shared viewer callback and capture the zoom for a new stroke.
///
/// # Errors
/// Rejects malformed argument types or invalid coordinates.
pub fn input(args: &[Value]) -> UiResult<Input> {
    let [action, content, a, b, c, scale] = args else {
        return Err("Invalid Retouch input.".into());
    };
    let action = SharedString::try_from(action.clone()).map_err(|_| "Invalid Retouch action.")?;
    let content = SharedString::try_from(content.clone()).map_err(|_| "Invalid Retouch value.")?;
    let number =
        |value: &Value| f32::try_from(value.clone()).map_err(|_| "Invalid Retouch coordinate.");
    let zoom = matches!(action.as_str(), "down" | "coordinate-stroke")
        .then(|| number(scale))
        .transpose()?;
    Ok(Input {
        action: action.as_str().into(),
        numbers: [number(a)?, number(b)?, number(c)?],
        text: content.as_str().into(),
        zoom,
    })
}

/// Project one coherent state into the existing workspace.
///
/// # Errors
/// Returns malformed state or a missing Slint view binding.
pub fn state(window: &ComponentInstance, serialized: &str) -> UiResult {
    let state: State = serde_json::from_str(serialized)?;
    text(
        window,
        "retouch-pinned-donor",
        state.pinned_donor.as_deref().unwrap_or(""),
    )?;
    window.set_property(
        "retouch-active-capture",
        state.active_capture.unwrap_or(-1_i32).into(),
    )?;
    names(
        window,
        "retouch-donors",
        state.donors.into_iter().map(Into::into).collect(),
    )?;
    names(
        window,
        "retouch-captures",
        state.captures.into_iter().map(SharedString::from).collect(),
    )?;
    publish_layers(window, &state.layers, state.layer)?;
    let (versions, indices): (Vec<SharedString>, Vec<i32>) = state
        .versions
        .into_iter()
        .map(|(name, id)| (name.into(), id))
        .unzip();
    names(window, "retouch-versions", versions)?;
    window.set_property(
        "retouch-version-ids",
        ModelRc::new(VecModel::from(indices)).into(),
    )?;
    window.set_property("retouch-layer", state.layer.unwrap_or(-1_i32).into())?;
    window.set_property("retouch-undo", state.history.undo.into())?;
    window.set_property("retouch-redo", state.history.redo.into())?;
    window.set_property("retouch-brush-size", f32::from(state.brush.diameter).into())?;
    window.set_property(
        "retouch-view-index",
        match state.workspace_view.as_str() {
            "changes" => 1_i32,
            "solo" => 2_i32,
            "mask" => 3_i32,
            _ => 0_i32,
        }
        .into(),
    )?;
    window.set_property("retouch-sampling", state.sampling.into())?;
    let [x, y] = state.sample_point.unwrap_or_default();
    window.set_property(
        "retouch-sample-point",
        Struct::from_iter([
            ("x".into(), x.into()),
            ("y".into(), y.into()),
            ("valid".into(), state.sample_point.is_some().into()),
        ])
        .into(),
    )?;
    window.set_property("retouch-tone-preview", state.previews.tone_preview.into())?;
    window.set_property("retouch-selection", state.selection.into())?;
    window.set_property(
        "retouch-background-preview",
        state.previews.background_preview.into(),
    )?;
    text(window, "retouch-tool", &state.workspace_tool)?;
    text(window, "retouch-brush-mode", &state.mode)?;
    let tone = state.settings.tone;
    let settings = Struct::from_iter([
        ("hardness".into(), percent(state.brush.hardness).into()),
        ("opacity".into(), percent(state.brush.opacity).into()),
        ("flow".into(), percent(state.brush.flow).into()),
        ("spacing".into(), percent(state.brush.spacing).into()),
        ("pressure".into(), state.brush.pressure_size.into()),
        ("radius".into(), f32::from(state.settings.radius).into()),
        ("exposure".into(), f32::from(tone.exposure).into()),
        ("contrast".into(), f32::from(tone.contrast).into()),
        ("highlights".into(), f32::from(tone.highlights).into()),
        ("shadows".into(), f32::from(tone.shadows).into()),
        ("warmth".into(), f32::from(tone.warmth).into()),
        ("tint".into(), f32::from(tone.tint).into()),
        ("saturation".into(), f32::from(tone.saturation).into()),
        ("layer-opacity".into(), percent(state.layer_opacity).into()),
    ]);
    window.set_property("retouch-settings", settings.into())?;
    text(window, "retouch-status", state.status.as_str())
}

/// Keep stable layer identities, selection, and visibility paired in the chooser.
/// # Errors
/// Returns a missing Slint binding.
fn publish_layers(window: &ComponentInstance, layers: &[Layer], selected: Option<i32>) -> UiResult {
    let layer_visible = selected
        .and_then(|layer| usize::try_from(layer).ok())
        .and_then(|layer| layers.get(layer))
        .is_some_and(|layer| layer.visible);
    names(
        window,
        "retouch-layer-identities",
        layers
            .iter()
            .enumerate()
            .map(|(index, layer)| {
                layer
                    .id
                    .map_or_else(
                        || format!("retouch.layer.legacy-{index}"),
                        |id| format!("retouch.layer.{id}"),
                    )
                    .into()
            })
            .collect(),
    )?;
    let labels = layers
        .iter()
        .enumerate()
        .map(|(index, layer)| {
            if layer.visible {
                format!("{} · {}", index.saturating_add(1), layer.name).into()
            } else {
                format!("{} · {} · hidden", index.saturating_add(1), layer.name).into()
            }
        })
        .collect();
    names(window, "retouch-layers", labels)?;
    window.set_property("retouch-layer-visible", layer_visible.into())?;
    Ok(())
}

/// Display the revision's pixels at the retained crop's first-frame position.
///
/// # Errors
/// Returns out-of-range placement or a missing Slint view binding.
pub fn picture(
    window: &ComponentInstance,
    image: Image,
    bounds: [usize; 4],
    detail: bool,
) -> UiResult {
    if detail {
        let placement = ["x", "y", "width", "height"]
            .into_iter()
            .zip(bounds)
            .map(|(name, value)| Ok((name.into(), Value::from(i32::try_from(value)?))))
            .collect::<Result<Vec<(String, Value)>, std::num::TryFromIntError>>()?;
        window.set_property("retouch-detail", image.into())?;
        window.set_property(
            "retouch-detail-placement",
            Struct::from_iter(placement).into(),
        )?;
        return Ok(());
    }
    window.set_property(
        "retouch-detail-placement",
        Struct::from_iter([
            ("x".into(), 0_i32.into()),
            ("y".into(), 0_i32.into()),
            ("width".into(), 0_i32.into()),
            ("height".into(), 0_i32.into()),
        ])
        .into(),
    )?;
    let [x, y, w, h] = bounds;
    window.set_property("retouch-picture", image.into())?;
    window.set_property("retouch-x", i32::try_from(x)?.into())?;
    window.set_property("retouch-y", i32::try_from(y)?.into())?;
    window.set_property("retouch-width", i32::try_from(w)?.into())?;
    window.set_property("retouch-height", i32::try_from(h)?.into())?;
    window.set_property("retouch-ready", true.into())?;
    Ok(())
}

/// Transfer the named comparison raster on the edit's sample grid.
///
/// # Errors
/// Returns a missing Slint view binding.
pub fn comparison(window: &ComponentInstance, image: Image, detail: bool, label: &str) -> UiResult {
    let slot = if detail {
        "retouch-compare-detail"
    } else {
        window.set_property("retouch-compare-detail", Image::default().into())?;
        "retouch-compare-picture"
    };
    window.set_property(slot, image.into())?;
    text(window, "retouch-comparison-label", label)
}

/// Visible full-resolution capture area reported directly by the Slint viewer.
///
/// # Errors
/// Returns malformed viewport coordinates or a missing view binding.
pub fn detail(window: &ComponentInstance) -> UiResult<Option<[usize; 4]>> {
    let request = Struct::try_from(window.get_property("retouch-detail-request")?)
        .map_err(|_| "Invalid retouch viewport.")?;
    let axis = |field| -> UiResult<usize> {
        let value = request
            .get_field(field)
            .ok_or("Incomplete retouch viewport.")?;
        let number = i32::try_from(value.clone()).map_err(|_| "Invalid viewport coordinate.")?;
        Ok(usize::try_from(number)?)
    };
    let width = axis("width")?;
    let height = axis("height")?;
    if width == 0 || height == 0 {
        return Ok(None);
    }
    Ok(Some([axis("x")?, axis("y")?, width, height]))
}
