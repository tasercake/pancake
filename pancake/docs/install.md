# Install Pancake Stacker

Choose the newest release and expand **Assets** to find the download for your computer. For releases that offer ZIP downloads, follow the installation instructions linked from the release notes. [Pancake Stacker releases](https://github.com/bureauofmissingtools/pancake/releases)

## macOS (Apple Silicon)

1. Download `pancake-<version>-macos-arm64.dmg` and double-click it in Finder.
2. In the **Pancake Stacker** Finder window, drag **Pancake Stacker** to the **Applications** shortcut. You can also copy the app into your user **Applications** folder.
3. Open Pancake Stacker from **Applications**. Eject the disk image in Finder when you're done with it.

To tell whether your Mac uses Apple Silicon, open **Apple menu → About This Mac** and look for an Apple chip.

### If macOS blocks the first launch

Pancake Stacker uses ad-hoc signing, so macOS may ask you to approve it. Confirm you downloaded it from [Pancake Stacker's GitHub Releases](https://github.com/bureauofmissingtools/pancake/releases) before continuing.

1. Try opening Pancake Stacker from **Applications** once.
2. Open **System Settings → Privacy & Security**, then scroll down to **Security**.
3. Click **Open Anyway** for Pancake Stacker and confirm when prompted. If you see **Open** first, click it to get to **Open Anyway**.

The disk image shows these steps and includes **First Launch Help**, with a link to open **Privacy & Security**. [Apple's illustrated instructions](https://support.apple.com/en-us/102445)

## Windows x64

Download and run `pancake-setup-<version>-windows-x64.exe`. Setup installs the desktop app and CLI for your Windows account. Start Pancake from the Start menu to receive updates.

The portable `pancake-gui-<version>-windows-x64.exe` can run from any folder. To install updates in place, switch to Setup once.

The command-line tool is available as `pancake-cli-<version>-windows-x64.exe`. Licenses and dependency notices are available in `pancake-notices-<version>-windows-x64.tar.gz`.

To check your architecture, open **Settings → System → About** and look for an x64-based processor under **System type**.

The executables are unsigned, so Windows may show a warning. If Pancake Stacker reports a missing Visual C++ runtime DLL, install the [Microsoft Visual C++ Redistributable for x64](https://learn.microsoft.com/en-us/cpp/windows/latest-supported-vc-redist#latest-supported-redistributable-version), then try again.

## Ubuntu 24.04 x86-64

1. Download `pancake_<version>_amd64.deb` to **Downloads**.
2. Open Terminal and run the commands below. Replace `0.1.0` with the version in your downloaded filename.

   ```sh
   cd ~/Downloads
   sudo apt install ./pancake_0.1.0_amd64.deb
   ```

3. Open **Pancake Stacker** from the application menu.

The package adds the [Pancake APT archive](https://apt.pancake.penukonda.me/pancake.asc) and a signing key scoped to the archive. Ubuntu can also update Pancake with `sudo apt update` followed by `sudo apt install --only-upgrade pancake`.

Once Pancake Stacker opens, [stack your first photos](desktop.md#make-a-focus-stack).


## Keep Pancake up to date

Install a release with update support once, then open **Settings → Software updates**. Use **Check for Updates…** any time. The desktop app checks at launch when the last successful check was at least a day ago. This sends a request for release information to `apt.pancake.penukonda.me`. Photos, filenames and project data stay local.

- **Notify me** shows the new version. Choose **What's new** to read the changes, **Download update** to stage it, or **Later** to dismiss the notice.
- **Download and install on quit** downloads verified packages automatically. Save your work and quit normally. Your operating system may request approval.
- **Check manually** disables launch checks. Ubuntu's system updates follow your APT settings separately.

Choose **Restart and install** when stacking, exporting and batch work have finished. Close other Pancake windows and CLI jobs first. Declining an update leaves your installed version in place. If an update fails, check the free space on your system drive, reopen Settings and check again. You can always use the full installer on the releases page.

On Ubuntu, PackageKit may ask for permission to install “untrusted software” because the app hands it a local file. Pancake verifies the release signature and the downloaded package before requesting installation. If you prefer, cancel that prompt and update through the signed APT archive instead.

**Stable only** is the default. **Include previews** also offers release candidates. Returning to stable keeps the current version until a newer stable build is available.
