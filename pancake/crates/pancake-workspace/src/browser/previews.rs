//! Worker-owned decoding with bounded Slint display rasters.

use std::collections::VecDeque;

use js_sys::Function;
use serde::Deserialize;
use serde_json::json;
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

use super::send;
use crate::presentation::{Geometry, UiResult, photo};

/// A place a worker-decoded original can be shown.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Target {
    /// Current source selected in the viewer.
    Selected,
    /// Temporary thumbnail hover.
    Hover,
    /// First original under a computed result's split.
    Compare,
    /// The actual original behind the current cursor, keyed by its file handle.
    Inspect(u32),
}

impl Target {
    /// Coalesce repeated demands independently of other viewer modes.
    const fn queue(self) -> &'static str {
        match self {
            Self::Hover => "hover",
            Self::Selected | Self::Compare => "source",
            Self::Inspect(_) => "inspect",
        }
    }
}

/// Sampled renderer pixels with independent original dimensions.
#[derive(Clone, Debug)]
pub(super) struct Picture {
    /// Image assigned to Slint's renderer.
    pub(super) image: Image,
    /// Width of the original frame.
    pub(super) width: u32,
    /// Height of the original frame.
    pub(super) height: u32,
}

/// Worker transport format shared by originals, thumbnails and stacked previews.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Sample {
    /// Geometry of the original before display sampling.
    pub(super) geometry: Geometry,
    /// Physical pixel width of the transferred raster.
    preview_width: u32,
    /// Physical pixel height of the transferred raster.
    preview_height: u32,
}

impl Picture {
    /// Use the worker's completed display samples immediately.
    /// # Errors
    /// Returns an invalid display raster.
    pub(super) fn decode(bytes: &[u8], sample: Sample) -> UiResult<Self> {
        Ok(Self {
            image: rgba(bytes, sample.preview_width, sample.preview_height)?,
            width: sample.geometry.width,
            height: sample.geometry.height,
        })
    }

    /// Keep only a raster that covers the physical canvas.
    pub(super) fn covers(&self, view: [u32; 2]) -> bool {
        let size = self.image.size();
        let [width, height] = view;
        pancake_ui::covers_viewport(
            size.width,
            size.height,
            self.width,
            self.height,
            width,
            height,
        )
    }

    /// Convert to the shared Slint source model.
    pub(super) fn into_value(self, index: i32) -> slint_interpreter::Value {
        photo(self.image, self.width, self.height, index, false)
    }

    /// Count display pixels for cache admission.
    fn area(&self) -> u64 {
        let size = self.image.size();
        u64::from(size.width).saturating_mul(u64::from(size.height))
    }
}

/// Copy transferred RGBA samples directly into the shared renderer's pixel format.
/// # Errors
/// Returns a length that does not match the reported image dimensions.
pub(super) fn rgba(bytes: &[u8], width: u32, height: u32) -> UiResult<Image> {
    let len = usize::try_from(width)?
        .checked_mul(usize::try_from(height)?)
        .and_then(|pixels| pixels.checked_mul(4));
    if len != Some(bytes.len()) || width == 0 || height == 0 {
        return Err("The browser preview raster does not match its dimensions.".into());
    }
    Ok(Image::from_rgba8(
        SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(bytes, width, height),
    ))
}

/// Worker request identity, original, and whoever currently needs its pixels.
#[derive(Clone, Debug)]
struct Requested {
    /// Unique token returned by the decoder.
    id: u32,
    /// File handle key held by the host.
    file: u32,
    /// Deliver visible work to this view. A warm decode only fills the cache.
    target: Option<Target>,
    /// Physical viewport requested for the raster.
    view: [u32; 2],
}

/// Bounded selection, hover, comparison, and neighboring requests.
#[derive(Debug, Default)]
pub(super) struct Previews {
    /// Stable keys prevent stale selections from changing the canvas.
    next: u32,
    /// At most one demand per worker queue and two prewarmed neighbors.
    waiting: Vec<Requested>,
    /// Small, recently used Slint rasters shared between source and compare.
    recent: VecDeque<(u32, Picture)>,
}

impl Previews {
    /// Request an original for a particular view, reusing a suitable decoded raster.
    /// # Errors
    /// Returns a browser dispatch failure or exhausted request identity.
    pub(super) fn request(
        &mut self,
        host: &Function,
        target: Target,
        file: u32,
        view: [u32; 2],
    ) -> UiResult<Option<Picture>> {
        if let Some(index) = self
            .recent
            .iter()
            .position(|(id, picture)| *id == file && picture.covers(view))
            && let Some(entry) = self.recent.remove(index)
        {
            let picture = entry.1.clone();
            self.recent.push_back(entry);
            self.drop_target(host, target)?;
            return Ok(Some(picture));
        }
        if self.waiting.iter().any(|pending| {
            pending.target == Some(target) && pending.file == file && pending.view == view
        }) {
            return Ok(None);
        }
        self.waiting.retain(|pending| {
            pending
                .target
                .is_none_or(|active| active.queue() != target.queue())
        });
        let request = self.insert(file, Some(target), view)?;
        send(
            host,
            &json!({ "type": "preview", "target": target.queue(), "id": request, "file": file, "viewport": view }),
        )?;
        Ok(None)
    }

    /// Cancel the queued demand for a view without touching any other view.
    /// # Errors
    /// Returns a browser dispatch failure.
    pub(super) fn drop_target(&mut self, host: &Function, target: Target) -> UiResult {
        self.waiting.retain(|pending| {
            pending
                .target
                .is_none_or(|active| active.queue() != target.queue())
        });
        send(
            host,
            &json!({ "type": "drop-preview", "target": target.queue() }),
        )
    }

    /// Keep at most the two adjacent originals queued behind interactive work.
    /// # Errors
    /// Returns a dispatch failure or exhausted request identity.
    pub(super) fn warm(
        &mut self,
        host: &Function,
        neighbors: impl IntoIterator<Item = u32>,
        view: [u32; 2],
    ) -> UiResult {
        self.waiting.retain(|pending| pending.target.is_some());
        let mut requests = Vec::new();
        for file in neighbors {
            if !self
                .recent
                .iter()
                .any(|(id, picture)| *id == file && picture.covers(view))
            {
                let id = self.insert(file, None, view)?;
                requests
                    .push(json!({ "type": "preview", "id": id, "file": file, "viewport": view }));
            }
        }
        send(
            host,
            &json!({ "type": "warm-previews", "requests": requests }),
        )
    }

    /// Invalidate visual requests when ordinals or the workspace change.
    pub(super) fn clear(&mut self) {
        self.waiting.clear();
        self.recent.clear();
    }

    /// Retain the matching raster and return its current consumer, if any.
    pub(super) fn received(&mut self, request: u32, picture: Picture) -> Option<Target> {
        let index = self.waiting.iter().position(|entry| entry.id == request)?;
        let entry = self.waiting.remove(index);
        if picture.area() <= 16 * 1024 * 1024 {
            self.recent.retain(|(id, _)| *id != entry.file);
            self.recent.push_back((entry.file, picture));
            while self.recent.len() > 4
                || self
                    .recent
                    .iter()
                    .map(|(_, picture)| picture.area())
                    .sum::<u64>()
                    > 16 * 1024 * 1024
            {
                let _evicted = self.recent.pop_front();
            }
        }
        entry.target
    }

    /// Consume a failure only if this request still belongs to a view.
    pub(super) fn failed(&mut self, request: u32) -> Option<Target> {
        let index = self.waiting.iter().position(|entry| entry.id == request)?;
        self.waiting.remove(index).target
    }

    /// Record an ID before dispatch so late messages can be identified.
    /// # Errors
    /// Returns exhaustion of preview request identities.
    fn insert(&mut self, file: u32, target: Option<Target>, view: [u32; 2]) -> UiResult<u32> {
        self.next = self
            .next
            .checked_add(1)
            .ok_or("Too many preview requests in this workspace.")?;
        self.waiting.push(Requested {
            id: self.next,
            file,
            target,
            view,
        });
        Ok(self.next)
    }
}
