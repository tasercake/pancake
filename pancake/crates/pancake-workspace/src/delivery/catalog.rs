//! Artifact choices, presentation, and availability shared by both hosts.

use slint::{ModelRc, SharedString, VecModel};
use slint_interpreter::{ComponentInstance, Struct, Value};

use crate::presentation::{UiResult, ordinal};

/// Availability belongs to the result or revision frozen by the host.
pub(super) struct Availability<'a> {
    /// The retained result, active retouch revision, or editable project.
    pub(super) scope: &'a str,
    /// This result retained a relative depth grid.
    pub(super) depth: bool,
    /// This result retained source attribution.
    pub(super) attribution: bool,
    /// The active revision has a selection or an exportable layer mask.
    pub(super) selection: bool,
}

impl Availability<'_> {
    /// Check a stable artifact ordinal independently of its visible menu index.
    pub(super) fn includes(&self, kind: usize) -> bool {
        match (self.scope, kind) {
            ("result", 0) | ("retouch", 0 | 4 | 5) | ("project", 7 | 8) => true,
            ("result", 1 | 2) => self.depth,
            ("result", 3) => self.attribution,
            ("retouch", 6) => self.selection,
            _ => false,
        }
    }
}

/// The fixed presentation for one artifact. Photos get encoder details from the selected format.
struct Output {
    /// The accessible and visible artifact name.
    label: &'static str,
    /// The last segment of the accessibility identifier.
    id: &'static str,
    /// A label appended only when suggesting an untouched filename.
    stem_affix: &'static str,
    /// The canonical file suffix without the dot.
    suffix: &'static str,
    /// The name of the actual encoded format.
    format: &'static str,
    /// The actual precision when it is fixed and describes pixels.
    precision: &'static str,
    /// The specialist data or project behavior a photographer needs to know.
    caption: &'static str,
}

/// Shared photo delivery has independent settings for its variable encoder.
const PHOTO: Output = Output {
    label: "Fused image",
    id: "photo",
    stem_affix: "",
    suffix: "",
    format: "",
    precision: "",
    caption: "",
};

/// Display data in the stable ordinal order used by host callbacks and draft parsers.
const OUTPUTS: [Output; 9] = [
    PHOTO,
    Output {
        label: "Relative depth map",
        id: "depth",
        stem_affix: "-depth",
        suffix: "png",
        format: "PNG",
        precision: "16-bit grayscale",
        caption: "White represents the first focus plane.",
    },
    Output {
        label: "Wiggle animation",
        id: "wiggle",
        stem_affix: "-wiggle",
        suffix: "png",
        format: "Animated PNG · loops",
        precision: "8-bit RGBA",
        caption: "",
    },
    Output {
        label: "Source attribution",
        id: "attribution",
        stem_affix: "-sources",
        suffix: "png",
        format: "PNG",
        precision: "16-bit RGB data",
        caption: "Records the dominant source-frame index and its contribution for each result pixel.",
    },
    Output {
        label: "Layered TIFF",
        id: "layered",
        stem_affix: "-layers",
        suffix: "tif",
        format: "TIFF",
        precision: "16-bit layers",
        caption: "Includes the rendered revision and editable Photoshop layer and mask records.",
    },
    Output {
        label: "Patches and masks",
        id: "bundle",
        stem_affix: "-patches",
        suffix: "tar",
        format: "TAR archive",
        precision: "",
        caption: "Contains raster patches and masks in stacking order.",
    },
    Output {
        label: "Selection mask",
        id: "mask",
        stem_affix: "-selection",
        suffix: "png",
        format: "PNG",
        precision: "16-bit grayscale",
        caption: "Uses the current selection or the selected layer’s mask.",
    },
    Output {
        label: "Editable project",
        id: "project",
        stem_affix: "",
        suffix: "pancake",
        format: "Pancake project",
        precision: "",
        caption: "Keeps the editable revision and links to the original captures.",
    },
    Output {
        label: "Portable project",
        id: "portable",
        stem_affix: "-portable",
        suffix: "pancake",
        format: "Pancake project",
        precision: "",
        caption: "Embeds the original captures along with the editable revision.",
    },
];

/// Install the artifact catalog used in declarative workspace bindings.
/// # Errors
/// Returns a missing workspace callback binding.
pub(crate) fn connect(window: &ComponentInstance) -> UiResult {
    window.set_global_callback("DeliveryPolicy", "outputs", outputs)?;
    Ok(())
}

/// Resolve a menu index and its labels from the available stable artifact ordinals.
fn outputs(args: &[Value]) -> Value {
    let [
        Value::String(scope),
        Value::Bool(depth),
        Value::Bool(attribution),
        Value::Bool(selection),
        kind,
    ] = args
    else {
        return Struct::default().into();
    };
    let availability = Availability {
        scope,
        depth: *depth,
        attribution: *attribution,
        selection: *selection,
    };
    let available: Vec<_> = OUTPUTS
        .iter()
        .enumerate()
        .filter(|(kind, _)| availability.includes(*kind))
        .collect();
    let kind = ordinal(Some(kind)).unwrap_or_default();
    let selected = available
        .iter()
        .position(|(ordinal, _)| *ordinal == kind)
        .unwrap_or_default();
    let choice = available
        .get(selected)
        .map_or(&PHOTO, |(_, choice)| *choice);
    let labels = available.iter().map(|(ordinal, output)| {
        string(if *ordinal == 0 && availability.scope == "retouch" {
            "Flattened photo"
        } else {
            output.label
        })
    });
    let ids = available
        .iter()
        .map(|(_, output)| string(format!("export.artifact.{}", output.id)));
    let kinds = available
        .iter()
        .filter_map(|(ordinal, _)| i32::try_from(*ordinal).ok().map(Value::from));
    [
        ("labels", model(labels)),
        ("ids", model(ids)),
        ("kinds", model(kinds)),
        (
            "selected",
            i32::try_from(selected).unwrap_or_default().into(),
        ),
        ("stem-affix", string(choice.stem_affix)),
        ("suffix", string(choice.suffix)),
        ("format", string(choice.format)),
        ("precision", string(choice.precision)),
        ("caption", string(choice.caption)),
    ]
    .map(|(name, value)| (name.to_owned(), value))
    .into_iter()
    .collect::<Struct>()
    .into()
}

/// Convert the small dynamic choice models to values understood by the interpreter.
fn model(items: impl Iterator<Item = Value>) -> Value {
    ModelRc::new(VecModel::from(items.collect::<Vec<_>>())).into()
}

/// Share a catalog label or caption with the workspace.
fn string(text: impl Into<SharedString>) -> Value {
    Value::String(text.into())
}

#[cfg(test)]
mod tests {
    use slint::Model;
    use slint_interpreter::Value;

    use super::{Availability, OUTPUTS, UiResult, outputs, string};

    /// Attribution can exist independently of depth, and workfiles stay in their own scope.
    #[test]
    fn output_choices_are_scoped_to_retained_data() {
        for (scope, depth, attribution, selection, expected) in [
            ("result", false, false, false, &[0][..]),
            ("result", false, true, false, &[0, 3][..]),
            ("result", true, false, false, &[0, 1, 2][..]),
            ("retouch", true, true, false, &[0, 4, 5][..]),
            ("retouch", true, true, true, &[0, 4, 5, 6][..]),
            ("project", true, true, true, &[7, 8][..]),
        ] {
            let available = Availability {
                scope,
                depth,
                attribution,
                selection,
            };
            let kinds: Vec<_> = (0..OUTPUTS.len())
                .filter(|kind| available.includes(*kind))
                .collect();
            assert_eq!(kinds, expected, "Wrong output choices for {scope}");
        }
    }

    /// A menu without depth exposes attribution as its second row while committing kind 3.
    /// # Errors
    /// Reports a mismatch between menu selection, encoder kind, and filename suggestion.
    #[test]
    fn attribution_choice_keeps_its_kind_when_depth_is_unavailable() -> UiResult {
        let Value::Struct(catalog) = outputs(&[
            string("result"),
            false.into(),
            true.into(),
            false.into(),
            3_i32.into(),
        ]) else {
            return Err("Missing available artifact catalog.".into());
        };
        let Some(Value::Model(kinds)) = catalog.get_field("kinds") else {
            return Err("Missing artifact kind choices.".into());
        };
        if catalog.get_field("selected") != Some(&1_i32.into())
            || kinds.row_data(1) != Some(3_i32.into())
            || catalog.get_field("stem-affix") != Some(&string("-sources"))
            || catalog.get_field("precision") != Some(&string("16-bit RGB data"))
        {
            return Err("Attribution lost its kind or encoder readout in the smaller menu.".into());
        }
        Ok(())
    }
}
