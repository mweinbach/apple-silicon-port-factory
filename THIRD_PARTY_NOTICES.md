# Third-Party Notices

Original code in this repository is dual-licensed under the MIT License or Apache License,
Version 2.0 (`LICENSE-MIT`, `LICENSE-APACHE`), at your option. Portions ported from or derived
from [Wine](https://www.winehq.org/) and other `LGPL-2.1-or-later` references are permitted and
governed by the GNU Lesser General Public License, Version 2.1 or later (`LICENSE-LGPL-2.1`),
yielding the combined workspace SPDX expression `(MIT OR Apache-2.0) AND LGPL-2.1-or-later`.
This file documents embedded/ported third-party code, third-party data, and optional external
tool integrations.

> **Path note (Rust → Blood cutover):** The active runtime lives in Blood `0.0.26` packages under
> `blood/packages/`. Historical `crates/` provenance paths below refer to the archived legacy Rust
> workspace preserved on the deletion-protected `legacy-rust` branch (`archive/legacy-rust` tag),
> alongside the corresponding active Blood ports under `blood/packages/`.

## Embedded and Ported Third-Party Code

### Wine 11.23 and 12.0-rc2 (ported and adapted Windows API and NT implementations)

The [Wine source repository](https://gitlab.winehq.org/wine/wine) supplies two reference points.
The earlier pass used [wine-11.23](https://github.com/wine-mirror/wine/tree/6a4bd25bb98dd0a840bef4a5ee8e8f4e07f3a987).
The next pass uses [wine-12.0-rc2](https://github.com/wine-mirror/wine/tree/a2dbe4e6354dfa797077a08d9674ddd274530a98).
See [the comparison instructions](docs/THIRD_PARTY.md#wine-reference-and-export-audit).

- **Copyright:** Copyright (c) 1993-2026 the Wine project authors
- **License:** GNU Lesser General Public License, Version 2.1 or later (`LGPL-2.1-or-later`; see
  `LICENSE-LGPL-2.1` in this repository).
- **Scope & Modifications:** Selected Windows API, NT syscall/runtime, cryptography/PKI, and
  Win32 subsystem algorithms, data tables, and compatibility logic may be ported or adapted from
  Wine into idiomatic Rust (primarily under `crates/win32-rt/` and related runtime crates) or Blood
  (under `blood/packages/win32-*/`, plus the 6 static data-table/lookup files under
  `blood/packages/port-manifest/`) to run natively on Apple Silicon (macOS/iOS) primitives without
  running Wine at runtime. Files containing code ported or derived from Wine carry upstream
  attribution notices (and, under `blood/packages/win32-*/`, per-file
  `SPDX-License-Identifier: LGPL-2.1-or-later` headers) and remain governed by `LGPL-2.1-or-later`;
  original files written independently remain dual-licensed under `MIT OR Apache-2.0`.

The sparse best-fit mappings in `crates/win32-rt/src/kernel32/string/bestfit.rs`
derive from the pinned Wine 12.0-rc2 `nls/c_*.nls` files. Wine's
`tools/make_unicode` (copyright 2000 Alexandre Julliard) identifies the upstream
Microsoft Windows Supported Code Page Data Files. The offline verifier
[`tools/wine_nls_bestfit.py`](tools/wine_nls_bestfit.py) checks the source digest
and reconstructs the aliases for each code page. The runtime requires no Wine NLS files.

The DXBC blob implementation in `crates/win32-rt/src/misc/d3dcompiler_47/dxbc.rs`
adapts section parsing, validation and alignment from Wine's
[D3DCompiler](https://github.com/wine-mirror/wine/blob/a2dbe4e6354dfa797077a08d9674ddd274530a98/dlls/d3dcompiler_43/blob.c)
and its bundled [vkd3d-shader](https://github.com/wine-mirror/wine/tree/a2dbe4e6354dfa797077a08d9674ddd274530a98/libs/vkd3d/libs/vkd3d-shader).
The `vkd3d` 2.2 compatibility modules under `crates/win32-rt/src/misc/wined3d/vk_*.rs`
likewise adapt format tables, instance/device interop, DXBC framing, root-signature, and
shader-scan behavior from Wine 12.0-rc2's bundled
[libs/vkd3d](https://github.com/wine-mirror/wine/tree/a2dbe4e6354dfa797077a08d9674ddd274530a98/libs/vkd3d).
These portions retain the `LGPL-2.1-or-later` terms and the upstream notices for Józef
Kucia, Henri Verbeet, Rico Schüller, Conor McCarthy, and Zebediah/Elizabeth Figura for
CodeWeavers recorded in the source.

Additional Wine 12.0-rc2 adaptations across `crates/win32-rt/src/` (including
`wine_unavailable.rs` from `libs/winecrt0/stub.c`, `misc/shlwapi/system.rs` from
`libs/winecrt0/dll_version.c`, `wine_extensions.rs`, `ntdll/`, `kernel32/`, `advapi32/`,
`user32/`, `msvcrt/`, `ucrt/`, and `misc/` subsystem modules such as `wined3d/`, `win32u/`,
`shell32/filemenu.rs`, `wldap32/`, `rpcrt4/`, `msvcp140/`, `concrt140/`, `dbghelp/`,
`imagehlp/`, `crypt32/`, `secur32/`, `bcrypt/`, `wintrust/`, `wininet/`, `winhttp/`, `msi/`,
`d3dx9_43/`, `d3dx10_43/`, `gdi32/`, `gdiplus/`, `uxtheme/`, and `winemapi.rs`) retain their
per-file upstream copyright notices and remain governed by `LGPL-2.1-or-later`.
`crates/win32-rt/src/ntdll/digests.rs` follows Wine's `dlls/ntdll/crypt.c` (which itself
notes public-domain MD4/MD5/SHA-1 origins by Colin Plumb and Steve Reid), and
`crates/win32-rt/src/misc/winsqlite3/{connections,extensions,vfs}.rs` follow the
public-domain SQLite 3.54.1 ABI structures in Wine's `include/winsqlite/winsqlite3.h` and
`libs/sqlite3/sqlite3.c` while dynamically delegating to host `libsqlite3.dylib`.

The NT file, process, thread and environment providers also use Wine's
`dlls/ntdll/` and `server/` as behavior references. WineD3D dispatch follows
`include/wine/wined3d.h` and `dlls/wined3d/{cs,device}.c`. Event Log declarations
were checked against `include/winevt.h`. The exception replacement pass also
uses Wine's `include/d3dx9mesh.h`, DirectShow IDL, service definitions and
`dlls/{ntdll,win32u,user32,gdi32,setupapi,quartz,rpcrt4}` for API behavior
and layout. File-level notices identify the relevant upstream contributors.

### ReactOS (shell helpers and runtime references)

- **Upstream:** https://github.com/reactos/reactos
- **Copyright:** Copyright (c) 2023–2026 Katayama Hirofumi MZ (`LGPL-2.0-or-later`) and
  retained Wine-origin contributors (`dll/win32/shlwapi/{ordinal.c,assoc.c}`, Copyright
  1997–2003 Marcus Meissner, Jürgen Schmied, and Jon Griffiths, `LGPL-2.1-or-later`)
- **License:** `LGPL-2.0-or-later` / `LGPL-2.1-or-later`, redistributed under
  `LGPL-2.1-or-later` (`LICENSE-LGPL-2.1`)
- **Scope & Modifications:** Selected `shlwapi` and `shcore` shell helper behaviors under
  `crates/win32-rt/src/misc/shlwapi/{assoc/compat.rs,assoc/source.rs,client.rs,context.rs,description.rs,folder.rs,legacy.rs,property.rs,property/profile.rs,wine_msgbox.rs,zones.rs}`
  and `crates/win32-rt/src/misc/shcore/policies.rs` are adapted from ReactOS's
  `dll/win32/shlwapi/{appcompat.c,querysrc.cpp,propbag.cpp,policy.cpp,utils.cpp,zonechk.c,ordinal.c,assoc.c}`
  and `sdk/include/reactos/*` into Rust.
- Other ABI and behavior references include ReactOS `sdk/lib/rtl`,
  `dll/win32/kernel32/client`, `sdk/lib/dnslib` and `win32ss` for the NT
  range and stream APIs, file identity, console, DNS string conversion, IME
  and window handling. System Informer [phnt](https://github.com/winsiderss/systeminformer/tree/master/phnt/include)
  and DynamoRIO [Dr. Memory](https://github.com/DynamoRIO/drmemory/tree/master/drsyscall)
  provide additional signature references. The implementations use the guest's
  own object, file and message models.
- For `crates/win32-rt/src/ntdll/extra_local.rs`, the CSR capture layout, Unicode
  transform and heap validation also use ReactOS
  `subsystems/csr/csrlib/capture.c` and `sdk/lib/rtl/{encode,heap}.c` as behavior
  references, alongside System Informer `phnt/include/{ntcsr,ntrtl}.h` and
  Geoff Chappell’s notes on the CSR capture header.

The local registry transaction implementation in `crates/win32-rt/src/ntdll/rxact.rs`
and `advapi32/registry_native_write.rs` follows the layouts and transaction
protocol in [ReactOS rxact.c](https://github.com/reactos/reactos/blob/master/sdk/lib/rtl/rxact.c).
Copyright 2014 Timo Kreuzer. The [MIT permission notice and disclaimer](LICENSE-MIT)
apply to that upstream work.

### OpenDLSS-NR (opt-in Metal 4.1 neural rendering backend)

- **Upstream:** https://github.com/maanHimself/OpenDLSS-NR (consulted/ported from commit `9d08f41` and 31-block topology layout)
- **Copyright:** Copyright (c) 2026 maan
- **License:** MIT License (`LICENSE-MIT`)
- **Scope & Modifications:** The opt-in neural rendering backend in
  `crates/d3d12-metal/src/metal/nr/` (model loader, geometry/topology rules, exact Ada F13/F24
  fixed-point numeric definitions, fixture parity verifier, and MSL 4.1 kernels including a
  Metal 4.1 MPP FP8 fast path, streamed ViT global attention, and lifetime-aliased activation pool)
  is ported from `OpenDLSS-NR`. Not affiliated with, endorsed by, or supported by NVIDIA
  Corporation. "DLSS" is a trademark of NVIDIA Corporation. No NVIDIA software, headers, weights,
  or weight-extraction instructions are included in this repository.

### Khronos Vulkan Registry declarations (via Wine 12)

- **Copyright:** Copyright (c) 2015–2026 The Khronos Group Inc.
- **License:** Dual-licensed under `Apache-2.0 OR MIT` (`LICENSE-APACHE`, `LICENSE-MIT`)
- **Scope:** Vulkan dispatch and signature declarations in
  `crates/win32-rt/src/misc/winevulkan.rs` and
  `crates/win32-rt/src/misc/vulkan_1/{commands.rs,queries.rs}` are derived from Wine 12's
  `include/wine/vulkan.h` and `dlls/{winevulkan,vulkan-1}/*.spec` (generated from the Khronos
  Vulkan registry).

### Consulted-only specifications and ABI references (not redistributed)

No source code or binaries from the following projects are vendored or redistributed in this
repository; their published headers/implementations were consulted solely for ABI layouts,
edge-case semantics, or wire conventions:

- **Microsoft STL** (`Apache-2.0 WITH LLVM-exception`) and **Microsoft Extensible Storage
  Engine** (`MIT`) — consulted for Win64 ABI layouts, numeric formatting/extended precision,
  and ESE structure semantics in `crates/win32-rt/src/misc/msvcp140/` and
  `crates/win32-rt/src/misc/esent/`.
- **musl** (`MIT`, Copyright 2005–2020 Rich Felker et al., bundled in Wine `libs/musl`) —
  consulted for floating-point range behavior in `crates/win32-rt/src/{msvcrt,ucrt}/math.rs`
  (runtime math uses Darwin `libm`).
- **OpenLDAP** (`OpenLDAP Public License`, bundled in Wine `libs/ldap`) — consulted for LDAP
  wire conventions in `crates/win32-rt/src/misc/wldap32/`.

### libxml2 HTML 4 entity names

The MLang implementation in `crates/win32-rt/src/misc/mlang.rs` uses 253 name
and code point pairs from `html40EntitiesTable` in
[libxml2 HTMLparser.c](https://github.com/wine-mirror/wine/blob/a2dbe4e6354dfa797077a08d9674ddd274530a98/libs/xml2/HTMLparser.c).
The following notice is from the accompanying
[libxml2 COPYING file](https://github.com/wine-mirror/wine/blob/a2dbe4e6354dfa797077a08d9674ddd274530a98/libs/xml2/COPYING).

Copyright (C) 1998-2012 Daniel Veillard.  All Rights Reserved.

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is fur-
nished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in
all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FIT-
NESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT.  IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN
THE SOFTWARE.

### `lewton` 0.10.2 (forked under `crates/wwise-audio/src/codec/lewton/`)
- **Upstream:** https://github.com/RustAudio/lewton
- **Copyright:** Copyright (c) 2016 est31 `<MTest31@outlook.com>` and contributors
- **License:** Dual-licensed under the MIT License or Apache License, Version 2.0 (see
  `LICENSE-MIT` and `LICENSE-APACHE` in this repository).
- **Modifications:** Ported to Rust 2021 edition, removed `byteorder`/`tinyvec` dependencies, and
  exposed configurable Vorbis floor1 synthesis (`FloorSynthesis`) for Wwise `.wem` audio
  interoperability.

## Arm A64 encoding data

`db/a64_encodings.tsv` and the Arm encoding identifiers in `db/a64_emitter_matches.tsv`
derive from `Instructions.json` in Arm's BSD-licensed AARCHMRS A-profile release
`2026-09_rel` (build 868). The archive SHA-256 is
`d5bf3f538663fb18be081ba8e9f08b188ed06f81dd19d4aa2da5b2795103a4ec`.
[Arm open-source machine-readable data, September 2026](https://developer.arm.com/-/cdn-downloads/permalink/Exploration-Tools-OS-Machine-Readable-Data/AARCHMRS_BSD/AARCHMRS_OPENSOURCE_A_profile_FAT-2026-09.tar.gz)

Copyright (c) 2010-2026 Arm Limited or its affiliates. All rights reserved.

Redistribution and use in source and binary forms, with or without modification, are permitted
provided that the following conditions are met:

1. Redistributions of source code must retain the above copyright notice, this list of conditions
   and the following disclaimer.
2. Redistributions in binary form must reproduce the above copyright notice, this list of conditions
   and the following disclaimer in the documentation and/or other materials provided with the
   distribution.
3. Neither the name of the copyright holder nor the names of its contributors may be used to
   endorse or promote products derived from this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS “AS IS” AND ANY EXPRESS OR
IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND
FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR
CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER
IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF
THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

## Optional Host-Installed Tools (Not Redistributed)

The runtime dynamically loads or invokes the following user-installed tools on macOS when present;
none of their binaries or source code are redistributed in this repository:

- **Apple Metal Shader Converter** (`libmetalirconverter.dylib`) — Apple proprietary developer
  tool installed separately by the user from Apple Developer.
- **Microsoft DirectXShaderCompiler / `dxilconv`** (`libdxilconv.dylib`) — University of Illinois /
  NCSA Open Source License; optional build script and macOS patch live under
  `crates/dxil-metal/tools/dxilconv/`.
- **MoltenVK** (`libMoltenVK.dylib`) — Apache-2.0; optionally installed via Homebrew or LunarG
  Vulkan SDK.
- **FFmpeg** (`libavcodec` / `libavformat` / `libavutil`) — LGPL / GPL depending on host build;
  optionally loaded via `dlopen` from the user's Homebrew installation.

## Optional Reference Checkouts (`./scripts/third_party.sh`)

No git submodules are included in this repository. Optional upstream reference repositories can be
fetched locally into the gitignored `third_party/` directory via `./scripts/third_party.sh`; each
upstream repository remains governed by its own license.

## Trademarks & User-Owned Games

This project distributes **no copyrighted game binaries, executables, DLLs, shaders, audio banks,
or game assets**. All product names, logos, and brands (including Apple, macOS, iOS, Metal,
Microsoft, Windows, DirectX, Remedy Entertainment, Alan Wake, Blizzard Entertainment, Overwatch,
Valve, Steam, NVIDIA, AMD, Audiokinetic, Wwise, and RAD Game Tools) are the property of their
respective owners and are used strictly for interoperability identification.

## Static linking and rebuilding ASPF

The Wine and ReactOS portions described above are statically linked into
`port-runner` and `libport_loader.a`. Under [LGPL 2.1 §6](LICENSE-LGPL-2.1),
you may modify the work for your own use and reverse engineer it to debug
those modifications. ASPF uses direct distribution outside the Apple App
Store to preserve these freedoms and permit local rebuilding and re-signing.

For a published binary, download the matching source from the same
[release](https://github.com/mweinbach/apple-silicon-port-factory/releases)
or check out the exact `git_commit` recorded in Runtime/sdk-manifest.json.
The source route supplies both the modified library and the other code needed
to relink it. For Rust/Cargo builds, install the Rust targets and Apple tools
described in docs/RELEASE.md, edit the library sources, then run
`scripts/build_runtime_sdk.sh --with-ios NewRuntime` to rebuild the runner and
generate the linkable objects in `NewRuntime/lib/{macos,ios}/libport_loader.a`.
For Blood workspace builds, install the matching Blood toolchain (`blood 0.0.26`)
and Apple Clang, edit `blood/packages/win32-*/` or `blood/packages/port-manifest/`,
then rebuild and relink from `blood/` with
`blood build port_runner_cli.main --release --opt 3 --lto thin` (and similarly
`port_factory.main`). Rebuild your own app using the new SDK or binaries and
your own signing identity. Game content and proprietary tools are separate.
Redistributors must provide matching source and relinking materials alongside
their binaries, including any additional changes.

## Optional integrations

* [DepotDownloader](https://github.com/SteamRE/DepotDownloader) 3.4.0
  (GPL-2.0) and [legendary](https://github.com/legendary-gl/legendary)
  0.21.1 (GPL-3.0) are independent subprocesses. Neither is linked into
  or bundled with ASPF. On request the installer downloads pinned macOS
  ARM64 builds and checks their SHA-256 digests. The Steam metadata lookup
  may query the public steamcmd.net service by app ID.
* [vgmstream](https://github.com/vgmstream/vgmstream) is an optional build
  input. When its vorbis_codebooks_wwise.h is present, wwise-audio generates
  embedded Wwise Vorbis codebook tables. Without the header the tables
  are empty. Official builds omit this input. Review the upstream notices
  and rights to the data before redistributing a build that includes it.
* ASPF and the Runtime SDK do not redistribute Apple's proprietary Metal
  Shader Converter. Obtain the signed .pkg separately from Apple Developer.
  Optional local game builds may incorporate MoltenVK or libdxilconv as
  described above. Retain the licenses and notices for the exact builds
  used. Local packaging does not confer redistribution rights.
