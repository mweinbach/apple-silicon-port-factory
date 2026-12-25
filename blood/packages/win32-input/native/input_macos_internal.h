#ifndef ASPF_WIN32_INPUT_MACOS_INTERNAL_H
#define ASPF_WIN32_INPUT_MACOS_INTERNAL_H

/*
 * SPDX-License-Identifier: MIT OR Apache-2.0
 * Private cross-translation-unit helpers for `win32_input` native shims.
 */

#include "input_macos.h"

#if defined(__GNUC__) || defined(__clang__)
#define ASPF_IN_INTERNAL __attribute__((visibility("hidden")))
#else
#define ASPF_IN_INTERNAL
#endif

ASPF_IN_INTERNAL void    aspf_in_priv_tick_controllers(void);
ASPF_IN_INTERNAL int32_t aspf_in_priv_apply_virtual_snapshot(AspfInGamepadSnapshot *out,
                                                             int phys_connected);
ASPF_IN_INTERNAL void    aspf_in_priv_on_physical_slot0_rumble(void);
ASPF_IN_INTERNAL int32_t aspf_in_priv_forward_slot0_rumble(uint16_t left_u16, uint16_t right_u16);

#endif /* ASPF_WIN32_INPUT_MACOS_INTERNAL_H */
