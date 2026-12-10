#!/usr/bin/env bash
# Shared local/CI entry points. Missing tools fail closed.
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
cd "$root"
export PATH="$root/target/tools/bin:$PATH"
# shellcheck source=tool-versions.sh
source "$root/scripts/tool-versions.sh"
export RUST_BACKTRACE=1
gate=${1:-test}

require_tool() {
    local tool=$1 expected=${2:-} entry output
    if [[ -z $expected ]]; then
        for entry in "${PANCAKE_RUST_TOOLS[@]}"; do
            if [[ ${entry%@*} == "$tool" ]]; then expected=${entry#*@}; break; fi
        done
    fi
    if [[ $tool == cargo-* ]]; then
        output=$(cargo "${tool#cargo-}" --version)
    else
        output=$("$tool" --version)
    fi
    if [[ -z $expected ]] || ! awk -v expected="$expected" '
        { for (field = 1; field <= NF; field++) if ($field == expected) found = 1 }
        END { exit !found }
    ' <<<"$output"; then
        printf 'Required %s %s; found: %s\n' "$tool" "$expected" "$output" >&2
        exit 1
    fi
}

# Cargo-deny cannot expire reviews or bind advisory ignores to exact versions.
# The same checks constrain Clippy's name-only duplicate allowances.
dependency_policy() {
    mkdir -p target/dependency-policy
    cargo metadata --locked --format-version 1 --all-features \
        > target/dependency-policy/metadata.json
    python3 scripts/dependency_policy.py \
        --config deny.toml --ledger dependency-policy.json \
        --metadata target/dependency-policy/metadata.json \
        --effective-config target/dependency-policy/deny-effective.toml \
        --license-inventory target/dependency-policy/licenses.json \
        --clippy-config clippy.toml \
        --effective-clippy-dir target/dependency-policy/clippy
}

# Classify every integration target before selecting the memory-checking boundary.
# Shared launch/readback code is in the library and must retain full CPU coverage.
assurance_profile() {
    local family=$1 target selected
    selected=$(cargo metadata --locked --no-deps --format-version 1 |
        python3 scripts/assurance_targets.py - "$family")
    assurance_args=()
    case $family in
        cpu | headless) assurance_args=(--lib --bins) ;;
        gui) assurance_args=(--bins) ;;
    esac
    while IFS= read -r target; do
        if [[ -n $target ]]; then assurance_args+=(--test "$target"); fi
    done <<< "$selected"
}

layout_tests() {
    local seed=$1
    shift
    # jxl-coding 1.0.1 asserts a four-byte repr(Rust) prefix entry at compile time.
    # Profile flags allow only that pinned package to keep its default layout.
    CARGO_ENCODED_RUSTFLAGS=-Dwarnings cargo +"$PANCAKE_NIGHTLY" -Z profile-rustflags \
        --config "profile.test.rustflags = [\"-Zrandomize-layout\", \"-Zlayout-seed=$seed\"]" \
        --config 'profile.test.package."jxl-coding:1.0.1".rustflags = ["-Zrandomize-layout=no"]' \
        test --locked --workspace --all-features "$@" -- --include-ignored
}

# Only this exact, single-target documentation-only scaffold has no coverage data.
empty_scaffold() {
    [[ $(find src -type f -print) == src/lib.rs ]] || return 1
    cargo metadata --locked --no-deps --format-version 1 | jq -e '
        (.workspace_members | length) == 1 and
        (.packages[0].targets | length) == 1 and
        .packages[0].targets[0].kind == ["lib"] and
        (.packages[0].targets[0].src_path | gsub("\\\\"; "/") | endswith("/src/lib.rs"))
    ' >/dev/null || return 1
    cmp -s src/lib.rs <(cat <<'RS'
//! Pancake focus-stacking application.
//!
//! Implementation has not started. This crate intentionally contains no
//! executable code, public API, dependencies, or placeholder tests.
RS
    )
}

case $gate in
    lint | fast)
        require_tool actionlint "$PANCAKE_ACTIONLINT_VERSION"
        require_tool shellcheck "$PANCAKE_SHELLCHECK_VERSION"
        python3 -m unittest scripts/test_dependency_policy.py scripts/test_guardrail_manifest.py \
            scripts/test_assurance_targets.py scripts/test_assurance_coverage.py scripts/test_miri_host_policy.py scripts/test_pre_commit.py \
            scripts/test_headless_dependencies.py scripts/test_ci_linux_native_deps.py
        if [[ $(uname -s) == Linux && -x /usr/bin/apt-get && -x /usr/bin/dpkg-deb ]]; then
            python3 -B scripts/test_ci_linux_native_deps.py
        fi
        python3 -B -m unittest discover -s scripts -p 'test_release*.py'
        python3 -B -m unittest discover -s scripts -p test_package_macos.py
        python3 scripts/miri_host_policy.py "$root" validate
        dependency_policy
        cargo fmt --all -- --check
        lint_scope=(--workspace)
        if [[ $gate == lint ]]; then lint_scope+=(--exclude pancake-gui); fi
        CLIPPY_CONF_DIR="$root/target/dependency-policy/clippy" \
            cargo clippy --locked "${lint_scope[@]}" --all-targets --all-features -- -D warnings
        if [[ $gate == fast ]]; then
            cargo doc --locked --workspace --all-features --no-deps --document-private-items
        fi
        shellcheck --source-path=SCRIPTDIR --external-sources \
            scripts/bootstrap.sh scripts/build-web.sh scripts/check.sh scripts/test-guardrails.sh \
            scripts/install-actionlint.sh scripts/ci-linux-native-deps.sh \
            scripts/macos-release-linker.sh .githooks/*
        actionlint "$root/../.github/workflows/pancake.yml" "$root/../.github/workflows/pancake-assurance.yml" \
            "$root/../.github/workflows/pancake-infrastructure.yml"
        # GitHub supports this permission; actionlint 1.7.12 predates it.
        actionlint -ignore '^unknown permission scope "copilot-requests"\.' \
            "$root/../.github/workflows/pancake-release.yml"
        ;;
    web-lint)
        dependency_policy
        CLIPPY_CONF_DIR="$root/target/dependency-policy/clippy" \
            cargo clippy --locked -p pancake -p pancake-web -p pancake-workspace --lib \
                --target wasm32-unknown-unknown -- -D warnings
        ;;
    test | test-cpu | test-gui | test-release | test-full | gpu)
        require_tool cargo-nextest
        test_scope=(--workspace)
        profiles=(dev)
        case $gate in
            test)
                test_scope+=(--exclude pancake-gui)
                assurance_profile headless
                ;;
            test-cpu)
                assurance_profile cpu
                ;;
            test-gui)
                test_scope=(--package pancake-gui)
                assurance_profile gui
                ;;
            test-release)
                assurance_profile cpu
                profiles=(release)
                ;;
            gpu)
                assurance_profile gpu
                profiles=(dev release)
                ;;
            test-full)
                assurance_args=(--all-targets)
                profiles=(dev release)
                ;;
        esac
        for profile in "${profiles[@]}"; do
            cargo nextest run --locked "${test_scope[@]}" "${assurance_args[@]}" --all-features \
                --cargo-profile "$profile" --profile ci --no-tests=fail --run-ignored all
        done
        if [[ $gate == test-full ]]; then
            cargo test --locked --workspace --all-features --doc -- --include-ignored
            feature_count=$(cargo metadata --locked --no-deps --format-version 1 |
                jq '[.packages[].features | length] | add // 0')
            if ((feature_count > 0)); then
                require_tool cargo-hack
                cargo hack test --locked --workspace --feature-powerset --all-targets -- --include-ignored
            fi
        fi
        ;;
    coverage | coverage-cpu)
        require_tool cargo-llvm-cov
        if empty_scaffold; then
            printf 'Coverage: not applicable to the exact documentation-only scaffold.\n'
            exit 0
        fi
        mkdir -p target/assurance
        assurance_profile cpu
        rm -f target/assurance/coverage-cpu.json
        coverage_result=0
        cargo llvm-cov --locked --workspace --all-features "${assurance_args[@]}" \
            --include-build-script \
            --json --output-path target/assurance/coverage-cpu.json \
            --fail-uncovered-lines 0 --fail-uncovered-functions 0 --fail-uncovered-regions 0 \
            -- --include-ignored || coverage_result=$?
        if [[ -f target/assurance/coverage-cpu.json ]]; then
            python3 scripts/compare_assurance_coverage.py "$root" \
                target/assurance/coverage-cpu.json target/assurance/coverage-cpu.json
        fi
        if ((coverage_result != 0)); then exit "$coverage_result"; fi
        if [[ $1 == coverage ]]; then
            cargo llvm-cov --locked --workspace --all-features --include-build-script \
                --json --output-path target/assurance/coverage-native.json \
                --fail-uncovered-lines 0 --fail-uncovered-functions 0 --fail-uncovered-regions 0 \
                -- --include-ignored
            python3 scripts/compare_assurance_coverage.py "$root" \
                target/assurance/coverage-cpu.json target/assurance/coverage-native.json
        fi
        ;;
    branches | branches-cpu)
        require_tool cargo-llvm-cov
        if empty_scaffold; then
            printf 'Branch coverage: not applicable to the documentation-only scaffold.\n'
            exit 0
        fi
        mkdir -p target/coverage
        assurance_profile cpu
        cargo +"$PANCAKE_NIGHTLY" llvm-cov --locked --workspace --all-features "${assurance_args[@]}" \
            --include-build-script --branch --no-report -- --include-ignored
        # cargo-llvm-cov forbids --lib with --doctests. Accumulate the separate
        # documentation-only run without starting native GPU integration tests.
        rm -f target/coverage/branches-cpu.json
        coverage_result=0
        cargo +"$PANCAKE_NIGHTLY" llvm-cov --locked --workspace --all-features --doc \
            --include-build-script --branch --no-clean --json \
            --output-path target/coverage/branches-cpu.json \
            --fail-uncovered-lines 0 --fail-uncovered-functions 0 --fail-uncovered-regions 0 \
            -- --include-ignored || coverage_result=$?
        if [[ -f target/coverage/branches-cpu.json ]]; then
            python3 scripts/compare_assurance_coverage.py "$root" \
                target/coverage/branches-cpu.json target/coverage/branches-cpu.json
        fi
        if ((coverage_result != 0)); then exit "$coverage_result"; fi
        if ! jq -e '.data | length > 0 and all(.[];
            .totals | all(.lines, .functions, .regions, .branches; .count == .covered)
        )' target/coverage/branches-cpu.json; then
            printf 'Uncovered branches or other coverage deficits remain.\n' >&2
            exit 1
        fi
        if [[ $1 == branches ]]; then
            cargo +"$PANCAKE_NIGHTLY" llvm-cov --locked --workspace --all-features \
                --include-build-script --branch --doctests --json \
                --output-path target/coverage/branches.json \
                --fail-uncovered-lines 0 --fail-uncovered-functions 0 --fail-uncovered-regions 0 \
                -- --include-ignored
            python3 scripts/compare_assurance_coverage.py "$root" \
                target/coverage/branches-cpu.json target/coverage/branches.json
        fi
        ;;
    deps)
        require_tool cargo-deny
        require_tool cargo-machete
        python3 -m unittest scripts/test_dependency_policy.py scripts/test_unused_dependencies.py
        dependency_policy
        # The macro fixtures use an isolated offline index and the populated registry.
        python3 -m unittest discover -s vendor/tests -v
        # Omitting [licenses] alone would retain cargo-deny's default license gate.
        # User chose an informational inventory instead of license enforcement.
        cargo deny --locked --workspace --all-features \
            --config "$root/target/dependency-policy/deny-effective.toml" \
            check advisories bans sources --deny warnings
        python3 scripts/check_unused_dependencies.py target/dependency-policy/metadata.json
        ;;
    mutants | mutants-cpu)
        require_tool cargo-mutants
        shift
        if [[ $gate == mutants-cpu ]]; then
            assurance_profile cpu
            # A narrowed mutant roster may omit an entire crate. Keep its tests in the baseline and every mutant run.
            cargo mutants --workspace --test-workspace false --cargo-arg=--workspace \
                --cap-lints true --all-features --in-place --timeout 60 --build-timeout 180 \
                "$@" -- --locked "${assurance_args[@]}" -- --include-ignored
        else
            cargo mutants --workspace --test-workspace true --cap-lints true --all-features \
                --in-place --timeout 60 --build-timeout 180 "$@" -- --locked -- --include-ignored
        fi
        ;;
    miri)
        python3 scripts/miri_host_policy.py "$root" miri
        require_tool cargo-nextest
        # Library tests create temporary TIFFs and construct ICC profiles that read the host clock.
        # The layout and sanitizer suites run these tests through CubeCL's native CPU JIT.
        # The Intel Darwin target uses color-conversion intrinsics that Miri can interpret.
        jit_tests='test(=job::region::tests::projective_proof_keeps_the_full_warps_absolute_coordinates)'
        jit_tests+=' | test(=registration::estimate::tests::coarse_recovery_returns_to_the_finest_supported_sampling_grid)'
        jit_tests+=' | test(=job::stream::input_tests::preflight_reuses_the_decoded_first_original)'
        jit_tests+=' | test(=job::stream::input_tests::stack_reuses_an_original_decoded_during_reference_selection)'
        MIRIFLAGS="-Zmiri-strict-provenance -Zmiri-symbolic-alignment-check -Zmiri-disable-isolation" \
            cargo +"$PANCAKE_NIGHTLY" miri nextest run --locked --workspace --all-features --lib \
                --target x86_64-apple-darwin --profile miri --no-tests=fail --run-ignored all \
                -E "not ($jit_tests)"
        ;;
    nightly | nightly-cpu)
        bash scripts/check.sh miri
        if [[ $1 == nightly-cpu ]]; then
            bash scripts/check.sh layouts-cpu
        else
            bash scripts/check.sh layouts
        fi
        ;;
    layouts | layouts-cpu)
        for seed in 1 42; do
            if [[ $1 == layouts-cpu ]]; then
                assurance_profile cpu
                layout_tests "$seed" "${assurance_args[@]}"
            else
                layout_tests "$seed"
            fi
        done
        ;;
    sanitizer | sanitizer-gpu)
        kind=${2:?Usage: check.sh sanitizer address|thread (Linux x86_64 only)}
        case "$kind" in
            address | thread) ;;
            *) printf 'Unknown sanitizer: %s\n' "$kind" >&2; exit 2 ;;
        esac
        if [[ $1 == sanitizer-gpu ]]; then
            assurance_profile gpu
        else
            assurance_profile cpu
        fi
        RUSTFLAGS="-Dwarnings -Zsanitizer=$kind" \
            cargo +"$PANCAKE_NIGHTLY" test -Zbuild-std --locked \
                --target x86_64-unknown-linux-gnu --workspace --all-features "${assurance_args[@]}" \
                -- --include-ignored
        ;;
    guardrails)
        require_tool cargo-llvm-cov
        require_tool cargo-mutants
        bash scripts/test-guardrails.sh deep
        ;;
    all)
        mkdir -p target/assurance
        python3 scripts/miri_host_policy.py "$root" all-plan > target/assurance/local-gates.txt
        while IFS= read -r gate <&3; do
            printf '\nPancake gate: %s\n' "$gate"
            bash scripts/check.sh "$gate" 3<&-
        done 3< target/assurance/local-gates.txt
        ;;
    *)
        printf 'Usage: check.sh [all|lint|fast|test|test-cpu|test-gui|test-release|test-full|gpu|coverage|coverage-cpu|branches|branches-cpu|deps|mutants|mutants-cpu|miri|nightly|nightly-cpu|layouts|layouts-cpu|sanitizer|sanitizer-gpu|guardrails]\n' >&2
        exit 2
        ;;
esac
