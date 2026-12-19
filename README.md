<h1 align="center">
  <img src="assets/pancake-stacker-wordmark.png" alt="Pancake Stacker" width="260">
</h1>

Pancake Stacker is a free, open-source desktop app for focus stacking. Combine photos focused at different distances into one image with more of your subject in focus.

## Download Pancake Stacker

**[Get the newest Pancake Stacker release](https://github.com/bureauofmissingtools/pancake/releases)** and choose the file for your computer under **Assets**. The package names below show where the version number appears.

| Your computer | Download and launch |
| --- | --- |
| **Mac with Apple Silicon** | Open `pancake-<version>-macos-arm64.dmg`, drag `Pancake Stacker.app` into **Applications**, and open it. [macOS first-launch help](pancake/docs/install.md#macos-apple-silicon) |
| **Windows x64** | Run `pancake-setup-<version>-windows-x64.exe` to install Pancake with updates. [Windows first-launch help](pancake/docs/install.md#windows-x64) |
| **Ubuntu 24.04 x86-64** | Download `pancake_<version>_amd64.deb`. Install it with APT and open **Pancake Stacker** from the application menu. [Ubuntu install command](pancake/docs/install.md#ubuntu-2404-x86-64) |

After installation, open **Settings → Software updates** to [check for new versions](pancake/docs/install.md#keep-pancake-up-to-date).

For releases that offer ZIP downloads, use the installation instructions linked from the release notes.

See [Pancake Stacker in the browser](pancake/docs/browser.md) for the WebGPU build.

## Stack your first photos

1. Pick two or more photos of the same subject, each focused on a different part. Start with JPEGs or TIFFs of the same dimensions.
2. In Pancake Stacker, choose **Open files…** and select your photos. Use **Open folder…** if the folder contains just the frames you want to stack.
3. Leave the stack method on **Parfait** and click **Start stack**.
4. Use **1:1** to check the result. Open **Export**, review the proposed filename and destination, and export a **16-bit TIFF** for further editing.

See the [desktop guide](pancake/docs/desktop.md) for capture tips, alignment settings, and supported formats.

## Highlights

- **Focus stacking and exposure fusion.** Stack different focus planes with Parfait or blend an exposure bracket.
- **Frame alignment and cropping.** Correct for camera shifts and focus breathing, then trim the edges introduced by alignment.
- **Source inspection.** See which frame contributed most to the pixel under the cursor in a Parfait result.
- **Local processing.** Stack on your CPU or a compatible GPU. Your photos stay on your computer.
- **Lightroom Classic on macOS.** Send originals or 16-bit TIFFs with your Lightroom edits straight to Pancake. [Lightroom Classic setup](pancake/docs/desktop.md#lightroom-classic-on-macos)

## Documentation

[Installation](pancake/docs/install.md) · [Desktop and Lightroom](pancake/docs/desktop.md) · [Command line](pancake/docs/cli.md) · [All Pancake Stacker docs](pancake/docs/)

## Build from source

See the [developer guide](pancake/DEVELOPING.md#build-from-source) for build prerequisites, test commands, and the Rust workspace.

The repository also houses [BokehForge](bokehforge/), a toolkit for datasets and benchmarking. Use [Bokehforge Synth](bokehforge/docs/data.md#generate-with-bokehforge-synth) to render seeded focus sweeps and [Stackroom](bokehforge/docs/review.md) to review and rate focus stacks. The [research notes](research/) cover focus-stacking methods and evaluation.

## License

First-party code in Pancake Stacker and BokehForge is licensed under the [GNU General Public License, version 3 or later](LICENSE). [Corresponding source for Pancake releases](pancake/docs/releases.md#corresponding-source)
