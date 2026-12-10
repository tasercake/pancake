//! Command-line mapping and diagnostic stream contracts.

use super::{Arguments, report};
use clap::Parser;
use pancake::config::{AlignmentMode, DevicePreference};
use std::process::ExitCode;

/// A broken pipe must exit with failure instead of panicking or claiming success.
///
/// # Panics
/// Panics if a failed write continues reporting the requested success code.
#[test]
fn inaccessible_diagnostic_stream() {
    let mut closed: &mut [u8] = &mut [];
    let result = report(&mut closed, format_args!("actual error"), ExitCode::SUCCESS);
    assert_eq!(
        result,
        ExitCode::FAILURE,
        "a failed write must fail the process"
    );
}

/// Command-line device, alignment and crop choices use the shared validated settings.
///
/// # Errors
/// Returns parser, fixture, or settings mapping failures.
#[test]
fn argument_device_and_alignment_mapping() -> Result<(), Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let first = directory.path().join("a.png");
    let second = directory.path().join("b.png");
    let output = directory.path().join("output.png");
    std::fs::write(&first, b"a")?;
    std::fs::write(&second, b"b")?;
    let fixture = [
        "pancake-cli".as_ref(),
        "--input".as_ref(),
        first.as_os_str(),
        second.as_os_str(),
        "--output".as_ref(),
        output.as_os_str(),
    ];
    for (flags, expected) in [
        (&[][..], DevicePreference::Auto),
        (&["--cpu"][..], DevicePreference::Cpu),
        (&["--gpu"][..], DevicePreference::Gpu),
        (&["--device", "cpu"][..], DevicePreference::Cpu),
    ] {
        let arguments = fixture
            .into_iter()
            .chain(flags.iter().map(std::ffi::OsStr::new));
        let job = Arguments::try_parse_from(arguments)?.into_request()?.config;
        if job.settings().device != expected {
            return Err(format!("device mapping failed for {flags:?}").into());
        }
    }
    for (flags, alignment, crop) in [
        (&[][..], AlignmentMode::Auto, true),
        (&["--alignment-mode", "auto"][..], AlignmentMode::Auto, true),
        (&["--alignment-mode", "off"][..], AlignmentMode::Off, false),
        (
            &["--alignment-mode", "off", "--auto-crop"][..],
            AlignmentMode::Off,
            true,
        ),
        (&["--no-auto-crop"][..], AlignmentMode::Auto, false),
    ] {
        let arguments = fixture
            .into_iter()
            .chain(flags.iter().map(std::ffi::OsStr::new));
        let job = Arguments::try_parse_from(arguments)?.into_request()?.config;
        if job.settings().alignment != alignment || job.settings().auto_crop != crop {
            return Err(format!("alignment or crop mapping failed for {flags:?}").into());
        }
    }
    for flags in [
        &["--auto-crop", "--no-auto-crop"][..],
        &["--align"][..],
        &["--rotation-scale"][..],
        &["--max-scale-step", "0.05"][..],
        &["--max-precision"][..],
        &["--alignment-mode", "translation"][..],
        &["--alignment-mode", "euclidean"][..],
        &["--alignment-mode", "similarity"][..],
        &["--alignment-mode", "affine"][..],
        &["--alignment-mode", "breathing"][..],
        &["--alignment-mode", "perspective"][..],
    ] {
        let arguments = fixture
            .into_iter()
            .chain(flags.iter().map(std::ffi::OsStr::new));
        if Arguments::try_parse_from(arguments).is_ok() {
            return Err(format!("accepted invalid stack flags {flags:?}").into());
        }
    }
    Ok(())
}
