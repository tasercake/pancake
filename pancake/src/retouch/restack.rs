//! Register subset fusion and per-frame exclusions with the existing job kernels.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::config::JobSettings;
use crate::image_io::RgbImage;
use crate::job::stream::fuse_registered;
use crate::registration::Coverage;
use crate::runtime::SelectedRuntime;

use super::{Document, Donor, Editor, Mask, Mode, Settings, View, axes, real};

/// Bound costly passes when exclusion masks create many overlapping combinations.
const MAX_GROUPS: usize = 32;

/// A generated donor and the transferable support in the retained canvas.
#[derive(Debug)]
pub struct Variant {
    /// Fully rendered aligned donor in automatic stack coordinates.
    pub image: RgbImage,
    /// Pixels with remaining registered source coverage and selected alpha.
    pub mask: Mask,
    /// Selected pixels for which all candidates were missing or excluded.
    pub unresolved: usize,
}

impl Document {
    /// Reuse the selected fusion method with registered frames and local exclusions.
    ///
    /// # Errors
    /// Rejects duplicate or unavailable sources, incompatible masks, excessive
    /// eligibility combinations, cancelled work, and fusion or memory failures.
    #[expect(
        clippy::future_not_send,
        reason = "Only the owning Retouch worker drives its device and file callbacks"
    )]
    pub async fn restack(
        &self,
        runtime: &SelectedRuntime,
        settings: &JobSettings,
        donors: &[Donor],
        selection: &Mask,
        exclusions: &BTreeMap<Donor, Arc<Mask>>,
        mut checkpoint: impl FnMut(usize, usize) -> Result<(), String>,
    ) -> Result<Variant, String> {
        settings.validate()?;
        selection.validate(self.crop)?;
        validate_donors(self, donors, exclusions)?;
        let Some(bounds) = selection.active_bounds() else {
            return Err("Choose an area to restack.".into());
        };
        let mut groups: BTreeMap<Vec<Donor>, Mask> = BTreeMap::new();
        let mut valid = Mask::empty(self.crop);
        let mut unresolved = 0_usize;
        let (xs, ys) = axes(bounds);
        let mut eligible = Vec::with_capacity(donors.len());
        for y in ys {
            checkpoint(0, donors.len())?;
            for x in xs.clone() {
                let alpha = selection.at(x, y);
                if alpha == 0 {
                    continue;
                }
                let point = [real(x)?, real(y)?];
                eligible.clear();
                for &donor in donors {
                    if exclusions.get(&donor).is_some_and(|mask| mask.at(x, y) > 0) {
                        continue;
                    }
                    if self.donor_sample(donor, point)?.is_some() {
                        eligible.push(donor);
                    }
                }
                if eligible.is_empty() {
                    unresolved = unresolved.saturating_add(1);
                    continue;
                }
                if groups.len() >= MAX_GROUPS && !groups.contains_key(&eligible) {
                    return Err("This area has too many overlapping exclusion groups. Select a smaller region.".into());
                }
                let group = groups
                    .entry(eligible.clone())
                    .or_insert_with(|| Mask::empty(self.crop));
                group.set(x, y, super::OPAQUE)?;
                valid.set(x, y, alpha)?;
            }
        }
        self.finish_variant(runtime, settings, groups, valid, unresolved, checkpoint)
            .await
    }

    /// Fuse each eligible sequence with full retained context.
    ///
    /// # Errors
    /// Returns cancellation, output shape, or fusion errors.
    #[expect(
        clippy::future_not_send,
        reason = "The normalized frame iterator belongs to the variant worker"
    )]
    async fn finish_variant(
        &self,
        runtime: &SelectedRuntime,
        settings: &JobSettings,
        groups: BTreeMap<Vec<Donor>, Mask>,
        mask: Mask,
        unresolved: usize,
        mut checkpoint: impl FnMut(usize, usize) -> Result<(), String>,
    ) -> Result<Variant, String> {
        let base = self.base()?;
        let mut output = base.samples().to_vec();
        let total = groups.len();
        for (index, (group, support)) in groups.into_iter().enumerate() {
            checkpoint(index, total)?;
            let sequence = group.len();
            let mut images = group.into_iter().map(|id| {
                checkpoint(index, total)?;
                let frame = self.render_region(self.crop, View::Donor(id))?;
                let source = self.asset(id)?;
                let coverage = Coverage::union(self.crop, [(source.map, source.data.size())])?;
                Ok((frame.image, coverage))
            });
            let (first, coverage) = images
                .next()
                .ok_or("The selected area has no visible donors.")??;
            let pixels = if sequence == 1 {
                first.into_samples()
            } else {
                fuse_registered(
                    runtime.device(),
                    settings,
                    (&first, &coverage),
                    images,
                    sequence,
                    2 * 1024 * 1024 * 1024,
                )
                .await?
            };
            for ((row, edited), original) in axes(self.crop)
                .1
                .zip(pixels.as_chunks::<3>().0.chunks_exact(self.crop.width()))
                .zip(
                    output
                        .as_chunks_mut::<3>()
                        .0
                        .chunks_exact_mut(self.crop.width()),
                )
            {
                for ((column, from), to) in axes(self.crop).0.zip(edited).zip(original) {
                    if support.at(column, row) != 0 {
                        *to = *from;
                    }
                }
            }
        }
        let mut image = RgbImage::new(base.width(), base.height(), output)?;
        image.set_icc_profile(base.icc_profile().map(<[u8]>::to_vec));
        Ok(Variant {
            image,
            mask,
            unresolved,
        })
    }
}

/// Validate identifiers and placement before stitching output.
///
/// # Errors
/// Rejects duplicates, unavailable frames, or invalid exclusion masks.
fn validate_donors(
    document: &Document,
    donors: &[Donor],
    exclusions: &BTreeMap<Donor, Arc<Mask>>,
) -> Result<(), String> {
    let distinct: BTreeSet<_> = donors.iter().copied().collect();
    if donors.is_empty() || distinct.len() != donors.len() || distinct.contains(&0) {
        return Err("Choose one or more distinct registered original frames.".into());
    }
    for &donor in donors {
        let _source = document.asset(donor)?;
        if let Some(mask) = exclusions.get(&donor) {
            mask.validate(document.crop)?;
        }
    }
    Ok(())
}

impl Editor {
    /// Create a donor in the current result's reference space and optionally apply it.
    ///
    /// # Errors
    /// Returns a cancelled, invalid, or over-budget fusion or history operation.
    #[expect(
        clippy::future_not_send,
        reason = "Only the owning Retouch worker drives its device and file callbacks"
    )]
    pub async fn restack(
        &mut self,
        runtime: &SelectedRuntime,
        settings: &JobSettings,
        donors: &[Donor],
        apply: bool,
        checkpoint: impl FnMut(usize, usize) -> Result<(), String>,
    ) -> Result<usize, String> {
        let selection = self
            .document
            .selection()
            .cloned()
            .unwrap_or_else(|| Arc::new(Mask::full(self.document.crop())));
        let output = self
            .document
            .restack(
                runtime,
                settings,
                donors,
                &selection,
                &self.exclusions,
                checkpoint,
            )
            .await?;
        let base = self.document.asset(0)?;
        let method_label = format!("{:?} · {} frames", settings.method, donors.len());
        let name = if apply { "Rebuilt area" } else { &method_label };
        let id = self.admit_source(name, Arc::new(output.image), base.map, base.encoding)?;
        if apply {
            self.document
                .apply(name, id, Mode::Pixels, Settings::default(), output.mask)?;
            self.show_area_repair();
        } else {
            self.pin(id)?;
        }
        self.status = if output.unresolved == 0 {
            name.to_owned()
        } else {
            format!("{name} · {} pixels need manual repair", output.unresolved)
        };
        Ok(id)
    }
}

impl Editor {
    /// Run variant fusion on the desktop compute owner.
    ///
    /// # Errors
    /// Returns invalid source geometry, rendering, or resource errors.
    #[cfg(not(target_family = "wasm"))]
    pub fn restack_native(
        &mut self,
        runtime: &SelectedRuntime,
        settings: &JobSettings,
        donors: &[Donor],
        apply: bool,
        checkpoint: impl FnMut(usize, usize) -> Result<(), String>,
    ) -> Result<usize, String> {
        cubecl::future::block_on(self.restack(runtime, settings, donors, apply, checkpoint))
    }
}
