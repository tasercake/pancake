//! Versioned project snapshots with checked geometry and lossless raster records.

use std::io::{BufReader, BufWriter, Read, Write};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::image_io::RgbImage;
use crate::registration::{Resampling, Transform};

use super::{
    Document, Edit, Encoding, MAX_ASSET_BYTES, MAX_ASSETS, MAX_HISTORY_BYTES, MAX_REVISIONS, Mask,
    Mode, Repair, Revision, Settings, check_label, rect_from, rect_values, validate_history,
};

mod linked;
pub use linked::{LinkedProject, ProjectSource};

/// File signature and major schema version.
const MAGIC: [u8; 8] = *b"PCAKE\0\x04\n";
/// Earlier workfiles serialized layer order without IDs.
const LEGACY_MAGIC: [u8; 8] = *b"PCAKE\0\x01\n";
/// Editable project with external source references and committed edit assets.
const LINKED_MAGIC: [u8; 8] = *b"PCAKE\0\x05\n";
/// Earlier embedded checkpoint with layer identities.
const LEGACY_CHECKPOINT: [u8; 8] = *b"PCAKE\0\x02\n";
/// Earlier linked workfile with ordered layer snapshots.
const LEGACY_LINKED: [u8; 8] = *b"PCAKE\0\x03\n";
/// Cap data presented to the manifest decoder before parsing.
const MAX_MANIFEST_BYTES: usize = 192 * 1024 * 1024;
/// Maximum project raster plus metadata storage.
pub const MAX_PROJECT_BYTES: usize = 1_024 * 1024 * 1024;
/// SHA-256 digest length.
const DIGEST_BYTES: usize = 32;

/// Versioned fields required to restore the full editing state.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    /// Placement of the immutable automatic result.
    crop: [usize; 4],
    /// Estimated depth from the automatic bracket, if available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    depth: Option<DepthRecord>,
    /// Hash-verified original links, with optional portable donor assets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    captures: Option<Arc<super::CaptureCatalog>>,
    /// Frozen stack recipe and associated named renders when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stack_project: Option<Arc<crate::project::Project>>,
    /// Records correspond to the order of following raster chunks.
    assets: Vec<AssetRecord>,
    /// Shared masks, indexed by the records below.
    masks: Vec<Arc<Mask>>,
    /// Ordered branching history.
    history: Vec<RevisionRecord>,
    /// Currently selected revision.
    current: usize,
    /// Revisions available after the active one.
    redo: Vec<usize>,
    /// Kept versions in stable name order.
    versions: std::collections::BTreeMap<String, usize>,
}

/// Compact depth grid that keeps automatic provenance after reopening.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct DepthRecord {
    /// Untrimmed first-frame canvas.
    canvas: [usize; 4],
    /// Width and height of the bounded estimate.
    size: [usize; 2],
    /// Relative focus-depth samples.
    values: Vec<f32>,
}

/// Full-precision image record header.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct AssetRecord {
    /// Display name for the source.
    name: String,
    /// Raster width and height.
    size: [usize; 2],
    /// First-frame reference coordinate transform.
    transform: [[f32; 3]; 2],
    /// Additional homogeneous row for a perspective-aligned donor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    projective: Option<[[f32; 3]; 3]>,
    /// Reproduce the saved donor's original reconstruction.
    #[serde(default, skip_serializing_if = "Resampling::is_bilinear")]
    sampling: Resampling,
    /// Working RGB encoding.
    encoding: Encoding,
    /// Bytes of embedded ICC data preceding the raster.
    profile_bytes: usize,
    /// Safe photographic tags for the automatic base and resident donors.
    #[serde(
        default,
        skip_serializing_if = "crate::photo_metadata::PhotoMetadata::is_empty"
    )]
    metadata: crate::photo_metadata::PhotoMetadata,
    /// Provenance or compact authored changes in place of retained pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reference: Option<linked::Reference>,
}

/// A single undoable state in the saved history graph.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RevisionRecord {
    /// Earlier snapshot that supplies Undo.
    parent: Option<usize>,
    /// Chronological operation introduced by this revision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    operation: Option<OperationRecord>,
    /// Selection in effect after the operation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    selection: Option<usize>,
    /// Label exposed by Undo and Redo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    /// Compatibility data for the earlier layer-based schema.
    #[serde(default, skip_serializing)]
    layers: Option<Vec<LegacyLayerRecord>>,
}

/// Versioned authored operations or an imported compositing checkpoint.
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum OperationRecord {
    /// Initial automatic stack.
    Base,
    /// Newly applied pixels and coverage.
    Repair(RepairRecord),
    /// An area change, with its coverage recorded beside the operation.
    Selection,
    /// Future placement of a source recorded in subpixel units.
    Alignment {
        /// Source in the document asset table.
        donor: usize,
        /// Reference-space sample shift in 1/256 image pixels.
        offset: [i32; 2],
    },
    /// Exact ordered repair state imported from an earlier workfile.
    Imported(Vec<RepairRecord>),
}

impl OperationRecord {
    /// Asset references introduced by the revision.
    const fn repairs(&self) -> &[RepairRecord] {
        match self {
            Self::Repair(repair) => std::slice::from_ref(repair),
            Self::Imported(repairs) => repairs.as_slice(),
            Self::Base | Self::Selection | Self::Alignment { .. } => &[],
        }
    }

    /// Update the saved asset addresses when compacting a linked workfile.
    const fn repairs_mut(&mut self) -> &mut [RepairRecord] {
        match self {
            Self::Repair(repair) => std::slice::from_mut(repair),
            Self::Imported(repairs) => repairs.as_mut_slice(),
            Self::Base | Self::Selection | Self::Alignment { .. } => &mut [],
        }
    }
}

/// Sampling parameters and sparse coverage for one immutable repair.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RepairRecord {
    /// History label.
    name: String,
    /// Immutable source asset.
    donor: usize,
    /// Compositing operation.
    mode: Mode,
    /// Sampling and adjustment settings.
    settings: Settings,
    /// Overall strength retained from earlier projects.
    strength: u16,
    /// Index into the shared mask table.
    mask: usize,
}

impl RepairRecord {
    /// Resolve checked sparse coverage and source addresses.
    ///
    /// # Errors
    /// Returns an invalid source, settings, description, or mask reference.
    fn restore(self, document: &Document, masks: &[Arc<Mask>]) -> Result<Arc<Repair>, String> {
        let repair = Repair {
            name: self.name,
            donor: self.donor,
            mode: self.mode,
            settings: self.settings,
            strength: self.strength,
            mask: masks.get(self.mask).ok_or("Unknown repair mask.")?.clone(),
        };
        document.validate_repair(&repair)?;
        Ok(Arc::new(repair))
    }
}

/// Decode an old editable layer before converting it to an immutable repair.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyLayerRecord {
    /// Project-scoped identity. Earlier workfiles used only the layer order.
    #[serde(default)]
    id: Option<u32>,
    /// Display name.
    name: String,
    /// Asset index.
    donor: usize,
    /// Compositing operation.
    mode: Mode,
    /// Native layer controls.
    settings: Settings,
    /// Layer strength in 16-bit units.
    opacity: u16,
    /// Whether the layer contributes when painting.
    visible: bool,
    /// Index into the manifest mask table.
    mask: usize,
}

impl Document {
    /// Encode an editable project with linked media in bounded memory.
    ///
    /// # Errors
    /// Returns invalid project data, a resource limit, or a serialization error.
    pub fn save(&self) -> Result<Vec<u8>, String> {
        let mut output = crate::result_export::EncodedBytes::new(MAX_PROJECT_BYTES);
        self.write_linked_project(&mut output)?;
        Ok(output.into_inner())
    }

    /// Encode an editable local copy with all pixels needed to reopen it.
    /// # Errors
    /// Returns invalid project data or an encoded size limit.
    pub fn save_local(&self) -> Result<Vec<u8>, String> {
        let mut output = crate::result_export::EncodedBytes::new(MAX_PROJECT_BYTES);
        self.write_project(&mut output)?;
        Ok(output.into_inner())
    }

    /// Write a lossless snapshot for a document whose original assets have no external links.
    ///
    /// # Errors
    /// Returns history size, serialization, or writer errors.
    fn write_project(&self, output: &mut impl Write) -> Result<(), String> {
        self.write_checkpoint(output)?;
        let mut output = BufWriter::new(output);
        for index in 0..self.assets.len() {
            self.write_asset(index, &mut output)?;
        }
        output.flush().map_err(string)
    }

    /// Write only the revision graph and immutable asset declarations.
    ///
    /// # Errors
    /// Returns a serialization, history size, or writer error.
    pub fn write_checkpoint(&self, target: &mut impl Write) -> Result<(), String> {
        write_manifest(target, MAGIC, &self.manifest())
    }

    /// Number of immutable assets in the current checkpoint.
    #[must_use]
    pub const fn asset_count(&self) -> usize {
        self.assets.len()
    }

    /// Write one declared asset with its verified metadata and full-precision samples.
    ///
    /// # Errors
    /// Returns a missing asset, storage, or writer error.
    pub fn write_asset(&self, index: usize, target: &mut impl Write) -> Result<(), String> {
        let asset = self.asset(index)?;
        let mut hash = Sha256::new();
        if let Some(profile) = asset.data.profile() {
            hash.update(profile);
            target.write_all(profile).map_err(string)?;
        }
        asset.data.pages(|pixels| {
            let mut data = Vec::with_capacity(size_of_val(pixels));
            data.extend(
                pixels
                    .iter()
                    .flatten()
                    .flat_map(|sample| sample.to_le_bytes()),
            );
            hash.update(&data);
            target.write_all(&data).map_err(string)
        })?;
        target.write_all(&hash.finalize()).map_err(string)
    }

    /// Load from validated project bytes.
    ///
    /// # Errors
    /// Rejects invalid asset hashes, geometry, history, or oversize input.
    pub fn open(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > MAX_PROJECT_BYTES {
            return Err("The project exceeds its supported encoded size.".into());
        }
        Self::read_project(bytes)
    }

    /// Load an exact project from an input stream.
    ///
    /// # Errors
    /// Rejects truncated, unsupported, oversized, or inconsistent data.
    pub fn read_project(input: impl Read) -> Result<Self, String> {
        let mut input = BufReader::new(input);
        let manifest = read_manifest(&mut input)?;
        validate_manifest(&manifest, !cfg!(target_family = "wasm"))?;
        if manifest
            .assets
            .iter()
            .any(|asset| asset.reference.is_some())
        {
            #[cfg(not(target_family = "wasm"))]
            return LinkedProject::read_assets(manifest, &mut input)?.open_native(
                std::path::Path::new("."),
                None,
                None,
            );
            #[cfg(target_family = "wasm")]
            return Err("Open the linked project with its original files.".into());
        }
        let document = Self::restore(manifest, |index, record| {
            read_storage(&mut input, record, index)
        })?;
        if input.read(&mut [0]).map_err(string)? != 0 {
            return Err("Unexpected data after the final retouch asset.".into());
        }
        Ok(document)
    }

    /// Check whether an editable file already uses the repair-history schema.
    /// # Errors
    /// Returns a read failure on an existing project.
    pub fn uses_repair_history(mut input: impl Read) -> std::io::Result<bool> {
        let mut header = [0; MAGIC.len()];
        input.read_exact(&mut header)?;
        Ok([MAGIC, LINKED_MAGIC].contains(&header))
    }

    /// Identify a binary Retouch workfile while leaving version validation to the reader.
    ///
    /// Consumes at most the signature bytes. Openers that need the same stream
    /// afterward must rewind it before decoding.
    ///
    /// # Errors
    /// Returns an I/O error other than a short signature.
    pub fn is_workfile(mut input: impl Read) -> std::io::Result<bool> {
        let mut header = [0; MAGIC.len()];
        match input.read_exact(&mut header) {
            Ok(()) => Ok(header.get(..6) == MAGIC.get(..6)),
            Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Read just the checked stack recipe without loading any full-resolution images.
    /// # Errors
    /// Returns an invalid workfile header or recipe.
    pub fn read_stack_project(
        mut input: impl Read,
    ) -> Result<Option<Arc<crate::project::Project>>, String> {
        let manifest = read_manifest(&mut input)?;
        if let Some(project) = &manifest.stack_project {
            let _validated = project.encode()?;
        }
        Ok(manifest.stack_project)
    }

    /// Stream a document while leaving large immutable donors in platform-owned backing.
    ///
    /// The callback receives the byte offset and length of an already verified
    /// RGB plane. The first asset remains in memory as the active edit base.
    /// # Errors
    /// Returns invalid project data or an unavailable storage adapter.
    pub fn read_project_backed(
        input: impl Read,
        mut backing: impl FnMut(u64, u64) -> Result<Box<dyn super::RasterBacking>, String>,
    ) -> Result<Self, String> {
        let mut input = Counting { input, offset: 0 };
        let manifest = read_manifest(&mut input)?;
        validate_manifest(&manifest, true)?;
        let result = Self::restore(manifest, |index, record| {
            let count = sample_count(record)?;
            if index == 0 || count.saturating_mul(4) <= super::storage::DONOR_RESIDENT_LIMIT {
                return read_asset(&mut input, record).map(super::storage::RasterData::Resident);
            }
            let offset = input
                .offset
                .saturating_add(u64::try_from(record.profile_bytes).map_err(string)?);
            let profile = read_asset_chunks(&mut input, record, |_| Ok(()))?;
            let bytes = u64::try_from(count.saturating_mul(4)).map_err(string)?;
            super::storage::RasterData::paged(record.size, profile, backing(offset, bytes)?)
        })?;
        if input.read(&mut [0]).map_err(string)? != 0 {
            return Err("Unexpected data after the final retouch asset.".into());
        }
        Ok(result)
    }

    /// Recover the last published manifest over separately written asset chunks.
    ///
    /// # Errors
    /// Returns invalid project data, a missing asset or a checksum failure.
    pub fn read_checkpoint<R: Read>(
        mut header: impl Read,
        mut asset: impl FnMut(usize) -> Result<R, String>,
    ) -> Result<Self, String> {
        let manifest = read_manifest(&mut header)?;
        validate_manifest(&manifest, !cfg!(target_family = "wasm"))?;
        Self::restore(manifest, |index, record| {
            read_storage(&mut asset(index)?, record, index)
        })
    }

    /// Resolve the history after the schema and hashes have been checked.
    ///
    /// # Errors
    /// Rejects invalid geometry, asset handles, or history data.
    fn restore(
        manifest: Manifest,
        mut read: impl FnMut(usize, &AssetRecord) -> Result<super::storage::RasterData, String>,
    ) -> Result<Self, String> {
        let crop = rect_from(manifest.crop)?;
        let mut assets = manifest.assets.into_iter().enumerate();
        let (index, base) = assets
            .next()
            .ok_or("Project is missing its automatic stack.")?;
        let super::storage::RasterData::Resident(image) = read(index, &base)? else {
            return Err("The base must be resident while editing.".into());
        };
        let mut document = Self::with_encoding(image, crop, base.encoding)?;
        if document.asset(0)?.map != Transform::restore(base.transform, base.projective)? {
            return Err("Project original placement differs from its crop.".into());
        }
        for (index, record) in assets {
            let data = read(index, &record)?;
            let map = Transform::restore(record.transform, record.projective)?;
            let _id = document.add_asset(super::Asset {
                name: record.name,
                data,
                map,
                sampling: record.sampling,
                encoding: record.encoding,
                file: record.reference.and_then(linked::Reference::into_source),
            })?;
        }
        let mut history = Vec::with_capacity(manifest.history.len());
        for revision in manifest.history {
            let masks = &manifest.masks;
            let edit = match revision
                .operation
                .ok_or("The project has a missing edit operation.")?
            {
                OperationRecord::Base => Edit::Base,
                OperationRecord::Repair(repair) => Edit::Repair(repair.restore(&document, masks)?),
                OperationRecord::Selection => Edit::Selection,
                OperationRecord::Alignment { donor, offset } => Edit::Alignment { donor, offset },
                OperationRecord::Imported(repairs) => Edit::Imported(
                    repairs
                        .into_iter()
                        .map(|repair| repair.restore(&document, masks))
                        .collect::<Result<_, _>>()?,
                ),
            };
            let selection = revision
                .selection
                .map(|index| masks.get(index).cloned().ok_or("Unknown selection mask."))
                .transpose()?;
            history.push(Revision {
                parent: revision.parent,
                name: revision
                    .name
                    .ok_or("The project has a missing edit description.")?,
                edit,
                selection,
            });
        }
        validate_history(history.iter())?;
        document.revisions = history;
        document.current = manifest.current;
        document.redo = manifest.redo;
        document.names = manifest.versions;
        document.captures = manifest.captures;
        document.stack_project = manifest.stack_project;
        if let Some(depth) = manifest.depth {
            let map = crate::result_view::DepthMap::from_grid(
                rect_from(depth.canvas)?,
                depth.size,
                depth.values,
            )?;
            document.set_automatic_depth(Some(Arc::new(map)))?;
        }
        Ok(document)
    }

    /// Write an atomic project snapshot to a native destination.
    ///
    /// # Errors
    /// Returns an invalid path, temporary publication, or serialization error.
    #[cfg(not(target_family = "wasm"))]
    pub fn save_file(&self, destination: &std::path::Path) -> Result<(), String> {
        crate::image_io::PreparedExport::stage(destination, &[], None, |output| {
            self.write_linked_project(output)
        })?
        .publish()
    }

    /// Resolve mask references only once per identity.
    fn manifest(&self) -> Manifest {
        let mut mask_ids = std::collections::BTreeMap::new();
        let mut masks = Vec::new();
        let mut mask_index = |mask: &Arc<Mask>| {
            *mask_ids.entry(Arc::as_ptr(mask)).or_insert_with(|| {
                let index = masks.len();
                masks.push(Arc::clone(mask));
                index
            })
        };
        let history = self
            .revisions
            .iter()
            .map(|revision| {
                let mut repair_record = |repair: &Repair| RepairRecord {
                    name: repair.name.clone(),
                    donor: repair.donor,
                    mode: repair.mode,
                    settings: repair.settings,
                    strength: repair.strength,
                    mask: mask_index(&repair.mask),
                };
                let operation = match &revision.edit {
                    Edit::Base => OperationRecord::Base,
                    Edit::Repair(repair) => OperationRecord::Repair(repair_record(repair)),
                    Edit::Selection => OperationRecord::Selection,
                    Edit::Alignment { donor, offset } => OperationRecord::Alignment {
                        donor: *donor,
                        offset: *offset,
                    },
                    Edit::Imported(repairs) => OperationRecord::Imported(
                        repairs.iter().map(|repair| repair_record(repair)).collect(),
                    ),
                };
                RevisionRecord {
                    parent: revision.parent,
                    operation: Some(operation),
                    selection: revision.selection.as_ref().map(&mut mask_index),
                    name: Some(revision.name.clone()),
                    layers: None,
                }
            })
            .collect();
        Manifest {
            crop: rect_values(self.crop),
            captures: self.captures.clone(),
            stack_project: self.stack_project.clone(),
            depth: self.depth.as_ref().map(|depth| {
                let (size, values) = depth.grid();
                DepthRecord {
                    canvas: rect_values(depth.canvas()),
                    size,
                    values: values.to_vec(),
                }
            }),
            assets: self
                .assets
                .iter()
                .map(|asset| AssetRecord {
                    name: asset.name.clone(),
                    size: asset.data.size(),
                    transform: asset.map.linear_rows(),
                    projective: asset.map.perspective_rows(),
                    sampling: asset.sampling,
                    encoding: asset.encoding,
                    profile_bytes: asset.data.profile().map_or(0, <[u8]>::len),
                    metadata: match &asset.data {
                        super::storage::RasterData::Resident(image) => image.metadata.clone(),
                        super::storage::RasterData::Paged(_) => {
                            crate::photo_metadata::PhotoMetadata::default()
                        }
                    },
                    reference: None,
                })
                .collect(),
            masks,
            history,
            current: self.current,
            redo: self.redo.clone(),
            versions: self.names.clone(),
        }
    }
}

/// Write one checked, authenticated manifest without including any raster data.
/// # Errors
/// Returns an exceeded manifest budget, encoding error, or write error.
fn write_manifest(
    target: &mut impl Write,
    magic: [u8; 8],
    manifest: &Manifest,
) -> Result<(), String> {
    let encoded = serde_json::to_vec(manifest).map_err(string)?;
    if encoded.len() > MAX_MANIFEST_BYTES {
        return Err("Project manifest exceeds its supported size.".into());
    }
    let length = u32::try_from(encoded.len()).map_err(string)?;
    target.write_all(&magic).map_err(string)?;
    target.write_all(&length.to_le_bytes()).map_err(string)?;
    target
        .write_all(&Sha256::digest(&encoded))
        .map_err(string)?;
    target.write_all(&encoded).map_err(string)
}

/// Read the authenticated manifest with an explicit source-size budget.
///
/// # Errors
/// Rejects incorrect file signatures, sizes, or checksums.
fn read_manifest(input: &mut impl Read) -> Result<Manifest, String> {
    let magic = read_array::<8>(input)?;
    let legacy = [LEGACY_MAGIC, LEGACY_CHECKPOINT, LEGACY_LINKED].contains(&magic);
    if !legacy && ![MAGIC, LINKED_MAGIC].contains(&magic) {
        return Err("Unknown Pancake project format or version.".into());
    }
    let length = usize::try_from(u32::from_le_bytes(read_array::<4>(input)?)).map_err(string)?;
    if length > MAX_MANIFEST_BYTES {
        return Err("The project manifest exceeds its size limit.".into());
    }
    let expected = read_array::<DIGEST_BYTES>(input)?;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(length).map_err(string)?;
    let _read = input
        .take(u64::try_from(length).map_err(string)?)
        .read_to_end(&mut bytes)
        .map_err(string)?;
    if bytes.len() != length || <[u8; DIGEST_BYTES]>::from(Sha256::digest(&bytes)) != expected {
        return Err("Project manifest is incomplete or its checksum differs.".into());
    }
    let mut manifest: Manifest = serde_json::from_slice(&bytes).map_err(string)?;
    if legacy {
        upgrade_history(&mut manifest)?;
    } else if manifest
        .history
        .iter()
        .any(|revision| revision.layers.is_some())
    {
        return Err("This project version requires authored edit operations.".into());
    }
    Ok(manifest)
}

/// Convert each older state to its exact ordered set of contributing repairs.
///
/// # Errors
/// Rejects mixed schemas or invalid old descriptors, including hidden ones.
fn upgrade_history(manifest: &mut Manifest) -> Result<(), String> {
    let mut count = 0_usize;
    for (index, revision) in manifest.history.iter_mut().enumerate() {
        if revision.operation.is_some() || revision.name.is_some() || revision.selection.is_some() {
            return Err("Invalid legacy edit history.".into());
        }
        let old = revision
            .layers
            .take()
            .ok_or("Missing legacy edit history.")?;
        if index == 0 && !old.is_empty() {
            return Err("Invalid original stack revision.".into());
        }
        let mut identities = std::collections::BTreeSet::new();
        let mut repairs = Vec::new();
        for record in old {
            count = count.saturating_add(1);
            if count > 262_145
                || record
                    .id
                    .is_some_and(|id| id == 0 || !identities.insert(id))
                || record.donor >= manifest.assets.len()
                || record.mask >= manifest.masks.len()
            {
                return Err("Invalid legacy repair reference.".into());
            }
            check_label(&record.name)?;
            record.settings.validate()?;
            if record.visible {
                repairs.push(RepairRecord {
                    name: record.name,
                    donor: record.donor,
                    mode: record.mode,
                    settings: record.settings,
                    strength: record.opacity,
                    mask: record.mask,
                });
            }
        }
        let (name, operation) = if index == 0 {
            ("Original stack", OperationRecord::Base)
        } else {
            ("Imported repair", OperationRecord::Imported(repairs))
        };
        revision.name = Some(name.into());
        revision.operation = Some(operation);
    }
    Ok(())
}

/// Check addressing and aggregate resource costs before allocating raster chunks.
///
/// # Errors
/// Rejects invalid document geometry, history, or resource sizes.
fn validate_manifest(manifest: &Manifest, backed: bool) -> Result<(), String> {
    if let Some(project) = &manifest.stack_project {
        let _checked = project.encode()?;
    }
    if let Some(captures) = &manifest.captures {
        captures.validate(rect_from(manifest.crop)?, manifest.assets.len())?;
    }
    let crop = rect_from(manifest.crop)?;
    if !(1..=MAX_ASSETS).contains(&manifest.assets.len())
        || !(1..=MAX_REVISIONS).contains(&manifest.history.len())
        || manifest.current >= manifest.history.len()
        || manifest.versions.len() > MAX_REVISIONS
        || manifest.redo.len() >= manifest.history.len()
    {
        return Err("Retouch project is missing required data or exceeds its limits.".into());
    }
    let mut storage = 0_u64;
    for asset in &manifest.assets {
        check_label(&asset.name)?;
        let _inverse = Transform::restore(asset.transform, asset.projective)?
            .validate_canvas(crop)?
            .inverse()?;
        let [width, height] = asset.size;
        let _pixels = crate::image_io::checked_pixel_count(width, height)
            .map_err(|error| format!("Unsupported retouch donor dimensions. {error}"))?;
        if asset.profile_bytes > 4 * 1024 * 1024 {
            return Err("Retouch profile exceeds its size limit.".into());
        }
        storage = storage
            .checked_add(
                u64::try_from(sample_count(asset)?)
                    .map_err(string)?
                    .checked_mul(4)
                    .ok_or("Asset size overflow.")?,
            )
            .ok_or("Project sample storage exceeds address space.")?;
    }
    let limit = if cfg!(target_family = "wasm") && !backed {
        u64::try_from(MAX_ASSET_BYTES).map_err(string)?
    } else {
        48 * 1024 * 1024 * 1024
    };
    if storage > limit {
        return Err("Retouch project exceeds its raster memory limit.".into());
    }
    let mut mask_bytes = 0_usize;
    for mask in &manifest.masks {
        mask.validate(crop)?;
        mask_bytes = mask_bytes.saturating_add(mask.bytes());
    }
    if mask_bytes > MAX_HISTORY_BYTES {
        return Err("Retouch project exceeds its history memory limit.".into());
    }
    let mut current = manifest.current;
    for &redo in manifest.redo.iter().rev() {
        if manifest
            .history
            .get(redo)
            .and_then(|revision| revision.parent)
            != Some(current)
        {
            return Err("Invalid redo history.".into());
        }
        current = redo;
    }
    for (index, revision) in manifest.history.iter().enumerate() {
        let operation = revision
            .operation
            .as_ref()
            .ok_or("Missing edit operation.")?;
        check_label(
            revision
                .name
                .as_deref()
                .ok_or("Missing history description.")?,
        )?;
        if index == 0
            && (revision.parent.is_some()
                || !matches!(operation, OperationRecord::Base)
                || revision.selection.is_some())
            || index > 0
                && (revision.parent.is_none_or(|parent| parent >= index)
                    || matches!(operation, OperationRecord::Base))
            || revision
                .selection
                .is_some_and(|mask| mask >= manifest.masks.len())
            || matches!(operation, OperationRecord::Alignment { donor, .. } if *donor >= manifest.assets.len())
            || operation.repairs().iter().any(|record| {
                record.mask >= manifest.masks.len() || record.donor >= manifest.assets.len()
            })
        {
            return Err("Invalid retouch history branch.".into());
        }
    }
    for (name, &index) in &manifest.versions {
        check_label(name)?;
        if index >= manifest.history.len() {
            return Err("A saved revision is missing from project history.".into());
        }
    }
    Ok(())
}

/// Decode one full-precision image record and verify its checksum.
///
/// # Errors
/// Rejects truncated rasters, invalid samples, or incorrect checksums.
fn read_asset(input: &mut impl Read, asset: &AssetRecord) -> Result<Arc<RgbImage>, String> {
    let mut samples = Vec::new();
    samples
        .try_reserve_exact(sample_count(asset)?)
        .map_err(string)?;
    let profile = read_asset_chunks(input, asset, |bytes| {
        samples.extend(
            bytes
                .as_chunks::<4>()
                .0
                .iter()
                .copied()
                .map(f32::from_le_bytes),
        );
        Ok(())
    })?;
    let [width, height] = asset.size;
    let mut image = RgbImage::new(width, height, samples)?;
    image.set_icc_profile(profile);
    image.metadata = asset.metadata.clone();
    Ok(Arc::new(image))
}

/// Keep the base resident and stream large desktop donors into sealed files.
/// # Errors
/// Returns a malformed image, checksum failure, or disk error.
fn read_storage(
    input: &mut impl Read,
    asset: &AssetRecord,
    #[cfg(not(target_family = "wasm"))] index: usize,
    #[cfg(target_family = "wasm")] _index: usize,
) -> Result<super::storage::RasterData, String> {
    #[cfg(not(target_family = "wasm"))]
    if cfg!(target_endian = "little")
        && index > 0
        && sample_count(asset)?.saturating_mul(4) > super::storage::DONOR_RESIDENT_LIMIT
    {
        let mut file = tempfile::tempfile().map_err(string)?;
        let profile =
            read_asset_chunks(input, asset, |bytes| file.write_all(bytes).map_err(string))?;
        return super::storage::file_storage(asset.size, profile, file);
    }
    read_asset(input, asset).map(super::storage::RasterData::Resident)
}

/// Verify a raster incrementally without requiring the reader to retain it.
/// # Errors
/// Rejects truncated data, nonfinite floating-point samples, or a changed checksum.
fn read_asset_chunks(
    input: &mut impl Read,
    asset: &AssetRecord,
    mut consume: impl FnMut(&[u8]) -> Result<(), String>,
) -> Result<Option<Vec<u8>>, String> {
    let mut hash = Sha256::new();
    let mut profile = vec![0; asset.profile_bytes];
    input.read_exact(&mut profile).map_err(string)?;
    hash.update(&profile);
    let mut remaining = sample_count(asset)?.saturating_mul(4);
    let mut block = [0_u8; 16 * 1024];
    while remaining > 0 {
        let length = remaining.min(block.len());
        let bytes = block
            .get_mut(..length)
            .ok_or("Invalid retouch raster chunk.")?;
        input.read_exact(bytes).map_err(string)?;
        hash.update(&*bytes);
        if bytes
            .as_chunks::<4>()
            .0
            .iter()
            .any(|word| !f32::from_le_bytes(*word).is_finite())
        {
            return Err("Retouch asset contains nonfinite samples.".into());
        }
        consume(bytes)?;
        remaining = remaining.saturating_sub(length);
    }
    let expected = read_array::<DIGEST_BYTES>(input)?;
    if <[u8; DIGEST_BYTES]>::from(hash.finalize()) != expected {
        return Err(format!(
            "Retouch asset checksum differs for {}.",
            asset.name
        ));
    }
    Ok((!profile.is_empty()).then_some(profile))
}

/// Track consumed project bytes for storage adapters that page from exact offsets.
struct Counting<R> {
    /// Underlying decoder source.
    input: R,
    /// Bytes verified so far.
    offset: u64,
}

impl<R: Read> Read for Counting<R> {
    /// Count bytes as they are consumed without seeking or preloading.
    fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
        let read = self.input.read(bytes)?;
        self.offset = self
            .offset
            .saturating_add(u64::try_from(read).map_err(std::io::Error::other)?);
        Ok(read)
    }
}

/// Number of RGB float samples in a checked asset record.
///
/// # Errors
/// Rejects arithmetic overflow.
fn sample_count(asset: &AssetRecord) -> Result<usize, String> {
    let [width, height] = asset.size;
    width
        .checked_mul(height)
        .and_then(|area| area.checked_mul(3))
        .ok_or_else(|| "Project sample count overflow.".into())
}

/// Read a fixed-length field without an unchecked slice.
///
/// # Errors
/// Returns an I/O or short-read error.
fn read_array<const N: usize>(reader: &mut impl Read) -> Result<[u8; N], String> {
    let mut bytes = [0; N];
    reader.read_exact(&mut bytes).map_err(string)?;
    Ok(bytes)
}

/// Convert I/O, allocation, and manifest errors to recoverable diagnostics.
fn string(error: impl std::fmt::Display) -> String {
    error.to_string()
}
