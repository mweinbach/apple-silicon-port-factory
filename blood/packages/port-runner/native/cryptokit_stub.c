// SPDX-License-Identifier: MIT OR Apache-2.0
// Strong linker anchor pulling the single whole-module object out of
// `libaspf_cryptokit.a` so its strong `@_cdecl` Apple CryptoKit symbols
// override the fail-closed weak stubs in `win32-crypt32/native/crypt32_ck_stub.c`
// even under Darwin `-dead_strip`.
#include <stdint.h>

extern int32_t aspf_ck_link_anchor(void);

#if defined(__APPLE__)
__attribute__((used)) int32_t (*const aspf_runner_ck_anchor_ref)(void) = aspf_ck_link_anchor;
#endif
