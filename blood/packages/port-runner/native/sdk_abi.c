// SPDX-License-Identifier: MIT OR Apache-2.0
// Embed static ABI marker strings inspected by `port-factory sdk-verify`
// (`blood/packages/port-factory/cmd_runtime.blood`) without executing a foreign
// target or loading an archive. Linked into both `port-runner` (via
// `port-runner-cli`) and `port-ios-host` (which depends on `port-runner` and
// prelinks its `common.c_sources` into `libport_ios_host_{ios,ios_sim}.a`).
//
// Keep `ASPF_SDK_DEFAULT_SHADER_BUILD` aligned with `"blood-" + CLI_VERSION` in
// `blood/packages/port-factory/cli.blood`, and `aot7` aligned with
// `STATIC_AOT_DESC_VERSION` in `blood/packages/factory-bundle/static_aot.blood`
// and `ASPF_IOS_SAOT_VERSION_V7` in
// `blood/packages/port-ios-host/native/ios_host_shim.c`.
// Override at C compile time with `-DPORT_SHADER_BUILD=<id>` (unquoted token).

#if defined(__APPLE__)
#include <TargetConditionals.h>
#if defined(TARGET_OS_SIMULATOR) && TARGET_OS_SIMULATOR
#define ASPF_SDK_TARGET "ios-sim"
#elif defined(TARGET_OS_IPHONE) && TARGET_OS_IPHONE
#define ASPF_SDK_TARGET "ios-device"
#else
#define ASPF_SDK_TARGET "macos"
#endif
#define ASPF_SDK_ABI_ATTR __attribute__((used, section("__TEXT,__const")))
#else
#error "sdk_abi.c only supports Apple Mach-O targets"
#endif

#define ASPF_SDK_STR1(x) #x
#define ASPF_SDK_STR(x) ASPF_SDK_STR1(x)

#define ASPF_SDK_DEFAULT_SHADER_BUILD "blood-0.1.0"

#ifdef PORT_SHADER_BUILD
#define ASPF_SDK_SHADER_BUILD ASPF_SDK_STR(PORT_SHADER_BUILD)
#else
#define ASPF_SDK_SHADER_BUILD ASPF_SDK_DEFAULT_SHADER_BUILD
#endif

ASPF_SDK_ABI_ATTR
static const char aspf_runner_sdk_shader_abi[] =
    "aspf-shader-v1:" ASPF_SDK_SHADER_BUILD;

ASPF_SDK_ABI_ATTR
static const char aspf_runner_sdk_loader_abi[] =
    "aspf-loader-aot7:" ASPF_SDK_TARGET;

_Static_assert(
    sizeof(aspf_runner_sdk_shader_abi) > sizeof("aspf-shader-v1:"),
    "PORT_SHADER_BUILD must not be empty"
);
