# Build and publish Pancake Stacker packages

In GitHub Actions, open **Pancake Stacker packages** and choose **Run workflow**. Select **prerelease** or **stable** on the default branch to publish. The default **build-only** mode uploads the packages to the Actions run. [Pancake Stacker packages workflow](https://github.com/bureauofmissingtools/pancake/actions/workflows/pancake-release.yml)

| Platform | Package | How to run |
| --- | --- | --- |
| macOS on Apple Silicon | `pancake-<version>-macos-arm64.dmg` with `Pancake Stacker.app` and an **Applications** shortcut | Open the DMG and drag the app to **Applications**. The app is ad-hoc signed and has no Apple notarization. |
| Ubuntu 24.04 x86-64 | `pancake_<version>_amd64.deb` | Install with `sudo apt install ./pancake_<version>_amd64.deb`. Launch Pancake Stacker from the application menu or run `pancake-cli` in a terminal. |
| Windows x64 | `pancake-setup-<version>-windows-x64.exe`, `pancake-gui-<version>-windows-x64.exe` and `pancake-cli-<version>-windows-x64.exe` | Use Setup for in-app updates. The standalone executables are unsigned and use the x64 Microsoft Visual C++ runtime. The release includes a separate Windows notices archive. |

Each builder uses the committed Rust toolchain and Cargo lockfile. Before uploading, each builder runs a two-frame CPU stack with the packaged CLI. The macOS release build links a pinned static copy of Zstandard, checks the disk image layout, and tests a copy of the app bundle from the mounted image. The CLI and release notices are packaged inside that bundle. The Linux and macOS jobs retain package receipts on the Actions run. Desktop and accelerator verification is covered separately in the [developer guide](../DEVELOPING.md).

Successful runs on the default branch save compiled dependencies for subsequent runs with matching build inputs and runner images. Each run builds and verifies its own Pancake Stacker binaries.

When packaging repeatedly on an Apple Silicon Mac, pass `--target-dir "$PWD/target"` to `scripts/package_macos.py` from the `pancake/` directory to reuse Cargo build output. Use a target directory for that checkout and its native linker configuration, and give each package a fresh output path.

## Publish on GitHub

Run `bash scripts/check.sh release-ready` from `pancake/` for a local preflight.
Wait for the [Pancake workflow](https://github.com/bureauofmissingtools/pancake/actions/workflows/pancake.yml)
to pass on the exact default-branch commit. Publishing checks the latest push
run once before creating a candidate. If it is pending or failed, follow the
run link and resolve the issue before dispatching again. Build-only runs can
use other branches and still run the local preflight.

Select **prerelease** or **stable**, then click **Run workflow**. Actions assigns the version and writes the changelog from Git history. The workflow checks the candidate's headless and browser builds and smoke-tests the desktop packages before publishing. Stable releases also run the dependency policy gate. Run the [Pancake assurance workflow](../../.github/workflows/pancake-assurance.yml) for platform, Miri, randomized-layout, and sanitizer checks. The tag points to the exact commit used for the builds, including the versioned Cargo manifests and lockfile.

- **Prerelease** uses `v<version>-rc.<number>` and describes changes since the newest published prerelease or stable release on the source history.
- **Stable** uses `v<version>` and describes all changes since the previous stable release, including changes in intervening prereleases. The first stable release uses the full history.
- **Build-only** checks and stages the candidate packages as Actions artifacts for review.

Package builds also upload the browser version of the candidate as the `pancake-browser` Actions artifact.

Release notes start with downloads, matching source, and checksums. The changelog links the complete set of included changes. Git history and conventional commit markers determine the version bump. The workflow reserves a new tag, continues an open release-candidate series, and uses a minor bump for breaking changes during initial `0.x` development. A failed release check stops publication.

If publication is interrupted after the draft is staged, use **Re-run failed jobs** on the same Actions run to reuse its checked artifacts and tag. The publisher verifies asset checksums before making the draft public.

From the GitHub CLI, select a mode explicitly.

```sh
gh workflow run pancake-release.yml --ref main -f mode=build-only
gh workflow run pancake-release.yml --ref main -f mode=prerelease
gh workflow run pancake-release.yml --ref main -f mode=stable
```

## Native updates

Only the native package job sets `PANCAKE_NATIVE_DISTRIBUTION`. The browser and ordinary Cargo builds do not contact the release service. Keep the Velopack version, NuGet checksum, license and helper command tests together. [Velopack helper sources](https://github.com/velopack/velopack/tree/92d6a1c91716729d449034df5c50307dcce39493) correspond to the packaged binaries. On macOS the build signs the helper before sealing the app and archives that same bundle. Windows Setup includes the GUI, CLI and notices.

The signing command in the restricted `pancake-release` environment reads `PANCAKE_UPDATE_KEY` (Ed25519 private PEM) and `PANCAKE_APT_KEY` (armored OpenPGP signing key) from Infisical. Back them up securely outside Git. The signer verifies both outputs against the public keys in `crates/pancake-updater/public.hex` and `scripts/pancake.asc`. Replacing a public key without first shipping support for it breaks the upgrade path. If a key is compromised, suspend publication, revoke affected credentials and provide a fresh trusted installer.

The `pancake-infrastructure` environment uploads the verified packages and by-hash APT files to the [native R2 bucket](../infra/updates.tf), followed by signed InRelease files and update manifests. Stable advances both `updates/stable.json` and `updates/preview.json`. Release candidates only advance preview. Each feed names immutable files under `https://apt.pancake.penukonda.me/pool/`. Keep old packages and by-hash indexes available. If delivery fails after publication, rerun the failed job using the same artifacts. Correct a bad release with a higher version.

A delta requires an authenticated earlier archive in the local cache. The publisher reconstructs the new archive and compares its file contents with the full package before offering a smaller patch. A first install without a cached base receives a full update. Run the build-only workflow to exercise package replacement in disposable installations before publishing.

## Corresponding source

Use the **Source archive** next to the desktop downloads, or **File → Source and licenses** in the browser app. The archive is pinned to the build commit and includes the patched crates and build scripts. From its `pancake/` directory, download the exact registry sources named by its lockfile.

```sh
cargo vendor --locked registry-sources
```

Follow the [desktop and browser build instructions](../DEVELOPING.md) from that same source tree. For matching release builds, use the [release workflow](../../.github/workflows/pancake-release.yml). Native builds embed [LLVM source at the pinned commit](https://github.com/llvm/llvm-project/tree/ea7d852a70e8bdfaf601d6626a760f9771b2c4b4) using [Tracel's 23.1.0-4 build scripts](https://github.com/tracel-ai/tracel-llvm/tree/v23.1.0-4). The macOS job also builds [Zstandard 1.5.7](https://github.com/meta/zstd/releases/download/v1.5.7/zstd-1.5.7.tar.gz). The release workflow and [LLVM manifest](../../bokehforge/notices/llvm/manifest.json) record the pins.

The combined Slint desktop build uses Slint's GPLv3 grant. Include the packaged notices when sharing binaries and keep the source links beside each download. To prepare a static browser bundle for distribution, use `bash scripts/build-web.sh --release` from the committed source tree.

[v0.1.0](https://github.com/bureauofmissingtools/pancake/releases/tag/v0.1.0) and [v0.2.0](https://github.com/bureauofmissingtools/pancake/releases/tag/v0.2.0) used Rawler under LGPL 2.1. To rebuild with a modified Rawler, use the matching release source and locked registry sources. For v0.2.0, edit `pancake/vendor/rawler-0.8.0/` and rerun the release build. For v0.1.0, make a writable copy of [Rawler 0.8.0](https://static.crates.io/crates/rawler/rawler-0.8.0.crate) and point the `[patch.crates-io]` table in `pancake/Cargo.toml` at it before rebuilding. Cargo updates the lockfile for that local substitution.

## Host the browser app on Cloudflare Pages

After publishing a stable GitHub Release, the workflow uses GitHub's built-in `GITHUB_TOKEN` to push the static browser bundle to `pancake-web-release`. Cloudflare Pages deploys that branch through its GitHub App integration. Requests to the static files are free. The free plan allows 500 builds per month and 25 MiB per file. [Pages GitHub integration](https://developers.cloudflare.com/pages/configuration/git-integration/github-integration/) · [Pages pricing](https://developers.cloudflare.com/pages/functions/pricing/) · [Pages limits](https://developers.cloudflare.com/pages/platform/limits/)

The [Pages configuration](../infra/browser-pages.tf) adopts the live
`pancake` project, its `pancake.penukonda.me` hostname, and its proxied
DNS record. Verify that the Cloudflare GitHub App has access to
`bureauofmissingtools/pancake`.
Pages serves the `public` directory from `pancake-web-release` with
automatic production deployments. Preview deployments are disabled.

Subsequent stable releases update the site automatically. If the branch push fails, use **Re-run failed jobs** on the same Actions run. Check the Pages project's **Deployments** tab for the Cloudflare deployment status.

Each build publishes its browser runtime at `/runtime/<content hash>/` with
one-year immutable caching. The entry page keeps Pages' default revalidation
behavior and points to the current bundle. The generated `_headers` supplies a
preload header for Early Hints alongside the preload in the HTML.

## Manage Actions credentials

The [Pancake project](https://app.infisical.com/organizations/b981c973-f95d-4b10-868f-b988ba5d6fd1/projects/secret-management/e53417c8-e23f-4138-857b-a95f9be8524f/overview) in the **Bureau of Missing Tools** organization (`missingtools`) holds the signing keys and Cloudflare token. The [shared action](../../.github/actions/pancake-secrets/action.yml) loads the full production environment from the root of `prod`. The initial `dev` copies contain the same live credentials. Protect both environments equally. Changes in one environment do not update the other.

Set the repository variable `INFISICAL_IDENTITY_ID` to the ID of the **GitHub Actions - tasercake** machine identity. It has the Viewer role on Pancake. [GitHub OIDC](https://infisical.com/docs/documentation/platform/identities/oidc-auth/github) exchanges a GitHub job token for a five-minute Infisical token with audience `https://app.infisical.com`. Verify that the identity accepts manual runs on `main` started by `tasercake` in `bureauofmissingtools/pancake`. The previous owner restriction excluded repositories owned by the organization. Treat any matching workflow with OIDC permission as trusted with all Pancake credentials.

Keep the `pancake-release` and `pancake-infrastructure` GitHub environments restricted to `main`. GitHub still supplies its own short-lived `GITHUB_TOKEN` for repository operations. After rotating credentials, check the signing keys against the shipped public keys and verify Cloudflare access without publishing a release or applying infrastructure changes.

```sh
gh workflow run pancake-release.yml --ref main -f mode=check-secrets
gh workflow run pancake-infrastructure.yml --ref main -f operation=plan
```

## Manage browser infrastructure

Use the [Pancake infrastructure workflow](../../.github/workflows/pancake-infrastructure.yml)
for OpenTofu. Pull requests validate the configuration without production
credentials. Dispatch the workflow on `main` to run `plan`. Review the job log
before dispatching `apply` on the same revision. The apply run saves a
fresh plan and applies it in the same job.

Configure the following account settings in addition to the identity ID above.

| Kind | Name | Value |
| --- | --- | --- |
| GitHub environment variable in `pancake-infrastructure` | `CLOUDFLARE_ACCOUNT_ID` | Account that owns the state bucket and browser resources |
| GitHub environment variable in `pancake-infrastructure` | `CLOUDFLARE_ZONE_ID` | ID of the `penukonda.me` zone |
| Infisical secret in `prod` | `CLOUDFLARE_API_TOKEN` | Cloudflare user API token with Pages and R2 Storage edit access in the account and DNS and Cache Rules edit access for `penukonda.me` |

The workflow derives its R2 S3 credentials from the same API token.
All Pancake web-serving resources use `pancake.tfstate` in the
private `pancake-infrastructure-state` bucket. Plans start from the existing
sample bucket, CORS, and hostname records in that state. The first plan
includes imports for the existing Pages project, hostname, and DNS record.
The apply job rejects plans that delete or replace resources.
[R2 credentials](https://developers.cloudflare.com/r2/api/tokens/) · [Cloudflare token permissions](https://developers.cloudflare.com/fundamentals/api/reference/permissions/)

### Provision the browser runtime cache

[OpenTofu](../infra/browser-cache.tf) makes `/runtime/` on
`pancake.penukonda.me` eligible for edge caching. It follows the Pages cache
headers for each release and keeps HTTP errors out of the edge cache.

Check the zone's `http_request_cache_settings` entry point before the first
apply. Each zone has one ruleset for that phase, and the resource owns the
whole rule list. If another OpenTofu state owns the phase, add the Pancake
rule there. If the phase exists outside OpenTofu, bring its name and rules
into the configuration in their current order. Add a declarative import
block for the existing phase and review the import and changes through
the workflow before applying.
[Read the phase entry point](https://developers.cloudflare.com/api/rulesets/entrypoint/methods/get/) · [Ruleset import syntax](https://github.com/cloudflare/terraform-provider-cloudflare/blob/v5.30.0/docs/resources/ruleset.md#import)

Once the rule and a stable release that includes the immutable headers are
live, request the same fingerprinted Wasm URL twice through the same edge.
Expect `application/wasm`, `Cache-Control: public, max-age=31536000, immutable`,
and `CF-Cache-Status: HIT` on a warm edge. [Cloudflare Pages caching](https://developers.cloudflare.com/pages/configuration/serving-pages/#caching-and-performance) · [Cache Rule settings](https://developers.cloudflare.com/cache/how-to/cache-rules/settings/)

## Publish browser samples

The desktop and browser apps open the [sample catalog](https://pancake-demos.penukonda.me/pancake/v1/catalog.json)
from a dedicated public R2 bucket. The browser entry point names the catalog
URL and allows its hostname in the content security policy. The bucket and
hostname are managed by the [infrastructure workflow](#manage-browser-infrastructure)
using the [browser sample configuration](../infra/browser-samples.tf).

To add a bracket, give it an ID and title in
[`sources.json`](../infra/browser-samples/sources.json). Put the developed
photos in a directory matching that ID and name them in capture order.
Prepare the catalog with Python 3.12, Pillow and a release build of `pancake-cli`.
The script makes 2,048 px sRGB JPEGs, removes camera metadata and renders a
cover from the same frames. The media directory changes with its content.

```sh
stage=$(mktemp -d)
python3 scripts/prepare-browser-samples.py /path/to/sample-sources "$stage" \
  --stacker target/release/pancake-cli
```

With Wrangler connected to the bucket's account, publish the media first.

```sh
(
  set -euo pipefail
  cd "$stage"
  find pancake/v1/stacks -name '*.jpg' -type f -print0 |
    while IFS= read -r -d '' key
    do
      wrangler r2 object put "pancake-browser-samples/$key" --remote --file "$key" \
        --content-type image/jpeg --cache-control 'public, max-age=31536000, immutable'
    done
)
```

Verify the published images with an `Origin: https://pancake.penukonda.me`
request. Publish the catalog after the images are reachable, then commit the
same catalog JSON to the repository.

```sh
wrangler r2 object put pancake-browser-samples/pancake/v1/catalog.json --remote \
  --file "$stage/pancake/v1/catalog.json" --content-type application/json \
  --cache-control 'public, max-age=60'
cp "$stage/pancake/v1/catalog.json" infra/browser-samples/catalog.json
```

Keep older media paths for cached catalogs and rollback. A rollback publishes
the previous catalog at the same URL. Copy the full object tree with the same
HTTP metadata before moving the hostname to another storage provider.
