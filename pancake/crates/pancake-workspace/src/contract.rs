//! The workspace options and design values consumed by Slint and the browser.

use std::collections::BTreeMap;
use std::error::Error;
use std::sync::OnceLock;

use pancake::config::{
    AlignmentMode, JobSettings, Method,
    options::{Choice as SettingChoice, INSPECTOR_INTEGERS},
};
use pancake::image_io::ExportFormat;
use serde::Deserialize;
use slint::{ModelRc, SharedString, VecModel};
use slint_interpreter::{ComponentInstance, Value};

/// An ordered workspace choice with a stable processing identifier.
#[derive(Debug)]
pub struct Choice {
    /// ID accepted by the stack engine.
    pub id: String,
    /// User-facing name.
    pub label: String,
}

/// Starting choices used when opening an empty workspace.
#[derive(Debug, Deserialize)]
struct Defaults {
    /// Export format ID.
    format: String,
    /// Default integer precision.
    depth: u32,
}

/// An available output format.
#[derive(Debug)]
pub struct Format {
    /// Stable application identifier.
    pub id: String,
    /// User-facing format.
    label: String,
    /// Filename suffix.
    pub extension: String,
    /// Whether the integer precision field applies.
    pub bit_depth: bool,
}

/// Copy and persistence identity for the active funding prompt.
#[derive(Debug, Deserialize)]
pub struct Sponsor {
    /// Stable opt-out identity, independent of release version.
    pub id: String,
    /// Successful retained stacks between prompts.
    pub threshold: u8,
    /// Sponsor destination.
    pub url: String,
}

/// Workspace definition read from the same file shipped to the browser.
#[derive(Debug, Deserialize)]
pub struct Contract {
    /// Method choices in inspector order.
    #[serde(skip)]
    pub methods: Vec<Choice>,
    /// Registration choices in inspector order.
    #[serde(skip)]
    pub alignments: Vec<Choice>,
    /// Initial settings and export choices.
    defaults: Defaults,
    /// Export choices in inspector order.
    #[serde(skip)]
    pub formats: Vec<Format>,
    /// Supported source file suffixes.
    pub source_extensions: Vec<String>,
    /// Total unique sources that fit in a workspace.
    pub source_limit: usize,
    /// Directory entries or explicit source files considered per import.
    pub import_limit: usize,
    /// Recent folders retained by the profile.
    pub history_limit: usize,
    /// Shared workspace command and status copy.
    labels: BTreeMap<String, String>,
    /// Semantic colors ordered dark, then light.
    pub palette: BTreeMap<String, [String; 2]>,
    /// Current funding prompt definition.
    pub sponsor: Sponsor,
}

/// Load the bundled contract once, reporting any malformed build input.
/// # Errors
/// Returns the JSON decoding error.
pub fn load() -> Result<&'static Contract, &'static serde_json::Error> {
    /// Embedded data has the same lifetime as the process.
    static CONTRACT: OnceLock<Result<Contract, serde_json::Error>> = OnceLock::new();
    CONTRACT.get_or_init(load_workspace).as_ref()
}

/// Load layout and populate the option lists from the engine.
/// # Errors
/// Returns a malformed bundled workspace definition.
fn load_workspace() -> Result<Contract, serde_json::Error> {
    let mut workspace: Contract = serde_json::from_str(include_str!("../../../workspace.json"))?;
    workspace.methods = choices(&Method::CHOICES);
    workspace.alignments = choices(&AlignmentMode::CHOICES);
    workspace.formats = ExportFormat::CHOICES
        .iter()
        .map(|choice| Format {
            id: choice.id.to_owned(),
            label: choice.label.to_owned(),
            extension: choice.value.suffix().to_owned(),
            bit_depth: choice.value.has_integer_precision(),
        })
        .collect();
    Ok(workspace)
}

/// Project named processing options into the existing workspace lookup tables.
fn choices<T>(options: &[SettingChoice<T>]) -> Vec<Choice> {
    options
        .iter()
        .map(|option| Choice {
            id: option.id.to_owned(),
            label: option.label.to_owned(),
        })
        .collect()
}

impl Contract {
    /// Read a status label also used by the browser workspace.
    /// # Errors
    /// Returns a missing label in the bundled data.
    pub fn label(&self, id: &str) -> Result<&str, &'static str> {
        self.labels
            .get(id)
            .map(String::as_str)
            .ok_or("The workspace is missing a label.")
    }

    /// Validate a stack field using the same range and label as the browser.
    /// # Errors
    /// Returns an unknown setting or an invalid field value.
    pub fn number(&self, id: &str, value: &str) -> Result<u32, String> {
        let parameter = INSPECTOR_INTEGERS
            .iter()
            .find(|item| item.id == id)
            .ok_or("The workspace is missing a stack parameter.")?;
        pancake_ui::integer(value, parameter.label, parameter.minimum, parameter.maximum)
    }

    /// Resolve a recorded stack method to the same choice used by the inspector.
    /// # Errors
    /// Returns a method missing from the workspace contract.
    pub fn method(&self, method: Method) -> Result<&Choice, &'static str> {
        self.methods
            .iter()
            .find(|entry| entry.id.parse::<Method>() == Ok(method))
            .ok_or("The workspace is missing a stacking method.")
    }

    /// Publish ordered choices and defaults from the shared engine definitions.
    ///
    /// # Errors
    /// Returns an invalid default or an incompatible workspace binding.
    pub(crate) fn configure(&self, view: &ComponentInstance) -> Result<(), Box<dyn Error>> {
        let set = |name: &str, value: Value| view.set_global_property("SharedUi", name, value);
        let defaults = JobSettings::default();
        let default_method = self.method(defaults.method)?;
        let default_alignment = self
            .alignments
            .iter()
            .find(|choice| choice.id.parse::<AlignmentMode>() == Ok(defaults.alignment))
            .ok_or("Missing default alignment.")?;
        for (name, choices, default) in [
            ("method", self.methods.as_slice(), default_method),
            ("alignment", self.alignments.as_slice(), default_alignment),
        ] {
            let labels = choices
                .iter()
                .map(|choice| SharedString::from(choice.label.as_str()));
            let selected = choices
                .iter()
                .position(|choice| choice.id == default.id)
                .ok_or("Missing default stack setting.")?;
            set(&format!("{name}-labels"), model(labels).into())?;
            set(&format!("default-{name}"), i32::try_from(selected)?.into())?;
        }
        let ids = self
            .methods
            .iter()
            .map(|choice| SharedString::from(format!("method.{}", choice.id)));
        set("method-ids", model(ids).into())?;
        set("default-auto-crop", defaults.auto_crop.into())?;
        for field in INSPECTOR_INTEGERS {
            let key = field.id.replace('_', "-");
            let value = field.enabled_default.unwrap_or(field.default).to_string();
            let enabled = self
                .methods
                .iter()
                .map(|choice| choice.id.parse::<Method>().ok() == field.inspector);
            set(&format!("default-{key}"), SharedString::from(value).into())?;
            set(
                &format!("label-{key}"),
                SharedString::from(field.label).into(),
            )?;
            set(&format!("{key}-methods"), model(enabled).into())?;
        }
        let formats = self
            .formats
            .iter()
            .map(|format| SharedString::from(format.label.as_str()));
        let extensions = self
            .formats
            .iter()
            .map(|format| SharedString::from(format.extension.as_str()));
        let fixed_precision = self
            .formats
            .iter()
            .map(|format| SharedString::from(format.fixed_precision()));
        let depths = self.formats.iter().map(|format| format.bit_depth);
        let selected = self
            .formats
            .iter()
            .position(|format| format.id == self.defaults.format)
            .ok_or("Missing default output format.")?;
        set("output-formats", model(formats).into())?;
        set("output-extensions", model(extensions).into())?;
        set("output-fixed-precision", model(fixed_precision).into())?;
        set("format-bit-depth", model(depths).into())?;
        set("default-format", i32::try_from(selected)?.into())?;
        set("default-depth", i32::from(self.defaults.depth == 16).into())?;
        Ok(())
    }
}

impl Format {
    /// Precision displayed for formats that have no integer-depth selector.
    fn fixed_precision(&self) -> &'static str {
        match self.id.as_str() {
            "jpg" => "8-bit",
            "exr" => "32-bit float",
            _ => "",
        }
    }
}

/// Own the generated workspace choice model.
fn model<T: Clone + 'static>(items: impl Iterator<Item = T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items.collect::<Vec<_>>()))
}

#[cfg(test)]
mod tests {
    use std::error::Error;

    use pancake::config::JobSettings;

    /// Both workspace frontends offer exactly the supported fusion methods.
    /// # Errors
    /// Returns invalid workspace metadata or an unexpected method choice.
    #[test]
    fn workspace_offers_parfait_and_exposure_fusion() -> Result<(), Box<dyn Error>> {
        let workspace = super::load()?;
        let choices = workspace
            .methods
            .iter()
            .map(|choice| choice.id.as_str())
            .collect::<Vec<_>>();
        if choices != ["parfait", "exposure_fusion"] {
            return Err(format!("Unexpected stack methods: {choices:?}.").into());
        }
        Ok(())
    }

    /// The sheet displays the actual filename and effective fixed precision.
    /// # Errors
    /// Returns invalid workspace metadata or a missing delivery choice.
    #[test]
    fn export_sheet_displays_format_suffix_and_fixed_precision() -> Result<(), Box<dyn Error>> {
        let workspace = super::load()?;
        let outputs: Vec<_> = workspace
            .formats
            .iter()
            .map(|format| (format.extension.as_str(), format.fixed_precision()))
            .collect();
        if outputs
            != [
                ("png", ""),
                ("jpg", "8-bit"),
                ("tif", ""),
                ("exr", "32-bit float"),
            ]
        {
            return Err(format!("Unexpected export choices: {outputs:?}.").into());
        }
        Ok(())
    }

    /// A workspace metadata edit has to preserve the engine's defaults and bounds.
    /// # Errors
    /// Returns invalid metadata or a mismatch with the engine.
    #[test]
    fn defaults_and_parameter_bounds_match_the_engine() -> Result<(), Box<dyn Error>> {
        let workspace = super::load()?;
        let defaults = JobSettings::default();
        for field in super::INSPECTOR_INTEGERS {
            let default = field.enabled_default.unwrap_or(field.default);
            let mut initial = defaults;
            let number: fn(&mut JobSettings) -> &mut u32 = match field.id {
                "kernel_size" => |settings| &mut settings.kernel_size,
                "pyramid_levels" => |settings| &mut settings.pyramid_levels,
                "slab_size" => {
                    initial.slab_size = default;
                    |settings| &mut settings.slab_size
                }
                "slab_overlap" => {
                    initial.slab_size = u32::try_from(workspace.source_limit)?;
                    |settings| &mut settings.slab_overlap
                }
                _ => return Err("Unknown stack parameter in workspace.".into()),
            };
            if workspace.number(field.id, &default.to_string())? != *number(&mut initial)
                || initial.validate().is_err()
            {
                return Err(format!("{} defaults differ.", field.label).into());
            }
            for value in [
                field.minimum.saturating_sub(1),
                field.minimum,
                field.maximum,
                field.maximum.saturating_add(1),
            ] {
                let mut settings = initial;
                *number(&mut settings) = value;
                if workspace.number(field.id, &value.to_string()).is_ok()
                    != settings.validate().is_ok()
                {
                    return Err(format!("{} ranges differ at {value}.", field.label).into());
                }
            }
        }
        Ok(())
    }
}
