// Win64 dispatch across the public Wine 12 and Windows loader surfaces.
// Exercise the global resolver even on hosts without a Vulkan driver.
#undef _WIN32_WINNT
#include "check.h"

typedef int32_t Result;
typedef int32_t (WINAPI *Version)(uint32_t *);
#define LOAD(ret, name, ...) \
    ret (WINAPI *name)(__VA_ARGS__) = (void *)GetProcAddress(module, #name); \
    CHECK(name != NULL)

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE modules[] = {LoadLibraryA("vulkan-1.dll"), LoadLibraryA("winevulkan.dll")};
    CHECK(modules[0] && modules[1]);
    CHECK(!GetProcAddress(modules[1], "NvLL_VK_Initialize"));
    CHECK(!GetProcAddress(modules[1], "vk_icdGetInstanceProcAddr"));
    CHECK(!GetProcAddress(modules[1], "vkCmdBeginRenderingKHR"));

    for (int i = 0; i < 2; ++i) {
        HMODULE module = modules[i];
        LOAD(FARPROC, vkGetInstanceProcAddr, void *, const char *);
        LOAD(FARPROC, vkGetDeviceProcAddr, void *, const char *);
        LOAD(Result, vkEnumerateInstanceVersion, uint32_t *);
        LOAD(Result, vkCreateBuffer, void *, const void *, const void *, uint64_t *);
        LOAD(Result, vkAllocateMemory, void *, const void *, const void *, uint64_t *);
        LOAD(Result, vkMapMemory, void *, uint64_t, uint64_t, uint64_t, uint32_t, void **);
        LOAD(Result, vkGetPipelineCacheData, void *, uint64_t, size_t *, void *);
        LOAD(Result, vkGetPhysicalDeviceDisplayPropertiesKHR, void *, uint32_t *, void *);
        LOAD(Result, vkGetFaultData, void *, uint32_t, uint32_t *, uint32_t *, void *);
        LOAD(void, vkGetCommandPoolMemoryConsumption, void *, uint64_t, void *, void *);
        LOAD(void, vkCmdSetLineStipple, void *, uint32_t, uint16_t);
        LOAD(void, vkCmdWaitEvents, void *, uint32_t, const uint64_t *, uint32_t, uint32_t,
             uint32_t, const void *, uint32_t, const void *, uint32_t, const void *);

        CHECK(vkGetInstanceProcAddr(NULL, "vkCreateInstance"));
        CHECK(!vkGetInstanceProcAddr(NULL, "vkCreateBuffer"));
        CHECK(!vkGetInstanceProcAddr(NULL, "vkGetFaultData"));
        CHECK(!vkGetDeviceProcAddr(NULL, "vkCmdDraw"));
        Version version = (Version)(void *)vkGetInstanceProcAddr(NULL, "vkEnumerateInstanceVersion");
        CHECK(version && version(NULL) == -3);
        uint32_t major = 0, direct = 0;
        Result result = version(&major);
        CHECK(vkEnumerateInstanceVersion(&direct) == result && major == direct);
        CHECK((result == 0 && major >= (1u << 22)) || (result == -9 && major == 0));

        unsigned char guard[10];
        memset(guard, 0xa5, sizeof guard);
        uint64_t handle;
        SetLastError(0x7badf00d);
        CHECK(vkCreateBuffer(NULL, NULL, NULL, (uint64_t *)(guard + 1)) == -3);
        memcpy(&handle, guard + 1, sizeof handle);
        CHECK(!handle && guard[0] == 0xa5 && guard[9] == 0xa5);
        handle = UINT64_MAX;
        CHECK(vkAllocateMemory(NULL, NULL, NULL, &handle) == -3 && !handle);
        void *mapped = guard;
        CHECK(vkMapMemory(NULL, 1, 0, UINT64_MAX, 0, &mapped) == -3 && mapped == guard);
        size_t size = 0x100000003ULL;
        CHECK(vkGetPipelineCacheData(NULL, 1, &size, NULL) == -3 && size == 0x100000003ULL);
        uint32_t count = 27, missed = 3;
        CHECK(vkGetPhysicalDeviceDisplayPropertiesKHR(NULL, &count, NULL) == -3 && count == 27);
        CHECK(vkGetFaultData(NULL, 0, &missed, &count, NULL) == -3 && missed == 3 && count == 27);
        uint64_t consumption[5] = {0, 0, 1, 2, 3};
        vkGetCommandPoolMemoryConsumption(NULL, 1, NULL, consumption);
        CHECK(consumption[2] == 1 && consumption[3] == 2 && consumption[4] == 3);
        vkCmdSetLineStipple(NULL, 256, 0xbeef);
        vkCmdWaitEvents(NULL, 0, NULL, 0, 0, 0, NULL, 0, NULL, 0, NULL);
        CHECK(GetLastError() == 0x7badf00d);
    }
    puts("PASS vulkan_dispatch");
    return 0;
}
