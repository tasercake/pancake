//! Editable workfiles store source references and changes instead of rendered copies.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::image_io::RgbImage;
use crate::job::StackResult;
use crate::project::{Provenance, Variant};
use crate::registration::Bounds;
use crate::result_view::DepthMap;

use super::{
    AssetRecord, DIGEST_BYTES, Document, LEGACY_LINKED, LINKED_MAGIC, Manifest, read_array,
    read_manifest, read_storage, sample_count, string, validate_manifest, write_manifest,
};
use crate::retouch::storage::{RasterData, store};

/// A file whose encoded content is required by an edit.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectSource {
    /// Original location, resolved relative to the workfile when appropriate.
    pub path: PathBuf,
    /// SHA-256 of the exact admitted source bytes.
    pub fingerprint: [u8; 32],
    /// Reference bounds used for pre-resized originals when alignment was off.
    pub resize: Option<[usize; 4]>,
}

impl ProjectSource {
    /// Check the file link and optional normalization rectangle.
    /// # Errors
    /// Returns an unusable path or invalid normalization rectangle.
    pub(in crate::retouch) fn validate(&self) -> Result<(), String> {
        if self.path.file_name().is_none() || self.path.as_os_str().len() > 4096 {
            return Err("The project contains an invalid original path.".into());
        }
        let _bounds = self.bounds()?;
        Ok(())
    }

    /// Decode the optional normalization rectangle in reference coordinates.
    /// # Errors
    /// Returns invalid coordinates or an empty rectangle.
    pub fn bounds(&self) -> Result<Option<Bounds>, String> {
        self.resize.map(super::rect_from).transpose()
    }
}

/// How the workfile supplies raster data for an editable asset.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case", tag = "kind", deny_unknown_fields)]
pub(super) enum Reference {
    /// Rebuild the automatic base from this recorded variant's verified originals.
    Render {
        /// The named variant in the owning project.
        variant: usize,
    },
    /// Load an exact source file whose decoded pixels would otherwise be cached.
    File {
        /// Exact media reference.
        source: ProjectSource,
    },
    /// Apply authored samples to a copy of the reconstructed base.
    Changes,
}

impl Reference {
    /// Retain the source link after materializing a project file.
    pub(super) fn into_source(self) -> Option<ProjectSource> {
        match self {
            Self::File { source } => Some(source),
            Self::Render { .. } | Self::Changes => None,
        }
    }
}

/// Authored bytes read without opening any original or regenerating the base.
#[derive(Debug)]
enum EditData {
    /// Source pixels are resolved by the reader's host.
    Linked,
    /// Saved edits use only the samples that differ from the automatic base.
    Changes(Vec<(usize, f32)>),
    /// An independent user-supplied image or non-reconstructible authored asset.
    Raster(RasterData),
}

/// A checked edit graph awaiting browser or desktop access to its linked originals.
#[derive(Debug)]
pub struct LinkedProject {
    /// Verified revision graph, placements and source references.
    manifest: Manifest,
    /// Editable raster material indexed by the same records.
    edits: Vec<EditData>,
}

impl Document {
    /// Write the editable workfile without duplicating known source or cached base pixels.
    /// # Errors
    /// Returns an invalid project, exceeded storage limit, or writer failure.
    pub fn write_linked_project(&self, output: &mut impl Write) -> Result<(), String> {
        let mut manifest = self.manifest();
        let base_variant = identify_base(self, manifest.stack_project.as_deref())?;
        let base = self.base()?;
        let mut links: BTreeMap<_, _> = self
            .assets
            .iter()
            .enumerate()
            .filter_map(|(asset, value)| {
                value
                    .file
                    .clone()
                    .map(|source| (asset, Reference::File { source }))
            })
            .collect();
        if let Some(variant) = base_variant {
            link_render_sources(&mut manifest, variant, &mut links)?;
        }
        if links.is_empty() {
            // Older independent workfiles may contain the only copy of their input media.
            return self.write_project(output);
        }
        let used: BTreeSet<_> = manifest
            .history
            .iter()
            .filter_map(|revision| revision.operation.as_ref())
            .flat_map(super::OperationRecord::repairs)
            .map(|repair| repair.donor)
            .chain(manifest.history.iter().filter_map(|revision| {
                match revision.operation.as_ref()? {
                    super::OperationRecord::Alignment { donor, .. } => Some(*donor),
                    _ => None,
                }
            }))
            .chain(links.keys().copied())
            .chain([0])
            .collect();
        let remap: BTreeMap<_, _> = used
            .iter()
            .copied()
            .enumerate()
            .map(|(new, old)| (old, new))
            .collect();
        for repair in manifest
            .history
            .iter_mut()
            .filter_map(|revision| revision.operation.as_mut())
            .flat_map(super::OperationRecord::repairs_mut)
        {
            repair.donor = *remap
                .get(&repair.donor)
                .ok_or("Invalid edit asset reference.")?;
        }
        for revision in &mut manifest.history {
            if let Some(super::OperationRecord::Alignment { donor, .. }) = &mut revision.operation {
                *donor = *remap
                    .get(donor)
                    .ok_or("Invalid aligned source reference.")?;
            }
        }
        if let Some(catalog) = &mut manifest.captures {
            for capture in &mut Arc::make_mut(catalog).originals {
                capture.embedded = capture.embedded.and_then(|id| remap.get(&id).copied());
            }
        }
        manifest.assets = manifest
            .assets
            .into_iter()
            .enumerate()
            .filter_map(|(index, mut record)| {
                if !used.contains(&index) {
                    return None;
                }
                record.reference = links.remove(&index).or_else(|| {
                    (index > 0
                        && self.assets.get(index).is_some_and(|asset| {
                            asset.data.size() == [base.width(), base.height()]
                                && asset.data.profile() == base.icc_profile()
                        }))
                    .then_some(Reference::Changes)
                });
                Some(record)
            })
            .collect();
        write_manifest(output, LINKED_MAGIC, &manifest)?;
        let mut output = BufWriter::new(output);
        for (index, record) in used.into_iter().zip(&manifest.assets) {
            match &record.reference {
                Some(Reference::Render { .. } | Reference::File { .. }) => {}
                Some(Reference::Changes) => {
                    write_changes(&self.asset(index)?.data, base, &mut output)?;
                }
                None => self.write_asset(index, &mut output)?,
            }
        }
        output.flush().map_err(string)
    }

    /// Open a workfile using its directory to resolve relative inputs.
    /// # Errors
    /// Returns inaccessible data, a missing or changed original, or an invalid project.
    #[cfg(not(target_family = "wasm"))]
    pub fn open_path(path: &std::path::Path) -> Result<Self, String> {
        Self::open_path_with_sources(path, None, None)
    }

    /// Open an edit using a newly selected originals folder or the local render cache.
    /// # Errors
    /// Returns inaccessible data, a missing or changed original, or an invalid project.
    #[cfg(not(target_family = "wasm"))]
    pub fn open_path_with_sources(
        path: &std::path::Path,
        originals: Option<&std::path::Path>,
        cache: Option<&std::path::Path>,
    ) -> Result<Self, String> {
        let parent = path
            .parent()
            .ok_or("The project has no containing directory.")?;
        let input = std::fs::File::open(path).map_err(string)?;
        LinkedProject::read(input)?.open_native(parent, originals, cache)
    }
}

/// Replace retained source planes with the render and original file references.
/// # Errors
/// Returns missing render geometry or unavailable original identities.
fn link_render_sources(
    manifest: &mut Manifest,
    variant: usize,
    links: &mut BTreeMap<usize, Reference>,
) -> Result<(), String> {
    let record = manifest
        .stack_project
        .as_ref()
        .and_then(|project| project.variants.get(variant))
        .ok_or("Missing automatic render.")?;
    let _previous = links.insert(0, Reference::Render { variant });
    if let Some(catalog) = &manifest.captures {
        let identities = &record
            .frozen_geometry()?
            .provenance
            .as_ref()
            .ok_or("Missing capture identities.")?
            .sources;
        for ((capture, path), &fingerprint) in catalog
            .originals
            .iter()
            .zip(record.recipe.included_paths())
            .zip(identities)
        {
            if let Some(asset) = capture.embedded {
                let _reference = links.entry(asset).or_insert_with(|| Reference::File {
                    source: ProjectSource {
                        path: path.to_path_buf(),
                        fingerprint: capture.fingerprint.unwrap_or(fingerprint),
                        resize: catalog.resize_unregistered.then_some(catalog.canvas),
                    },
                });
            }
        }
    }
    manifest.depth = None;
    Ok(())
}

impl LinkedProject {
    /// Whether the header introduces referenced original files.
    #[must_use]
    pub fn header_is_linked(header: &[u8]) -> bool {
        [LINKED_MAGIC, LEGACY_LINKED]
            .iter()
            .any(|magic| header.starts_with(magic))
    }

    /// Read a local cache hint from the manifest without decoding the editable payload.
    /// # Errors
    /// Returns an invalid manifest or unsafe cache reference.
    pub fn cache_hint(mut input: impl Read) -> Result<Option<(String, Vec<String>)>, String> {
        let manifest = read_manifest(&mut input)?;
        let Some(project) = &manifest.stack_project else {
            return Ok(None);
        };
        let _validated = project.encode()?;
        let Some(Reference::Render { variant }) = manifest
            .assets
            .first()
            .and_then(|asset| asset.reference.as_ref())
        else {
            return Ok(None);
        };
        Ok(project.variants.get(*variant).and_then(|variant| {
            let key = variant.backing.clone()?;
            let names = variant
                .recipe
                .included_paths()
                .map(|path| {
                    path.to_string_lossy()
                        .rsplit(['/', '\\'])
                        .next()
                        .unwrap_or_default()
                        .to_owned()
                })
                .collect();
            Some((key, names))
        }))
    }

    /// Read and verify the small edit graph and any actual authored image data.
    /// # Errors
    /// Returns an unsupported version, damaged records, exceeded limits, or trailing data.
    pub fn read(input: impl Read) -> Result<Self, String> {
        let mut input = BufReader::new(input);
        let manifest = read_manifest(&mut input)?;
        validate_manifest(&manifest, !cfg!(target_family = "wasm"))?;
        Self::read_assets(manifest, &mut input)
    }

    /// Decode bounded edit bytes after the verified manifest has been read.
    /// # Errors
    /// Returns an invalid asset reference or payload.
    pub(super) fn read_assets(manifest: Manifest, input: &mut impl Read) -> Result<Self, String> {
        let mut edits = Vec::with_capacity(manifest.assets.len());
        for (index, asset) in manifest.assets.iter().enumerate() {
            let data = match &asset.reference {
                Some(Reference::Changes) if index != 0 => {
                    EditData::Changes(read_changes(input, asset)?)
                }
                Some(Reference::Render { variant }) if index == 0 => {
                    let _geometry = manifest
                        .stack_project
                        .as_ref()
                        .and_then(|project| project.variants.get(*variant))
                        .ok_or("The project is missing its automatic render.")?
                        .frozen_geometry()?;
                    EditData::Linked
                }
                Some(Reference::File { source }) => {
                    source.validate()?;
                    EditData::Linked
                }
                Some(_) => return Err("The project contains a misplaced image reference.".into()),
                None => EditData::Raster(read_storage(input, asset, index)?),
            };
            edits.push(data);
        }
        if input.read(&mut [0]).map_err(string)? != 0 {
            return Err("Unexpected data after the final editable project asset.".into());
        }
        Ok(Self { manifest, edits })
    }

    /// Exact recorded base render and its original links when the workfile was made from a stack.
    #[must_use]
    pub fn render(&self) -> Option<&Variant> {
        if let Some(Reference::Render { variant }) = &self.manifest.assets.first()?.reference {
            return self.manifest.stack_project.as_ref()?.variants.get(*variant);
        }
        None
    }

    /// Check that a local cache contains the exact automatic base of this edit.
    #[must_use]
    pub fn matches_base(&self, stack: &StackResult) -> bool {
        self.render()
            .and_then(|render| render.frozen_geometry().ok())
            .is_some_and(|geometry| {
                geometry.provenance.as_ref() == stack.provenance()
                    && geometry.crop == super::rect_values(stack.crop())
            })
    }

    /// Required linked originals and external donor images, keyed by project asset index.
    pub fn sources(&self) -> impl Iterator<Item = (usize, &ProjectSource)> {
        self.manifest
            .assets
            .iter()
            .enumerate()
            .filter_map(|(id, asset)| {
                if let Some(Reference::File { source }) = &asset.reference {
                    Some((id, source))
                } else {
                    None
                }
            })
    }

    /// Upright asset size after any original normalization performed by Retouch.
    #[must_use]
    pub fn source_size(&self, index: usize) -> Option<[usize; 2]> {
        self.manifest.assets.get(index).map(|asset| asset.size)
    }

    /// Reconstruct the edit graph over a verified base and its exact linked media.
    /// # Errors
    /// Returns an unavailable source, mismatched geometry or source identity, or invalid edit.
    pub fn finish(
        self,
        base: Option<&StackResult>,
        mut originals: BTreeMap<usize, Arc<RgbImage>>,
    ) -> Result<Document, String> {
        let (base, depth) = assemble_base(&self, base, &mut originals)?;
        let mut edits = self.edits.into_iter();
        let mut document = Document::restore(self.manifest, |index, record| {
            let data = edits.next().ok_or("The project image is missing.")?;
            if index == 0 {
                return Ok(RasterData::Resident(Arc::clone(&base)));
            }
            match data {
                EditData::Linked => {
                    let image = originals
                        .remove(&index)
                        .ok_or("Relink the original donor.")?;
                    image_shape(&image, record)?;
                    store(image)
                }
                EditData::Changes(changes) => {
                    store(Arc::new(apply_changes(&base, record, changes)?))
                }
                EditData::Raster(data) => Ok(data),
            }
        })?;
        if let Some(depth) = depth {
            document.set_automatic_depth(Some(depth))?;
        }
        Ok(document)
    }

    /// Read original files and replay their recorded registration with the native job engine.
    /// # Errors
    /// Returns missing captures, changed sources, a failed render or an invalid edit graph.
    #[cfg(not(target_family = "wasm"))]
    pub(super) fn open_native(
        mut self,
        folder: &std::path::Path,
        replacement: Option<&std::path::Path>,
        cache: Option<&std::path::Path>,
    ) -> Result<Document, String> {
        if let Some(project) = &mut self.manifest.stack_project {
            let project = Arc::make_mut(project);
            for frame in project.recipe.frames.iter_mut().chain(
                project
                    .variants
                    .iter_mut()
                    .flat_map(|variant| &mut variant.recipe.frames),
            ) {
                frame.path = locate_original(&frame.path, folder, replacement);
            }
        }
        for asset in &mut self.manifest.assets {
            if let Some(Reference::File { source }) = &mut asset.reference {
                source.path = locate_original(&source.path, folder, replacement);
            }
        }
        let rendered = self
            .render()
            .map(|variant| {
                if let Some(cached) = cache.and_then(|path| native_cached_render(variant, path)) {
                    return Ok(cached);
                }
                native_render(variant)
            })
            .transpose()?;
        let originals = self
            .sources()
            .map(|(index, source)| {
                let asset = self
                    .manifest
                    .assets
                    .get(index)
                    .ok_or("Missing linked asset.")?;
                load_native(source, asset).map(|image| (index, Arc::new(image)))
            })
            .collect::<Result<_, _>>()?;
        self.finish(rendered.as_ref(), originals)
    }
}

/// Prefer explicitly granted originals, then preserve the recorded location or a moved sibling.
#[cfg(not(target_family = "wasm"))]
fn locate_original(
    path: &std::path::Path,
    folder: &std::path::Path,
    replacement: Option<&std::path::Path>,
) -> PathBuf {
    let original = folder.join(path);
    let path_text = path.to_string_lossy();
    let name = path_text.rsplit(['/', '\\']).next().unwrap_or_default();
    replacement
        .map(|root| root.join(name))
        .filter(|candidate| candidate.is_file())
        .or_else(|| {
            (!original.is_file())
                .then(|| folder.join(name))
                .filter(|candidate| candidate.is_file())
        })
        .unwrap_or(original)
}

/// Check which recorded variant is exactly the editor's immutable base.
/// # Errors
/// Returns a malformed edit without a base.
fn identify_base(
    document: &Document,
    project: Option<&crate::project::Project>,
) -> Result<Option<usize>, String> {
    let Some(project) = project else {
        return Ok(None);
    };
    let records = project
        .variants
        .iter()
        .enumerate()
        .filter_map(|(index, variant)| {
            let geometry = variant.geometry.as_ref()?;
            let expected = geometry.provenance.as_ref()?;
            (geometry.crop == super::rect_values(document.crop) && variant.recipe == project.recipe)
                .then_some((index, expected.pixels))
        })
        .collect::<Vec<_>>();
    if records.is_empty() {
        return Ok(None);
    }
    let actual = Provenance::new(Vec::new(), document.base()?).pixels;
    Ok(records
        .into_iter()
        .find_map(|(index, expected)| (actual == expected).then_some(index)))
}

/// Resolve the base according to the recorded source and check its exact placement.
/// # Errors
/// Returns a missing or changed stack, an unlinked image, or invalid geometry.
fn assemble_base(
    project: &LinkedProject,
    base: Option<&StackResult>,
    originals: &mut BTreeMap<usize, Arc<RgbImage>>,
) -> Result<(Arc<RgbImage>, Option<Arc<DepthMap>>), String> {
    let record = project
        .manifest
        .assets
        .first()
        .ok_or("Missing project base.")?;
    let (image, depth) = match (&record.reference, project.edits.first()) {
        (Some(Reference::Render { .. }), _) => {
            let stack = base.ok_or("Relink the original frames to reopen this project.")?;
            if !project.matches_base(stack) {
                return Err("The rebuilt image differs from the recorded project base.".into());
            }
            (stack.shared_image(), stack.shared_depth())
        }
        (Some(Reference::File { .. }), _) => (
            originals
                .remove(&0)
                .ok_or("Relink the project base file.")?,
            None,
        ),
        (None, Some(EditData::Raster(RasterData::Resident(base)))) => (Arc::clone(base), None),
        _ => return Err("The project has no usable editing base.".into()),
    };
    image_shape(&image, record)?;
    Ok((image, depth))
}

/// Refuse media whose decoded dimensions differ from the admitted asset.
/// # Errors
/// Returns a mismatched asset size.
fn image_shape(image: &RgbImage, asset: &AssetRecord) -> Result<(), String> {
    if [image.width(), image.height()] != asset.size {
        return Err(format!(
            "{} has different dimensions from the saved project.",
            asset.name
        ));
    }
    Ok(())
}

/// Replay the exact archived render while re-reading the original file identities.
/// # Errors
/// Returns an unverified original, different pixels, or unavailable native device.
#[cfg(not(target_family = "wasm"))]
fn native_render(variant: &Variant) -> Result<StackResult, String> {
    let geometry = variant.frozen_geometry()?;
    let config = variant.recipe.job(None)?.with_frozen_geometry(geometry)?;
    let options = crate::job::Options {
        preview_depth: geometry.depth_bytes != 0,
        ..Default::default()
    };
    crate::job::run(config, &options, |_| {}).map_err(string)
}

/// Use a local backing only when its crop and verified content identify the recorded base.
#[cfg(not(target_family = "wasm"))]
fn native_cached_render(variant: &Variant, folder: &std::path::Path) -> Option<StackResult> {
    let path = folder.join(variant.backing.as_ref()?);
    let source = std::fs::File::open(path).ok()?;
    let stack = StackResult::read_cache(BufReader::new(source)).ok()?;
    let geometry = variant.frozen_geometry().ok()?;
    (stack.provenance() == geometry.provenance.as_ref()
        && super::rect_values(stack.crop()) == geometry.crop)
        .then_some(stack)
}

/// Load only verified source pixels, preserving the original unaligned resize if applicable.
/// # Errors
/// Returns a missing or changed file, a decoding or resource error, or mismatched geometry.
#[cfg(not(target_family = "wasm"))]
fn load_native(source: &ProjectSource, asset: &AssetRecord) -> Result<RgbImage, String> {
    let (mut image, _) =
        crate::retouch::decode_capture_file(&source.path, &asset.name, |digest| {
            if digest == source.fingerprint {
                return Ok(());
            }
            Err(format!(
                "{} differs from the original in this project.",
                source.path.display()
            ))
        })?;
    if let Some(bounds) = source.bounds()?
        && [image.width(), image.height()] != asset.size
    {
        let budget = 4 * 1024 * 1024 * 1024;
        let runtime = crate::runtime::select_runtime(
            crate::config::DevicePreference::Cpu,
            None,
            budget,
            None,
        )?;
        image = crate::retouch::resize_original_native(runtime.device(), image, bounds, budget)?;
    }
    image_shape(&image, asset)?;
    Ok(image)
}

/// Sentinel after the sorted sample-index/value pairs of a committed image change.
const END_CHANGES: u32 = u32::MAX;

/// Skip all samples already supplied by the base while retaining the exact edited bits.
/// # Errors
/// Returns a raster paging error, inconsistent size or a writer failure.
fn write_changes(
    data: &RasterData,
    base: &RgbImage,
    output: &mut impl Write,
) -> Result<(), String> {
    let mut digest = Sha256::new();
    let mut index = 0_usize;
    data.pages(|page| {
        for &sample in page.as_flattened() {
            let original = base.samples().get(index).ok_or("Missing base pixel.")?;
            if original.to_bits() != sample.to_bits() {
                let offset = u32::try_from(index).map_err(string)?.to_le_bytes();
                let value = sample.to_le_bytes();
                output
                    .write_all(&offset)
                    .and_then(|()| output.write_all(&value))
                    .map_err(string)?;
                digest.update(offset);
                digest.update(value);
            }
            index = index.saturating_add(1);
        }
        Ok(())
    })?;
    output
        .write_all(&END_CHANGES.to_le_bytes())
        .map_err(string)?;
    output.write_all(&digest.finalize()).map_err(string)
}

/// Read sorted authored samples with a bounded index space and checked digest.
/// # Errors
/// Returns a damaged checksum or unordered, truncated, out-of-range or invalid data.
fn read_changes(input: &mut impl Read, asset: &AssetRecord) -> Result<Vec<(usize, f32)>, String> {
    let mut digest = Sha256::new();
    let mut changes = Vec::new();
    let samples = sample_count(asset)?;
    loop {
        let offset = read_array::<4>(input)?;
        let index = u32::from_le_bytes(offset);
        if index == END_CHANGES {
            break;
        }
        let index = usize::try_from(index).map_err(string)?;
        let bits = read_array::<4>(input)?;
        let sample = f32::from_le_bytes(bits);
        if index >= samples
            || !sample.is_finite()
            || changes.last().is_some_and(|&(before, _)| before >= index)
        {
            return Err("The workfile contains invalid changed pixels.".into());
        }
        changes.try_reserve(1).map_err(string)?;
        changes.push((index, sample));
        digest.update(offset);
        digest.update(bits);
    }
    if <[u8; DIGEST_BYTES]>::from(digest.finalize()) != read_array::<DIGEST_BYTES>(input)? {
        return Err("The edited pixels do not match their checksum.".into());
    }
    Ok(changes)
}

/// Restore an authored image by substituting only the samples changed by the edit.
/// # Errors
/// Returns mismatched dimensions or an invalid sample index.
fn apply_changes(
    base: &RgbImage,
    asset: &AssetRecord,
    changes: Vec<(usize, f32)>,
) -> Result<RgbImage, String> {
    image_shape(base, asset)?;
    let mut samples = base.samples().to_vec();
    for (index, sample) in changes {
        *samples
            .get_mut(index)
            .ok_or("A changed sample is outside the image.")? = sample;
    }
    let mut image = RgbImage::new(base.width(), base.height(), samples)?;
    image.set_icc_profile(base.icc_profile().map(<[u8]>::to_vec));
    image.metadata = asset.metadata.clone();
    Ok(image)
}
