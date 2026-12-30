// SPDX-License-Identifier: MIT OR Apache-2.0
// Process-family transport for synchronous local Windows IPC. The CLI passes
// descriptors using posix_spawn's explicit file actions, never a guest fd.
#pragma once
#include <stdint.h>
#include <stddef.h>
#include <spawn.h>
int aspf_mem_child_actions(posix_spawn_file_actions_t *actions, char ***envp);
void aspf_mem_child_actions_done(int launched);
