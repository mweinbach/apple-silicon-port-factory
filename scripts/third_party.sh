#!/usr/bin/env zsh
# Fetches optional pinned upstream reference repositories into ./third_party/
# using plain shallow `git clone` (no git submodules; ./third_party/ is gitignored).
#
# Usage:
#   ./scripts/third_party.sh                 # minimal set: directx-headers + vgmstream (~35 MB)
#   ./scripts/third_party.sh --minimal       # same as default
#   ./scripts/third_party.sh --all           # all reference repos (includes Wine, PhysX/NvCloth/FidelityFX)
#   ./scripts/third_party.sh <name> [...]    # fetch specific repos by name (e.g. vgmstream wwiser)
set -euo pipefail
cd "${0:A:h}/.."
export GIT_LFS_SKIP_SMUDGE=1

# name | url | ref-kind (branch|tag|commit) | ref
ALL_DEPS=(
  "directx-headers|https://github.com/microsoft/DirectX-Headers.git|commit|adbd6f3ba40795c46a8d0f33af00bcb57ff0f0a4"
  "vgmstream|https://github.com/vgmstream/vgmstream.git|commit|7dc938fa2f210943b37c7b6511852b516ef432ab"
  "wine-12|https://github.com/wine-mirror/wine.git|tag|wine-12.0-rc2"
  "wwiser|https://github.com/bnnm/wwiser.git|commit|08e937b649bc7007c234bbd59e34a41d5eef3b38"
  "faudio|https://github.com/FNA-XNA/FAudio.git|tag|26.10"
  "mimalloc|https://github.com/microsoft/mimalloc.git|tag|v2.1.2"
  "luau|https://github.com/luau-lang/luau.git|commit|421cc8158a752c8933a3d73555fd79df631a90b6"
  "recastnavigation|https://github.com/recastnavigation/recastnavigation.git|commit|9f4ce64458dfae86e1239c525ddc219c4e9e06f1"
  "nv_cluster_builder|https://github.com/nvpro-samples/nv_cluster_builder.git|commit|2c5634b1b51e1fb2e43cfc630c590d6807372ce0"
  "nri|https://github.com/NVIDIA-RTX/NRI.git|tag|v1.99"
  "nrd|https://github.com/NVIDIA-RTX/NRD.git|tag|v4.3.6"
  "streamline|https://github.com/NVIDIA-RTX/Streamline.git|tag|v2.7.2"
  "fidelityfx-sdk|https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK.git|tag|v2.3.0"
  "nvcloth|https://github.com/NVIDIAGameWorks/NvCloth.git|commit|d243404d4ba88bcf53f7310cc8980b4efe38c19f"
  "physx-3.4|https://github.com/NVIDIAGameWorks/PhysX-3.4.git|commit|5e42a5f112351a223c19c17bb331e6c55037b8eb"
  "opendlss-nr|https://github.com/maanHimself/OpenDLSS-NR.git|branch|main"
)

MINIMAL_NAMES=(directx-headers vgmstream)

typeset -a SELECTED
if [[ $# -eq 0 || "$1" == "--minimal" ]]; then
  SELECTED=("${MINIMAL_NAMES[@]}")
elif [[ "$1" == "--all" ]]; then
  for entry in "${ALL_DEPS[@]}"; do
    IFS='|' read -r name _ _ _ <<< "$entry"
    SELECTED+=("$name")
  done
elif [[ "$1" == "-h" || "$1" == "--help" ]]; then
  sed -n '2,9p' "$0"
  exit 0
else
  SELECTED=("$@")
fi

mkdir -p third_party

for wanted in "${SELECTED[@]}"; do
  found=""
  for entry in "${ALL_DEPS[@]}"; do
    IFS='|' read -r name url kind ref <<< "$entry"
    if [[ "$name" == "$wanted" ]]; then
      found="$entry"
      break
    fi
  done
  if [[ -z "$found" ]]; then
    echo "Unknown third_party entry: $wanted" >&2
    exit 1
  fi
  IFS='|' read -r name url kind ref <<< "$found"
  dest="third_party/$name"
  if [[ -d "$dest" && -n "$(ls -A "$dest" 2>/dev/null)" ]]; then
    echo "== $name: already present at $dest"
  elif [[ "$kind" == "commit" ]]; then
    echo "== fetching $name (commit ${ref[1,12]}) -> $dest"
    mkdir -p "$dest"
    git -C "$dest" init -q
    git -C "$dest" remote add origin "$url"
    git -C "$dest" fetch --depth 1 origin "$ref"
    git -C "$dest" checkout -q FETCH_HEAD
  else
    echo "== cloning $name ($kind $ref) -> $dest"
    git clone --depth 1 --branch "$ref" "$url" "$dest"
  fi
  if [[ "$name" == "wine-12" ]]; then
    # Reproducible comparison against the previous porting pass. Never
    # reset a developer's checkout or replace a local tag.
    current=a2dbe4e6354dfa797077a08d9674ddd274530a98
    previous=6a4bd25bb98dd0a840bef4a5ee8e8f4e07f3a987
    if [[ "$(git -C "$dest" rev-parse --verify 'HEAD^{commit}' 2>/dev/null)" != "$current" ]]; then
      echo "Expected $ref ($current) in $dest. Check the local checkout." >&2
      exit 1
    fi
    if ! git -C "$dest" show-ref --verify --quiet refs/tags/wine-11.23; then
      git -C "$dest" fetch --depth 1 --no-tags "$url" refs/tags/wine-11.23:refs/tags/wine-11.23
    fi
    if [[ "$(git -C "$dest" rev-parse --verify 'wine-11.23^{commit}')" != "$previous" ]]; then
      echo "Unexpected wine-11.23 tag in $dest. Expected $previous." >&2
      exit 1
    fi
  fi
done

echo "third_party ready."
