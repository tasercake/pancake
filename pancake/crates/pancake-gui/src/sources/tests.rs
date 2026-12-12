//! Verify imported aliases and boundaries between neighboring brackets.

use std::error::Error;
use std::fs;

use super::{Sources, folder_files, remember_export};

/// Open one folder without silently adding originals from another bracket.
///
/// # Errors
///
/// Returns setup failures or unexpected source paths.
#[test]
fn imports_only_the_chosen_folder() -> Result<(), Box<dyn Error>> {
    let root = tempfile::tempdir()?;
    let folder = root.path();
    let nested = folder.join("raw");
    let hidden = folder.join(".cache");
    fs::create_dir_all(&nested)?;
    fs::create_dir_all(&hidden)?;
    fs::write(folder.join("README.txt"), [])?;
    fs::write(folder.join(".discard.png"), [])?;
    fs::write(hidden.join("cached.png"), [])?;
    let first = folder.join("tête 焦点.PNG");
    let second = nested.join("ά.CR3");
    fs::write(&first, [])?;
    fs::write(&second, [])?;

    let mut sources = Sources::default();
    sources.add(&[first.clone(), folder.join(".").join("tête 焦点.PNG")])?;
    let profile = tempfile::tempdir()?;
    let imported = folder_files(folder, profile.path())?;
    sources.add(&imported.files)?;
    let expected = [first.canonicalize()?];
    if sources.paths() != expected || imported.skipped.subfolders != 1 {
        return Err(format!("expected {expected:?}, found {:?}", sources.paths()).into());
    }
    Ok(())
}

/// A published TIFF is skipped after reopening, with explicit inclusion still available.
/// # Errors
/// Returns a filesystem failure or an unexpected automatic admission.
#[test]
fn recognizes_previous_exports_without_reserving_names() -> Result<(), Box<dyn Error>> {
    let profile = tempfile::tempdir()?;
    let folder = tempfile::tempdir()?;
    let output = folder.path().join("my selected filename.tif");
    let original = folder.path().join("photo-parfait-01.tif");
    fs::write(&output, [10, 20, 30])?;
    fs::write(&original, [40, 50, 60])?;
    remember_export(profile.path(), &output)?;
    let imported = folder_files(folder.path(), profile.path())?;
    if imported.files != [original.canonicalize()?] || imported.skipped.exports != 1 {
        return Err(
            "Folder must skip the recorded export and retain the unrecorded original.".into(),
        );
    }

    let mut picked = Sources::default();
    picked.add(std::slice::from_ref(&output))?;
    if picked.paths() != [output.canonicalize()?] {
        return Err("The explicit file picker must accept a prior export.".into());
    }

    fs::write(&output, [10, 20, 30, 40])?;
    let replaced = folder_files(folder.path(), profile.path())?;
    if replaced.files.len() != 2 || replaced.skipped.exports != 0 {
        return Err("A different image at an old output path must be admitted.".into());
    }
    Ok(())
}

/// A failed batch cannot remove existing sources or add a partial selection.
///
/// # Errors
///
/// Returns setup failures or unexpected mutations to the catalog.
#[test]
fn retains_sources_after_unreadable_selection() -> Result<(), Box<dyn Error>> {
    let root = tempfile::tempdir()?;
    let first = root.path().join("original.png");
    let second = root.path().join("new.tif");
    fs::write(&first, [])?;
    fs::write(&second, [])?;
    let mut sources = Sources::default();
    sources.add(std::slice::from_ref(&first))?;
    let result = sources.add(&[second, root.path().join("missing.tif")]);
    if result.is_ok() || sources.paths() != [first.canonicalize()?] {
        return Err("failed transaction changed source catalog".into());
    }
    Ok(())
}

/// Finding a fallback cover must not collect the entire import.
/// # Errors
/// Returns an unexpected sample size or a filesystem failure.
#[test]
fn preview_probes_only_a_handful_of_candidates() -> Result<(), Box<dyn Error>> {
    let folder = tempfile::tempdir()?;
    let profile = tempfile::tempdir()?;
    for number in 0_u8..24 {
        fs::write(folder.path().join(format!("photo-{number}.png")), [])?;
    }
    let preview = super::cover_candidates(folder.path(), profile.path())?;
    if preview.len() != 4 || folder_files(folder.path(), profile.path())?.files.len() != 24 {
        return Err("The preview and import must use separate read budgets.".into());
    }
    Ok(())
}
