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

After publishing a stable GitHub Release, the workflow uses GitHub's built-in `GITHUB_TOKEN` to push the static browser bundle to `pancake-web-release`. Cloudflare Pages deploys that branch through its GitHub App integration. The setup requires no Cloudflare API token or saved GitHub Actions secret. Requests to the static files are free. The free plan allows 500 builds per month and 25 MiB per file. [Pages GitHub integration](https://developers.cloudflare.com/pages/configuration/git-integration/github-integration/) · [Pages pricing](https://developers.cloudflare.com/pages/functions/pricing/) · [Pages limits](https://developers.cloudflare.com/pages/platform/limits/)

1. Run the stable workflow once to create `pancake-web-release`.
2. In Cloudflare, go to **Workers & Pages** and select **Create application**. Follow the link at the bottom to **Continue to Pages**, then choose **Import an existing Git repository**. Authorize the Cloudflare Workers & Pages GitHub App for `tasercake/pancake`.
3. Set **Production branch** to `pancake-web-release`, **Framework preset** to **None**, and **Build output directory** to `public`. Leave **Build command** and **Root directory** blank. Save and deploy. [Cloudflare Pages setup](https://developers.cloudflare.com/pages/get-started/git-integration/)
4. Under **Settings → Build → Branch control**, keep automatic production deployments enabled and set **Preview branch** to **None**. Open the project's `*.pages.dev` URL after the first deployment succeeds. [Branch deployment controls](https://developers.cloudflare.com/pages/configuration/branch-build-controls/)

Subsequent stable releases update the site automatically. If the branch push fails, use **Re-run failed jobs** on the same Actions run. Check the Pages project's **Deployments** tab for the Cloudflare deployment status.

Each build publishes its browser runtime at `/runtime/<content hash>/` with
one-year immutable caching. The entry page keeps Pages' default revalidation
behavior and points to the current bundle. The generated `_headers` supplies a
preload header for Early Hints alongside the preload in the HTML.

### Provision the browser runtime cache

[OpenTofu](../infra/browser-cache/main.tf) makes `/runtime/` on
`pancake.penukonda.me` eligible for edge caching. It follows the Pages cache
headers for each release and skips HTTP errors at the edge. Apply the rule
from the provisioning host independently of the Pages release workflow.

Use OpenTofu 1.10 or later. Set `TF_VAR_zone_id` to the ID of the
`penukonda.me` zone and set `CLOUDFLARE_API_TOKEN` to a token with **Zone →
Cache Rules → Edit** access to that zone. Reuse the state at
`~/.local/state/pancake-browser-cache/terraform.tfstate` for subsequent
changes and keep a private backup. [Cloudflare token permissions](https://developers.cloudflare.com/fundamentals/api/reference/permissions/#zone-permissions)

Check the zone's `http_request_cache_settings` entry point before the first
apply. Each zone has one ruleset for that phase, and the resource owns the
whole rule list. If another OpenTofu state owns the phase, add the Pancake
rule there. If the phase exists outside OpenTofu, bring its name and rules
into the configuration in their current order and import the phase before
planning. Preserve the existing rules when adding the Pancake entry.
[Read the phase entry point](https://developers.cloudflare.com/api/rulesets/entrypoint/methods/get/) · [Ruleset import syntax](https://github.com/cloudflare/terraform-provider-cloudflare/blob/v5.30.0/docs/resources/ruleset.md#import)

From `pancake/`, initialize the state and review a saved plan. For an unmanaged
existing phase, run the import with its ID in `ruleset_id` after `init`.

```sh
install -d -m 700 "$HOME/.local/state/pancake-browser-cache"
tofu -chdir=infra/browser-cache init \
  -backend-config="path=$HOME/.local/state/pancake-browser-cache/terraform.tfstate"
# For an existing unmanaged entry point:
# tofu -chdir=infra/browser-cache import cloudflare_ruleset.cache "zones/$TF_VAR_zone_id/$ruleset_id"
tofu -chdir=infra/browser-cache plan -out=runtime-cache.tfplan
```

Confirm Cloudflare validates the plan and the only change is the Pancake
rule. Apply the saved plan.

```sh
tofu -chdir=infra/browser-cache apply runtime-cache.tfplan
```

Once the rule and a stable release that includes the immutable headers are
live, request the same fingerprinted Wasm URL twice through the same edge.
Expect `application/wasm`, `Cache-Control: public, max-age=31536000, immutable`,
and `CF-Cache-Status: HIT` on a warm edge. [Cloudflare Pages caching](https://developers.cloudflare.com/pages/configuration/serving-pages/#caching-and-performance) · [Cache Rule settings](https://developers.cloudflare.com/cache/how-to/cache-rules/settings/)

## Publish browser samples

The browser opens the [sample catalog](https://pancake-demos.penukonda.me/pancake/v1/catalog.json)
from a dedicated public R2 bucket. The browser entry point names the catalog
URL and allows its hostname in the content security policy. The bucket and
hostname are managed in [OpenTofu](../infra/browser-samples/main.tf).

For the infrastructure, use OpenTofu 1.10 or later with Cloudflare credentials
that can manage the bucket and public R2 domain. Set `TF_VAR_account_id` and
`TF_VAR_zone_id` to the Cloudflare account and zone. The deployed state lives
at `~/.local/state/pancake-browser-samples/terraform.tfstate` on the provisioning
host. Reuse that state for changes and keep a private backup.

```sh
tofu -chdir=infra/browser-samples init \
  -backend-config="path=$HOME/.local/state/pancake-browser-samples/terraform.tfstate"
tofu -chdir=infra/browser-samples plan
```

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
