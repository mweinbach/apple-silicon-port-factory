#!/bin/sh
# Set DXC_COMPILE to the driver built from tools/dxc_compile.cpp.
set -eu
cd "$(dirname "$0")"
"${DXC_COMPILE:?}" patch.hlsl line.hs.dxil hs_6_6 HS -validator-version 1.6
"$DXC_COMPILE" patch.hlsl point.hs.dxil hs_6_6 HS -validator-version 1.6 -DPOINTS
"$DXC_COMPILE" patch.hlsl line.ds.dxil ds_6_6 DS -validator-version 1.6
