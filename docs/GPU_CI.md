# Self-Hosted Apple Silicon GPU, Audio & E2E CI

GitHub-hosted macOS runners (`xcode-27` in [`.github/workflows/ci.yml`](../.github/workflows/ci.yml),
standard hosted arm64, **`7 GiB` RAM** assumption; selects Xcode `27.3+` / `macosx27.3` SDK for
`port-metal4`'s Metal 4.1 APIs) have no physical Apple Silicon GPU, no CoreAudio output hardware,
and insufficient RAM for full `blood 0.0.26` builds. Hosted `ci.yml` therefore runs hygiene, Python,
and offline generator checks (`gen_blood_ordinals.py` skips explicitly when optional
`third_party/wine-12` is absent) on `ubuntu-latest`, plus `swift test --package-path macos/ASPF`
and `port-factory` (`3.93 GiB` peak RSS) + `doctor` on `xcode-27`. Full `blood check` (`13.47 GiB`
RSS), `port-runner` (`46.76 GiB` RSS), `port-runner -k --release` tests (`20.2–75.1 GiB` RSS,
measured on `blood 0.0.25`), and iOS staticlibs (`46.80 GiB` RSS; build RSS figures measured on
`blood 0.0.26`) — alongside Metal 4 rendering, offline shader compilation, WASAPI→CoreAudio, live
Windows x86-64 graphics guests, `d3d12-replay`, and benchmarks — run on a dedicated high-RAM
(`>= 64 GiB`) self-hosted Apple Silicon workflow:
[`.github/workflows/gpu-e2e.yml`](../.github/workflows/gpu-e2e.yml). When no self-hosted runner is
registered, `gpu-e2e.yml` stays queued until one comes online.

---

## 1. Security Model & Trigger Policy

Because this is a public repository and self-hosted runners execute code on maintainer-owned Apple
Silicon hardware, `.github/workflows/gpu-e2e.yml` **never** runs automatically on untrusted fork
pull requests:

| Trigger | Runs GPU CI? | Why |
|---|---|---|
| `push` to `main` | Yes | Already reviewed and merged to `main`. To re-run GPU CI on `main`, use GitHub Actions' native **Re-run all jobs** button on the latest `push` run. |
| `pull_request_target` (`types: [labeled]`) with label `gpu-ci` | Only after `gpu-ci-pr` approval | GitHub executes `gpu-e2e.yml` strictly from the trusted base branch (`main`), so a fork PR cannot edit the workflow to bypass the gate. Applying `gpu-ci` runs `prepare-pr-gpu` on `ubuntu-latest` to publish the immutable commit SHA, tree SHA, and review URL to the run summary, then pauses `approve-pr-gpu` (whose job name and workflow `run-name` display the exact immutable SHA) in the protected GitHub Environment `gpu-ci-pr`. A runner owner configured as a Required Reviewer must explicitly approve that exact SHA before `gpu-e2e` checks out the immutable commit SHA directly and verifies both `HEAD` and `HEAD^{tree}`. `opened`, `reopened`, and `synchronize` are excluded, so pushing new commits never re-triggers the workflow. |
| `workflow_dispatch` or any other `pull_request` / `pull_request_target` event | **No** | `workflow_dispatch` is intentionally omitted because GitHub evaluates dispatched workflow YAML from the caller-selected branch, which would allow a write collaborator to remove in-YAML ref/environment checks on a feature branch before dispatching. Untrusted code never reaches the self-hosted runner. |

Additional hardening in `gpu-e2e.yml`:
- Trusted base-branch workflow orchestration (`pull_request_target`): PR branches cannot modify `prepare-pr-gpu`, `approve-pr-gpu`, `environment: gpu-ci-pr`, or the SHA checks.
- Pre-approval immutable SHA binding: `prepare-pr-gpu` resolves and publishes the immutable commit & tree SHAs before approval, both `run-name` and `approve-pr-gpu`'s job name display the exact commit SHA in the approval prompt, and `gpu-e2e` checks out that immutable SHA directly (never a mutable PR head ref) and verifies both `HEAD` and `HEAD^{tree}`.
- Protected GitHub Environment `gpu-ci-pr` with Required Reviewers (runner owner(s)) gates all PR runs on `ubuntu-latest` before any checkout occurs on the self-hosted Mac — label/triage permission alone cannot execute code on the runner host.
- PR checkouts are pinned to the exact approved `pull_request.head.sha` and verified with `git rev-parse HEAD` before running any build or test command.
- Minimal top-level `permissions: { contents: read }`.
- `actions/checkout` pinned to a full commit SHA with `persist-credentials: false`.
- Per-run isolated `PORT_AOT_DIR`, `PORT_CRASH_DIR`, and `TRANSLATOR_HOME` under `${{ runner.temp }}`.
- Prefer configuring the runner in `--ephemeral` mode (or inside a dedicated non-admin macOS account with zero commercial game files, personal credentials, or SSH keys in `$HOME`).

---

## 2. Runner Registration & Required Labels

Register an Apple Silicon Mac (macOS 27+ with Metal 4.1 GPU support and `>= 64 GiB` RAM) as a
GitHub Actions runner for the repository using these **exact** labels (`gpu-e2e.yml` requires a
registered self-hosted runner and stays queued when none is registered):

- `self-hosted` (applied automatically by `actions/runner`)
- `macOS` (applied automatically on macOS)
- `ARM64` (applied automatically on Apple Silicon)

The workflow targets:

```yaml
runs-on: [self-hosted, macOS, ARM64]
```

### Step-by-step registration

1. Create a dedicated non-admin macOS user (for example `ci-runner`) and log in to an Aqua GUI
   session if you want windowed `NSWindow` tests in `d3d11_e2e` and `vulkan_e2e` to open real
   windows (headless tests also run without a display).
2. In GitHub: **Settings → Actions → Runners → New self-hosted runner → macOS (ARM64)**.
3. Download and verify the official `actions-runner-osx-arm64-*.tar.gz` tarball from GitHub into
   `~/actions-runner`, then configure it:
   ```sh
   ./config.sh \
     --url https://github.com/<owner>/<repo> \
     --token <REGISTRATION_TOKEN> \
     --name apple-silicon-gpu-1 \
     --labels self-hosted,macOS,ARM64 \
     --work _work
   ```
4. Install and start the runner service (use a LaunchAgent inside the logged-in GUI session so
   Metal + `NSWindow` + CoreAudio have access to the window server and audio HAL):
   ```sh
   ./svc.sh install
   ./svc.sh start
   ```
5. Create the `gpu-ci` repository label in **Issues / Pull Requests → Labels** so maintainers can
   request GPU CI on reviewed pull requests.
6. Create the **`gpu-ci-pr`** protected Environment in **Settings → Environments → New environment**:
   - Enable **Required reviewers** and add only the runner owner(s) trusted with the Mac host.
   - Optionally restrict deployment branches or combine with `--ephemeral` runner registration so
     each job runs on a clean runner registration.

---

## 3. Host Software Prerequisites

Install the following on the self-hosted Apple Silicon runner:

| Dependency | Purpose | Install / Location |
|---|---|---|
| **macOS 26+ / 27+ (Apple Silicon, `>= 64 GiB` RAM)** | Physical Metal 4 GPU + CoreAudio HAL + headroom for `port-runner` (`46.76 GiB`) & iOS staticlib (`46.80 GiB`) builds (measured on `blood 0.0.26`) | Hardware requirement |
| **Xcode `27.3+` + Metal Toolchain + iPhoneOS SDK** | Provides `macosx27.3` (Metal 4.1) SDK, compiles MSL → `.metallib` offline (`xcrun -sdk macosx metal`), and builds iOS staticlibs | `xcode-select --install` + `xcodebuild -downloadComponent MetalToolchain` |
| **Blood `0.0.26`** | Builds and tests the 317-package `blood/` workspace | `blood-0.0.26-macos-arm64.tar.gz` (from `anomalyco/blood` `v0.0.26`) |
| **Zig 0.16.0** | Cross-compiles Windows x86-64 test guests (`tools/blood_guest_corpus.py`, `bench`) | On `PATH` or set `ZIG=/path/to/zig` |
| **MoltenVK (`libMoltenVK.dylib`)** *(optional)* | Optional MoltenVK driver for `PORT_VULKAN_BACKEND=moltenvk` tests | `brew install molten-vk` or `tools/moltenvk/build.sh` (override `PORT_VULKAN_DYLIB`) |
| **Metal Shader Converter 4.x** *(optional reference)* | Only for explicit `msc` / `prefer-native` comparisons | `~/.local/opt/metal-shaderconverter/lib/libmetalirconverter.dylib` (or `METAL_IRCONVERTER_DYLIB`) |

*(Note: `dxilconv`'s legacy build helper is archived on `legacy-rust:crates/dxil-metal/tools/dxilconv/`.)*

---

## 4. Suites Executed by `gpu-e2e.yml`

Every `blood 0.0.26` step uses its own **isolated `BLOOD_DB`** under `$RUNNER_TEMP` (never reusing
a DB across worktrees, across `blood lint` and `blood test`, or across `--release` and
`--release --opt s --lto off`), and passes strictly **one `packages/<name>`** per `blood test` call:

1. **`blood check --all-errors`** (`13.47 GiB` peak RSS).
2. **Build binaries** (separate DBs): `scripts/build_port_runner.sh --release` (`port-runner`,
   `46.76 GiB` peak RSS), `port_factory.main --release --opt s` (`3.93 GiB`), and
   `d3d12_replay.main --release --opt s` (`3.22 GiB`).
3. **Sequential `blood test` packages** — including `DXIL_REQUIRE_METAL=1` `packages/native-dxil`
   (`588/590` in `tests/fixtures/`), `shader-hub`, `d3d12-*`, `d3d12-replay`, `win32-d3d11`,
   `win32-audio`, `port-manifest`, `factory-catalogs`, `factory-doctor`, and `port-factory`.
4. **iOS ARM64 staticlibs** — `scripts/build_ios_staticlibs.sh --core --core-pkg port-ios-host --target ios-arm64 --opt s`
   (`libport_ios_host_ios.a` + `libaspf_cryptokit.a`, `46.80 GiB` peak RSS).
5. **Windows guest corpus** — `python3 tools/blood_guest_corpus.py --runner "$PORT_RUNNER"`
   (using `tests/guest-corpus/manifest.json`, `tests/fixtures/`, and `tools/moltenvk/`).
6. **`port-factory doctor --repo .` and `bench`** — catalog/schema validation plus guest benchmark
   suite against `db/bench_baselines.json`.

### Running the exact GPU CI suite locally

```sh
export MTL_DEBUG_LAYER=1
(cd blood && blood --db /tmp/aspf-ci-check check --all-errors)
scripts/build_port_runner.sh --release --db /tmp/aspf-ci-runner -o out/port-runner
(cd blood && blood --db /tmp/aspf-ci-pf build port_factory.main --release --opt s -o ../out/port-factory)
(cd blood && blood --db /tmp/aspf-ci-replay build d3d12_replay.main --release --opt s -o ../out/d3d12-replay)
(cd blood && DXIL_REQUIRE_METAL=1 blood --db /tmp/aspf-ci-test test packages/native-dxil)
(cd blood && for p in shader-hub d3d12-resources d3d12-pipeline d3d12-cmdlist d3d12-extras d3d12-replay win32-d3d11 win32-audio port-manifest factory-catalogs factory-doctor port-factory; do
  blood --db /tmp/aspf-ci-test test "packages/$p" || exit 1
done)
scripts/build_ios_staticlibs.sh --core --core-pkg port-ios-host --target ios-arm64 --opt s
python3 tools/blood_guest_corpus.py --runner ./out/port-runner
PORT_FACTORY=./out/port-factory tools/opsdb.sh doctor --repo .
PORT_FACTORY=./out/port-factory tools/opsdb.sh bench
```
