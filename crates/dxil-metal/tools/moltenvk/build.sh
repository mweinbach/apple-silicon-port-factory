#!/bin/bash
# Build the optional host metadata interface on the upstream 1.4.0 driver.
# Everything stays in a fresh directory. Nothing is installed or selected.
set -euo pipefail
sealed=no
archives=
if [[ ${1:-} == --sealed ]]; then sealed=yes; shift; fi
if [[ ${1:-} == --archives && $# -ge 2 ]]; then
    archives=$(cd "$2" && pwd)
    shift 2
fi
if [[ $# != 1 || -z $1 || $1 == --* ]]; then
    echo "Usage: $0 [--sealed] [--archives PREVIOUS_DOWNLOADS] NEW_BUILD_DIRECTORY" >&2
    exit 2
fi
here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$(dirname "$1")"
mkdir "$1"
cd "$1"
root=$PWD
mkdir downloads
fetch() {
    local repo=$1 revision=$2 dest=$3 sum=$4 archive
    archive="$root/downloads/${repo##*/}.tgz"
    if [[ -n $archives ]]; then
        cp "$archives/${repo##*/}.tgz" "$archive"
    else
        curl --fail --location --retry 2 "https://codeload.github.com/$repo/tar.gz/$revision" -o "$archive"
    fi
    printf '%s  %s\n' "$sum" "$archive" | shasum -a 256 -c -
    mkdir -p "$dest"
    tar -xzf "$archive" -C "$dest" --strip-components=1
}

fetch KhronosGroup/MoltenVK refs/tags/v1.4.0 src fc74aef926ee3cd473fe260a93819c09fdc939bff669271a587e9ebaa43d4306
cd src
# Same inputs and Xcode projects as upstream fetchDependencies --macos,
# using its exact revisions without cloning repository histories.
while read -r repo sum; do
    name=${repo##*/}
    dest="External/$name"
    if [[ $name == SPIRV-Headers ]]; then dest=External/SPIRV-Tools/external/spirv-headers; fi
    fetch "$repo" "$(cat "ExternalRevisions/${name}_repo_revision")" "$dest" "$sum"
done <<'DEPS'
USCiLab/cereal 26361b539fe50eee308b564faa2742166d2922a7ab0bd4870ac55708581228c8
KhronosGroup/Vulkan-Headers ffb110888bb4f865550e7df686d36759424ebb27f3285a35f1d464f32ae60b46
KhronosGroup/SPIRV-Cross 20df32bfe466a9919219762d76235ab64f53fb4344d07383886b05783680570c
KhronosGroup/SPIRV-Tools e5d933754fdbf3b85e9022a9f3593ade1770fe7d273d0fe81157092c248aa095
KhronosGroup/SPIRV-Headers dc7294017073c50be0f880d637add583bfffe5b9f9ee1f5de6e04eae8509da1e
KhronosGroup/Vulkan-Tools 9fbae6672c9a5c01ee0ea52b9b3102520e01777782da7797ba7d0c4ec6a32381
zeux/Volk ab1664d17dbad0d68c07cffe0dd973fd48cfbcfa63b5b004f7b70c335dad9051
DEPS
unzip -qo -d External/SPIRV-Tools Templates/spirv-tools/build.zip
patch -p1 < "$here/metadata-v1.patch"
patch -p1 < "$here/swapchain-race-v1.patch"

# MoltenVK incorporates this prefix in its pipelineCacheUUID. Give the
# modified source its own identity even when built inside another checkout.
deployment=14.0
if [[ $sealed == yes ]]; then
    deployment=26.0
    # Apply in the extracted tree even when the build is under a Git checkout.
    # The overlapping shader and pipeline hunks match displaced source after
    # the metadata additions. Other inputs are byte-pinned above.
    GIT_CEILING_DIRECTORIES="$root" git apply --unidiff-zero "$here/sealed-v1.patch"
    python3 "$here/sealed/build.py" "$root"
    revision=$(shasum -a 256 "$root/utilities/manifest.json" | cut -c1-40)
else
    revision=$(cat "$root/downloads/MoltenVK.tgz" "$here/metadata-v1.patch" "$here/swapchain-race-v1.patch" | shasum -a 256 | cut -c1-40)
fi
sed -i '' "s/^MVK_GIT_REV=.*/MVK_GIT_REV=$revision/" Scripts/gen_moltenvk_rev_hdr.sh
args=(-jobs 2 -quiet -configuration Release -destination generic/platform=macOS
      ARCHS=arm64 ONLY_ACTIVE_ARCH=YES MACOSX_DEPLOYMENT_TARGET="$deployment" CODE_SIGNING_ALLOWED=NO)
SKIP_PACKAGING=Y xcodebuild "${args[@]}" -project ExternalDependencies.xcodeproj \
    -scheme ExternalDependencies-macOS -derivedDataPath "$PWD/External/build/Intermediates/macOS" build
PROJECT_DIR="$PWD" CONFIGURATION=Release bash Scripts/create_ext_lib_xcframeworks.sh
ln -s Release External/build/Latest
xcodebuild "${args[@]}" -project MoltenVKPackaging.xcodeproj -scheme 'MoltenVK Package (macOS only)' \
    -derivedDataPath "$root/build" build
cp Package/Release/MoltenVK/dynamic/dylib/macOS/libMoltenVK.dylib "$root/"
cd "$root"
nm -gU libMoltenVK.dylib | grep ' T _portSetShaderMetadataMVK1$'
if [[ $sealed == yes ]]; then
    nm -gU libMoltenVK.dylib | grep ' T _portSealedUtilitiesMVK1$'
    xcrun vtool -show-build libMoltenVK.dylib | grep 'minos 26\.0$'
    codesign --force --sign - --timestamp=none libMoltenVK.dylib
    python3 "$here/sealed/check.py" "$root"
fi
codesign --verify --strict libMoltenVK.dylib
shasum -a 256 libMoltenVK.dylib > SHA256SUMS
echo "Built $root/libMoltenVK.dylib"
