//! Physical wgpu execution of the multiscale exposure fusion contracts.

#[path = "common/exposure_fusion_cases.rs"]
pub mod exposure_fusion_cases;

/// Run the shared independent oracles on the registered physical adapter.
///
/// # Errors
/// Returns a setup, runtime, numerical or evidence-write failure.
#[test]
fn gpu_exposure_fusion() -> Result<(), String> {
    let selector = cubecl::wgpu::WgpuDevice::default();
    let options = cubecl::wgpu::RuntimeOptions::try_default().map_err(|error| error.to_string())?;
    let setup = cubecl::wgpu::try_init_setup::<cubecl::wgpu::AutoGraphicsApi>(&selector, options)
        .map_err(|error| error.to_string())?;
    let info = setup.adapter.get_info();
    if !matches!(
        info.device_type,
        wgpu::DeviceType::DiscreteGpu | wgpu::DeviceType::IntegratedGpu
    ) {
        return Err(format!(
            "exposure fusion requires a physical adapter, found {info:?}"
        ));
    }
    let options = cubecl::wgpu::RuntimeOptions::try_default().map_err(|error| error.to_string())?;
    let selected =
        cubecl::wgpu::try_init_device(setup, options).map_err(|error| error.to_string())?;
    let device = cubecl::Device::Wgpu(selected);
    exposure_fusion_cases::check_constant(&device)?;
    exposure_fusion_cases::check_exposure_batches(&device)?;
    exposure_fusion_cases::check_exposure_precision(&device)?;
    exposure_fusion_cases::check_exposure_specialization(&device)?;
    let memory = &device.client().properties_shared().memory;
    std::fs::write(
        "target/exposure-fusion-gpu.txt",
        format!("{info:#?}\n{memory:#?}\n"),
    )
    .map_err(|error| error.to_string())
}
