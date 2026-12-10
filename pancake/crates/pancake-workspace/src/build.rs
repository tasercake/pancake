//! Compile the shared workspace and its authored design values for Cargo's target.

use std::{collections::BTreeMap, env, error::Error, fmt::Write as _, fs, path::PathBuf};

use i_slint_compiler::{
    CompilerConfiguration, generator::OutputFormat, llr::serialize, source_path::SourcePath,
};
use serde::Deserialize;

/// Authored properties used by the declarative UI on both platforms.
#[derive(Deserialize)]
struct Design {
    /// Viewer geometry and input constants.
    viewer: BTreeMap<String, f64>,
    /// Shared workspace command and status copy.
    labels: BTreeMap<String, String>,
    /// Shared logical dimensions for the workspace.
    layout: BTreeMap<String, u32>,
    /// Semantic colors ordered dark, then light.
    palette: BTreeMap<String, [String; 2]>,
    /// Matching tool glyph path commands.
    icons: BTreeMap<String, String>,
    /// Funding prompt shown by both frontends.
    sponsor: SponsorCopy,
}

/// Text shown in the shared funding prompt.
#[derive(Deserialize)]
struct SponsorCopy {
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
}

/// Compile the authored Slint, including its design values, to the pinned interpreter format.
fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed=src/workspace.slint");
    println!("cargo:rerun-if-changed=../../workspace.json");
    let design: Design = serde_json::from_str(include_str!("../../../workspace.json"))?;
    let mut source = fs::read_to_string("src/workspace.slint")?;
    design.append(&mut source)?;
    let path = SourcePath::new("src/workspace.slint");
    let mut config = CompilerConfiguration::new(OutputFormat::Interpreter);
    config.style = Some("fluent".into());
    config.edition = Some((1, 19).into());
    let (diagnostics, compiled) = spin_on::spin_on(serialize::compile(&path, source, config));
    let (workspace, resources) = compiled.ok_or_else(|| diagnostics.to_string_vec().join("\n"))?;
    // The workspace registers fonts and bitmap artwork through the renderer at runtime.
    // Its compiled layout uses built-in widget resources rather than software textures.
    if resources.iter().any(Option::is_some) {
        return Err("The compiled workspace contains pre-rendered resources.".into());
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").ok_or("Missing Cargo output path.")?);
    let bytes = serialize::to_bytes(&workspace)
        .map_err(|error| format!("Could not encode the Slint workspace: {error}"))?;
    fs::write(out.join("workspace.slint.bin"), bytes)?;
    Ok(())
}

impl Design {
    /// Add the static colors, artwork, and copy to the workspace's Slint document.
    ///
    /// # Errors
    /// Returns an inability to format the generated properties.
    fn append(self, source: &mut String) -> Result<(), Box<dyn Error>> {
        source.push_str(
            "\nglobal Desk {\n    in property <bool> dark: true;\n\
                 in property <color> accent: #ffffff;\n    in property <color> on-accent: #000000;\n\
                 out property <string> workspace-face: \"IBM Plex Mono\";\n\
                 out property <string> action-face: \"Space Grotesk\";\n",
        );
        for (role, [dark, light]) in self.palette {
            writeln!(
                source,
                "    out property <color> {role}: dark ? {dark} : {light};"
            )?;
        }
        for (icon, commands) in self.icons {
            property(source, "string", &format!("icon-{icon}"), &commands)?;
        }
        source.push_str(
            "}\nexport global SharedUi {\n\
             in property <[string]> method-labels;\n\
             in property <[string]> method-ids;\n\
             in property <int> default-method;\n\
             in property <bool> default-alignment-enabled;\n\
             in property <bool> default-auto-crop;\n\
             in property <[string]> output-formats;\n\
             in property <[string]> output-extensions;\n\
             in property <[string]> output-fixed-precision;\n\
             in property <[bool]> format-bit-depth;\n\
             in property <int> default-format;\n\
             in property <int> default-depth;\n",
        );
        for field in ["kernel-size", "pyramid-levels", "slab-size", "slab-overlap"] {
            writeln!(source, "    in property <string> default-{field};")?;
            writeln!(source, "    in property <string> label-{field};")?;
            writeln!(source, "    in property <string> help-{field};")?;
            writeln!(source, "    in property <[bool]> {field}-methods;")?;
        }
        for (name, value) in self.viewer {
            property(source, "float", &name.replace('_', "-"), &value)?;
        }
        for (name, value) in self.labels {
            property(
                source,
                "string",
                &format!("text-{}", name.replace('_', "-")),
                &value,
            )?;
        }
        for (name, value) in self.layout {
            property(source, "float", &name.replace('_', "-"), &value)?;
        }
        for (name, value) in [
            ("sponsor-title", self.sponsor.title),
            ("sponsor-message", self.sponsor.message),
            ("sponsor-opt-out", self.sponsor.opt_out),
            ("sponsor-later", self.sponsor.later),
            ("sponsor-action", self.sponsor.action),
        ] {
            property(source, "string", name, &value)?;
        }
        source.push_str("}\n");
        Ok(())
    }
}

/// Serialize a single authored value with Slint's scalar literal syntax.
///
/// # Errors
/// Returns an invalid JSON literal or formatting failure.
fn property(
    source: &mut String,
    kind: &str,
    name: &str,
    value: &impl serde::Serialize,
) -> Result<(), Box<dyn Error>> {
    let literal = serde_json::to_string(value)?;
    writeln!(source, "    out property <{kind}> {name}: {literal};")?;
    Ok(())
}
