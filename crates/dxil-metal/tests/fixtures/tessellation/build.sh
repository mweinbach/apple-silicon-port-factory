#!/bin/sh
# Set DXC_COMPILE to the driver built from tools/dxc_compile.cpp.
set -eu
cd "$(dirname "$0")"
"${DXC_COMPILE:?}" patch.hlsl line.hs.dxil hs_6_6 HS -validator-version 1.6
"$DXC_COMPILE" patch.hlsl point.hs.dxil hs_6_6 HS -validator-version 1.6 -DPOINTS
"$DXC_COMPILE" patch.hlsl line.ds.dxil ds_6_6 DS -validator-version 1.6
"$DXC_COMPILE" patch.hlsl line.ps.dxil ps_6_6 PSPatch -validator-version 1.6
"$DXC_COMPILE" patch.hlsl patch.gs.dxil gs_6_6 GSPatch -validator-version 1.6
for stage in vs hs ds ps; do
    entry=$(printf '%s' "$stage" | tr '[:lower:]' '[:upper:]')
    "$DXC_COMPILE" layer.hlsl "layer.$stage.dxil" "${stage}_6_6" "$entry" -validator-version 1.6
done
for stage in vs hs ds gs; do
    entry=$(printf '%s' "$stage" | tr '[:lower:]' '[:upper:]')
    "$DXC_COMPILE" heaps.hlsl "heaps.$stage.dxil" "${stage}_6_6" "$entry" -validator-version 1.6
done
"$DXC_COMPILE" routing.hlsl routing.ds.dxil ds_6_6 DS -validator-version 1.6
"$DXC_COMPILE" routing.hlsl transit.ds.dxil ds_6_6 DSTransit -validator-version 1.6
"$DXC_COMPILE" routing.hlsl routing.gs.dxil gs_6_6 GS -validator-version 1.6
"$DXC_COMPILE" routing.hlsl routing.ps.dxil ps_6_6 PS -validator-version 1.6
for stage in vs hs ds; do
    entry=$(printf '%s' "$stage" | tr '[:lower:]' '[:upper:]')
    "$DXC_COMPILE" comparison.hlsl "comparison.$stage.dxil" "${stage}_6_6" "$entry" -validator-version 1.6
done
