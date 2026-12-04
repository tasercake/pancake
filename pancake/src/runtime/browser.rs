//! Asynchronous qualification of the current worker's WebGPU adapter.

use std::sync::Arc;

use cubecl::Device;
use cubecl::device::{WgpuBackend, WgpuDevice};
use cubecl::wgpu::{RuntimeOptions, WebGpu, try_init_setup_async};

use super::{Backend, PROBE_BUDGET_BYTES, SelectedRuntime};
use crate::row_variance_u16_async;

/// Acquire the browser device and qualify it with a production kernel.
///
/// Call once per browser worker, then reuse the result for successive jobs.
///
/// # Errors
/// Returns a missing adapter, configuration, or kernel failure.
pub async fn prepare_browser_runtime() -> Result<SelectedRuntime, String> {
    let selector = WgpuDevice::default().on(WgpuBackend::WebGpu);
    let options = RuntimeOptions::try_default().map_err(|error| error.to_string())?;
    let setup = try_init_setup_async::<WebGpu>(&selector, options)
        .await
        .map_err(|error| format!("WebGPU is unavailable: {error}"))?;
    let device = Device::Wgpu(selector);
    let variance = row_variance_u16_async(&device, 2, 1, &[1, 9], PROBE_BUDGET_BYTES).await?;
    if variance.as_slice() != [16.0_f32] {
        return Err("WebGPU produced an incorrect qualification result".to_owned());
    }
    let client = device.client();
    let properties = client.properties();
    Ok(SelectedRuntime {
        device,
        backend: Backend::Gpu,
        runtime_name: "webgpu",
        device_name: properties.identity.name.clone(),
        fingerprint: properties.identity.fingerprint.clone(),
        device_pci_address: None,
        max_allocation_bytes: properties.memory.max_page_size,
        memory_capacity_bytes: properties.memory.max_memory(),
        wgpu_setup: Some(Arc::new(setup)),
        fallback_reason: None,
    })
}
