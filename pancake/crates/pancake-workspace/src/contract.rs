//! The workspace options and design values consumed by Slint and the browser.

use std::collections::BTreeMap;
use std::error::Error;
use std::fmt::Write as _;
use std::sync::OnceLock;

use pancake::config::{
    AlignmentMode, JobSettings, Method,
    options::{Choice as SettingChoice, INSPECTOR_INTEGERS},
};
use pancake::image_io::ExportFormat;
use serde::Deserialize;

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
    /// Dialog heading.
    title: String,
    /// Explanation shown inside the dialog.
    message: String,
    /// Label for the opt-out checkbox.
    opt_out: String,
    /// Label for the dismiss action.
    later: String,
    /// Label for the link action.
    action: String,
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
    /// Viewer geometry and input constants.
    viewer: BTreeMap<String, f64>,
    /// Shared workspace command and status copy.
    labels: BTreeMap<String, String>,
    /// Shared logical dimensions for the desktop workspace.
    layout: BTreeMap<String, u32>,
    /// Semantic colors ordered dark, then light.
    pub palette: BTreeMap<String, [String; 2]>,
    /// Matching tool glyph path commands.
    icons: BTreeMap<String, String>,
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

    /// Project the shared data as bindings for the bundled Slint layout.
    /// # Errors
    /// Returns invalid defaults or an inability to format the bindings.
    pub fn slint(&self, workspace: &str) -> Result<String, Box<dyn Error>> {
        let mut source = workspace.to_owned();
        source.push_str("\nglobal Desk {\n    in property <bool> dark: true;\n");
        source.push_str("    in property <color> accent: #ffffff;\n    in property <color> on-accent: #000000;\n");
        source.push_str("    out property <string> workspace-face: \"IBM Plex Mono\";\n    out property <string> action-face: \"Space Grotesk\";\n");
        for (role, [dark, light]) in &self.palette {
            writeln!(
                source,
                "    out property <color> {role}: dark ? {dark} : {light};"
            )?;
        }
        for (icon, commands) in &self.icons {
            write_property(&mut source, "string", &format!("icon-{icon}"), commands)?;
        }
        source.push_str("}\nglobal SharedUi {\n");
        self.write_settings(&mut source)?;
        for (name, value) in &self.viewer {
            write_property(&mut source, "float", &name.replace('_', "-"), value)?;
        }
        for (name, value) in &self.labels {
            write_property(
                &mut source,
                "string",
                &format!("text-{}", name.replace('_', "-")),
                value,
            )?;
        }
        for (name, value) in &self.layout {
            write_property(&mut source, "float", &name.replace('_', "-"), value)?;
        }
        for (name, value) in [
            ("sponsor-title", &self.sponsor.title),
            ("sponsor-message", &self.sponsor.message),
            ("sponsor-opt-out", &self.sponsor.opt_out),
            ("sponsor-later", &self.sponsor.later),
            ("sponsor-action", &self.sponsor.action),
        ] {
            write_property(&mut source, "string", name, value)?;
        }
        source.push_str("}\n");
        Ok(source)
    }

    /// Publish the ordered choices and resolve default indices from stable identifiers.
    /// # Errors
    /// Returns invalid defaults or an inability to format the bindings.
    fn write_settings(&self, source: &mut String) -> Result<(), Box<dyn Error>> {
        let defaults = JobSettings::default();
        let default_method = Method::CHOICES
            .iter()
            .find(|choice| choice.value == defaults.method)
            .ok_or("Missing default method.")?
            .id;
        let default_alignment = AlignmentMode::CHOICES
            .iter()
            .find(|choice| choice.value == defaults.alignment)
            .ok_or("Missing default alignment.")?
            .id;
        for (name, choices, default) in [
            ("method", self.methods.as_slice(), default_method),
            ("alignment", self.alignments.as_slice(), default_alignment),
        ] {
            let labels: Vec<&str> = choices.iter().map(|choice| choice.label.as_str()).collect();
            let selected = choices
                .iter()
                .position(|choice| choice.id == default)
                .ok_or("The default stack setting is missing from the workspace.")?;
            write_property(source, "[string]", &format!("{name}-labels"), &labels)?;
            write_property(source, "int", &format!("default-{name}"), &selected)?;
        }
        let ids: Vec<String> = self
            .methods
            .iter()
            .map(|choice| format!("method.{}", choice.id))
            .collect();
        write_property(source, "[string]", "method-ids", &ids)?;
        write_property(source, "bool", "default-auto-crop", &defaults.auto_crop)?;
        for setting in INSPECTOR_INTEGERS {
            let key = setting.id.replace('_', "-");
            let enabled: Vec<bool> = self
                .methods
                .iter()
                .map(|choice| choice.id.parse::<Method>().ok() == setting.inspector)
                .collect();
            write_property(
                source,
                "string",
                &format!("default-{key}"),
                &setting
                    .enabled_default
                    .unwrap_or(setting.default)
                    .to_string(),
            )?;
            write_property(source, "string", &format!("label-{key}"), &setting.label)?;
            write_property(source, "[bool]", &format!("{key}-methods"), &enabled)?;
        }
        let formats: Vec<&str> = self
            .formats
            .iter()
            .map(|format| format.label.as_str())
            .collect();
        let depths: Vec<bool> = self.formats.iter().map(|format| format.bit_depth).collect();
        let extensions: Vec<&str> = self
            .formats
            .iter()
            .map(|format| format.extension.as_str())
            .collect();
        let fixed_precision: Vec<&str> = self
            .formats
            .iter()
            .map(|format| match format.id.as_str() {
                "jpg" => "8-bit",
                "exr" => "32-bit float",
                _ => "",
            })
            .collect();
        let selected = self
            .formats
            .iter()
            .position(|format| format.id == self.defaults.format)
            .ok_or("The default output format is missing from the workspace.")?;
        write_property(source, "[string]", "output-formats", &formats)?;
        write_property(source, "[string]", "output-extensions", &extensions)?;
        write_property(
            source,
            "[string]",
            "output-fixed-precision",
            &fixed_precision,
        )?;
        write_property(source, "[bool]", "format-bit-depth", &depths)?;
        write_property(source, "int", "default-format", &selected)?;
        write_property(
            source,
            "int",
            "default-depth",
            &u8::from(self.defaults.depth == 16),
        )
    }
}

/// Render one JSON scalar or array using Slint's matching literal syntax.
/// # Errors
/// Returns an inability to serialize or append the property.
fn write_property(
    source: &mut String,
    kind: &str,
    name: &str,
    value: &impl serde::Serialize,
) -> Result<(), Box<dyn Error>> {
    let literal = serde_json::to_string(value)?;
    writeln!(source, "    out property <{kind}> {name}: {literal};")?;
    Ok(())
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
        let slint = super::load()?.slint("")?;
        for property in [
            r#"output-extensions: ["png","jpg","tif","exr"]"#,
            r#"output-fixed-precision: ["","8-bit","","32-bit float"]"#,
        ] {
            if !slint.contains(property) {
                return Err(format!("The export sheet is missing {property}.").into());
            }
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
