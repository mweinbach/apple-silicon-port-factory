// Cross the two DLLs for allocation, recording and cleanup. No surface or
// shader is required. Distinguish a machine with no Vulkan driver explicitly.
#undef _WIN32_WINNT
#include "check.h"

typedef uint32_t U;
typedef uint64_t H;
typedef void *P;
typedef int32_t R;
typedef struct { U type; P next; U flags; P app; U lc; P layers; U ec; P extensions; } Instance;
typedef struct { U type; P next; U flags, family, count; const float *priority; } Queue;
typedef struct { U type; P next; U flags, family, index; } QueueInfo;
typedef struct { U type; P next; U flags, count; Queue *queues; U lc; P layers; U ec; P exts, features; } Device;
typedef struct { U type; P next; U flags; H size; U usage, sharing, count; P families; } Buffer;
typedef struct { H size, alignment; U bits; } Requirements;
typedef struct { U count, types[32][2], heap_count; H heaps[16][2]; } Memory;
typedef struct { U type; P next; H size; U index; } Allocation;
typedef struct { U type; P next; H memory, offset, size; } Range;
typedef struct { U type; P next; U flags; H memory, offset, size; } Map;
typedef struct { U type; P next; U flags; H memory; } Unmap;
_Static_assert(sizeof(Map) == 48 && sizeof(Unmap) == 32, "memory map ABI");
typedef struct { U type; P next; U flags, family; } Pool;
typedef struct { U type; P next; H pool; U level, count; } Commands;
typedef struct { U type; P next; U flags; P inheritance; } Begin;
typedef struct { U type; P next; U src, dst; } Barrier;
typedef struct { U type; P next; U wc; P waits, stages; U count; P *commands; U sc; P signals; } Submit;
_Static_assert(sizeof(Instance) == 64 && sizeof(Queue) == 40 && sizeof(Device) == 72, "device ABI");
_Static_assert(sizeof(Memory) == 520 && sizeof(Buffer) == 56 && sizeof(Range) == 40, "memory ABI");
_Static_assert(sizeof(Commands) == 32 && sizeof(Submit) == 72 && sizeof(Barrier) == 24, "queue ABI");
#define LOAD(module, ret, name, ...) \
    ret (WINAPI *name)(__VA_ARGS__) = (void *)GetProcAddress(module, #name); \
    CHECK(name != NULL)

// Allocate two storage-buffer descriptors, write one, copy to the other,
// free one explicitly and recover both slots through a pool reset.
static int exercise_descriptors(HMODULE win, HMODULE wine, P device, H buffer) {
    typedef struct { U binding, kind, count, stages; P samplers; } Binding;
    typedef struct { U type; P next; U flags, count; Binding *bindings; } Layout;
    typedef struct { U type; P next; U flags, maximum, count; U *sizes; } DescriptorPool;
    typedef struct { U type; P next; H pool; U count; H *layouts; } Sets;
    typedef struct { U type; P next; H dst; U binding, index, count, kind; P image, buffer, texel; } Write;
    typedef struct { U type; P next; H src; U from, i; H dst; U to, j, count; } Copy;
    _Static_assert(sizeof(Sets) == 40 && sizeof(Write) == 64 && sizeof(Copy) == 56, "descriptor ABI");
    LOAD(win, R, vkCreateDescriptorSetLayout, P, const Layout *, P, H *);
    LOAD(wine, R, vkCreateDescriptorPool, P, const DescriptorPool *, P, H *);
    LOAD(win, R, vkAllocateDescriptorSets, P, const Sets *, H *);
    LOAD(wine, void, vkUpdateDescriptorSets, P, U, const Write *, U, const Copy *);
    LOAD(wine, R, vkFreeDescriptorSets, P, H, U, const H *);
    LOAD(win, R, vkResetDescriptorPool, P, H, U);
    LOAD(win, void, vkDestroyDescriptorPool, P, H, P);
    LOAD(wine, void, vkDestroyDescriptorSetLayout, P, H, P);

    H layout = 0, pool = 0, sets[2] = {0};
    U sizes[] = {7, 2}; // two storage-buffer descriptors
    Binding binding = {0, 7, 1, 0x20, NULL};
    Layout l = {32, NULL, 0, 1, &binding};
    DescriptorPool p = {33, NULL, 1, 2, 1, sizes};
    CHECK(vkCreateDescriptorSetLayout(device, &l, NULL, &layout) == 0 && layout);
    CHECK(vkCreateDescriptorPool(device, &p, NULL, &pool) == 0 && pool);
    H layouts[] = {layout, layout}, data[] = {buffer, 0, 64};
    Sets alloc = {34, NULL, pool, 2, layouts};
    CHECK(vkAllocateDescriptorSets(device, &alloc, sets) == 0 && sets[0] && sets[1]);
    Write w = {.type = 35, .dst = sets[0], .count = 1, .kind = 7, .buffer = data};
    Copy c = {.type = 36, .src = sets[0], .dst = sets[1], .count = 1};
    vkUpdateDescriptorSets(device, 1, &w, 1, &c);
    CHECK(vkFreeDescriptorSets(device, pool, 1, sets) == 0);
    CHECK(vkResetDescriptorPool(device, pool, 0) == 0);
    sets[0] = sets[1] = 0;
    CHECK(vkAllocateDescriptorSets(device, &alloc, sets) == 0 && sets[0] && sets[1]);
    CHECK(vkFreeDescriptorSets(device, pool, 2, sets) == 0);
    vkDestroyDescriptorPool(device, pool, NULL);
    vkDestroyDescriptorSetLayout(device, layout, NULL);
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE win = LoadLibraryA("vulkan-1.dll"), wine = LoadLibraryA("winevulkan.dll");
    CHECK(win && wine);
    LOAD(wine, R, vkCreateInstance, const Instance *, P, P *);
    LOAD(win, FARPROC, vkGetInstanceProcAddr, P, const char *);
    LOAD(win, R, vkGetPhysicalDeviceDisplayPropertiesKHR, P, U *, P);
    LOAD(wine, R, vkCreateSharedSwapchainsKHR, P, U, P, P, H *);
    LOAD(win, void, vkDestroyInstance, P, P);
    LOAD(win, R, vkEnumeratePhysicalDevices, P, U *, P *);
    LOAD(wine, void, vkGetPhysicalDeviceFormatProperties, P, U, U *);
    LOAD(wine, void, vkGetPhysicalDeviceQueueFamilyProperties, P, U *, P);
    LOAD(wine, void, vkGetPhysicalDeviceMemoryProperties, P, Memory *);
    LOAD(win, R, vkCreateDevice, P, const Device *, P, P *);
    LOAD(wine, void, vkDestroyDevice, P, P);
    LOAD(win, void, vkGetDeviceQueue, P, U, U, P *);
    LOAD(wine, void, vkGetDeviceQueue2, P, const QueueInfo *, P *);
    LOAD(wine, FARPROC, vkGetDeviceProcAddr, P, const char *);
    LOAD(win, R, vkCreateBuffer, P, const Buffer *, P, H *);
    LOAD(wine, void, vkGetBufferMemoryRequirements, P, H, Requirements *);
    LOAD(wine, R, vkAllocateMemory, P, const Allocation *, P, H *);
    LOAD(win, R, vkBindBufferMemory, P, H, H, H);
    LOAD(wine, R, vkMapMemory, P, H, H, H, U, P *);
    LOAD(win, R, vkFlushMappedMemoryRanges, P, U, const Range *);
    LOAD(wine, R, vkInvalidateMappedMemoryRanges, P, U, const Range *);
    LOAD(win, void, vkUnmapMemory, P, H);
    LOAD(win, R, vkMapMemory2, P, const Map *, P *);
    LOAD(wine, R, vkUnmapMemory2, P, const Unmap *);
    LOAD(wine, void, vkDestroyBuffer, P, H, P);
    LOAD(win, void, vkFreeMemory, P, H, P);
    LOAD(wine, R, vkCreateCommandPool, P, const Pool *, P, H *);
    LOAD(win, R, vkAllocateCommandBuffers, P, const Commands *, P *);
    LOAD(win, R, vkBeginCommandBuffer, P, const Begin *);
    LOAD(wine, void, vkCmdFillBuffer, P, H, H, H, U);
    LOAD(win, void, vkCmdPipelineBarrier, P, U, U, U, U, const Barrier *, U, P, U, P);
    LOAD(wine, R, vkEndCommandBuffer, P);
    LOAD(win, R, vkQueueSubmit, P, U, const Submit *, H);
    LOAD(wine, R, vkQueueWaitIdle, P);
    LOAD(wine, void, vkFreeCommandBuffers, P, H, U, P *);
    LOAD(win, void, vkDestroyCommandPool, P, H, P);

    Instance create = {.type = 1};
    P instance = &create, gpu = NULL, device = NULL, queue = NULL, mapped = NULL, cmd = NULL;
    R status = vkCreateInstance(&create, NULL, &instance);
    if (status == -9) {
        CHECK(instance == NULL);
        puts("vulkan_transfer incompatible driver, no GPU work");
    } else {
        CHECK(status == 0 && instance);
        CHECK(!vkGetInstanceProcAddr(instance, "vkCreateWin32SurfaceKHR"));
        CHECK(!vkGetInstanceProcAddr(instance, "vkGetPhysicalDeviceDisplayPropertiesKHR"));
        U count = 1, formats[3] = {0}, families[32][6] = {0}, family = 0;
        status = vkEnumeratePhysicalDevices(instance, &count, &gpu);
        CHECK((status == 0 || status == 5) && count == 1 && gpu);
        U disabled = 42;
        CHECK(vkGetPhysicalDeviceDisplayPropertiesKHR(gpu, &disabled, NULL) == -7 && disabled == 42);
        vkGetPhysicalDeviceFormatProperties(gpu, 37, formats); // R8G8B8A8_UNORM
        CHECK(formats[1] & 1); // sampled optimal-tiling image
        count = 32;
        vkGetPhysicalDeviceQueueFamilyProperties(gpu, &count, families);
        while (family < count && !(families[family][0] & 3)) family++;
        CHECK(family < count);
        float priority = 1.0f;
        Queue q = {2, NULL, 0, family, 1, &priority};
        Device d = {.type = 3, .count = 1, .queues = &q};
        CHECK(vkCreateDevice(gpu, &d, NULL, &device) == 0 && device);
        vkGetDeviceQueue(device, family, 0, &queue);
        CHECK(queue && !vkGetDeviceProcAddr(device, "vkGetFaultData"));
        if (vkGetDeviceProcAddr(device, "vkGetDeviceQueue2")) {
            QueueInfo requested = {.type = 1000145003, .family = family};
            P second = NULL;
            vkGetDeviceQueue2(device, &requested, &second);
            CHECK(second == queue);
        }
        CHECK(!vkGetDeviceProcAddr(device, "vkCreateSharedSwapchainsKHR"));
        H shared = UINT64_MAX, rejected[16] = {1000001000};
        CHECK(vkCreateSharedSwapchainsKHR(device, 1, rejected, NULL, &shared) == -7);
        CHECK(shared == UINT64_MAX);

        H buffer = 0, memory = 0, pool = 0;
        Buffer b = {.type = 12, .size = 64, .usage = 0x22}; // TRANSFER_DST + STORAGE_BUFFER
        CHECK(vkCreateBuffer(device, &b, NULL, &buffer) == 0 && buffer);
        Requirements req = {0};
        vkGetBufferMemoryRequirements(device, buffer, &req);
        CHECK(req.size >= 64 && req.alignment && req.bits);
        Memory m = {0};
        vkGetPhysicalDeviceMemoryProperties(gpu, &m);
        CHECK(m.count > 0 && m.count <= 32);
        U index = 0;
        while (index < m.count && !((req.bits & (1u << index)) && (m.types[index][0] & 2))) index++;
        CHECK(index < m.count); // HOST_VISIBLE
        Allocation a = {5, NULL, req.size, index};
        CHECK(vkAllocateMemory(device, &a, NULL, &memory) == 0 && memory);
        CHECK(vkBindBufferMemory(device, buffer, memory, 0) == 0);
        CHECK(exercise_descriptors(win, wine, device, buffer) == 0);
        CHECK(vkMapMemory(device, memory, 0, UINT64_MAX, 0, &mapped) == 0 && mapped);
        memset(mapped, 0x35, 64);
        Range range = {6, NULL, memory, 0, UINT64_MAX};
        CHECK(vkFlushMappedMemoryRanges(device, 1, &range) == 0);

        Pool p = {39, NULL, 0, family};
        CHECK(vkCreateCommandPool(device, &p, NULL, &pool) == 0 && pool);
        Commands alloc = {40, NULL, pool, 0, 1};
        Begin begin = {42, NULL, 1, NULL};
        Barrier host = {46, NULL, 0x1000, 0x2000}; // transfer write -> host read
        Submit submit = {.type = 4, .count = 1, .commands = &cmd};
        R (WINAPI *dynamic_alloc)(P, const Commands *, P *) =
            (void *)vkGetDeviceProcAddr(device, "vkAllocateCommandBuffers");
        CHECK(dynamic_alloc);
        for (U pass = 0; pass < 2; pass++) {
            U pattern = 0x7edc1200u + pass;
            cmd = NULL;
            CHECK((pass ? dynamic_alloc : vkAllocateCommandBuffers)(device, &alloc, &cmd) == 0 && cmd);
            CHECK(vkBeginCommandBuffer(cmd, &begin) == 0);
            vkCmdFillBuffer(cmd, buffer, 8, 48, pattern);
            vkCmdPipelineBarrier(cmd, 0x1000, 0x4000, 0, 1, &host, 0, NULL, 0, NULL);
            CHECK(vkEndCommandBuffer(cmd) == 0);
            CHECK(vkQueueSubmit(queue, 1, &submit, 0) == 0 && vkQueueWaitIdle(queue) == 0);
            CHECK(vkInvalidateMappedMemoryRanges(device, 1, &range) == 0);
            for (U i = 0; i < 16; ++i)
                CHECK(((volatile U *)mapped)[i] == (i < 2 || i >= 14 ? 0x35353535u : pattern));
            vkFreeCommandBuffers(device, pool, 1, &cmd);
        }
        vkDestroyCommandPool(device, pool, NULL);
        vkUnmapMemory(device, memory);

        // Plain static VK 1.4 mapping also works on a device that only
        // supports its ABI-equivalent legacy mapping operations.
        Map again = {.type = 1000271000, .memory = memory, .size = UINT64_MAX};
        Unmap release = {.type = 1000271001, .memory = memory};
        mapped = NULL;
        CHECK(vkMapMemory2(device, &again, &mapped) == 0 && mapped);
        CHECK(vkInvalidateMappedMemoryRanges(device, 1, &range) == 0);
        for (U i = 0; i < 16; ++i)
            CHECK(((volatile U *)mapped)[i] == (i < 2 || i >= 14 ? 0x35353535u : 0x7edc1201u));
        CHECK(vkUnmapMemory2(device, &release) == 0);
        vkDestroyBuffer(device, buffer, NULL);
        vkFreeMemory(device, memory, NULL);
        vkDestroyDevice(device, NULL);
        vkDestroyInstance(instance, NULL);
        puts("vulkan_transfer verified descriptor pool reuse, two guarded Vulkan fills and a remap");
    }
    puts("PASS vulkan_transfer");
    return 0;
}
