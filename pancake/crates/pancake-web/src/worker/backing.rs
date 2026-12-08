//! Synchronous bounded storage callbacks owned by a dedicated Web Worker.

use std::io::{self, Read, Write};

use js_sys::{Function, Uint8Array};
use wasm_bindgen::{JsCast as _, JsValue};

/// Browser callback that takes ownership of a complete bounded write.
pub(super) struct Sink(pub(super) Function);

impl Write for Sink {
    /// Copy the borrowed Wasm slice into a short-lived JavaScript block.
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let _written = self
            .0
            .call1(&JsValue::NULL, &Uint8Array::from(bytes))
            .map_err(|error| storage_error(&error))?;
        Ok(bytes.len())
    }

    /// The owning browser operation commits the backing only after all writes succeed.
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Browser callback that returns at most the requested byte length.
pub(super) struct Source(pub(super) Function);

impl Read for Source {
    /// Fill an existing Rust buffer without allocating a duplicate raster.
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let requested = u32::try_from(bytes.len()).map_err(io::Error::other)?;
        let block = self
            .0
            .call1(&JsValue::NULL, &JsValue::from(requested))
            .map_err(|error| storage_error(&error))?
            .dyn_into::<Uint8Array>()
            .map_err(|error| storage_error(&error))?;
        let size = usize::try_from(block.length()).map_err(io::Error::other)?;
        let target = bytes
            .get_mut(..size)
            .ok_or_else(|| io::Error::other("Result backing returned too many bytes."))?;
        block.copy_to(target);
        Ok(size)
    }
}

/// Retain the platform's storage diagnostic for the workspace.
fn storage_error(error: &JsValue) -> io::Error {
    let message = error.as_string().or_else(|| {
        js_sys::Reflect::get(error, &JsValue::from_str("message"))
            .ok()?
            .as_string()
    });
    io::Error::other(message.unwrap_or_else(|| "Result backing storage is unavailable.".into()))
}
