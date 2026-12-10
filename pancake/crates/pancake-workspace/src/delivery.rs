//! Shared naming and validated export drafts for retained workspace results.

use std::path::Path;

use pancake::config::BitDepth;
use pancake::image_io::ExportFormat;
use pancake::project::Batch;
use pancake::result_export::Artifact;
use pancake::retouch::delivery::Artifact as RetouchArtifact;
use slint::SharedString;
use slint_interpreter::{ComponentInstance, Value};

use crate::contract;
use crate::presentation::{UiResult, ordinal, value};

mod catalog;

/// Leave room for the field's fixed suffix and filesystem collision suffixes.
const MAX_STEM_BYTES: usize = 220;

/// One validated file choice captured from the shared export sheet.
#[derive(Clone, Debug)]
pub struct Draft<Output = Artifact> {
    /// The typed output to encode from the result or revision captured by the host.
    pub artifact: Output,
    /// Portable filename, including the canonical encoder suffix.
    pub file_name: String,
}

/// One validated delivery choice from the Retouch or project sheet.
pub type RetouchDraft = Draft<RetouchArtifact>;

/// One finished queue entry frozen to its retained project variant.
#[derive(Clone, Debug)]
pub struct BatchPhoto {
    /// Durable queue entry.
    pub job: u32,
    /// Project owning this render, including closed tabs.
    pub project: u32,
    /// Exact successfully rendered variant.
    pub variant: usize,
    /// Accessible queue name with its unique job number.
    pub label: String,
    /// Destination name without the selected encoder suffix.
    pub stem: String,
}

/// Snapshot the retained photos available for delivery from the queue in submission order.
#[must_use]
pub fn batch_photos(batch: &Batch) -> Vec<BatchPhoto> {
    batch
        .jobs()
        .iter()
        .filter_map(|entry| {
            if entry.output.is_some() {
                return None;
            }
            let variant = entry.result?;
            let project = &batch.tab(entry.project).ok()?.document;
            let result = project.variants.get(variant)?;
            let _backing = result.backing.as_ref()?;
            let name = segment(&project.name.to_lowercase(), 128);
            let stem = if name.is_empty() { "stack" } else { &name };
            Some(BatchPhoto {
                job: entry.id,
                project: entry.project,
                variant,
                label: format!("{} · Job {}", project.name, entry.id),
                stem: format!("{stem}-job-{:02}", entry.id),
            })
        })
        .collect()
}

/// Resolve the one photographic recipe applied to the selected batch.
/// # Errors
/// Returns invalid or inapplicable encoding options.
pub fn batch_artifact(window: &ComponentInstance, args: &[Value]) -> UiResult<Artifact> {
    let [kind, format, depth, quality, _] = args else {
        return Err("Batch export options are incomplete.".into());
    };
    let _selected = output_kind(window, kind, &["batch"])?;
    let (format, depth, quality) = photo_options(format, depth, quality)?;
    Ok(Artifact::Image {
        format,
        depth,
        quality,
    })
}

/// Describe the planned names without expanding a large queue inside the export sheet.
/// # Errors
/// Returns a dynamic sheet binding error.
pub fn batch_names(
    window: &ComponentInstance,
    photos: impl ExactSizeIterator<Item = String>,
) -> UiResult {
    const VISIBLE: usize = 5;
    let hidden = photos.len().saturating_sub(VISIBLE);
    let mut names = photos
        .take(VISIBLE)
        .map(SharedString::from)
        .collect::<Vec<_>>();
    if hidden > 0 {
        names.push(SharedString::from(format!("and {hidden} more")));
    }
    crate::presentation::names(window, "delivery-batch-names", names)
}

/// Install the artifact catalog used in declarative workspace bindings.
/// # Errors
/// Returns a missing workspace callback binding.
pub(crate) fn connect(window: &ComponentInstance) -> UiResult {
    window.set_global_callback("DeliveryPolicy", "outputs", catalog::outputs)?;
    Ok(())
}

/// Validate the artifact, applicable format options, and editable filename.
/// # Errors
/// Returns an invalid option, unsupported result artifact, or unusable filename.
pub fn request(window: &ComponentInstance, args: &[Value]) -> UiResult<Draft> {
    let [kind, format, depth, quality, stem] = args else {
        return Err("Export options are incomplete.".into());
    };
    let artifact = stack_artifact(window, kind, format, depth, quality)?;
    build_draft(artifact, &edited_stem(stem)?)
}

/// Resolve the artifact shown in the sheet without depending on an editable filename.
/// # Errors
/// Returns a result or incorrectly selected option.
pub fn preview_artifact(window: &ComponentInstance) -> UiResult<Artifact> {
    stack_artifact(
        window,
        &window.get_property("delivery-kind")?,
        &window.get_property("delivery-format")?,
        &window.get_property("delivery-depth")?,
        &window.get_property("delivery-quality")?,
    )
}

/// Capture the same artifact for a displayed preview or a named file.
/// # Errors
/// Returns an unavailable artifact or invalid encoding option.
fn stack_artifact(
    window: &ComponentInstance,
    kind: &Value,
    format: &Value,
    depth: &Value,
    quality: &Value,
) -> UiResult<Artifact> {
    Ok(match output_kind(window, kind, &["result"])? {
        0 => {
            let (format, depth, quality) = photo_options(format, depth, quality)?;
            Artifact::Image {
                format,
                depth,
                quality,
            }
        }
        1 => Artifact::Depth,
        2 => Artifact::Wiggle {
            magnitude: value::<f32>(window, "delivery-magnitude")? / 100.0,
            speed: value(window, "delivery-speed")?,
            pivot: value::<f32>(window, "delivery-pivot")? / 100.0,
        },
        3 => Artifact::SourceAttribution,
        _ => return Err("This result does not support the selected output.".into()),
    })
}

/// Capture one file requested from the active Retouch revision or editable project.
/// # Errors
/// Returns an unavailable artifact, an invalid encoder option, or an unusable filename.
pub fn request_retouch(window: &ComponentInstance, args: &[Value]) -> UiResult<RetouchDraft> {
    let [kind, format, depth, quality, stem] = args else {
        return Err("Export options are incomplete.".into());
    };
    let artifact = match output_kind(window, kind, &["retouch", "project"])? {
        0 => {
            let (format, depth, quality) = photo_options(format, depth, quality)?;
            RetouchArtifact::Image {
                format,
                depth,
                quality,
            }
        }
        4 => RetouchArtifact::LayeredTiff,
        5 => RetouchArtifact::PatchBundle,
        6 => RetouchArtifact::SelectionMask,
        7 => RetouchArtifact::Project,
        9 => RetouchArtifact::LayerMask {
            index: u16::try_from(value::<i32>(window, "delivery-layer-index")?)?,
        },
        _ => return Err("This Retouch revision does not support the selected output.".into()),
    };
    build_retouch_draft(artifact, &edited_stem(stem)?)
}

/// Apply the catalog's eligibility to a request before looking up its encoder.
/// # Errors
/// Rejects a selection outside the host's active export scope or available artifacts.
fn output_kind(window: &ComponentInstance, kind: &Value, scopes: &[&str]) -> UiResult<usize> {
    let kind = ordinal(Some(kind))?;
    let scope = value::<SharedString>(window, "delivery-scope")?;
    let available = catalog::Availability {
        scope: &scope,
        depth: value(window, "delivery-has-depth")?,
        attribution: value(window, "delivery-has-attribution")?,
        masks: catalog::Masks {
            selection: value(window, "delivery-has-selection")?,
            layer: value::<i32>(window, "delivery-layer-index")? >= 0_i32,
        },
    };
    if !scopes.contains(&available.scope) || !available.includes(kind) {
        return Err("This output is unavailable for the selected result or revision.".into());
    }
    Ok(kind)
}

/// Read the filename from the shared form's commit callback.
/// # Errors
/// Reports a non-text filename.
fn edited_stem(stem: &Value) -> UiResult<SharedString> {
    SharedString::try_from(stem.clone()).map_err(|_| "Invalid filename.".into())
}

/// Resolve the encoder and capture only the options that apply to it.
/// # Errors
/// Returns an unknown format, depth or quality.
fn photo_options(
    format: &Value,
    depth: &Value,
    quality: &Value,
) -> UiResult<(ExportFormat, BitDepth, u8)> {
    let format = contract::load()?
        .formats
        .get(ordinal(Some(format))?)
        .ok_or("Invalid export format.")?;
    let depth = if format.bit_depth {
        match ordinal(Some(depth))? {
            0 => BitDepth::Eight,
            1 => BitDepth::Sixteen,
            _ => return Err("Invalid export bit depth.".into()),
        }
    } else {
        BitDepth::Eight
    };
    let format = ExportFormat::from_path(Path::new(&format!("image.{}", format.extension)))?;
    let quality = if format == ExportFormat::Jpeg {
        let quality = ordinal(Some(quality))?;
        if !(1..=100).contains(&quality) {
            return Err("JPEG quality must be between 1 and 100.".into());
        }
        u8::try_from(quality)?
    } else {
        95
    };
    Ok((format, depth, quality))
}

/// Validate the stack export and capture its final filename.
/// # Errors
/// Reports invalid encoder options or a filename that cannot hold this artifact.
fn build_draft(artifact: Artifact, stem: &str) -> UiResult<Draft> {
    let file_name = file_name(stem, artifact.suffix())?;
    artifact.validate_path(Path::new(&file_name))?;
    Ok(Draft {
        artifact,
        file_name,
    })
}

/// Validate the Retouch delivery and capture its final filename.
/// # Errors
/// Reports invalid encoder options or a filename that cannot hold this artifact.
fn build_retouch_draft(artifact: RetouchArtifact, stem: &str) -> UiResult<RetouchDraft> {
    let file_name = file_name(stem, artifact.suffix())?;
    artifact.validate_path(Path::new(&file_name))?;
    Ok(Draft {
        artifact,
        file_name,
    })
}

/// Complete the displayed stem with the exact encoder suffix unless an explicit type was entered.
/// # Errors
/// Rejects nonportable names.
fn file_name(stem: &str, suffix: &str) -> UiResult<String> {
    if stem.is_empty()
        || stem.trim() != stem
        || stem.starts_with('.')
        || stem.ends_with('.')
        || stem.len() > MAX_STEM_BYTES
        || stem.chars().any(|character| {
            character.is_control()
                || matches!(
                    character,
                    '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'
                )
        })
        || reserved_name(stem)
    {
        return Err(
            "Choose a filename without reserved characters or leading or trailing spaces and dots."
                .into(),
        );
    }
    let path = Path::new(stem);
    let explicit_suffix = ExportFormat::from_path(path).is_ok()
        || path.extension().is_some_and(|extension| {
            ["apng", "tar", "pancake"]
                .iter()
                .any(|suffix| extension.eq_ignore_ascii_case(suffix))
        });
    Ok(if explicit_suffix {
        stem.to_owned()
    } else {
        format!("{stem}.{suffix}")
    })
}

/// Recognize reserved device basenames even when they include a second suffix.
fn reserved_name(stem: &str) -> bool {
    let head = stem
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    matches!(
        head.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].into_iter().any(|prefix| {
        head.strip_prefix(prefix).is_some_and(|number| {
            matches!(
                number,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    })
}

/// Identify a retained result even when several runs use the same method.
#[must_use]
pub fn result_label(method: &str, index: usize) -> String {
    format!("{method} · {:02}", index.saturating_add(1))
}

/// Suggest a portable, capture-derived filename stem for a result.
#[must_use]
pub fn suggest_stem(source: &Path, method: &str, index: usize) -> String {
    let source = segment(
        source
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or_default(),
        128,
    );
    let method = segment(&method.to_lowercase(), 48);
    let source = if source.is_empty() {
        "pancake"
    } else {
        &source
    };
    let method = if method.is_empty() { "stack" } else { &method };
    format!("{source}-{method}-{:02}", index.saturating_add(1))
}

/// Keep names readable while reserving a bounded byte budget per segment.
fn segment(label: &str, bytes: usize) -> String {
    let mut value = String::new();
    for character in label.chars() {
        if character.is_alphanumeric() || character == '_' {
            if value.len().saturating_add(character.len_utf8()) > bytes {
                break;
            }
            value.push(character);
        } else if !value.is_empty() && !value.ends_with('-') && value.len() < bytes {
            value.push('-');
        }
    }
    value.truncate(value.trim_end_matches('-').len());
    value
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use pancake::config::BitDepth;
    use pancake::image_io::ExportFormat;
    use pancake::result_export::Artifact;
    use pancake::retouch::delivery::Artifact as RetouchArtifact;
    use slint_interpreter::Value;

    use super::{
        UiResult, build_draft, build_retouch_draft, photo_options, result_label, suggest_stem,
    };

    /// A second stack from the same source still has a separate result identity.
    /// # Errors
    /// Returns a missing run number or capture name.
    #[test]
    fn names_distinguish_repeated_results() -> UiResult {
        let source = Path::new("capture/My specimen 007.tiff");
        if result_label("Parfait", 0) != "Parfait · 01"
            || result_label("Parfait", 1) != "Parfait · 02"
            || suggest_stem(source, "Parfait", 1) != "My-specimen-007-parfait-02"
        {
            return Err("A repeated result lost its distinct capture and run label.".into());
        }
        Ok(())
    }

    /// Workfiles and diagnostic archives honor their own extensions and photo aliases.
    /// # Errors
    /// Returns a repaired mismatch or changed explicit file spelling.
    #[test]
    fn retouch_names_preserve_the_requested_archive_or_workfile_type() -> UiResult {
        for (artifact, stem, expected) in [
            (RetouchArtifact::LayeredTiff, "edit.TIFF", "edit.TIFF"),
            (RetouchArtifact::PatchBundle, "edit", "edit.tar"),
            (RetouchArtifact::SelectionMask, "edit", "edit.png"),
            (RetouchArtifact::Project, "work.PANCAKE", "work.PANCAKE"),
        ] {
            if build_retouch_draft(artifact, stem)?.file_name != expected {
                return Err(format!("Expected {expected} for {artifact:?}.").into());
            }
        }
        if build_retouch_draft(RetouchArtifact::PatchBundle, "edit.png").is_ok()
            || build_retouch_draft(RetouchArtifact::Project, "edit.tar").is_ok()
        {
            return Err("Accepted a Retouch artifact under a different output type.".into());
        }
        Ok(())
    }

    /// A draft accepts a portable stem and uses the encoder's own suffix.
    /// # Errors
    /// Returns a rejected valid name or an accepted invalid one.
    #[test]
    fn export_filename_uses_the_artifact_and_rejects_ambiguous_stems() -> UiResult {
        let image = Artifact::Image {
            format: ExportFormat::Tiff,
            depth: BitDepth::Sixteen,
            quality: 95,
        };
        for stem in [
            "",
            "  subject",
            "subject.",
            "../source",
            "a\\b",
            "CON",
            "LPT9.notes",
            "subject.jpg",
            "subject.tar",
            "subject.pancake",
        ] {
            if build_draft(image, stem).is_ok() {
                return Err(format!("Accepted an invalid filename stem {stem:?}.").into());
            }
        }
        let tiff_alias = build_draft(image, "capture.TIFF")?;
        if tiff_alias.file_name != "capture.TIFF" {
            return Err("The draft changed a matching explicit suffix.".into());
        }
        let jpeg = Artifact::Image {
            format: ExportFormat::Jpeg,
            depth: BitDepth::Eight,
            quality: 92,
        };
        for (artifact, name) in [
            (image, "genus.species.tif"),
            (jpeg, "genus.species.jpg"),
            (Artifact::Depth, "genus.species.png"),
        ] {
            let draft = build_draft(artifact, "genus.species")?;
            if draft.file_name != name {
                return Err(format!("The artifact should use {name} as its filename.").into());
            }
            draft.artifact.validate_path(Path::new(name))?;
        }
        let depth = build_draft(Artifact::Depth, "smoke-depth")?;
        if depth.file_name != "smoke-depth.png" {
            return Err("The depth export changed the typed filename stem.".into());
        }
        let wiggle = build_draft(
            Artifact::Wiggle {
                magnitude: 0.04,
                speed: 1.0,
                pivot: 0.5,
            },
            "smoke-wiggle",
        )?;
        if wiggle.file_name != "smoke-wiggle.png" {
            return Err("The Wiggle export changed the typed filename stem.".into());
        }
        Ok(())
    }

    /// Fixed encodings ignore the previous integer depth, and JPEG validates quality.
    /// # Errors
    /// Returns invalid shared formats or options that contradict their encoder.
    #[test]
    fn format_readback_uses_applicable_options() -> UiResult {
        let formats = &crate::contract::load()?.formats;
        let ordinal = |id: &str| -> UiResult<Value> {
            let index = formats
                .iter()
                .position(|format| format.id == id)
                .ok_or("Missing format.")?;
            Ok(i32::try_from(index)?.into())
        };
        let jpeg = ordinal("jpg")?;
        if photo_options(&jpeg, &1_i32.into(), &101_i32.into()).is_ok() {
            return Err("Accepted JPEG quality above 100.".into());
        }
        if photo_options(&jpeg, &1_i32.into(), &84_i32.into())?
            != (ExportFormat::Jpeg, BitDepth::Eight, 84)
        {
            return Err("JPEG inherited a previously selected integer depth.".into());
        }
        let tiff = ordinal("tiff")?;
        if photo_options(&tiff, &2_i32.into(), &95_i32.into()).is_ok() {
            return Err("Accepted an unknown TIFF depth option.".into());
        }
        Ok(())
    }
}
