"""Collect attribution from the exact sources used by build.sh."""

import hashlib
import sys
from pathlib import Path


HERE = Path(__file__).resolve().parent
PROJECT = HERE.parents[3]


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def section(name, text):
    return f"\n{name}\n{'-' * len(name)}\n{text.rstrip()}\n"


def notices(root, sealed):
    src = root / "src"
    external = src / "External"
    yield "Modified MoltenVK 1.4.0 for Apple Silicon Port Factory\n"
    yield "This build adds direct shader metadata, fixes swapchain recreation drawableSize ordering, and updates descriptor binding and cache identity.\n"
    patches = ["metadata-v1.patch", "swapchain-race-v1.patch"]
    if sealed:
        patches.append("sealed-v1.patch")
        yield "It embeds offline command and watermark shaders and disables runtime source compilation.\n"
        yield f"Embedded command library SHA-256 {digest(root / 'utilities/commands.metallib')}\n"
    else:
        yield "This build can compile shader source at runtime.\n"
    yield f"Driver SHA-256 before application signing {digest(root / 'libMoltenVK.dylib')}\n"
    for name in patches:
        patch = HERE / name
        yield f"\n{name} SHA-256 {digest(patch)}\n"
        for line in patch.read_text().splitlines():
            if line.startswith("+++ b/"):
                yield f"Modified {line[6:]}\n"
    yield "The build also sets the revision in Scripts/gen_moltenvk_rev_hdr.sh.\n"
    if sealed:
        yield "Added PFCommandLibrary.h and the generated PFCommandLibrary.inc.\n"

    # Sources are pinned in build.sh. Require each input, including licenses
    # for nested dependencies that have no top-level file of their own.
    sources = [
        ("KhronosGroup/MoltenVK", src, ["LICENSE"]),
        (
            "KhronosGroup/SPIRV-Cross",
            external / "SPIRV-Cross",
            [
                "LICENSE",
                "LICENSES/Apache-2.0.txt",
                "LICENSES/CC-BY-4.0.txt",
                "LICENSES/LicenseRef-KhronosFreeUse.txt",
                "LICENSES/MIT.txt",
            ],
        ),
        ("KhronosGroup/SPIRV-Tools", external / "SPIRV-Tools", ["LICENSE"]),
        (
            "KhronosGroup/SPIRV-Headers",
            external / "SPIRV-Tools/external/spirv-headers",
            ["LICENSE"],
        ),
        (
            "KhronosGroup/Vulkan-Headers",
            external / "Vulkan-Headers",
            [
                "LICENSE.md",
                "LICENSES/Apache-2.0.txt",
                "LICENSES/MIT.txt",
            ],
        ),
        ("KhronosGroup/Vulkan-Tools", external / "Vulkan-Tools", ["LICENSE.txt"]),
        (
            "USCiLab/cereal",
            external / "cereal",
            ["LICENSE", "include/cereal/external/rapidxml/license.txt"],
        ),
        ("zeux/Volk", external / "Volk", ["LICENSE.md"]),
    ]
    for repo, directory, licenses in sources:
        name = repo.split("/")[1]
        rev = (
            "v1.4.0"
            if directory == src
            else (src / "ExternalRevisions" / f"{name}_repo_revision")
            .read_text()
            .strip()
        )
        archive = root / "downloads" / f"{name}.tgz"
        yield f"\nhttps://github.com/{repo}/tree/{rev}\nSource archive SHA-256 {digest(archive)}\n"
        for filename in licenses:
            yield section(
                f"{name}/{filename}", (directory / filename).read_text(encoding="utf-8")
            )

    for relative, end in [
        (
            "MoltenVK/MoltenVK/Commands/MVKCommandPipelineStateFactoryShaderSource.h",
            "*/",
        ),
        ("MoltenVK/MoltenVK/Utility/MVKWatermarkShaderSource.h", "*/"),
        ("External/cereal/include/cereal/external/base64.hpp", "*/"),
        ("External/cereal/include/cereal/external/rapidjson/rapidjson.h", "#ifndef"),
    ]:
        header, marker, _ = (src / relative).read_text(encoding="utf-8").partition(end)
        if not marker or "Copyright" not in header:
            raise ValueError(f"missing source attribution in {relative}")
        yield section(relative, header + (marker if end == "*/" else ""))

    for name in ["LICENSE-APACHE", "LICENSE-MIT"]:
        yield section(
            f"Apple Silicon Port Factory/{name}",
            (PROJECT / name).read_text(encoding="utf-8"),
        )


if __name__ == "__main__":
    root = Path(sys.argv[1])
    text = "".join(notices(root, (root / "utilities/manifest.json").is_file()))
    (root / "MoltenVK-notices.txt").write_text(text, encoding="utf-8")
