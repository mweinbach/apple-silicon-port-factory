# Port Factory offline shader compiler for Apple Silicon

This distribution converts shader files, Direct3D captures and Vulkan
programs on a build Mac. It contains six command-line tools. It omits
the Windows game runner, converter helper, device replay application,
Vulkan command drivers and app packaging support. Use the full shader kit
to prepare a game for playback. A Metal library for one platform cannot
stand in for another platform or for a local device pipeline.

## Verify the compiler

Check the archive against a separately trusted SHA-256 before extracting.
Use macOS with Xcode and its Metal toolchain. Run these checks from the
extracted directory with Python 3.

```sh
shasum -a 256 -c SHA256SUMS
(cd bin && shasum -a 256 -c SHA256SUMS)
python3 scripts/check_shader_kit.py bin --include-ios
```

Pass `--spirv-val /path/to/spirv-val` to include independent SPIR-V checks
and a linked Vulkan program. The iOS and Simulator checks are offline
library builds. They provide no execution result for those devices.

## Use an explicit input set

To compile a directory into a fresh local cache, start with one worker.
Set `INPUTS` and `CACHE` to your own directories and select the deployment
target required by the application. Keep the JSON report and review each
entry. Strict mode exits unsuccessfully on rejected shader inputs.

```sh
PORT_SHADER_COMPILER=native PORT_SHADER_BACKEND=inprocess \
  bin/port-factory precompile-shaders "$INPUTS" --cache "$CACHE" \
    --native-target macos-27.0 --jobs 1 --strict --json
```

See the [input format guide](docs/OFFLINE_SHADERS.md),
[Direct3D capture instructions](docs/SHADER_KIT.md) and
[Vulkan program guide](docs/VULKAN_PROGRAMS.md). The shared guides also
describe tools available in the full kit. For Direct3D, use
`scripts/check_d3d_capture.py` with `--libraries-only` for offline checks.
For the Vulkan inventory use `scripts/check_vulkan_samples.py` with your
own samples and validator. Treat library success, device pipeline creation
and comparison of real output as separate results.

To inspect existing readbacks offline, use `scripts/compare_dispatches.py`
and `scripts/locate_dispatch.py`. Collect raw reports and inventory files
on the device with the full kit first. The included `check_dispatches.py`
provides report validation and needs the separate replay binary to run
new captures. See the
[readiness guide](docs/SHADER_READINESS.md) for evidence and limitations.
