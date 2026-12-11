//! Shared command controller used by native and browser workspace hosts.

use std::sync::Arc;

use num_traits::ToPrimitive as _;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{Brush, Dab, Document, Donor, Mask, Mode, Refinement, Settings, View, mask};
use crate::preview::Raster;
use crate::registration::Bounds;

/// Data from an accessible control or image-space pointer event.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Input {
    /// Shared workspace action name.
    pub action: String,
    /// Positions, numerical values, or ordinals, depending on the action.
    pub numbers: [f32; 3],
    /// Text from a name field or choice row.
    pub text: String,
    /// Screen pixels per image pixel at stroke start. Omit for image-pixel sizes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zoom: Option<f32>,
}

/// State changed by one controller command.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Update {
    /// Update only named controls and status data.
    State,
    /// Update controls and render the requested image.
    Image,
}

/// Selection or repair gesture chosen in the toolbar.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum GestureTool {
    /// Apply the active repair.
    #[default]
    Paint,
    /// Fill a clipped selection.
    Rectangle,
    /// Draw a freehand selection.
    Lasso,
    /// Sample a clone or heal source point.
    Anchor,
    /// Navigate without making an edit.
    Pan,
}

/// Snapshotted information used until the current pointer gesture ends.
#[derive(Debug)]
struct Gesture {
    /// Canonical samples in the reference canvas.
    points: Vec<Dab>,
    /// Donor fixed on mouse or pen down.
    donor: Donor,
    /// Mode fixed on mouse or pen down.
    mode: Mode,
    /// Region or brush tool.
    tool: GestureTool,
    /// Brush geometry and strength.
    brush: Brush,
    /// Area that may receive coverage throughout this gesture.
    selection: Option<Arc<Mask>>,
    /// Sampling parameters at the start of the gesture.
    settings: Settings,
}

/// Suggested background repair held apart from the saved revision.
#[derive(Debug)]
struct BackgroundPreview {
    /// Registered image used to match the background.
    source: Donor,
    /// Soft mask protecting the subject.
    mask: Mask,
}

/// One editing workspace, with temporary tools held apart from the project revisions.
#[derive(Debug)]
pub struct Editor {
    /// Complete history and original pixel ownership.
    pub(super) document: Document,
    /// Current brush or selection gesture.
    gesture: Option<Gesture>,
    /// Source used by diagnostic and assisted commands.
    donor: Donor,
    /// Explicit source for focus repairs and the synchronized comparison pane.
    pinned: Option<Donor>,
    /// Capture ordinal when the pinned source came from the original bracket.
    active_capture: Option<usize>,
    /// Covering source recommended before painting.
    suggestion: Option<Donor>,
    /// Original capture names from a live bracket before any sources are embedded.
    capture_labels: Vec<String>,
    /// Current brush and blend, with diameter in the input's sizing units.
    brush: Brush,
    /// Mode for new repairs.
    mode: Mode,
    /// Stack Brush effect retained while other tools are active.
    stack_mode: Mode,
    /// Current brush, selection or source anchor tool.
    tool: GestureTool,
    /// Numerical controls and local profile, with radius in the input's sizing units.
    settings: Settings,
    /// Display selected by the photographer.
    pub(super) view: View,
    /// Temporary view restoration after comparing.
    before_peek: Option<View>,
    /// Whether the selection is currently displayed as a translucent overlay.
    selection_visible: bool,
    /// Feathered coverage previewed before a selection change is committed.
    selection_preview: Option<Mask>,
    /// Offset before opening the source alignment editor.
    alignment_original: Option<[i32; 2]>,
    /// Source offset at the beginning of the active drag.
    alignment_start: [i32; 2],
    /// Pending background repair awaiting confirmation.
    background: Option<BackgroundPreview>,
    /// Whether the current tone settings are previewed over the target area.
    tone_preview: bool,
    /// Last picked position used for diagnosis.
    position: [f32; 2],
    /// Anchor point to use on the next clone or heal stroke.
    anchor: Option<[f32; 2]>,
    /// Offset kept across strokes following the first destination point.
    clone_offset: Option<[f32; 2]>,
    /// Donor sampled from the edited composite, independent of the Stack Brush.
    sampled_donor: Option<Donor>,
    /// Immutable sample already captured from a committed revision.
    clone_source: Option<(usize, Donor)>,
    /// Preview-only display gain in hundredths of an exposure stop.
    display_exposure: i16,
    /// Status displayed next to the tools.
    pub(super) status: String,
    /// Excluded area for a source when generating a variant.
    pub(super) exclusions: std::collections::BTreeMap<Donor, Arc<Mask>>,
}

impl Editor {
    /// Select a precise rectangular region in reference-canvas coordinates.
    ///
    /// # Errors
    /// Rejects a rectangle that has no intersection with the editable image.
    pub fn select_rectangle(&mut self, rectangle: Bounds) -> Result<(), String> {
        let mask = Mask::rectangle(self.document.crop(), rectangle)?;
        self.select("Rectangle selection", mask)
    }

    /// Commit one selected region and enable its visible overlay.
    ///
    /// # Errors
    /// Returns a selection that cannot be recorded.
    fn select(&mut self, action: &str, mask: Mask) -> Result<(), String> {
        self.document.set_selection(action, Some(Arc::new(mask)))?;
        self.selection_preview = None;
        self.selection_visible = true;
        self.status = action.into();
        Ok(())
    }

    /// Keep the original render recipe with the current workfile.
    /// # Errors
    /// Returns invalid ordered bracket metadata.
    pub fn set_stack_project(&mut self, project: crate::project::Project) -> Result<(), String> {
        self.document.set_stack_project(project)
    }

    /// Open a document without rendering or copying its full-resolution base.
    #[must_use]
    pub fn new(document: Document) -> Self {
        let crop = document.crop();
        Self {
            document,
            gesture: None,
            donor: 0,
            pinned: None,
            active_capture: None,
            suggestion: None,
            capture_labels: Vec::new(),
            brush: Brush {
                diameter: 36,
                hardness: 39_321,
                ..Brush::hard(36)
            },
            mode: Mode::Pixels,
            stack_mode: Mode::Pixels,
            tool: GestureTool::Paint,
            settings: Settings::default(),
            view: View::Result,
            before_peek: None,
            selection_visible: true,
            selection_preview: None,
            alignment_original: None,
            alignment_start: [0; 2],
            background: None,
            tone_preview: false,
            position: [
                real(crop.x().saturating_add(crop.width() / 2)).unwrap_or_default(),
                real(crop.y().saturating_add(crop.height() / 2)).unwrap_or_default(),
            ],
            anchor: None,
            clone_offset: None,
            sampled_donor: None,
            clone_source: None,
            display_exposure: 0,
            status: "Choose a repair source from the filmstrip.".into(),
            exclusions: std::collections::BTreeMap::new(),
        }
    }

    /// Read the committed project for background save or export.
    #[must_use]
    pub const fn document(&self) -> &Document {
        &self.document
    }

    /// Update saved links while preserving the current repair tools.
    ///
    /// # Errors
    /// Returns malformed capture geometry or missing embedded donors.
    pub fn set_capture_catalog(&mut self, catalog: super::CaptureCatalog) -> Result<(), String> {
        self.document.set_capture_catalog(catalog)
    }

    /// Attach the verified original instead of publishing a cached donor copy.
    /// # Errors
    /// Returns an invalid source, donor index, or catalog version.
    pub fn link_asset(&mut self, donor: Donor, source: super::ProjectSource) -> Result<(), String> {
        self.document.link_asset(donor, source)
    }

    /// Point the archived base to the newly verified copy of a capture.
    /// # Errors
    /// Returns an invalid capture or conflicting source link.
    pub fn relink_capture_path(
        &mut self,
        index: usize,
        path: &std::path::Path,
    ) -> Result<(), String> {
        self.document.relink_capture_path(index, path)
    }

    /// Source selected for the next repair.
    #[must_use]
    pub const fn selected_donor(&self) -> Donor {
        self.donor
    }

    /// Whether the next gesture needs a registered original.
    #[must_use]
    pub const fn uses_stack_brush(&self) -> bool {
        self.pinned.is_none() && self.stack_paint()
    }

    /// Return the point used to choose an original for a pointer or keyboard stroke.
    /// # Errors
    /// Returns an invalid starting coordinate.
    pub fn stack_brush_start(&self, input: &Input) -> Result<Option<[f32; 2]>, String> {
        if input.action == "suggest-source" && self.stack_paint() {
            let [x, y, _] = input.numbers;
            return Ok(Some([x, y]));
        }
        Ok(None)
    }

    /// Whether the active brush transfers pixels from an aligned capture.
    const fn stack_paint(&self) -> bool {
        matches!(self.tool, GestureTool::Paint)
            && !matches!(
                self.mode,
                Mode::Clone | Mode::Heal | Mode::Tone | Mode::Restore
            )
    }

    /// Label the ordered captures without decoding the bracket again.
    pub fn set_capture_labels(&mut self, labels: Vec<String>) {
        self.capture_labels = labels;
    }

    /// Originals still available when editing a saved project offline.
    fn embedded_captures(&self) -> impl Iterator<Item = Donor> + '_ {
        self.document
            .capture_catalog()
            .into_iter()
            .flat_map(|catalog| {
                catalog
                    .originals
                    .iter()
                    .filter_map(|capture| capture.embedded)
            })
    }

    /// Suggest a covering capture without changing the pinned source.
    ///
    /// # Errors
    /// Returns unavailable source pixels or invalid registration data.
    pub fn prepare_stack_brush(
        &mut self,
        point: [f32; 2],
        sources: &[Donor],
        exposure: bool,
    ) -> Result<(), String> {
        let offline = sources.is_empty().then(|| {
            let available: Vec<_> = self.embedded_captures().collect();
            super::stack_brush_candidates(available.len(), None)
                .into_iter()
                .filter_map(|index| available.get(index).copied())
                .collect::<Vec<_>>()
        });
        self.suggestion = None;
        let candidates =
            self.document
                .rank(point, offline.as_deref().unwrap_or(sources), exposure)?;
        for candidate in candidates {
            if self
                .document
                .donor_sample(candidate.donor, point)?
                .is_some()
            {
                self.suggestion = Some(candidate.donor);
                return Ok(());
            }
        }
        Err("No original covers this point. Try Clone or Heal to sample the edited image.".into())
    }

    /// Admit a registered raster without affecting the selected tool or preview.
    ///
    /// # Errors
    /// Returns invalid image metadata or a storage limit.
    pub fn admit_source(
        &mut self,
        name: &str,
        image: Arc<crate::image_io::RgbImage>,
        transform: impl Into<crate::registration::Sampling>,
        encoding: super::Encoding,
    ) -> Result<Donor, String> {
        self.document
            .add_with_encoding(name, image, transform, encoding)
    }

    /// Admit a new immutable registered source or imported image.
    ///
    /// # Errors
    /// Returns invalid donor data or a storage limit.
    pub fn add_donor(
        &mut self,
        name: &str,
        image: Arc<crate::image_io::RgbImage>,
        transform: impl Into<crate::registration::Sampling>,
        encoding: super::Encoding,
    ) -> Result<Donor, String> {
        let index = self.admit_source(name, image, transform, encoding)?;
        self.choose(index)?;
        Ok(index)
    }

    /// Open a donor whose full samples are kept in the host's backing store.
    ///
    /// # Errors
    /// Returns invalid raster data, geometry, or cache limits.
    pub fn add_backed(
        &mut self,
        name: &str,
        map: impl Into<crate::registration::Sampling>,
        encoding: super::Encoding,
        size: [usize; 2],
        profile: Option<Vec<u8>>,
        backing: Box<dyn super::RasterBacking>,
    ) -> Result<Donor, String> {
        self.document
            .add_backed(name, map, encoding, size, profile, backing)
    }

    /// Select a donor and show its current registration in the preview.
    ///
    /// # Errors
    /// Rejects an unavailable donor.
    pub fn choose(&mut self, donor: Donor) -> Result<(), String> {
        let name = self
            .document
            .donors()
            .nth(donor)
            .ok_or("Choose an available donor.")?;
        self.status = format!("Donor · {name}");
        self.donor = donor;
        self.view = View::Donor(donor);
        Ok(())
    }

    /// Select the source for successive strokes and show it in the comparison pane.
    ///
    /// # Errors
    /// Returns an unavailable donor.
    pub fn pin(&mut self, donor: Donor) -> Result<(), String> {
        self.choose(donor)?;
        self.pinned = Some(donor);
        self.active_capture = None;
        self.suggestion = None;
        self.view = View::Result;
        self.alignment_original = None;
        self.settings.offset = self.document.source_alignment(donor);
        Ok(())
    }

    /// Pin a registered original and remember its place in capture order.
    /// # Errors
    /// Rejects an unavailable donor.
    pub fn pin_original(&mut self, donor: Donor, index: usize) -> Result<(), String> {
        self.pin(donor)?;
        self.active_capture = Some(index);
        Ok(())
    }

    /// Admit a render in the same canvas or place it using a verified common original.
    ///
    /// # Errors
    /// Returns incompatible registration or unavailable donor storage.
    pub fn pin_alternate(
        &mut self,
        base: &crate::job::StackResult,
        alternate: &crate::job::StackResult,
    ) -> Result<(), String> {
        let identities = base.provenance().map(|record| record.sources.as_slice());
        let compatible = base.canvas() == alternate.canvas()
            && base.source_count() == alternate.source_count()
            && (0..base.source_count())
                .all(|index| base.source_mapping(index) == alternate.source_mapping(index));
        #[cfg(not(target_family = "wasm"))]
        let compatible = compatible && base.sources() == alternate.sources();
        let shared = if compatible && identities.is_none() {
            crate::registration::Transform::IDENTITY
        } else {
            let identities = identities
                .ok_or("This stack has no verified original in common with the source.")?;
            let common =
                identities
                    .iter()
                    .copied()
                    .enumerate()
                    .filter_map(|(index, fingerprint)| {
                        Some((fingerprint, base.source_mapping(index)?))
                    });
            alternate_placement(common, alternate)?
        };
        self.pin_alternate_placed(alternate, shared)
    }

    /// Restore a stack source using the reopened workfile's registered capture catalog.
    ///
    /// # Errors
    /// Returns an unavailable catalog, common original, or compatible donor placement.
    pub fn pin_workfile_alternate(
        &mut self,
        alternate: &crate::job::StackResult,
    ) -> Result<(), String> {
        let catalog = self
            .document
            .capture_catalog()
            .ok_or("This project has no registered originals.")?;
        let common = catalog.originals.iter().filter_map(|capture| {
            Some((
                capture.fingerprint?,
                capture.source_sampling().ok()?.transform,
            ))
        });
        self.pin_alternate_placed(alternate, alternate_placement(common, alternate)?)
    }

    /// Convert the alternate's full canvas to its stored crop and pin the raster.
    /// # Errors
    /// Returns an invalid crop translation or source placement.
    fn pin_alternate_placed(
        &mut self,
        alternate: &crate::job::StackResult,
        shared: crate::registration::Transform,
    ) -> Result<(), String> {
        let crop = alternate.crop();
        let crop_map = crate::registration::Affine::from_matrix([
            [1.0, 0.0, -real(crop.x())?],
            [0.0, 1.0, -real(crop.y())?],
        ])?;
        let map = crate::registration::Transform::affine(crop_map)
            .compose(shared)?
            .validate_canvas(self.document.crop())?;
        let encoding = if alternate.encoded_color() {
            super::Encoding::Encoded
        } else {
            super::Encoding::Linear
        };
        let name = format!("{:?} result", alternate.settings().method);
        let donor = self.admit_source(
            &name,
            alternate.shared_image(),
            crate::registration::Sampling::from((map, alternate.settings().alignment_resampling)),
            encoding,
        )?;
        self.pin(donor)
    }

    /// Present an exact contribution from the stack's frozen source metadata.
    ///
    /// # Errors
    /// Rejects an unavailable source.
    pub fn contribution(&mut self, donor: Donor, weight: Option<f32>) -> Result<(), String> {
        self.choose(donor)?;
        self.status = weight.map_or_else(
            || "Recorded selected source".into(),
            |weight| format!("Largest recorded contribution · {:.1}%", weight * 100.0),
        );
        Ok(())
    }

    /// Import a mask as the selection for an editable repair.
    ///
    /// # Errors
    /// Rejects a mask with invalid data, bounds, or placement.
    pub fn import_mask(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.background = None;
        let mask = Mask::read_png(bytes, self.document.crop())?;
        self.select("Import selection", mask)
    }

    /// Whether the current selected area can be exported.
    #[must_use]
    pub fn has_export_mask(&self) -> bool {
        self.document.selection().is_some()
    }

    /// Explain the outcome of a batch of original file matches.
    /// # Errors
    /// Returns a diagnostic when selected files link none of the missing originals.
    pub fn report_relinked(&mut self, linked: usize, missing: usize) -> Result<(), String> {
        if missing == 0 {
            self.status = "All originals are linked.".into();
        } else if linked == 0 {
            return Err(format!(
                "None of the selected files could link the {missing} remaining originals."
            ));
        } else {
            self.status = format!("Linked {linked} originals. {missing} still need relinking.");
        }
        Ok(())
    }

    /// Export the selection with its canvas placement.
    /// # Errors
    /// Returns an unavailable selection or an encoding error.
    pub fn export_selection(&self, writer: impl std::io::Write) -> Result<(), String> {
        self.document
            .selection()
            .ok_or("Select an area to export its mask.")?
            .write_png(writer)
    }

    /// Render a registered viewport or the retained crop for display only.
    ///
    /// # Errors
    /// Rejects an unavailable view or a failed profile or pixel conversion.
    pub fn preview(
        &self,
        viewport: [u32; 2],
        region: Option<Bounds>,
    ) -> Result<(Bounds, Raster), String> {
        let (bounds, viewport) = self.preview_dimensions(viewport, region)?;
        let gain = (f32::from(self.display_exposure) / 100.0).exp2();
        let mut picture = if let Some(gesture) = &self.gesture
            && gesture.tool == GestureTool::Paint
        {
            let mut draft = self.document.draft();
            let _applied = apply_brush(&mut draft, gesture)?;
            draft.display_raster(bounds, View::Result, viewport, gain)?
        } else if let Some(background) = &self.background {
            let mut draft = self.document.draft();
            apply_background(&mut draft, background)?;
            return Ok((
                bounds,
                draft.display_raster(bounds, View::Result, viewport, gain)?,
            ));
        } else if self.tone_preview {
            let mut draft = self.document.draft();
            apply_tone(
                &mut draft,
                self.document.selection().map(Arc::as_ref),
                self.settings,
            )?;
            draft.display_raster(bounds, View::Result, viewport, gain)?
        } else {
            self.document
                .display_raster(bounds, self.view, viewport, gain)?
        };
        if self.selection_visible
            && let Some(selection) = self
                .selection_preview
                .as_ref()
                .or_else(|| self.document.selection().map(Arc::as_ref))
        {
            tint_selection(&mut picture, bounds, viewport, selection)?;
        }
        Ok((bounds, picture))
    }

    /// Source and settings that determine the synchronized comparison pixels.
    #[must_use]
    pub const fn comparison_state(&self) -> (Option<Donor>, bool, [i32; 2], i16) {
        (
            self.pinned,
            self.pinned.is_some(),
            self.settings.offset,
            self.display_exposure,
        )
    }

    /// Caption for the pinned source or the unedited stack.
    #[must_use]
    pub fn comparison_label(&self) -> String {
        self.pinned
            .and_then(|id| self.document.donors().nth(id))
            .unwrap_or("Original stack")
            .into()
    }

    /// Explicit source chosen for successive repairs, if any.
    #[must_use]
    pub const fn pinned_source(&self) -> Option<Donor> {
        self.pinned
    }

    /// Render the chosen source at the exact scale of the edited pane.
    ///
    /// # Errors
    /// Returns invalid viewport geometry or a display conversion error.
    pub fn comparison_preview(
        &self,
        viewport: [u32; 2],
        region: Option<Bounds>,
    ) -> Result<(Bounds, Raster), String> {
        let (bounds, viewport) = self.preview_dimensions(viewport, region)?;
        let gain = (f32::from(self.display_exposure) / 100.0).exp2();
        let view = self
            .comparison_state()
            .0
            .map_or(View::Original, |donor| View::Aligned {
                donor,
                settings: self.settings,
                difference: false,
            });
        self.document
            .display_raster(bounds, view, viewport, gain)
            .map(|raster| (bounds, raster))
    }

    /// Render the immutable original regardless of the pinned source.
    ///
    /// # Errors
    /// Returns invalid viewport geometry or a color conversion error.
    pub fn original_preview(
        &self,
        viewport: [u32; 2],
        region: Option<Bounds>,
    ) -> Result<(Bounds, Raster), String> {
        let (bounds, viewport) = self.preview_dimensions(viewport, region)?;
        self.document
            .display_raster(bounds, View::Original, viewport, 1.0)
            .map(|raster| (bounds, raster))
    }

    /// Render the committed photo independently of a preview or selection overlay.
    ///
    /// # Errors
    /// Returns invalid viewport geometry or a color conversion error.
    pub fn committed_preview(&self, viewport: [u32; 2]) -> Result<Raster, String> {
        self.document
            .display_raster(self.document.crop(), View::Result, viewport, 1.0)
    }

    /// Preview the active selection's exact grayscale coverage.
    ///
    /// # Errors
    /// Returns missing coverage or invalid preview geometry.
    pub fn selection_preview(&self, viewport: [u32; 2]) -> Result<Raster, String> {
        let mask = self
            .document
            .selection()
            .ok_or("Select an area to export its mask.")?;
        let bounds = self.document.crop();
        let width =
            usize::try_from(viewport[0].clamp(1, 8192)).map_err(|error| error.to_string())?;
        let height =
            usize::try_from(viewport[1].clamp(1, 8192)).map_err(|error| error.to_string())?;
        let step = bounds
            .width()
            .div_ceil(width)
            .max(bounds.height().div_ceil(height))
            .max(1);
        let size = [
            bounds.width().div_ceil(step),
            bounds.height().div_ceil(step),
        ];
        let pixels = (0..size[1])
            .flat_map(|row| {
                (0..size[0]).map(move |column| {
                    let x = bounds.x().saturating_add(column.saturating_mul(step));
                    let y = bounds.y().saturating_add(row.saturating_mul(step));
                    let gray = mask.at(x, y).to_be_bytes()[0];
                    [gray, gray, gray, 255]
                })
            })
            .collect();
        Ok(Raster { size, pixels })
    }

    /// Use native pixel dimensions for a region presented at full resolution.
    ///
    /// # Errors
    /// Returns unrepresentable preview dimensions.
    fn preview_dimensions(
        &self,
        viewport: [u32; 2],
        region: Option<Bounds>,
    ) -> Result<(Bounds, [u32; 2]), String> {
        if let Some(bounds) = region {
            let width = u32::try_from(bounds.width()).map_err(|error| error.to_string())?;
            let height = u32::try_from(bounds.height()).map_err(|error| error.to_string())?;
            Ok((bounds, [width, height]))
        } else {
            Ok((self.document.crop(), viewport))
        }
    }

    /// Current tools, source identity, and history command availability.
    #[must_use]
    pub fn state(&self) -> String {
        let repair = self
            .position
            .map(|axis| axis.floor().to_usize().unwrap_or_default());
        let evidence = self.document.repair_at(repair[0], repair[1])
            .map(|(name, donor, coverage)| json!({ "repair": name, "donor": donor, "coverage": coverage }));
        let originals = self.document.capture_catalog().map_or_else(
            || self.capture_labels.iter().map(String::as_str).collect(),
            |catalog| {
                catalog
                    .originals
                    .iter()
                    .map(|capture| capture.name.as_str())
                    .collect::<Vec<_>>()
            },
        );
        json!({
            "donors": self.document.donors().collect::<Vec<_>>(),
            "captures": originals,
            "pinned_donor": self.pinned.and_then(|id| self.document.donors().nth(id)),
            "active_capture": self.active_capture,
            "comparison_label": self.comparison_label(),
            "suggested_donor": self.suggestion.and_then(|id| self.document.donors().nth(id)),
            "undo_action": self.document.undo_action(),
            "redo_action": self.document.redo_action(),
            "versions": self.document.versions(),
            "revision": self.document.revision(),
            "undo": self.document.can_undo(),
            "redo": self.document.can_redo(),
            "selection": self.document.selection().is_some(),
            "selection_overlay": self.selection_visible,
            "selection_bounds": self.document.selection().and_then(|mask| mask.active_bounds()).map(super::rect_values),
            "workspace_tool": self.workspace_tool(),
            "workspace_view": self.workspace_view(),
            "sampling": self.tool == GestureTool::Anchor,
            "aligning": self.alignment_original.is_some(),
            "sample_point": self.anchor.filter(|_| self.tool == GestureTool::Paint && matches!(self.mode, Mode::Clone | Mode::Heal)),
            "background_preview": self.background.is_some(),
            "tone_preview": self.tone_preview,
            "brush": self.brush,
            "mode": self.mode,
            "settings": self.settings,
            "status": self.status,
            "evidence": evidence,
        })
        .to_string()
    }

    /// Keep labels on the actual active tool, including its sampling phase.
    const fn workspace_tool(&self) -> &'static str {
        match self.tool {
            GestureTool::Rectangle => "rectangle",
            GestureTool::Lasso => "lasso",
            GestureTool::Pan => "hand",
            GestureTool::Paint | GestureTool::Anchor => match self.mode {
                Mode::Clone => "clone",
                Mode::Heal => "heal",
                Mode::Tone => "tone",
                Mode::Restore => "restore",
                _ => "brush",
            },
        }
    }

    /// Describe the edited pane while leaving the original pane visible.
    const fn workspace_view(&self) -> &'static str {
        match self.view {
            View::Difference(_) => "changes",
            _ => "edited",
        }
    }

    /// Preview smoothing using a capture chosen by the host.
    ///
    /// # Errors
    /// Returns a missing selection, unsuitable background, or invalid source.
    pub fn preview_background(&mut self, source: Donor) -> Result<(), String> {
        let selection = self
            .document
            .selection()
            .ok_or("Select the background area first.")?;
        let mask = self.document.background(source, selection)?;
        if mask.occupied_bounds().is_none() {
            return Err(
                "No smooth background found. Try a selection around the background only.".into(),
            );
        }
        self.background = Some(BackgroundPreview { source, mask });
        self.view = View::Result;
        let label = self
            .document
            .donors()
            .nth(source)
            .ok_or("The background source is unavailable.")?;
        self.status = format!("Previewing smoother background from {label}");
        Ok(())
    }

    /// Display a committed area repair.
    pub(super) fn show_area_repair(&mut self) {
        self.background = None;
        self.selection_visible = false;
        self.view = View::Result;
    }

    /// Confirm or discard a temporary background preview.
    ///
    /// # Errors
    /// Returns a missing preview or inability to store the confirmed repair.
    fn background_action(&mut self, action: &str) -> Result<Update, String> {
        match action {
            "apply" => {
                let preview = self
                    .background
                    .as_ref()
                    .ok_or("Preview a background repair first.")?;
                apply_background(&mut self.document, preview)?;
                self.show_area_repair();
                self.status = "Background repaired".into();
            }
            "cancel" => {
                self.background = None;
                self.status = "Background preview closed".into();
            }
            _ => return Err("Unknown background action.".into()),
        }
        Ok(Update::Image)
    }

    /// Set a complete tool rather than leaving obsolete options active.
    ///
    /// # Errors
    /// Rejects an unknown workspace tool.
    fn select_workspace_tool(&mut self, name: &str) -> Result<Update, String> {
        let (tool, mode, status) = match name {
            "hand" => (GestureTool::Pan, self.mode, "Drag to pan."),
            "brush" => (
                GestureTool::Paint,
                self.stack_mode,
                "Pin a source from the filmstrip, then paint the repair.",
            ),
            "clone" => (
                if self.anchor.is_some() {
                    GestureTool::Paint
                } else {
                    GestureTool::Anchor
                },
                Mode::Clone,
                "Clone from the edited image. Use Set sample point to resample.",
            ),
            "heal" => (
                if self.anchor.is_some() {
                    GestureTool::Paint
                } else {
                    GestureTool::Anchor
                },
                Mode::Heal,
                "Heal from the edited image. Use Set sample point to resample.",
            ),
            "restore" => (
                GestureTool::Paint,
                Mode::Restore,
                "Paint to bring back the original stack.",
            ),
            "rectangle" => (
                GestureTool::Rectangle,
                self.mode,
                "Drag a box around the area to repair.",
            ),
            "lasso" => (
                GestureTool::Lasso,
                self.mode,
                "Draw around the area to repair.",
            ),
            "tone" => (
                GestureTool::Paint,
                Mode::Tone,
                "Adjust the tone, then paint or apply it to an area.",
            ),
            _ => return Err("Unknown retouch tool.".into()),
        };
        self.gesture = None;
        self.background = None;
        self.tone_preview = false;
        self.view = View::Result;
        self.tool = tool;
        self.mode = mode;
        self.status = status.into();
        Ok(Update::Image)
    }

    /// Apply one UI interaction on the document's owner thread.
    ///
    /// # Errors
    /// Rejects invalid input or an operation without required pixels or selection.
    pub fn input(&mut self, input: &Input) -> Result<Update, String> {
        let [x, y, pressure] = input.numbers;
        let zoom = input.zoom.unwrap_or(1.0);
        match input.action.as_str() {
            "down" => {
                self.begin([x, y], pressure, zoom)?;
                Ok(Update::Image)
            }
            "move" => {
                self.draw([x, y], pressure)?;
                if self
                    .gesture
                    .as_ref()
                    .is_some_and(|gesture| gesture.tool == GestureTool::Paint)
                {
                    Ok(Update::Image)
                } else {
                    Ok(Update::State)
                }
            }
            "up" => {
                self.finish([x, y], pressure)?;
                Ok(Update::Image)
            }
            "cancel" => {
                if let Some(original) = self.alignment_original.take() {
                    self.settings.offset = original;
                }
                self.gesture = None;
                self.background = None;
                if self.tone_preview {
                    self.settings.tone = super::Tone::default();
                    self.status = "Tone preview cancelled".into();
                }
                self.tone_preview = false;
                Ok(Update::Image)
            }
            "workspace-tool" => self.select_workspace_tool(&input.text),
            "background" => self.background_action(&input.text),
            "capture" => {
                let index = ordinal(x)?;
                let donor = self
                    .document
                    .capture_catalog()
                    .and_then(|catalog| catalog.originals.get(index))
                    .and_then(|capture| capture.embedded)
                    .ok_or("Relink this original before using it as a donor.")?;
                self.pin_original(donor, index)?;
                Ok(Update::Image)
            }
            "donor" => {
                self.choose(ordinal(x)?)?;
                Ok(Update::Image)
            }
            "pin-donor" => {
                self.pin(ordinal(x)?)?;
                Ok(Update::Image)
            }
            "unpin-donor" => {
                self.alignment_original = None;
                self.pinned = None;
                self.active_capture = None;
                self.suggestion = None;
                self.view = View::Result;
                self.settings.set_offset([0.0, 0.0])?;
                self.status = "Choose a repair source from the filmstrip.".into();
                Ok(Update::Image)
            }
            "brush" | "tone" | "view" | "tool" | "mode" => self.controls(input),
            "dismiss" => self.dismiss(),
            "align-drag" => {
                self.align_drag(&input.text, [x, y])?;
                Ok(Update::Image)
            }
            "suggest-source" | "accept-suggestion" => self.suggest(&input.action),
            "sample" => {
                if !matches!(self.mode, Mode::Clone | Mode::Heal) {
                    return Err("Choose Clone or Heal to sample a point.".into());
                }
                self.tool = GestureTool::Anchor;
                self.begin([x, y], pressure, zoom)?;
                Ok(Update::Image)
            }
            "history" | "mask" => {
                self.edits(input)?;
                Ok(Update::Image)
            }
            "assist" => {
                self.assist(input)?;
                Ok(Update::Image)
            }
            _ => Err("Unknown retouch command.".into()),
        }
    }

    /// Cancel an editor gesture or clear the committed selection.
    /// # Errors
    /// Returns a selection history storage error.
    fn dismiss(&mut self) -> Result<Update, String> {
        if let Some(original) = self.alignment_original.take() {
            self.settings.offset = original;
            self.status = "Alignment cancelled".into();
        } else if self.gesture.take().is_some()
            || self.background.take().is_some()
            || self.tone_preview
        {
            self.tone_preview = false;
            self.settings.tone = super::Tone::default();
            self.status = "Preview cancelled".into();
        } else {
            self.mask_action("clear", 0.0)?;
        }
        Ok(Update::Image)
    }

    /// Explain a suggestion or pin its source after the photographer accepts it.
    /// # Errors
    /// Returns an unavailable suggested source.
    fn suggest(&mut self, action: &str) -> Result<Update, String> {
        match action {
            "suggest-source" => {
                let name = self
                    .suggestion
                    .and_then(|id| self.document.donors().nth(id))
                    .ok_or("There is no covering source for the inspected area.")?;
                self.status = format!("Suggested source · {name}");
                Ok(Update::State)
            }
            "accept-suggestion" => {
                let donor = self.suggestion.ok_or("Suggest a repair source first.")?;
                let capture = self.document.capture_catalog().and_then(|catalog| {
                    catalog
                        .originals
                        .iter()
                        .position(|original| original.embedded == Some(donor))
                });
                self.pin(donor)?;
                self.active_capture = capture;
                Ok(Update::Image)
            }
            _ => Err("Unknown source suggestion action.".into()),
        }
    }

    /// Replay a bounded recorded gesture in reference-canvas pixels.
    /// # Errors
    /// Returns an out-of-bounds path, incompatible tool, or edit error.
    pub fn replay_gesture(&mut self, points: &[[f32; 2]]) -> Result<(), String> {
        self.replay_path(points, 1.0)
    }

    /// Use the same begin, draw and finish operations for a recorded path.
    /// # Errors
    /// Returns an incompatible tool or an invalid stroke path.
    fn replay_path(&mut self, points: &[[f32; 2]], zoom: f32) -> Result<(), String> {
        let Some((&first, rest)) = points.split_first() else {
            return Err("A gesture requires at least one point.".into());
        };
        let count = points.len();
        if count > 2048
            || self.tool == GestureTool::Pan
            || (self.tool == GestureTool::Anchor && count != 1)
            || (self.tool == GestureTool::Lasso && count < 3)
        {
            return Err(
                "Provide one sample, at least three lasso points, or up to 2,048 stroke points."
                    .into(),
            );
        }
        let crop = self.document.crop();
        let x = real(crop.x())?..real(crop.x().saturating_add(crop.width()))?;
        let y = real(crop.y())?..real(crop.y().saturating_add(crop.height()))?;
        if !points
            .iter()
            .all(|point| x.contains(&point[0]) && y.contains(&point[1]))
        {
            return Err("Gesture points must lie inside the editable image.".into());
        }
        self.begin(first, 1.0, zoom)?;
        let (end, path) = rest
            .split_last()
            .map_or((first, &[][..]), |(last, path)| (*last, path));
        let edited = path
            .iter()
            .try_for_each(|&point| self.draw(point, 1.0))
            .and_then(|()| self.finish(end, 1.0));
        if edited.is_err() {
            self.gesture = None;
        }
        edited
    }

    /// Snapshot source, brush, and selection at gesture start.
    ///
    /// # Errors
    /// Rejects invalid zoom, pointer coordinates, pressure, or clone offset.
    fn begin(&mut self, point: [f32; 2], pressure: f32, zoom: f32) -> Result<(), String> {
        if !zoom.is_finite() || zoom <= 0.0 {
            return Err("Retouch zoom must be a positive finite factor.".into());
        }
        self.background = None;
        self.tone_preview = false;
        self.position = point;
        if self.tool == GestureTool::Anchor {
            self.sampled_donor = Some(self.sample_edited_image()?);
            self.anchor = Some(point);
            self.clone_offset = None;
            self.tool = GestureTool::Paint;
            self.view = View::Result;
            self.status = "Sample set. Paint the area to repair.".into();
            return Ok(());
        }
        if self.tool == GestureTool::Pan {
            return Ok(());
        }
        let brush = self.brush;
        let mut settings = self.settings;
        if self.mode != Mode::Tone {
            settings.tone = super::Tone::default();
        }
        let spatial = matches!(self.mode, Mode::Clone | Mode::Heal);
        if spatial && let Some([x, y]) = self.anchor {
            let offset = self.clone_offset.unwrap_or([x - point[0], y - point[1]]);
            settings.set_offset(offset)?;
            self.clone_offset = Some(offset);
        }
        self.gesture = Some(Gesture {
            points: vec![Dab::at(point[0], point[1], pressure)?],
            donor: if self.stack_paint() {
                self.pinned
                    .ok_or("Choose a repair source before painting.")?
            } else if spatial {
                self.sampled_donor.unwrap_or(self.donor)
            } else {
                self.donor
            },
            mode: self.mode,
            tool: self.tool,
            brush,
            selection: self.document.selection().cloned(),
            settings,
        });
        Ok(())
    }

    /// Reuse the visible composite when changing sample points in the same revision.
    ///
    /// # Errors
    /// Returns a rendering or source storage error.
    fn sample_edited_image(&mut self) -> Result<Donor, String> {
        if self.document.repairs().is_empty() {
            return Ok(0);
        }
        let revision = self.document.revision();
        if let Some((sampled, source)) = self.clone_source
            && sampled == revision
        {
            return Ok(source);
        }
        let source = self.document.freeze("Sample from edited image")?;
        self.clone_source = Some((revision, source));
        Ok(source)
    }

    /// Add ordered samples for the active pointer, bounded by the brush path contract.
    ///
    /// # Errors
    /// Rejects nonfinite samples or an excessively long gesture.
    fn draw(&mut self, [x, y]: [f32; 2], pressure: f32) -> Result<(), String> {
        if let Some(gesture) = &mut self.gesture {
            let point = Dab::at(x, y, pressure)?;
            if gesture.points.last() != Some(&point) {
                if gesture.points.len() >= 32_767 {
                    return Err("The stroke contains too many pointer samples.".into());
                }
                gesture.points.push(point);
            }
        }
        Ok(())
    }

    /// Complete or discard the gesture as one update.
    ///
    /// # Errors
    /// Returns invalid placement, source reference, or resource limits.
    fn finish(&mut self, point: [f32; 2], pressure: f32) -> Result<(), String> {
        self.draw(point, pressure)?;
        let Some(gesture) = self.gesture.take() else {
            return Ok(());
        };
        let crop = self.document.crop();
        match gesture.tool {
            GestureTool::Rectangle => {
                let first = gesture
                    .points
                    .first()
                    .ok_or("Missing selection start.")?
                    .point();
                let rect = selection_rect(first, point, crop)?;
                self.select("Rectangle selection", Mask::rectangle(crop, rect)?)?;
            }
            GestureTool::Lasso => {
                let step = gesture.points.len().div_ceil(512).max(1);
                let vertices: Vec<_> = gesture.points.iter().step_by(step).copied().collect();
                self.select("Lasso selection", Mask::polygon(crop, &vertices)?)?;
            }
            GestureTool::Paint => {
                if !apply_brush(&mut self.document, &gesture)? {
                    self.status = "The stroke missed the selected area.".into();
                    return Ok(());
                }
                self.view = View::Result;
                let mode = mode_name(gesture.mode);
                self.status = if self.stack_paint() {
                    let label = self
                        .document
                        .donors()
                        .nth(gesture.donor)
                        .ok_or("The repair source is unavailable.")?;
                    format!("Painted from {label}")
                } else {
                    format!("{mode} applied")
                };
            }
            GestureTool::Anchor | GestureTool::Pan => {}
        }
        Ok(())
    }

    /// Handle controls that do not create a revision by themselves.
    ///
    /// # Errors
    /// Rejects an unsupported tool or malformed numeric setting.
    fn controls(&mut self, input: &Input) -> Result<Update, String> {
        let [value, _, _] = input.numbers;
        let change = input.text.as_str();
        match input.action.as_str() {
            "brush" => {
                self.brush_control(change, value)?;
                Ok(Update::State)
            }
            "tone" => {
                self.tone_control(change, value)?;
                if self.mode == Mode::Tone {
                    self.tone_preview = self.settings.tone != super::Tone::default();
                    self.status = if self.tone_preview {
                        "Previewing tone adjustment"
                    } else {
                        "Adjust tone to preview"
                    }
                    .into();
                    Ok(Update::Image)
                } else {
                    Ok(Update::State)
                }
            }
            "view" => {
                self.compare(change, value)?;
                Ok(Update::Image)
            }
            "tool" => {
                self.tool = match change {
                    "paint" => GestureTool::Paint,
                    "rectangle" => GestureTool::Rectangle,
                    "lasso" => GestureTool::Lasso,
                    "anchor" => GestureTool::Anchor,
                    _ => return Err("Unknown selection tool.".into()),
                };
                self.status = format!("Tool · {change}");
                Ok(Update::State)
            }
            "mode" => {
                self.mode =
                    serde_json::from_value(json!(change)).map_err(|error| error.to_string())?;
                self.tool = GestureTool::Paint;
                if self.stack_paint() {
                    self.stack_mode = self.mode;
                }
                self.status = format!("Brush · {}", mode_name(self.mode));
                Ok(Update::State)
            }
            _ => Err("Unknown retouch control.".into()),
        }
    }

    /// Adjust the next stroke using the same units on each host.
    ///
    /// # Errors
    /// Rejects unknown controls or invalid numeric values.
    fn brush_control(&mut self, control: &str, value: f32) -> Result<(), String> {
        match control {
            "size" => self.brush.diameter = number(value, 1, Brush::MAX_DIAMETER)?,
            "size-step" => {
                let diameter =
                    f32::from(self.brush.diameter) * if value > 0.0 { 1.25 } else { 0.8 };
                self.brush.diameter = number(diameter, 1, Brush::MAX_DIAMETER)?;
            }
            "hardness" => self.brush.hardness = fraction(value)?,
            "opacity" => self.brush.opacity = fraction(value)?,
            "flow" => self.brush.flow = fraction(value)?,
            "spacing" => self.brush.spacing = fraction(value)?.max(1),
            "pressure" => self.brush.pressure_size = value > 0.0,
            "radius" => self.settings.radius = number(value, 1, Settings::MAX_RADIUS)?,
            "tolerance" => self.settings.tolerance = fraction(value)?,
            _ => return Err("Unknown brush parameter.".into()),
        }
        Ok(())
    }

    /// Set a mask adjustment while retaining the operation's original values until applied.
    ///
    /// # Errors
    /// Rejects invalid tone controls or offsets.
    fn tone_control(&mut self, control: &str, value: f32) -> Result<(), String> {
        let range = if control == "exposure" {
            1200.0
        } else {
            1000.0
        };
        let amount = value
            .round()
            .clamp(-range, range)
            .to_i16()
            .ok_or("Invalid tone value.")?;
        match control {
            "exposure" => self.settings.tone.exposure = amount,
            "contrast" => self.settings.tone.contrast = amount,
            "highlights" => self.settings.tone.highlights = amount,
            "shadows" => self.settings.tone.shadows = amount,
            "warmth" => self.settings.tone.warmth = amount,
            "tint" => self.settings.tone.tint = amount,
            "saturation" => self.settings.tone.saturation = amount,
            "reset" => self.settings = Settings::default(),
            _ => return Err("Unknown tone or alignment control.".into()),
        }
        Ok(())
    }

    /// Choose a diagnostic or temporarily peek without touching image revisions.
    ///
    /// # Errors
    /// Returns an unavailable source, unknown view, or malformed input.
    fn compare(&mut self, view: &str, value: f32) -> Result<(), String> {
        self.view = match view {
            "edited" => View::Result,
            "before" => View::Original,
            "changes" => View::Difference(0),
            "donor" => View::Donor(self.donor),
            "wipe" => {
                let crop = self.document.crop();
                let fraction = mask::alpha(fraction(value)?);
                let x = (real(crop.width())? * fraction)
                    .to_usize()
                    .ok_or("Invalid wipe.")?;
                View::Wipe(self.donor, crop.x().saturating_add(x))
            }
            "difference" => View::Aligned {
                donor: self.donor,
                settings: self.settings,
                difference: true,
            },
            "aligned" => View::Aligned {
                donor: self.donor,
                settings: self.settings,
                difference: false,
            },
            "depth" if self.document.depth.is_some() => View::AutomaticDepth,
            "depth" => return Err("No automatic depth estimate is available.".into()),
            "coverage" => View::Coverage(self.donor),
            "sharpness" => View::Sharpness(self.donor),
            "peek-before" | "peek-donor" => {
                if self.before_peek.is_none() {
                    self.before_peek = Some(self.view);
                }
                if view == "peek-before" {
                    View::Original
                } else {
                    View::Donor(self.donor)
                }
            }
            "peek-end" => self.before_peek.take().unwrap_or(self.view),
            "gain" => {
                self.display_exposure = value
                    .round()
                    .clamp(-400.0, 400.0)
                    .to_i16()
                    .ok_or("Invalid display exposure.")?;
                self.view
            }
            _ => return Err("Unknown retouch view.".into()),
        };
        Ok(())
    }

    /// Apply an undoable command or navigate the published history.
    ///
    /// # Errors
    /// Returns an unavailable action, invalid geometry, or history error.
    fn edits(&mut self, input: &Input) -> Result<(), String> {
        self.view = View::Result;
        self.background = None;
        if input.action == "history" {
            self.gesture = None;
            self.selection_preview = None;
            self.tone_preview = false;
            return self.history_action(&input.text, input.numbers[0]);
        }
        self.mask_action(&input.text, input.numbers[0])
    }

    /// Name or navigate the edit graph and report the action that actually ran.
    ///
    /// # Errors
    /// Rejects nonexistent versions or invalid version names.
    fn history_action(&mut self, action: &str, value: f32) -> Result<(), String> {
        if let Some(name) = action.strip_prefix("keep:") {
            self.document.keep(name)?;
            self.status = format!("Named version · {name}");
            return Ok(());
        }
        self.status = match action {
            "undo" => {
                let action = self.document.undo_action().map(str::to_owned);
                let _changed = self.document.undo();
                action.map_or_else(|| "Nothing to undo".into(), |name| format!("Undid {name}"))
            }
            "redo" => {
                let action = self.document.redo_action().map(str::to_owned);
                let _changed = self.document.redo();
                action.map_or_else(|| "Nothing to redo".into(), |name| format!("Redid {name}"))
            }
            "restore" => {
                self.document.select_revision(0)?;
                "Original stack".into()
            }
            "revision" => {
                self.document.select_revision(ordinal(value)?)?;
                "Opened version".into()
            }
            _ => return Err("Unknown history operation.".into()),
        };
        self.alignment_original = None;
        if let Some(donor) = self.pinned {
            self.settings.offset = self.document.source_alignment(donor);
        }
        Ok(())
    }

    /// Manipulate the pinned sampling transform from the on-canvas overlay.
    ///
    /// # Errors
    /// Returns an unavailable source, invalid input, or unsupported action.
    fn align_drag(&mut self, action: &str, delta: [f32; 2]) -> Result<(), String> {
        let donor = self.pinned.ok_or("Choose a repair source to align.")?;
        match action {
            "start-preview" => {
                self.alignment_original = Some(self.settings.offset);
                self.status = "Drag the source or use the arrow keys to align it.".into();
            }
            "begin" => self.alignment_start = self.settings.offset,
            "move" | "nudge" => {
                let origin = if action == "move" {
                    self.alignment_start
                } else {
                    self.settings.offset
                };
                let [x, y] = origin.map(|value| value.to_f32().unwrap_or_default() / 256.0);
                // The sampling shift has the opposite sign to the visible image displacement.
                self.settings.set_offset([x - delta[0], y - delta[1]])?;
            }
            "apply" => {
                self.document.align_source(donor, self.settings.offset)?;
                self.alignment_original = None;
                self.status = "Repair source aligned".into();
            }
            _ => return Err("Unknown source alignment action.".into()),
        }
        Ok(())
    }

    /// Change the active selection or commit the previewed adjustment.
    ///
    /// # Errors
    /// Rejects invalid selection geometry or unavailable repair pixels.
    fn mask_action(&mut self, action: &str, value: f32) -> Result<(), String> {
        let crop = self.document.crop();
        match action {
            "all" => self.select("Select all", Mask::full(crop))?,
            "clear" => {
                self.document.set_selection("Clear selection", None)?;
                self.status = "Selection cleared".into();
            }
            "overlay" => self.selection_visible = !self.selection_visible,
            "cancel-refine" => self.selection_preview = None,
            "preview-feather" => {
                let selection = self
                    .document
                    .selection()
                    .ok_or("Select a region to refine.")?;
                self.selection_preview =
                    Some(selection.refine(number(value, 0, 64)?, Refinement::Feather)?);
            }
            "invert" => {
                let mut mask = self
                    .document
                    .selection()
                    .map_or_else(|| Mask::empty(crop), |mask| Mask::clone(mask));
                mask.invert();
                self.select("Invert selection", mask)?;
            }
            "feather" | "grow" | "contract" => {
                let (method, name) = match action {
                    "feather" => (Refinement::Feather, "Feather selection"),
                    "grow" => (Refinement::Grow, "Grow selection"),
                    _ => (Refinement::Contract, "Shrink selection"),
                };
                let mask = self
                    .document
                    .selection()
                    .ok_or("Select a region to refine.")?
                    .refine(number(value, 0, 64)?, method)?;
                self.select(name, mask)?;
            }
            "fill" => {
                let mask = self
                    .document
                    .selection()
                    .map_or_else(|| Mask::full(crop), |mask| Mask::clone(mask));
                self.document.apply(
                    mode_name(self.mode),
                    self.pinned.unwrap_or(self.donor),
                    self.mode,
                    self.settings,
                    mask,
                )?;
            }
            "tone" => {
                if self.tone_preview {
                    let selection = self.document.selection().cloned();
                    apply_tone(&mut self.document, selection.as_deref(), self.settings)?;
                    self.tone_preview = false;
                    self.settings.tone = super::Tone::default();
                    self.status = "Tone adjustment applied".into();
                }
            }
            _ => return Err("Unknown mask operation.".into()),
        }
        Ok(())
    }

    /// Resolve a measured donor, residual alignment, or background selection.
    ///
    /// # Errors
    /// Returns unavailable donors, invalid samples, or failed rendering.
    fn assist(&mut self, input: &Input) -> Result<(), String> {
        let [x, y, value] = input.numbers;
        match input.text.as_str() {
            "pick" | "pick-here" => {
                if input.text == "pick" {
                    self.position = [x, y];
                }
                let available: Vec<_> = (1..self.document.donors().len()).collect();
                let candidates = self.document.rank(self.position, &available, value > 0.0)?;
                let candidate = candidates
                    .first()
                    .ok_or("Load a registered donor to rank first.")?;
                self.choose(candidate.donor)?;
                self.status = format!(
                    "Estimated donor · {:.0}% local coverage",
                    candidate.coverage * 100.0
                );
            }
            "align" => {
                let point = if let Some(area) = self
                    .document
                    .selection()
                    .map(Arc::as_ref)
                    .and_then(Mask::active_bounds)
                {
                    [
                        real(area.x().saturating_add(area.width() / 2))?,
                        real(area.y().saturating_add(area.height() / 2))?,
                    ]
                } else {
                    self.position
                };
                if let Some(shift) = self
                    .document
                    .align_patch(self.pinned.unwrap_or(self.donor), point)?
                {
                    self.settings.set_offset(shift)?;
                    if self.pinned.is_none() {
                        self.compare("difference", 0.0)?;
                    }
                    self.status = format!("Estimated offset · {:.2}, {:.2} px", shift[0], shift[1]);
                } else {
                    self.status =
                        "Alignment uncertain. Choose a textured point or drag the source.".into();
                }
            }
            "protect" => {
                let rgb = self
                    .document
                    .donor_sample(0, self.position)?
                    .ok_or("Pick a point on the stack.")?;
                self.settings.anchor_color = Some(rgb.map(mask::coverage));
            }
            "pattern" => {
                let region = self
                    .document
                    .selection()
                    .map(Arc::as_ref)
                    .and_then(Mask::active_bounds)
                    .ok_or("Select the patch to repeat first.")?;
                self.settings.repeat = Some(super::rect_values(region));
                self.mode = Mode::Clone;
                self.status = "Sampled patch set. Paint with Clone to repeat it.".into();
            }
            "freeze" => {
                let id = self.document.freeze("Composite sample")?;
                self.choose(id)?;
            }
            "background" => {
                let selection = self
                    .document
                    .selection()
                    .cloned()
                    .unwrap_or_else(|| Arc::new(Mask::full(self.document.crop())));
                let suggested = self.document.background(self.donor, &selection)?;
                self.select("Select background", suggested)?;
                self.status = "Background mask suggested. Refine or fill the selection.".into();
            }
            "exclude" => {
                let selection = self
                    .document
                    .selection()
                    .ok_or("Select a region to exclude.")?;
                let _old = self
                    .exclusions
                    .insert(self.pinned.unwrap_or(self.donor), Arc::clone(selection));
                self.status = "Donor excluded from the selected region in the next restack.".into();
            }
            "include" => {
                let _previous = self.exclusions.remove(&self.pinned.unwrap_or(self.donor));
                self.status = "Source is eligible in the next restack.".into();
            }
            _ => return Err("Unknown assisted repair.".into()),
        }
        Ok(())
    }
}

/// Apply the preview's exact pixels and coverage.
///
/// # Errors
/// Returns an invalid mask, source or history limit.
fn apply_background(document: &mut Document, preview: &BackgroundPreview) -> Result<(), String> {
    document.apply(
        "Smooth background",
        preview.source,
        Mode::Seamless,
        Settings::default(),
        preview.mask.clone(),
    )
}

/// Rasterize the same canonical stroke parameters for live preview and commit.
///
/// # Errors
/// Returns invalid gesture geometry or inconsistent source or mask data.
fn apply_brush(document: &mut Document, gesture: &Gesture) -> Result<bool, String> {
    let mut mask = gesture.brush.rasterize(document.crop(), &gesture.points)?;
    if let Some(selection) = &gesture.selection {
        mask.clip_brush(selection)?;
    }
    if mask.active_bounds().is_none() {
        return Ok(false);
    }
    let action = match gesture.mode {
        Mode::Clone => "Clone stroke",
        Mode::Heal => "Healing stroke",
        Mode::Restore => "Restore stroke",
        Mode::Tone => "Tone stroke",
        _ => "Stack brush stroke",
    };
    document.apply(action, gesture.donor, gesture.mode, gesture.settings, mask)?;
    Ok(true)
}

/// Use the same selected area and settings for live and committed tone adjustments.
/// # Errors
/// Returns an invalid mask or history limit.
fn apply_tone(
    document: &mut Document,
    selection: Option<&Mask>,
    settings: Settings,
) -> Result<(), String> {
    let mask = selection
        .cloned()
        .unwrap_or_else(|| Mask::full(document.crop()));
    document.apply("Tone", 0, Mode::Tone, settings, mask)
}

/// Tint a selected area on the exact same grid as the preview.
///
/// # Errors
/// Returns an invalid display size or coordinate.
fn tint_selection(
    raster: &mut Raster,
    bounds: Bounds,
    viewport: [u32; 2],
    mask: &Mask,
) -> Result<(), String> {
    let [columns, rows] = viewport.map(|axis| usize::try_from(axis).unwrap_or(1).clamp(1, 8192));
    let step = bounds
        .width()
        .div_ceil(columns)
        .max(bounds.height().div_ceil(rows))
        .max(1);
    let [width, _] = raster.size;
    for (y, row) in raster.pixels.chunks_exact_mut(width).enumerate() {
        for (x, pixel) in row.iter_mut().enumerate() {
            let x = bounds.x().saturating_add(x.saturating_mul(step));
            let y = bounds.y().saturating_add(y.saturating_mul(step));
            let opacity = mask::alpha(mask.at(x, y)) * 0.35;
            for (channel, tint) in pixel.iter_mut().zip([27.0, 207.0, 196.0]) {
                let current = f32::from(*channel);
                *channel = (tint - current)
                    .mul_add(opacity, current)
                    .round()
                    .to_u8()
                    .ok_or("Invalid mask overlay color.")?;
            }
        }
    }
    Ok(())
}

/// A reference point for the center of the opening image.
///
/// # Errors
/// Rejects coordinates beyond registration limits.
fn real(value: usize) -> Result<f32, String> {
    super::real(value)
}

/// Convert a finite UI ordinal to a source or version index.
///
/// # Errors
/// Rejects an unrepresentable index.
fn ordinal(value: f32) -> Result<usize, String> {
    value
        .to_usize()
        .ok_or_else(|| "Invalid retouch index.".into())
}

/// Convert a bounded numeric setting.
///
/// # Errors
/// Rejects nonfinite numeric controls.
fn number(value: f32, min: u16, max: u16) -> Result<u16, String> {
    value
        .round()
        .clamp(f32::from(min), f32::from(max))
        .to_u16()
        .ok_or_else(|| "Invalid control value.".into())
}

/// Validate a UI percentage and convert it to mask units.
///
/// # Errors
/// Rejects a nonfinite percentage.
fn fraction(value: f32) -> Result<u16, String> {
    if value.is_finite() {
        Ok(mask::coverage(value / 100.0))
    } else {
        Err("Invalid percentage.".into())
    }
}

/// Recover the transform between canvases using the exact bytes of a shared original.
/// # Errors
/// Returns an unverified source or a singular or unrepresentable transform.
fn alternate_placement(
    mut common: impl Iterator<Item = ([u8; 32], crate::registration::Transform)>,
    alternate: &crate::job::StackResult,
) -> Result<crate::registration::Transform, String> {
    let identities = &alternate
        .provenance()
        .ok_or("The source stack has no verified originals.")?
        .sources;
    let (base, donor) = common
        .find_map(|(fingerprint, map)| {
            let index = identities
                .iter()
                .position(|digest| *digest == fingerprint)?;
            Some((map, alternate.source_mapping(index)?))
        })
        .ok_or("Choose a stack that shares a verified original with this image.")?;
    if base == donor {
        Ok(crate::registration::Transform::IDENTITY)
    } else {
        donor.inverse()?.compose(base)
    }
}

/// Convert two pointer corners into a clipped, inclusive selection.
/// # Errors
/// Rejects a clipped selection with zero area.
fn selection_rect(a: [f32; 2], b: [f32; 2], crop: Bounds) -> Result<Bounds, String> {
    let x = super::domain(a[0].min(b[0]), a[0].max(b[0]), crop.x(), crop.width())?;
    let y = super::domain(a[1].min(b[1]), a[1].max(b[1]), crop.y(), crop.height())?;
    Bounds::new(x.start, y.start, x.len(), y.len())
}

/// Use the same tool names in status and command labels.
const fn mode_name(mode: Mode) -> &'static str {
    match mode {
        Mode::Pixels => "Pixels",
        Mode::Lighten => "Lighten",
        Mode::Darken => "Darken",
        Mode::Detail => "Detail",
        Mode::Seamless => "Seamless",
        Mode::Clone => "Clone",
        Mode::Heal => "Heal",
        Mode::Luminance => "Luminance",
        Mode::Color => "Color",
        Mode::Tone => "Tone",
        Mode::Restore => "Restore",
    }
}
