// Exercise Win64 size_t, bitfields, unaligned object queries and stack arguments
// on either the native Apple device or the CPU fallback. No external files.
#undef _WIN32_WINNT
#include "check.h"

typedef void *object;
typedef uint32_t word;
typedef uint64_t flags;
#define API(ret, name, ...) ret (WINAPI *name)(__VA_ARGS__) = (void *)GetProcAddress(dll, #name); CHECK(name)

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE dll = LoadLibraryW(L"opencl.dll");
    CHECK(dll);
    API(int, clGetPlatformIDs, word, object *, word *);
    API(int, clGetDeviceIDs, object, flags, word, object *, word *);
    API(object, clCreateContext, const intptr_t *, word, object *, void *, void *, int *);
    API(object, clCreateCommandQueue, object, object, flags, int *);
    API(object, clCreateBuffer, object, flags, size_t, void *, int *);
    API(object, clCreateSubBuffer, object, flags, word, const void *, int *);
    API(int, clGetMemObjectInfo, object, word, size_t, void *, size_t *);
    API(int, clEnqueueFillBuffer, object, object, const void *, size_t, size_t, size_t, word, object *, object *);
    API(void *, clEnqueueMapBuffer, object, object, word, flags, size_t, size_t, word, object *, object *, int *);
    API(int, clEnqueueUnmapMemObject, object, object, void *, word, object *, object *);
    API(object, clCreateUserEvent, object, int *);
    API(int, clSetUserEventStatus, object, int);
    API(int, clEnqueueMarkerWithWaitList, object, word, object *, object *);
    API(int, clWaitForEvents, word, object *);
    API(int, clReleaseEvent, object);
    API(int, clReleaseMemObject, object);
    API(int, clReleaseCommandQueue, object);
    API(int, clReleaseContext, object);
    object platform = NULL, device = NULL;
    CHECK(clGetPlatformIDs(1, &platform, NULL) == 0 && platform);
    CHECK(clGetDeviceIDs(platform, 0xffffffffu, 1, &device, NULL) == 0 && device);
    int err = -1;
    object context = clCreateContext(NULL, 1, &device, NULL, NULL, &err);
    CHECK(context && !err);
    object q = clCreateCommandQueue(context, device, 0, &err);
    CHECK(q && !err);
    object buffer = clCreateBuffer(context, 1, 64, NULL, &err);
    CHECK(buffer && !err);
    const size_t region[2] = {0, 32};
    object sub = clCreateSubBuffer(buffer, 0, 0x1220, region, &err);
    CHECK(sub && !err);
    unsigned char buf[10];
    size_t size = 0;
    memset(buf, 0x9d, sizeof(buf));
    CHECK(clGetMemObjectInfo(sub, 0x1102, 7, buf + 1, NULL) == -30);
    CHECK(buf[1] == 0x9d && buf[8] == 0x9d);
    CHECK(clGetMemObjectInfo(sub, 0x1102, 8, buf + 1, NULL) == 0);
    memcpy(&size, buf + 1, sizeof(size));
    CHECK(size == 32 && buf[0] == 0x9d && buf[9] == 0x9d);

    object user = clCreateUserEvent(context, &err), mark = NULL;
    CHECK(user && !err);
    CHECK(clEnqueueMarkerWithWaitList(q, 1, &user, &mark) == 0 && mark);
    CHECK(clSetUserEventStatus(user, 1) == -30);
    CHECK(clSetUserEventStatus(user, 0) == 0 && clWaitForEvents(1, &mark) == 0);
    CHECK(clSetUserEventStatus(user, 0) == -59);
    const unsigned char pattern[4] = {1, 2, 3, 4};
    object event = NULL;
    CHECK(clEnqueueFillBuffer(q, sub, pattern, 3, 0, 30, 0, NULL, &event) == -30 && !event);
    CHECK(clEnqueueFillBuffer(q, sub, pattern, 4, 0, 32, 0, NULL, &event) == 0 && event);
    unsigned char *map = clEnqueueMapBuffer(q, sub, 1, 1, 4, 8, 1, &event, NULL, &err);
    CHECK(map && !err && !memcmp(map, pattern, 4) && !memcmp(map + 4, pattern, 4));
    object done = NULL;
    CHECK(clEnqueueUnmapMemObject(q, sub, map, 0, NULL, &done) == 0 && done);
    CHECK(clWaitForEvents(1, &done) == 0);
    CHECK(!clReleaseEvent(done) && !clReleaseEvent(event) && !clReleaseEvent(mark) && !clReleaseEvent(user));
    CHECK(!clReleaseMemObject(sub) && !clReleaseMemObject(buffer));
    CHECK(!clReleaseCommandQueue(q) && !clReleaseContext(context));
    puts("PASS media_opencl");
    return 0;
}
