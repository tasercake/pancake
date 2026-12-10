# Build and publish Pancake Stacker packages

In GitHub Actions, open **Pancake Stacker packages** and choose **Run workflow**. Select **prerelease** or **stable** on the default branch to publish. The default **build-only** mode uploads the packages to the Actions run. [Pancake Stacker packages workflow](https://github.com/tasercake/pancake/actions/workflows/pancake-release.yml)

| Platform | Package | How to run |
| --- | --- | --- |
| macOS on Apple Silicon | `pancake-<version>-macos-arm64.dmg` with `Pancake Stacker.app` and an **Applications** shortcut | Open the DMG and drag the app to **Applications**. The app is ad-hoc signed and has no Apple notarization. |
| Ubuntu 24.04 x86-64 | `pancake_<version>_amd64.deb` | Install with `sudo apt install ./pancake_<version>_amd64.deb`. Launch Pancake Stacker from the application menu or run `pancake-cli` in a terminal. |
| Windows x64 | `pancake-gui-<version>-windows-x64.exe` and `pancake-cli-<version>-windows-x64.exe` | Run either executable directly. Both are unsigned and use the x64 Microsoft Visual C++ runtime. The release includes a separate Windows notices archive. |

Each builder uses the committed Rust toolchain and Cargo lockfile. Before uploading, each builder runs a two-frame CPU stack with the packaged CLI. The macOS release build links a pinned static copy of Zstandard, checks the disk image layout, and tests a copy of the app bundle from the mounted image. The CLI and release notices are packaged inside that bundle. The Linux and macOS jobs retain package receipts on the Actions run. Desktop and accelerator verification is covered separately in the [developer guide](../DEVELOPING.md).

Successful runs on the default branch save compiled dependencies for subsequent runs with matching build inputs and runner images. Each run builds and verifies its own Pancake Stacker binaries.

When packaging repeatedly on an Apple Silicon Mac, pass `--target-dir "$PWD/target"` to `scripts/package_macos.py` from the `pancake/` directory to reuse Cargo build output. Use a target directory for that checkout and its native linker configuration, and give each package a fresh output path.

## Publish on GitHub

Select **prerelease** or **stable**, then click **Run workflow**. Actions assigns the version and writes the changelog from Git history. The workflow checks the candidate's headless and browser builds and smoke-tests the desktop packages before publishing. Stable releases also run the dependency policy gate. Run the [Pancake assurance workflow](../../.github/workflows/pancake-assurance.yml) for platform, Miri, randomized-layout, and sanitizer checks. The tag points to the exact commit used for the builds, including the versioned Cargo manifests and lockfile.

- **Prerelease** uses `v<version>-rc.<number>` and describes changes since the newest published prerelease or stable release on the source history.
- **Stable** uses `v<version>` and describes all changes since the previous stable release, including changes in intervening prereleases. The first stable release uses the full history.
- **Build-only** checks and stages the candidate packages as Actions artifacts for review.

Every mode also builds the same candidate for the browser and uploads it as the `pancake-browser` Actions artifact.

Release notes start with downloads, matching source, and checksums. The changelog links the complete set of included changes. Git history and conventional commit markers determine the version bump. The workflow reserves a new tag, continues an open release-candidate series, and uses a minor bump for breaking changes during initial `0.x` development. A failed release check stops publication.

If publication is interrupted after the draft is staged, use **Re-run failed jobs** on the same Actions run to reuse its checked artifacts and tag. The publisher verifies asset checksums before making the draft public.

From the GitHub CLI, select a mode explicitly.

```sh
gh workflow run pancake-release.yml --ref main -f mode=build-only
gh workflow run pancake-release.yml --ref main -f mode=prerelease
gh workflow run pancake-release.yml --ref main -f mode=stable
```

## Corresponding source

Use the **Source archive** next to the desktop downloads, or **File → Source and licenses** in the browser app. The archive is pinned to the build commit and includes the patched crates and build scripts. From its `pancake/` directory, download the exact registry sources named by its lockfile.

```sh
cargo vendor --locked registry-sources
```

Follow the [desktop and browser build instructions](../DEVELOPING.md) from that same source tree. For matching release builds, use the [release workflow](../../.github/workflows/pancake-release.yml). Native builds embed [LLVM source at the pinned commit](https://github.com/llvm/llvm-project/tree/ea7d852a70e8bdfaf601d6626a760f9771b2c4b4) using [Tracel's 23.1.0-4 build scripts](https://github.com/tracel-ai/tracel-llvm/tree/v23.1.0-4). The macOS job also builds [Zstandard 1.5.7](https://github.com/meta/zstd/releases/download/v1.5.7/zstd-1.5.7.tar.gz). The release workflow and [LLVM manifest](../../bokehforge/notices/llvm/manifest.json) record the pins.

The combined Slint desktop build uses Slint's GPLv3 grant. Include the packaged notices when sharing binaries and keep the source links beside each download. To prepare a static browser bundle for distribution, use `bash scripts/build-web.sh --release` from the committed source tree.

[v0.1.0](https://github.com/tasercake/pancake/releases/tag/v0.1.0) and [v0.2.0](https://github.com/tasercake/pancake/releases/tag/v0.2.0) used Rawler under LGPL 2.1. To rebuild with a modified Rawler, use the matching release source and locked registry sources. For v0.2.0, edit `pancake/vendor/rawler-0.8.0/` and rerun the release build. For v0.1.0, make a writable copy of [Rawler 0.8.0](https://static.crates.io/crates/rawler/rawler-0.8.0.crate) and point the `[patch.crates-io]` table in `pancake/Cargo.toml` at it before rebuilding. Cargo updates the lockfile for that local substitution.

## Host the browser app on Cloudflare Pages

After publishing a stable GitHub Release, the workflow uses GitHub's built-in `GITHUB_TOKEN` to push the static browser bundle to `pancake-web-release`. Cloudflare Pages deploys that branch through its GitHub App integration. Requests to the static files are free. The free plan allows 500 builds per month and 25 MiB per file. [Pages GitHub integration](https://developers.cloudflare.com/pages/configuration/git-integration/github-integration/) · [Pages pricing](https://developers.cloudflare.com/pages/functions/pricing/) · [Pages limits](https://developers.cloudflare.com/pages/platform/limits/)

1. Run the stable workflow once to create `pancake-web-release`.
2. In Cloudflare, go to **Workers & Pages** and select **Create application**. Follow the link at the bottom to **Continue to Pages**, then choose **Import an existing Git repository**. Authorize the Cloudflare Workers & Pages GitHub App for `tasercake/pancake`.
3. Set **Production branch** to `pancake-web-release`, **Framework preset** to **None**, and **Build output directory** to `public`. Leave **Build command** and **Root directory** blank. Save and deploy. [Cloudflare Pages setup](https://developers.cloudflare.com/pages/get-started/git-integration/)
4. Under **Settings → Build → Branch control**, keep automatic production deployments enabled and set **Preview branch** to **None**. Open the project's `*.pages.dev` URL after the first deployment succeeds. [Branch deployment controls](https://developers.cloudflare.com/pages/configuration/branch-build-controls/)

Subsequent stable releases update the site automatically. If the branch push fails, use **Re-run failed jobs** on the same Actions run. Check the Pages project's **Deployments** tab for the Cloudflare deployment status.

Each build publishes its browser runtime at `/runtime/<content hash>/` with
one-year immutable caching. The entry page keeps Pages' default revalidation
behavior and points to the current bundle. The generated `_headers` supplies a
preload header for Early Hints alongside the preload in the HTML.

## Manage browser infrastructure

Use the [Pancake infrastructure workflow](../../.github/workflows/pancake-infrastructure.yml)
for OpenTofu. Pull requests validate the stacks without production credentials.
Dispatch the workflow on `main` to plan or apply changes. Select the stack,
run `plan`, and review the job log before dispatching `apply` on the same
revision. The apply run saves a fresh plan and applies it in the same job.

Configure the `pancake-infrastructure` GitHub environment with a private R2
state bucket and the following variables and secrets.

| Kind | Name | Value |
| --- | --- | --- |
| Variable | `CLOUDFLARE_ACCOUNT_ID` | Account that owns the state bucket and browser resources |
| Variable | `CLOUDFLARE_ZONE_ID` | ID of the `penukonda.me` zone |
| Variable | `OPENTOFU_STATE_BUCKET` | Private R2 state bucket in that account |
| Secret | `OPENTOFU_STATE_ACCESS_KEY_ID` | R2 S3 access key ID scoped to the state bucket |
| Secret | `OPENTOFU_STATE_SECRET_ACCESS_KEY` | Matching R2 S3 secret with object read and write access |
| Secret | `CLOUDFLARE_API_TOKEN` | Token with **Zone → Cache Rules → Edit** for the runtime cache and permission to manage the sample R2 bucket, CORS, and custom domain |

The stacks use distinct state objects in that bucket.
[R2 credentials](https://developers.cloudflare.com/r2/api/tokens/) · [Cloudflare token permissions](https://developers.cloudflare.com/fundamentals/api/reference/permissions/)

### Transfer the existing browser sample state

Before planning changes to the deployed sample bucket, set the temporary
environment secret `OPENTOFU_BROWSER_SAMPLES_STATE` to the existing state
snapshot. Dispatch `migrate-sample-state` for `browser-samples` on `main`.
The job transfers the bucket, CORS, and domain state into an empty remote
state. Once the transfer succeeds, remove the temporary secret and run
`plan` to check the adoption. The pinned provider requires the original
state for CORS because it lacks import support.
[R2 bucket CORS resource](https://github.com/cloudflare/terraform-provider-cloudflare/blob/v5.30.0/docs/resources/r2_bucket_cors.md#import)

### Provision the browser runtime cache

[OpenTofu](../infra/browser-cache/main.tf) makes `/runtime/` on
`pancake.penukonda.me` eligible for edge caching. It follows the Pages cache
headers for each release and keeps HTTP errors out of the edge cache. Select
`browser-cache` in the infrastructure workflow to update the rule.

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

The browser opens the [sample catalog](https://pancake-demos.penukonda.me/pancake/v1/catalog.json)
from a dedicated public R2 bucket. The browser entry point names the catalog
URL and allows its hostname in the content security policy. The bucket and
hostname are managed by the [infrastructure workflow](#manage-browser-infrastructure)
using the [browser-samples stack](../infra/browser-samples/main.tf).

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
