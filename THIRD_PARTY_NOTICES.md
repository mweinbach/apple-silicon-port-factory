# Third-Party Notices

Original code in this repository is dual-licensed under the MIT License or Apache License,
Version 2.0 (`LICENSE-MIT`, `LICENSE-APACHE`), at your option. Portions ported from or derived
from [Wine](https://www.winehq.org/) and other `LGPL-2.1-or-later` references are permitted and
governed by the GNU Lesser General Public License, Version 2.1 or later (`LICENSE-LGPL-2.1`),
yielding the combined workspace SPDX expression `(MIT OR Apache-2.0) AND LGPL-2.1-or-later`.
This file documents embedded/ported third-party code, third-party data, and optional external
tool integrations.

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
  Wine into idiomatic Rust (primarily under `crates/win32-rt/` and related runtime crates) to run
  natively on Apple Silicon (macOS/iOS) primitives without running Wine at runtime. Files
  containing code ported or derived from Wine carry upstream attribution notices and remain
  governed by `LGPL-2.1-or-later`; original files written independently remain dual-licensed
  under `MIT OR Apache-2.0`.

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
These portions retain the LGPL-2.1-or-later terms and the notices for Henri
Verbeet, Rico Schüller and Józef Kucia recorded in the source.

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
