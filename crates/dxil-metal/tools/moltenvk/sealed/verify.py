"""Exercise the optional driver and its ordinary metadata control on an Apple GPU."""

import argparse
import ctypes
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path


HERE = Path(__file__).resolve().parent
DYLIB = "libMoltenVK.dylib"
COUNTERS = (
    "Convert SPIR-V to MSL source code",
    "Compile MSL into a MTLLibrary",
    "Load pre-compiled MSL into a MTLLibrary",
    "Specialize a retrieved MTLFunction",
    "Compile MTLFunctions into a pipeline",
)


def require(ok, what):
    if not ok:
        raise ValueError(what)


def build_tests(work, sealed):
    tests = HERE / "tests"
    include = f"-I{sealed}/src/MoltenVK/include"
    warnings = ["-Wall", "-Wextra", "-Werror"]
    cpp = ["xcrun", "clang++", "-std=c++17", *warnings, "-framework", "Foundation", "-framework", "Metal"]
    subprocess.run([*cpp, "-dynamiclib", tests / "observe.mm", "-o", "observe.dylib"], cwd=work, check=True)
    subprocess.run([*cpp, "-fobjc-arc", tests / "link.mm", "-o", "link"], cwd=work, check=True)
    # Select either driver per process via DYLD_LIBRARY_PATH.
    subprocess.run([
        "xcrun", "clang", "-std=c11", *warnings, include, tests / "commands.c",
        f"-L{sealed}", "-lMoltenVK", "-o", "commands",
    ], cwd=work, check=True)
    (work / "vulkan.def").write_text(
        "LIBRARY vulkan-1.dll\nEXPORTS\nvkCreateInstance\nvkGetInstanceProcAddr\nvkGetDeviceProcAddr\n"
    )
    env = dict(os.environ, ZIG_GLOBAL_CACHE_DIR=str(work / "zig-global"), ZIG_LOCAL_CACHE_DIR=str(work / "zig-local"))
    subprocess.run(["zig", "dlltool", "-m", "i386:x86-64", "-d", "vulkan.def", "-l", "vulkan.a"],
                   cwd=work, env=env, check=True)
    subprocess.run([
        "zig", "cc", "-target", "x86_64-windows-gnu", "-O2", *warnings, include,
        tests / "commands.c", "vulkan.a", "-o", "commands.exe",
    ], cwd=work, env=env, check=True)


def sandbox(program, hidden=(), read_only=None):
    # Per test process only. Permit our launcher and test executable. Also
    # deny opening compiler tools and converter libraries by name. OS Metal
    # services still work.
    profile = f'''(version 1)
        (allow default)
        (deny process-exec)
        (allow process-exec (literal "/usr/bin/env") (literal {json.dumps(str(program))}))
        (deny file-read* (regex #"/(xcrun|metal|metallib|metal-ar|metal-shaderconverter|dxc|dxil-metald|vulkan-store|spirv-as|spirv-opt|spirv-cross)$"))
        (deny file-read* (regex #"/(libmetalirconverter|libdxilconv|libdxcompiler|libspirv-cross)[^/]*$"))'''
    for directory in hidden:
        profile += f'\n(deny file-read* (subpath {json.dumps(str(directory))}))'
    if read_only:
        profile += f'\n(deny file-write* (subpath {json.dumps(str(read_only))}))'
    return ["/usr/bin/sandbox-exec", "-p", profile, "/usr/bin/env", "-i"]


def prove_denial(work):
    probe = work / "libmetalirconverter.dylib"
    probe.write_text("probe")
    prefix = sandbox("/bin/cat")
    subprocess.run([*prefix, "/bin/cat", work / "vulkan.def"], stdout=subprocess.DEVNULL, check=True)
    for command in (["/usr/bin/true"], ["/bin/cat", "/usr/bin/xcrun"], ["/bin/cat", probe]):
        result = subprocess.run([*prefix, *command], capture_output=True, text=True)
        require(result.returncode and "Operation not permitted" in result.stderr, f"tool denial failed: {result}")
        print(result.stderr.strip())
    probe.unlink()


def counters(log):
    result = []
    for label in COUNTERS:
        matches = re.findall(re.escape(label) + r".*count: (\d+)", log)
        require(len(matches) == 1, f"expected one device summary for {label}")
        result.append(int(matches[0]))
    return tuple(result)


def compare_sources(directory, log):
    # Undo only the namespace wrapper added to avoid duplicate entry names.
    # The clear fragment is intentionally specialized and checked by readback.
    sources = re.findall(r"PF_METAL source sync ([0-9a-f]{64})", log)
    static = hashlib.sha256((directory / "static.metal").read_bytes()).hexdigest()
    require(sources.count(static) == 1, "static source changed")
    include, *blocks = re.split(rb"^namespace ", (directory / "generated.metal").read_bytes(), flags=re.M)
    vertices, blits = set(), set()
    for block in blocks:
        name, body = block.split(b" {\n", 1)
        require(body.endswith(b"}\n"), "unexpected namespace wrapper")
        digest = hashlib.sha256(include + body[:-2]).hexdigest()
        if name.startswith(b"Blit_"):
            blits.add(digest)
        elif name in (b"Single", b"Layered"):
            vertices.add(digest)
    require(sum(s in vertices for s in sources) == 4, "clear vertex sources changed")
    require(sum(s in blits for s in sources) == 18, "blit sources changed")


class Runs:
    def __init__(self, args):
        self.args = args
        self.library = args.sealed / "utilities/commands.metallib"
        self.playback = args.work / "driver"
        self.playback.mkdir()
        shutil.copy2(args.sealed / DYLIB, self.playback / DYLIB)
        subprocess.run(["codesign", "--verify", "--strict", self.playback / DYLIB], check=True)

    def run(self, name, driver, *command, code=0, error="", summary=True, **extra):
        root = self.args.work / name
        root.mkdir()
        for d in ("home", "tmp", "empty", "drive", "log", "ctl", "aot"):
            (root / d).mkdir()
        sealed = driver != self.args.reference
        # Load just the signed dylib. Hide both original builds, even their
        # offline command library. Only the independent link test needs it.
        hidden = ()
        if driver == self.args.sealed and command[0] != self.args.work / "link":
            driver = self.playback
            hidden = (self.args.sealed, self.args.reference)
        env = dict(
            HOME=root / "home", CFFIXED_USER_HOME=root / "home", TMPDIR=str(root / "tmp") + "/",
            PATH=root / "empty", MTL_DEBUG_LAYER=1, MTL_SHADER_VALIDATION=1,
            MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1,
            MVK_CONFIG_LOG_LEVEL=3, MVK_CONFIG_PERFORMANCE_TRACKING=1,
            MVK_CONFIG_ACTIVITY_PERFORMANCE_LOGGING_STYLE=2, MVK_CONFIG_USE_METAL_ARGUMENT_BUFFERS=0,
            DYLD_INSERT_LIBRARIES=self.args.work / "observe.dylib",
        )
        if command[0] == self.args.runner:
            command = [*command, "--drive-c", root / "drive"]
            env.update(
                PORT_HEADLESS=1, AW2_NO_ACTIVATE=1, RUST_LOG="info",
                PORT_VULKAN_DYLIB=driver / DYLIB, PORT_LOG_DIR=root / "log", PORT_CONTROL_DIR=root / "ctl",
                PORT_AOT_DIR=root / "aot", TRANSLATOR_HOME=root / "drive", PORT_SHADER_CACHE=root / "shaders",
                PORT_PSO_CACHE=root / "pso", PORT_SHADER_CACHE_FALLBACK=0,
                PORT_VULKAN_SHADER_MODE="cache-only", PORT_VULKAN_SHADER_STORE=root / "empty",
            )
            if extra.get("PORT_VULKAN_SHADER_MODE") != "capture":
                env["PORT_SHADER_BACKEND"] = "cache-only"
        else:
            env["DYLD_LIBRARY_PATH"] = driver
        env.update(extra)
        prefix = sandbox(command[0], hidden, env.get("PORT_VULKAN_SHADER_STORE")) if sealed else ["/usr/bin/env", "-i"]
        print(root, flush=True)
        with (root / "console.log").open("wb") as out:
            result = subprocess.run([*prefix, *(f"{k}={v}" for k, v in env.items()), *command],
                                    cwd=root, stdout=out, stderr=subprocess.STDOUT, timeout=180)
        log = (root / "console.log").read_text()
        if command[0] == self.args.runner:
            log += (root / "log/port-runner.log").read_text()
            require(f"Loaded Vulkan/MoltenVK backend from {driver / DYLIB} " in log, "unexpected guest driver")
        require(result.returncode == code, f"{name} exited {result.returncode}, expected {code}")
        for marker in ("Metal API Validation Enabled", "Metal GPU Validation Enabled", "PF_METAL observing Apple"):
            require(marker in log, f"missing {marker}")
        bad = re.search(r"validation (?:error|failure)|failed assertion|GPU (?:address )?fault|command buffer error|"
                        r"execution of the command buffer was aborted|MTLDebugCommandBufferErrorDomain|UNIMPLEMENTED",
                        log, re.I)
        require(not bad, f"unexpected diagnostic {bad}")
        if error:
            require(error in log, f"missing rejection {error}")
        else:
            require("[mvk-error]" not in log and "FAIL:" not in log, "unexpected driver or guest failure")
        if sealed:
            require("PF_METAL source" not in log, "observed actual Metal source compile")
        if summary:
            counts = counters(log)
            print("  conversions, source, loads, specializations, pipelines", counts)
            loads = re.findall(r"PF_METAL data (\d+)", log)
            require(len(loads) == counts[2], "observer and driver disagree on library loads")
            if sealed:
                require(counts[:2] == (0, 0), "driver translated or compiled")
                if loads and driver == self.playback:
                    require(int(loads[0]) == self.library.stat().st_size, "wrong startup library")
            elif extra.get("PORT_VULKAN_SHADER_MODE") != "capture":
                require(log.count("PF_METAL source") == counts[1], "observer missed reference compilation")
        return log

    def commands(self):
        a = self.args
        native = a.work / "commands"
        guest = [a.runner, "--pe", a.work / "commands.exe"]
        log = self.run("link-all", a.sealed, a.work / "link", self.library, summary=False)
        require("kernels=26 blits=41 watermark=1 clears=16" in log, "incomplete link inventory")
        for driver, tag, startup, commands in [
            (a.reference, "reference", (0, 1, 0, 0, 0), (0, 27, 0, 0, 24)),
            (a.sealed, "sealed", (0, 0, 1, 0, 0), (0, 0, 1, 4, 24)),
        ]:
            log = self.run("startup-" + tag, driver, native, "startup")
            require("PF_COMMANDS passed startup" in log and counters(log) == startup, "wrong device startup")
            for platform, cmd in [("native-", [native]), ("windows-", guest)]:
                log = self.run(platform + tag, driver, *cmd)
                require(counters(log) == commands, "wrong command costs")
                if driver == a.reference:
                    compare_sources(self.library.parent, log)
                for marker in ("verified layers=1 texels=784 fill=1027 guards=2",
                               "verified layers=2 texels=1568 fill=1027 guards=2", "PF_COMMANDS passed commands"):
                    require(marker in log, f"missing readback {marker}")
        log = self.run("source", a.reference, native, "source")
        require("PF_METAL source sync" in log and "PF_METAL source async" in log
                and counters(log) == (0, 2, 0, 0, 0), "missing source controls")
        log = self.run("reject-source", a.sealed, native, "reject-source", error="rejects MSL source modules")
        require("PF_COMMANDS passed reject-source" in log and counters(log) == (0, 0, 1, 0, 0), "source accepted")
        for setting in ("FAST_MATH_ENABLED", "TEXTURE_1D_AS_2D"):
            log = self.run("reject-" + setting, a.sealed, native, "reject-device",
                           error="Sealed commands require", **{"MVK_CONFIG_" + setting: 0})
            require("PF_COMMANDS passed reject-device" in log and not any(counters(log)), "wrong profile accepted")

    def graphics(self):
        # Use the authored Win64 fixture retained by store::metadata_graphics.
        # Verify against a fresh ordinary-driver capture, including the actual
        # links from each replay. Only the offline steps may call vulkan-store.
        a = self.args
        cli = a.runner.with_name("vulkan-store")
        pe = [a.runner, "--pe", a.graphics]
        capture = a.work / "capture"
        store = a.work / "store"

        def guest(name, driver, **options):
            log = self.run(name, driver, *pe, MVK_CONFIG_USE_METAL_ARGUMENT_BUFFERS=int(a.argument_buffers), **options)
            policy = "Metal3 argument buffers" if a.argument_buffers else "discrete resource indexes"
            require(f"Descriptor sets binding resources using {policy}" in log, "wrong descriptor policy")
            return log

        def frames(log):
            for marker in ("VK_E2E_PASS", "PRE_RESIZE_READBACK_OK", "POST_RESIZE_READBACK_OK",
                           "GRAPHICS_REJECTED_BOTH_NULL", "DISABLE_OPTIMIZATION_REJECTED"):
                require(marker in log, f"missing guest marker {marker}")
            for layout in range(2):
                for spec in range(2):
                    require(f"COMPUTE_READBACK layout={layout} spec={spec} words=192" in log, "missing compute")
            hashes = re.findall(r"^FRAME_HASH (pre|post) ([0-9a-f]{16})$", log, re.M)
            require([tag for tag, _ in hashes] == ["pre", "post"], "missing frame hashes")
            print("  frames", hashes)
            return hashes

        log = guest("live", a.reference, PORT_VULKAN_SHADER_MODE="capture", PORT_VULKAN_SHADER_STORE=capture,
                    MVK_CONFIG_DISPLAY_WATERMARK=1)
        require("PF_METAL source async" in log and counters(log)[1] > 1, "missing live positive control")
        watermark_source = hashlib.sha256((self.library.parent / "watermark.metal").read_bytes()).hexdigest()
        require(log.count("PF_METAL source sync " + watermark_source) == 2, "watermark sources changed")
        reference = frames(log)
        subprocess.run([cli, "build", capture, store, "--target", "macos-26.0"], check=True)
        subprocess.run([cli, "reproduce", store, capture], check=True)
        for name, watermark in (("play", 0), ("watermark", 1)):
            log = guest(name, a.sealed, PORT_VULKAN_SHADER_STORE=store, MVK_CONFIG_DISPLAY_WATERMARK=watermark)
            require(frames(log) == reference, "changed readback")
            require(counters(log)[2] > 1 and counters(log)[4] > 0, "missing application library loads or pipelines")
            require(log.count("PF_METAL sync render watermarkVertex watermarkFragment") == 2 * watermark,
                    "wrong number of additional watermark pipelines")
            subprocess.run([cli, "verify", store, "--capture", capture, "--target", "macos-26.0",
                            "--links", a.work / name / "log/port-runner.log"], check=True)
        log = guest("empty-store", a.sealed, code=23, error="GRAPHICS_REQUIRED_REJECTED")
        require("PORT_VK_SHADER rejected" in log and counters(log) == (0, 0, 1, 0, 0), "store miss fell through")
        # This fixture exits at the failed pipeline call before destroying
        # the device. There is no end-of-life timer summary on this path.
        log = guest("raw-spirv", a.sealed, code=1, error="Sealed playback requires a compiled shader module",
                    summary=False, PORT_VULKAN_SHADER_MODE="off")
        require("returned VkResult=-3" in log and log.count("PF_METAL data") == 1, "raw SPIR-V accepted")

    def faults(self):
        # Build two disposable, signed negative controls from source. Keep
        # the inventory check and all the error paths intact in both of them.
        a = self.args

        def broken(name, file, old, new):
            tools = a.work / (name + "-tools")
            (tools / "sealed").mkdir(parents=True)
            for item in ("build.sh", "metadata-v1.patch", "swapchain-race-v1.patch", "sealed-v1.patch", "sealed/build.py",
                         "sealed/check.py", "sealed/emit.mm", "sealed/PFCommandLibrary.h"):
                shutil.copy2(HERE.parent / item, tools / item)
            source = tools / "sealed" / file
            text = source.read_text()
            require(text.count(old) == 1, f"stale fault injection for {file}")
            source.write_text(text.replace(old, new))
            build = a.work / name
            with (a.work / (name + ".log")).open("wb") as out:
                subprocess.run([tools / "build.sh", "--sealed", "--archives", a.sealed / "downloads", build],
                               stdout=out, stderr=subprocess.STDOUT, check=True)
            return build

        missing = broken("incomplete", "build.py", '"metallib", *air,', '"metallib", "static.air", "generated.air",')
        log = self.run("missing-entry", missing, a.work / "commands", "reject-device",
                       error="Missing sealed command function watermark")
        require("PF_COMMANDS passed reject-device" in log and counters(log) == (0, 0, 1, 0, 0), "bad inventory")
        miss = broken("wrong-key", "PFCommandLibrary.h", '@"::fragCmdBlitImage"', '@"::absentBlit"')
        for synchronous, call in [(1, "vkQueueSubmit"), (0, "vkQueueWaitIdle")]:
            log = self.run("reject-" + call, miss, a.work / "commands", code=1, summary=False,
                           error="Missing sealed blit", MVK_CONFIG_SYNCHRONOUS_QUEUE_SUBMITS=synchronous)
            require(re.search(call + r".*returned -4", log) and log.count("PF_METAL data") == 1,
                    "lookup failure did not reach Vulkan")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("reference", "sealed", "runner", "work"):
        parser.add_argument(name, type=lambda p: Path(p).resolve())
    parser.add_argument("--graphics", type=lambda p: Path(p).resolve(), help="retained store::metadata_graphics PE")
    parser.add_argument("--argument-buffers", action="store_true", help="exercise tier-2 descriptors in --graphics")
    parser.add_argument("--faults", action="store_true", help="also build two broken drivers and require rejection")
    args = parser.parse_args()
    if args.argument_buffers and not args.graphics:
        parser.error("--argument-buffers needs --graphics")
    args.work.mkdir()
    subprocess.run([sys.executable, HERE / "check.py", args.sealed, "--reference", args.reference / DYLIB], check=True)
    require(ctypes.CDLL(str(args.sealed / DYLIB)).portSealedUtilitiesMVK1() == 1, "wrong sealed ABI")
    build_tests(args.work, args.sealed)
    prove_denial(args.work)
    runs = Runs(args)
    runs.commands()
    if args.graphics:
        runs.graphics()
    if args.faults:
        runs.faults()
    print("Passed sealed driver checks")


if __name__ == "__main__":
    main()
