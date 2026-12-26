// SPDX-License-Identifier: MIT OR Apache-2.0
// Native macOS-only `dlopen` OpenCL.framework bridge for `WAVE_OP_OPENCL_OP`
// (`0x1607`). Never links `OpenCL.framework` directly (`otool -L` stays free
// of OpenCL). Stages unaligned guest pointers via `memcpy` and never forwards
// raw Win64 guest function pointers into Apple OpenCL callbacks.
#include "opencl_bridge.h"

#include <stddef.h>

#if defined(__APPLE__)
#include <TargetConditionals.h>
#endif

#if defined(__APPLE__) && !TARGET_OS_IPHONE

#include <dlfcn.h>
#include <pthread.h>
#include <stdalign.h>
#include <stdlib.h>
#include <string.h>

#define OCL_FRAMEWORK_PATH "/System/Library/Frameworks/OpenCL.framework/OpenCL"

// Khronos OpenCL 1.2 status & enum constants.
#define OCL_SUCCESS 0
#define OCL_COMPILER_NOT_AVAILABLE (-3)
#define OCL_OUT_OF_HOST_MEMORY (-6)
#define OCL_BUILD_PROGRAM_FAILURE (-11)
#define OCL_INVALID_VALUE (-30)
#define OCL_INVALID_DEVICE_TYPE (-31)
#define OCL_INVALID_PLATFORM (-32)
#define OCL_INVALID_DEVICE (-33)
#define OCL_INVALID_CONTEXT (-34)
#define OCL_INVALID_QUEUE_PROPERTIES (-35)
#define OCL_INVALID_COMMAND_QUEUE (-36)
#define OCL_INVALID_MEM_OBJECT (-38)
#define OCL_INVALID_IMAGE_FORMAT_DESCRIPTOR (-39)
#define OCL_INVALID_SAMPLER (-41)
#define OCL_INVALID_PROGRAM (-44)
#define OCL_INVALID_KERNEL (-48)
#define OCL_INVALID_EVENT (-58)
#define OCL_INVALID_OPERATION (-59)
#define OCL_INVALID_GL_OBJECT (-60)
#define OCL_INVALID_PROPERTY (-64)
#define OCL_INVALID_IMAGE_DESCRIPTOR (-65)
#define OCL_LINKER_NOT_AVAILABLE (-68)

#define OCL_DEVICE_TYPE_ALL 0xFFFFFFFFULL
#define OCL_PLATFORM_EXTENSIONS 0x0904u
#define OCL_DEVICE_EXTENSIONS 0x1030u
#define OCL_CONTEXT_NUM_DEVICES 0x1083u
#define OCL_CONTEXT_PLATFORM 0x1084LL
#define OCL_CONTEXT_INTEROP_USER_SYNC 0x1085LL
#define OCL_PROGRAM_CONTEXT 0x1161u
#define OCL_PROGRAM_NUM_DEVICES 0x1162u
#define OCL_PROGRAM_BINARIES 0x1166u
#define OCL_EVENT_COMMAND_TYPE 0x11D1u
#define OCL_EVENT_COMMAND_EXECUTION_STATUS 0x11D3u
#define OCL_COMMAND_USER 0x1204u
#define OCL_BUFFER_CREATE_TYPE_REGION 0x1220u
#define OCL_MAX_INFO_BYTES (64u * 1024u * 1024u)
#define OCL_MAX_ARRAY_ELEMS 65536u
#define OCL_MAX_SIGNALING 64u

typedef int32_t (*fn_get_platform_ids)(uint32_t, void **, uint32_t *);
typedef int32_t (*fn_get_info5)(void *, uint32_t, size_t, void *, size_t *);
typedef int32_t (*fn_get_device_ids)(void *, uint64_t, uint32_t, void **, uint32_t *);

static pthread_once_t g_ocl_once = PTHREAD_ONCE_INIT;
static void *g_ocl_handle = NULL;
static void *g_ocl_default_platform = NULL;
static int g_ocl_available = 0;
static fn_get_platform_ids g_get_platform_ids = NULL;
static fn_get_info5 g_get_platform_info = NULL;
static fn_get_device_ids g_get_device_ids = NULL;
static fn_get_info5 g_get_device_info = NULL;
static fn_get_info5 g_get_event_info = NULL;
static fn_get_info5 g_get_program_info = NULL;
static fn_get_info5 g_get_context_info = NULL;

static pthread_mutex_t g_user_ev_mu = PTHREAD_MUTEX_INITIALIZER;
static uintptr_t g_signaling[OCL_MAX_SIGNALING];
static size_t g_signaling_len = 0;

static void *ocl_sym(const char *name) {
    if (g_ocl_handle == NULL) {
        return NULL;
    }
    return dlsym(g_ocl_handle, name);
}

#define OCL_LOAD_FN(dst, sym_name)            \
    do {                                      \
        void *_p = ocl_sym((sym_name));       \
        (dst) = NULL;                         \
        if (_p != NULL) {                     \
            memcpy(&(dst), &_p, sizeof(dst)); \
        }                                     \
    } while (0)

static void ocl_init_once(void) {
    void *h = dlopen(OCL_FRAMEWORK_PATH, RTLD_LAZY | RTLD_LOCAL);
    if (h == NULL) {
        return;
    }
    g_ocl_handle = h;
    OCL_LOAD_FN(g_get_platform_ids, "clGetPlatformIDs");
    OCL_LOAD_FN(g_get_platform_info, "clGetPlatformInfo");
    OCL_LOAD_FN(g_get_device_ids, "clGetDeviceIDs");
    OCL_LOAD_FN(g_get_device_info, "clGetDeviceInfo");
    OCL_LOAD_FN(g_get_event_info, "clGetEventInfo");
    OCL_LOAD_FN(g_get_program_info, "clGetProgramInfo");
    OCL_LOAD_FN(g_get_context_info, "clGetContextInfo");
    if (g_get_platform_ids == NULL || g_get_platform_info == NULL ||
        g_get_device_ids == NULL || g_get_device_info == NULL ||
        g_get_event_info == NULL || g_get_program_info == NULL ||
        g_get_context_info == NULL) {
        dlclose(h);
        g_ocl_handle = NULL;
        return;
    }
    uint32_t nplat = 0;
    void *plat = NULL;
    void *dev = NULL;
    if (g_get_platform_ids(0, NULL, &nplat) != OCL_SUCCESS || nplat == 0 ||
        g_get_platform_ids(1, &plat, NULL) != OCL_SUCCESS || plat == NULL ||
        g_get_device_ids(plat, OCL_DEVICE_TYPE_ALL, 1, &dev, NULL) != OCL_SUCCESS ||
        dev == NULL) {
        dlclose(h);
        g_ocl_handle = NULL;
        return;
    }
    g_ocl_default_platform = plat;
    g_ocl_available = 1;
}

static inline void *u64_ptr(uint64_t v) {
    return (void *)(uintptr_t)v;
}

static inline const void *u64_cptr(uint64_t v) {
    return (const void *)(uintptr_t)v;
}

static inline void wr_u32_opt(uint64_t va, uint32_t v) {
    if (va != 0) {
        memcpy(u64_ptr(va), &v, sizeof(v));
    }
}

static inline void wr_i32_opt(uint64_t va, int32_t v) {
    if (va != 0) {
        memcpy(u64_ptr(va), &v, sizeof(v));
    }
}

static inline void wr_size_opt(uint64_t va, size_t v) {
    if (va != 0) {
        memcpy(u64_ptr(va), &v, sizeof(v));
    }
}

static inline void wr_ptr_opt(uint64_t va, void *p) {
    if (va != 0) {
        memcpy(u64_ptr(va), &p, sizeof(p));
    }
}

static void *stage_in_raw(uint64_t va, size_t elem_sz, size_t count, size_t max_elems, int *err) {
    *err = 0;
    if (count == 0) {
        return NULL;
    }
    if (va == 0 || count > max_elems || count > (SIZE_MAX / elem_sz)) {
        *err = 1;
        return NULL;
    }
    size_t total = count * elem_sz;
    void *buf = malloc(total);
    if (buf == NULL) {
        *err = 2;
        return NULL;
    }
    memcpy(buf, u64_cptr(va), total);
    return buf;
}

static void **stage_in_handles(uint64_t va, uint32_t count, uint32_t max_elems, int *err) {
    *err = 0;
    if (count == 0) {
        if (va != 0) {
            *err = 1;
        }
        return NULL;
    }
    if (va == 0 || count > max_elems) {
        *err = 1;
        return NULL;
    }
    return (void **)stage_in_raw(va, sizeof(void *), (size_t)count, (size_t)max_elems, err);
}

static int stage_in_triple(uint64_t va, size_t out[3]) {
    if (va == 0) {
        return 0;
    }
    memcpy(out, u64_cptr(va), 3u * sizeof(size_t));
    return 1;
}

static int ocl_is_filtered_ext(const char *tok, size_t len) {
    static const char *const k_drop[] = {
        "cl_APPLE_gl_sharing",
        "cl_khr_gl_event",
        "cl_khr_gl_sharing",
        "cl_APPLE_ContextLoggingFunctions",
        "cl_APPLE_clut",
    };
    for (size_t i = 0; i < sizeof(k_drop) / sizeof(k_drop[0]); i++) {
        if (strlen(k_drop[i]) == len && memcmp(tok, k_drop[i], len) == 0) {
            return 1;
        }
    }
    return 0;
}

static int32_t ocl_write_info_bytes(
    const void *src,
    size_t len,
    size_t dst_cap,
    uint64_t dst_va,
    uint64_t ret_va
) {
    if (dst_va != 0) {
        if (dst_cap < len) {
            return OCL_INVALID_VALUE;
        }
        if (len > 0) {
            memcpy(u64_ptr(dst_va), src, len);
        }
    }
    wr_size_opt(ret_va, len);
    return OCL_SUCCESS;
}

static int32_t ocl_filtered_extensions(
    fn_get_info5 fn,
    void *obj,
    uint32_t pname,
    size_t cap,
    uint64_t dst_va,
    uint64_t ret_va
) {
    char raw[16384];
    size_t raw_len = 0;
    int32_t rc = fn(obj, pname, sizeof(raw), raw, &raw_len);
    if (rc != OCL_SUCCESS) {
        return rc;
    }
    size_t end = 0;
    while (end < sizeof(raw) && raw[end] != '\0') {
        end++;
    }
    char out[16384];
    size_t pos = 0;
    size_t i = 0;
    while (i < end) {
        while (i < end && raw[i] == ' ') {
            i++;
        }
        size_t start = i;
        while (i < end && raw[i] != ' ') {
            i++;
        }
        size_t tlen = i - start;
        if (tlen == 0 || ocl_is_filtered_ext(raw + start, tlen)) {
            continue;
        }
        if (pos > 0 && pos + 1u < sizeof(out)) {
            out[pos++] = ' ';
        }
        if (pos + tlen < sizeof(out)) {
            memcpy(out + pos, raw + start, tlen);
            pos += tlen;
        }
    }
    out[pos++] = '\0';
    return ocl_write_info_bytes(out, pos, cap, dst_va, ret_va);
}

static int32_t ocl_forward_info5(
    fn_get_info5 fn,
    void *obj,
    uint32_t pname,
    size_t cap,
    uint64_t dst_va,
    uint64_t ret_va
) {
    if (fn == NULL) {
        return OCL_INVALID_OPERATION;
    }
    if (dst_va == 0) {
        size_t actual = 0;
        int32_t rc = fn(obj, pname, 0, NULL, &actual);
        if (rc == OCL_SUCCESS) {
            wr_size_opt(ret_va, actual);
        }
        return rc;
    }
    if (cap == 0) {
        return OCL_INVALID_VALUE;
    }
    if (cap > OCL_MAX_INFO_BYTES) {
        return OCL_OUT_OF_HOST_MEMORY;
    }
    alignas(16) uint8_t stack_buf[256];
    void *tmp = (cap <= sizeof(stack_buf)) ? (void *)stack_buf : malloc(cap);
    if (tmp == NULL) {
        return OCL_OUT_OF_HOST_MEMORY;
    }
    size_t actual = 0;
    int32_t rc = fn(obj, pname, cap, tmp, &actual);
    if (rc == OCL_SUCCESS) {
        size_t copy_n = (actual > 0 && actual <= cap) ? actual : (actual == 0 ? 0u : cap);
        if (copy_n > 0) {
            memcpy(u64_ptr(dst_va), tmp, copy_n);
        }
        wr_size_opt(ret_va, actual);
    }
    if (tmp != (void *)stack_buf) {
        free(tmp);
    }
    return rc;
}

static intptr_t *ocl_read_ctx_props(uint64_t va, int *err) {
    *err = 0;
    if (va == 0) {
        return NULL;
    }
    intptr_t *buf = (intptr_t *)malloc(257u * sizeof(intptr_t));
    if (buf == NULL) {
        *err = OCL_OUT_OF_HOST_MEMORY;
        return NULL;
    }
    size_t idx = 0;
    while (idx + 2u < 257u) {
        intptr_t key = 0;
        memcpy(&key, u64_cptr(va + idx * sizeof(intptr_t)), sizeof(key));
        if (key == 0) {
            buf[idx] = 0;
            return buf;
        }
        if ((int64_t)key != OCL_CONTEXT_PLATFORM &&
            (int64_t)key != OCL_CONTEXT_INTEROP_USER_SYNC) {
            free(buf);
            *err = OCL_INVALID_PROPERTY;
            return NULL;
        }
        intptr_t val = 0;
        memcpy(&val, u64_cptr(va + (idx + 1u) * sizeof(intptr_t)), sizeof(val));
        buf[idx] = key;
        buf[idx + 1u] = val;
        idx += 2u;
    }
    free(buf);
    *err = OCL_INVALID_PROPERTY;
    return NULL;
}

static intptr_t *ocl_read_z_props(uint64_t va, size_t max_words, int *err) {
    *err = 0;
    if (va == 0) {
        return NULL;
    }
    intptr_t *buf = (intptr_t *)malloc(max_words * sizeof(intptr_t));
    if (buf == NULL) {
        *err = OCL_OUT_OF_HOST_MEMORY;
        return NULL;
    }
    for (size_t i = 0; i < max_words; i++) {
        intptr_t w = 0;
        memcpy(&w, u64_cptr(va + i * sizeof(intptr_t)), sizeof(w));
        buf[i] = w;
        if (w == 0) {
            return buf;
        }
    }
    free(buf);
    *err = OCL_INVALID_VALUE;
    return NULL;
}

static int ocl_has_apple_destructor(uint64_t plat_va) {
    if (ocl_sym("clSetMemObjectDestructorAPPLE") == NULL &&
        ocl_sym("clSetMemObjectDestructorCallback") == NULL) {
        return 0;
    }
    void *plat = (plat_va != 0) ? u64_ptr(plat_va) : g_ocl_default_platform;
    if (plat == NULL) {
        return 0;
    }
    char raw[16384];
    size_t rlen = 0;
    if (g_get_platform_info(plat, OCL_PLATFORM_EXTENSIONS, sizeof(raw), raw, &rlen) != OCL_SUCCESS) {
        return 0;
    }
    size_t end = 0;
    while (end < sizeof(raw) && raw[end] != '\0') {
        end++;
    }
    const char *needle = "cl_APPLE_SetMemObjectDestructor";
    size_t nlen = strlen(needle);
    size_t i = 0;
    while (i < end) {
        while (i < end && raw[i] == ' ') {
            i++;
        }
        size_t s = i;
        while (i < end && raw[i] != ' ') {
            i++;
        }
        if (i - s == nlen && memcmp(raw + s, needle, nlen) == 0) {
            return 1;
        }
    }
    return 0;
}

static int32_t ocl_set_user_event_status(void *ev, int32_t status) {
    if (ev == NULL) {
        return OCL_INVALID_EVENT;
    }
    if (status > 0) {
        return OCL_INVALID_VALUE;
    }
    typedef int32_t (*fn_t)(void *, int32_t);
    fn_t fn = NULL;
    OCL_LOAD_FN(fn, "clSetUserEventStatus");
    if (fn == NULL) {
        return OCL_INVALID_OPERATION;
    }
    uintptr_t key = (uintptr_t)ev;
    pthread_mutex_lock(&g_user_ev_mu);
    for (size_t i = 0; i < g_signaling_len; i++) {
        if (g_signaling[i] == key) {
            pthread_mutex_unlock(&g_user_ev_mu);
            return OCL_INVALID_OPERATION;
        }
    }
    if (g_signaling_len >= OCL_MAX_SIGNALING) {
        pthread_mutex_unlock(&g_user_ev_mu);
        return OCL_OUT_OF_HOST_MEMORY;
    }
    g_signaling[g_signaling_len++] = key;
    pthread_mutex_unlock(&g_user_ev_mu);

    uint32_t kind = 0;
    int32_t cur = 0;
    int32_t rc = g_get_event_info(ev, OCL_EVENT_COMMAND_TYPE, sizeof(kind), &kind, NULL);
    if (rc == OCL_SUCCESS) {
        if (kind != OCL_COMMAND_USER) {
            rc = OCL_INVALID_EVENT;
        } else {
            rc = g_get_event_info(ev, OCL_EVENT_COMMAND_EXECUTION_STATUS, sizeof(cur), &cur, NULL);
            if (rc == OCL_SUCCESS) {
                rc = (cur <= 0) ? OCL_INVALID_OPERATION : fn(ev, status);
            }
        }
    }

    pthread_mutex_lock(&g_user_ev_mu);
    for (size_t i = 0; i < g_signaling_len; i++) {
        if (g_signaling[i] == key) {
            g_signaling[i] = g_signaling[--g_signaling_len];
            break;
        }
    }
    pthread_mutex_unlock(&g_user_ev_mu);
    return rc;
}

static int ocl_try_info_or_lifetime(const char *name, const uint64_t a[14], uint64_t *out_rax, int32_t *out_st) {
    struct info_entry {
        const char *name;
        int32_t null_err;
    };
    static const struct info_entry k_infos[] = {
        {"clGetContextInfo", OCL_INVALID_CONTEXT},
        {"clGetCommandQueueInfo", OCL_INVALID_COMMAND_QUEUE},
        {"clGetMemObjectInfo", OCL_INVALID_MEM_OBJECT},
        {"clGetImageInfo", OCL_INVALID_MEM_OBJECT},
        {"clGetProgramInfo", OCL_INVALID_PROGRAM},
        {"clGetKernelInfo", OCL_INVALID_KERNEL},
        {"clGetSamplerInfo", OCL_INVALID_SAMPLER},
        {"clGetEventInfo", OCL_INVALID_EVENT},
        {"clGetEventProfilingInfo", OCL_INVALID_EVENT},
    };
    for (size_t i = 0; i < sizeof(k_infos) / sizeof(k_infos[0]); i++) {
        if (strcmp(name, k_infos[i].name) == 0) {
            void *obj = u64_ptr(a[0]);
            if (obj == NULL) {
                *out_st = k_infos[i].null_err;
                *out_rax = (uint64_t)(uint32_t)*out_st;
                return 1;
            }
            fn_get_info5 fn = NULL;
            OCL_LOAD_FN(fn, name);
            uint32_t pname = (uint32_t)a[1];
            size_t cap = (size_t)a[2];
            int32_t rc;
            if (i == 4u && pname == OCL_PROGRAM_BINARIES && a[3] != 0) {
                uint32_t ndev = 0;
                rc = (fn != NULL) ? fn(obj, OCL_PROGRAM_NUM_DEVICES, sizeof(ndev), &ndev, NULL) : OCL_INVALID_OPERATION;
                if (rc == OCL_SUCCESS) {
                    if (cap < (size_t)ndev * sizeof(void *)) {
                        rc = OCL_INVALID_VALUE;
                    } else {
                        int err = 0;
                        void *ptrs = stage_in_raw(a[3], sizeof(void *), ndev, 4096u, &err);
                        if (err != 0) {
                            rc = (err == 2) ? OCL_OUT_OF_HOST_MEMORY : OCL_INVALID_VALUE;
                        } else {
                            size_t used = 0;
                            rc = fn(obj, pname, (size_t)ndev * sizeof(void *), ptrs, &used);
                            if (rc == OCL_SUCCESS) {
                                wr_size_opt(a[4], used);
                            }
                            free(ptrs);
                        }
                    }
                }
            } else {
                rc = ocl_forward_info5(fn, obj, pname, cap, a[3], a[4]);
            }
            *out_st = rc;
            *out_rax = (uint64_t)(uint32_t)rc;
            return 1;
        }
    }

    static const struct info_entry k_life[] = {
        {"clRetainContext", OCL_INVALID_CONTEXT},
        {"clReleaseContext", OCL_INVALID_CONTEXT},
        {"clRetainDevice", OCL_INVALID_DEVICE},
        {"clReleaseDevice", OCL_INVALID_DEVICE},
        {"clRetainCommandQueue", OCL_INVALID_COMMAND_QUEUE},
        {"clReleaseCommandQueue", OCL_INVALID_COMMAND_QUEUE},
        {"clRetainMemObject", OCL_INVALID_MEM_OBJECT},
        {"clReleaseMemObject", OCL_INVALID_MEM_OBJECT},
        {"clRetainSampler", OCL_INVALID_SAMPLER},
        {"clReleaseSampler", OCL_INVALID_SAMPLER},
        {"clRetainProgram", OCL_INVALID_PROGRAM},
        {"clReleaseProgram", OCL_INVALID_PROGRAM},
        {"clRetainKernel", OCL_INVALID_KERNEL},
        {"clReleaseKernel", OCL_INVALID_KERNEL},
        {"clRetainEvent", OCL_INVALID_EVENT},
        {"clReleaseEvent", OCL_INVALID_EVENT},
        {"clFlush", OCL_INVALID_COMMAND_QUEUE},
        {"clFinish", OCL_INVALID_COMMAND_QUEUE},
        {"clEnqueueBarrier", OCL_INVALID_COMMAND_QUEUE},
        {"clUnloadPlatformCompiler", OCL_INVALID_PLATFORM},
    };
    for (size_t i = 0; i < sizeof(k_life) / sizeof(k_life[0]); i++) {
        if (strcmp(name, k_life[i].name) == 0) {
            void *obj = u64_ptr(a[0]);
            if (obj == NULL) {
                *out_st = k_life[i].null_err;
            } else {
                typedef int32_t (*fn_t)(void *);
                fn_t fn = NULL;
                OCL_LOAD_FN(fn, name);
                *out_st = (fn != NULL) ? fn(obj) : OCL_INVALID_OPERATION;
            }
            *out_rax = (uint64_t)(uint32_t)*out_st;
            return 1;
        }
    }
    return 0;
}

static int ocl_dispatch_core_and_enqueue(
    const char *name,
    const uint64_t a[14],
    uint64_t rep_u64[6]
) {
    uint64_t rax = 0;
    int32_t st = OCL_SUCCESS;
    if (ocl_try_info_or_lifetime(name, a, &rax, &st)) {
        rep_u64[0] = rax;
        rep_u64[5] = (uint64_t)(uint32_t)st;
        return 1;
    }

    if (strcmp(name, "clGetPlatformIDs") == 0) {
        uint32_t n = (uint32_t)a[0];
        if ((a[1] == 0 && a[2] == 0) || (n == 0 && a[1] != 0)) {
            st = OCL_INVALID_VALUE;
        } else {
            uint32_t cap = (a[1] != 0) ? (n > 1024u ? 1024u : n) : 0u;
            void **tmp = (cap > 0) ? (void **)calloc(cap, sizeof(void *)) : NULL;
            if (cap > 0 && tmp == NULL) {
                st = OCL_OUT_OF_HOST_MEMORY;
            } else {
                uint32_t actual = 0;
                st = g_get_platform_ids(cap, tmp, &actual);
                if (st == OCL_SUCCESS) {
                    if (tmp != NULL) {
                        uint32_t cp = actual < cap ? actual : cap;
                        if (cp > 0) {
                            memcpy(u64_ptr(a[1]), tmp, (size_t)cp * sizeof(void *));
                        }
                    }
                    wr_u32_opt(a[2], actual);
                }
                free(tmp);
            }
        }
        rax = (uint64_t)(uint32_t)st;
    } else if (strcmp(name, "clGetPlatformInfo") == 0) {
        uint32_t pname = (uint32_t)a[1];
        if (pname == OCL_PLATFORM_EXTENSIONS) {
            st = ocl_filtered_extensions(g_get_platform_info, u64_ptr(a[0]), pname, (size_t)a[2], a[3], a[4]);
        } else {
            st = ocl_forward_info5(g_get_platform_info, u64_ptr(a[0]), pname, (size_t)a[2], a[3], a[4]);
        }
        rax = (uint64_t)(uint32_t)st;
    } else if (strcmp(name, "clGetDeviceIDs") == 0) {
        uint32_t n = (uint32_t)a[2];
        if ((a[3] == 0 && a[4] == 0) || (n == 0 && a[3] != 0)) {
            st = OCL_INVALID_VALUE;
        } else {
            uint32_t cap = (a[3] != 0) ? (n > 1024u ? 1024u : n) : 0u;
            void **tmp = (cap > 0) ? (void **)calloc(cap, sizeof(void *)) : NULL;
            if (cap > 0 && tmp == NULL) {
                st = OCL_OUT_OF_HOST_MEMORY;
            } else {
                uint32_t actual = 0;
                st = g_get_device_ids(u64_ptr(a[0]), a[1], cap, tmp, &actual);
                if (st == OCL_SUCCESS) {
                    if (tmp != NULL) {
                        uint32_t cp = actual < cap ? actual : cap;
                        if (cp > 0) {
                            memcpy(u64_ptr(a[3]), tmp, (size_t)cp * sizeof(void *));
                        }
                    }
                    wr_u32_opt(a[4], actual);
                }
                free(tmp);
            }
        }
        rax = (uint64_t)(uint32_t)st;
    } else if (strcmp(name, "clGetDeviceInfo") == 0) {
        uint32_t pname = (uint32_t)a[1];
        if (pname == OCL_DEVICE_EXTENSIONS) {
            st = ocl_filtered_extensions(g_get_device_info, u64_ptr(a[0]), pname, (size_t)a[2], a[3], a[4]);
        } else {
            st = ocl_forward_info5(g_get_device_info, u64_ptr(a[0]), pname, (size_t)a[2], a[3], a[4]);
        }
        rax = (uint64_t)(uint32_t)st;
    } else if (strcmp(name, "clCreateContext") == 0) {
        int perr = 0;
        int derr = 0;
        intptr_t *props = ocl_read_ctx_props(a[0], &perr);
        void **devs = (perr == 0) ? stage_in_handles(a[2], (uint32_t)a[1], 1024u, &derr) : NULL;
        void *ctx = NULL;
        if (perr != 0) {
            st = perr;
        } else if (derr != 0 || a[1] == 0) {
            st = (derr == 2) ? OCL_OUT_OF_HOST_MEMORY : OCL_INVALID_VALUE;
        } else {
            typedef void *(*fn_t)(const intptr_t *, uint32_t, const void *const *, const void *, void *, int32_t *);
            fn_t fn = NULL;
            OCL_LOAD_FN(fn, name);
            if (fn != NULL) {
                // Never pass raw Win64 pfn_notify into Apple GCD callback threads.
                ctx = fn(props, (uint32_t)a[1], (const void *const *)devs, NULL, NULL, &st);
            } else {
                st = OCL_INVALID_OPERATION;
            }
        }
        free(devs);
        free(props);
        wr_i32_opt(a[5], st);
        rax = (uint64_t)(uintptr_t)ctx;
    } else if (strcmp(name, "clCreateContextFromType") == 0) {
        int perr = 0;
        intptr_t *props = ocl_read_ctx_props(a[0], &perr);
        void *ctx = NULL;
        if (perr != 0) {
            st = perr;
        } else {
            typedef void *(*fn_t)(const intptr_t *, uint64_t, const void *, void *, int32_t *);
            fn_t fn = NULL;
            OCL_LOAD_FN(fn, name);
            if (fn != NULL) {
                ctx = fn(props, a[1], NULL, NULL, &st);
            } else {
                st = OCL_INVALID_OPERATION;
            }
        }
        free(props);
        wr_i32_opt(a[4], st);
        rax = (uint64_t)(uintptr_t)ctx;
    } else if (strcmp(name, "clCreateCommandQueue") == 0) {
        typedef void *(*fn_t)(void *, void *, uint64_t, int32_t *);
        fn_t fn = NULL;
        OCL_LOAD_FN(fn, name);
        void *q = (fn != NULL) ? fn(u64_ptr(a[0]), u64_ptr(a[1]), a[2], &st) : (st = OCL_INVALID_OPERATION, NULL);
        wr_i32_opt(a[3], st);
        rax = (uint64_t)(uintptr_t)q;
    } else if (strcmp(name, "clCreateBuffer") == 0) {
        typedef void *(*fn_t)(void *, uint64_t, size_t, void *, int32_t *);
        fn_t fn = NULL;
        OCL_LOAD_FN(fn, name);
        void *m = (fn != NULL) ? fn(u64_ptr(a[0]), a[1], (size_t)a[2], u64_ptr(a[3]), &st) : (st = OCL_INVALID_OPERATION, NULL);
        wr_i32_opt(a[4], st);
        rax = (uint64_t)(uintptr_t)m;
    } else if (strcmp(name, "clCreateSubBuffer") == 0) {
        void *sub = NULL;
        if (a[0] == 0) {
            st = OCL_INVALID_MEM_OBJECT;
        } else if ((uint32_t)a[2] != OCL_BUFFER_CREATE_TYPE_REGION || a[3] == 0) {
            st = OCL_INVALID_VALUE;
        } else {
            size_t region[2];
            memcpy(region, u64_cptr(a[3]), sizeof(region));
            typedef void *(*fn_t)(void *, uint64_t, uint32_t, const void *, int32_t *);
            fn_t fn = NULL;
            OCL_LOAD_FN(fn, name);
            sub = (fn != NULL) ? fn(u64_ptr(a[0]), a[1], (uint32_t)a[2], region, &st) : (st = OCL_INVALID_OPERATION, NULL);
        }
        wr_i32_opt(a[4], st);
        rax = (uint64_t)(uintptr_t)sub;
    } else if (strcmp(name, "clCreateUserEvent") == 0) {
        void *ev = NULL;
        if (a[0] == 0) {
            st = OCL_INVALID_CONTEXT;
        } else {
            typedef void *(*fn_t)(void *, int32_t *);
            fn_t fn = NULL;
            OCL_LOAD_FN(fn, name);
            ev = (fn != NULL) ? fn(u64_ptr(a[0]), &st) : (st = OCL_INVALID_OPERATION, NULL);
        }
        wr_i32_opt(a[1], st);
        rax = (uint64_t)(uintptr_t)ev;
    } else if (strcmp(name, "clSetUserEventStatus") == 0) {
        st = ocl_set_user_event_status(u64_ptr(a[0]), (int32_t)(uint32_t)a[1]);
        rax = (uint64_t)(uint32_t)st;
    } else if (strcmp(name, "clEnqueueFillBuffer") == 0) {
        size_t plen = (size_t)a[3];
        size_t off = (size_t)a[4];
        size_t sz = (size_t)a[5];
        if (a[0] == 0) {
            st = OCL_INVALID_COMMAND_QUEUE;
        } else if (a[1] == 0) {
            st = OCL_INVALID_MEM_OBJECT;
        } else if (a[2] == 0 || plen == 0 || plen > 128u || (plen & (plen - 1u)) != 0 ||
                   sz == 0 || (off % plen) != 0 || (sz % plen) != 0) {
            st = OCL_INVALID_VALUE;
        } else {
            alignas(16) uint8_t pat[128];
            memcpy(pat, u64_cptr(a[2]), plen);
            int werr = 0;
            void **wl = stage_in_handles(a[7], (uint32_t)a[6], 4096u, &werr);
            if (werr != 0) {
                st = (werr == 2) ? OCL_OUT_OF_HOST_MEMORY : OCL_INVALID_VALUE;
            } else {
                typedef int32_t (*fn_t)(void *, void *, const void *, size_t, size_t, size_t, uint32_t, const void *const *, void **);
                fn_t fn = NULL;
                OCL_LOAD_FN(fn, name);
                void *ev = NULL;
                st = (fn != NULL) ? fn(u64_ptr(a[0]), u64_ptr(a[1]), pat, plen, off, sz, (uint32_t)a[6], (const void *const *)wl, a[8] != 0 ? &ev : NULL) : OCL_INVALID_OPERATION;
                if (st == OCL_SUCCESS) {
                    wr_ptr_opt(a[8], ev);
                }
                free(wl);
            }
        }
        rax = (uint64_t)(uint32_t)st;
    } else if (strcmp(name, "clEnqueueMapBuffer") == 0) {
        void *mapped = NULL;
        if (a[0] == 0) {
            st = OCL_INVALID_COMMAND_QUEUE;
        } else if (a[1] == 0) {
            st = OCL_INVALID_MEM_OBJECT;
        } else if (a[5] == 0) {
            st = OCL_INVALID_VALUE;
        } else {
            int werr = 0;
            void **wl = stage_in_handles(a[7], (uint32_t)a[6], 4096u, &werr);
            if (werr != 0) {
                st = (werr == 2) ? OCL_OUT_OF_HOST_MEMORY : OCL_INVALID_VALUE;
            } else {
                typedef void *(*fn_t)(void *, void *, uint32_t, uint64_t, size_t, size_t, uint32_t, const void *const *, void **, int32_t *);
                fn_t fn = NULL;
                OCL_LOAD_FN(fn, name);
                void *ev = NULL;
                st = OCL_INVALID_OPERATION;
                if (fn != NULL) {
                    mapped = fn(u64_ptr(a[0]), u64_ptr(a[1]), (uint32_t)a[2], a[3], (size_t)a[4], (size_t)a[5], (uint32_t)a[6], (const void *const *)wl, a[8] != 0 ? &ev : NULL, &st);
                }
                if (st == OCL_SUCCESS) {
                    wr_ptr_opt(a[8], ev);
                }
                free(wl);
            }
        }
        wr_i32_opt(a[9], st);
        rax = (uint64_t)(uintptr_t)mapped;
    } else if (strcmp(name, "clEnqueueUnmapMemObject") == 0) {
        if (a[0] == 0) {
            st = OCL_INVALID_COMMAND_QUEUE;
        } else if (a[1] == 0) {
            st = OCL_INVALID_MEM_OBJECT;
        } else if (a[2] == 0) {
            st = OCL_INVALID_VALUE;
        } else {
            int werr = 0;
            void **wl = stage_in_handles(a[4], (uint32_t)a[3], 4096u, &werr);
            if (werr != 0) {
                st = (werr == 2) ? OCL_OUT_OF_HOST_MEMORY : OCL_INVALID_VALUE;
            } else {
                typedef int32_t (*fn_t)(void *, void *, void *, uint32_t, const void *const *, void **);
                fn_t fn = NULL;
                OCL_LOAD_FN(fn, name);
                void *ev = NULL;
                st = (fn != NULL) ? fn(u64_ptr(a[0]), u64_ptr(a[1]), u64_ptr(a[2]), (uint32_t)a[3], (const void *const *)wl, a[5] != 0 ? &ev : NULL) : OCL_INVALID_OPERATION;
                if (st == OCL_SUCCESS) {
                    wr_ptr_opt(a[5], ev);
                }
                free(wl);
            }
        }
        rax = (uint64_t)(uint32_t)st;
    } else if (strcmp(name, "clEnqueueReadBuffer") == 0 || strcmp(name, "clEnqueueWriteBuffer") == 0) {
        int werr = 0;
        void **wl = stage_in_handles(a[7], (uint32_t)a[6], 4096u, &werr);
        if (werr != 0) {
            st = (werr == 2) ? OCL_OUT_OF_HOST_MEMORY : OCL_INVALID_VALUE;
        } else {
            typedef int32_t (*fn_t)(void *, void *, uint32_t, size_t, size_t, void *, uint32_t, const void *const *, void **);
            fn_t fn = NULL;
            OCL_LOAD_FN(fn, name);
            void *ev = NULL;
            st = (fn != NULL) ? fn(u64_ptr(a[0]), u64_ptr(a[1]), (uint32_t)a[2], (size_t)a[3], (size_t)a[4], u64_ptr(a[5]), (uint32_t)a[6], (const void *const *)wl, a[8] != 0 ? &ev : NULL) : OCL_INVALID_OPERATION;
            if (st == OCL_SUCCESS) {
                wr_ptr_opt(a[8], ev);
            }
            free(wl);
        }
        rax = (uint64_t)(uint32_t)st;
    } else if (strcmp(name, "clEnqueueCopyBuffer") == 0) {
        int werr = 0;
        void **wl = stage_in_handles(a[7], (uint32_t)a[6], 4096u, &werr);
        if (werr != 0) {
            st = (werr == 2) ? OCL_OUT_OF_HOST_MEMORY : OCL_INVALID_VALUE;
        } else {
            typedef int32_t (*fn_t)(void *, void *, void *, size_t, size_t, size_t, uint32_t, const void *const *, void **);
            fn_t fn = NULL;
            OCL_LOAD_FN(fn, name);
            void *ev = NULL;
            st = (fn != NULL) ? fn(u64_ptr(a[0]), u64_ptr(a[1]), u64_ptr(a[2]), (size_t)a[3], (size_t)a[4], (size_t)a[5], (uint32_t)a[6], (const void *const *)wl, a[8] != 0 ? &ev : NULL) : OCL_INVALID_OPERATION;
            if (st == OCL_SUCCESS) {
                wr_ptr_opt(a[8], ev);
            }
            free(wl);
        }
        rax = (uint64_t)(uint32_t)st;
    } else if (strcmp(name, "clEnqueueMarkerWithWaitList") == 0 ||
               strcmp(name, "clEnqueueBarrierWithWaitList") == 0) {
        int werr = 0;
        void **wl = stage_in_handles(a[2], (uint32_t)a[1], 4096u, &werr);
        if (werr != 0) {
            st = (werr == 2) ? OCL_OUT_OF_HOST_MEMORY : OCL_INVALID_VALUE;
        } else {
            typedef int32_t (*fn_t)(void *, uint32_t, const void *const *, void **);
            fn_t fn = NULL;
            OCL_LOAD_FN(fn, name);
            void *ev = NULL;
            st = (fn != NULL) ? fn(u64_ptr(a[0]), (uint32_t)a[1], (const void *const *)wl, a[3] != 0 ? &ev : NULL) : OCL_INVALID_OPERATION;
            if (st == OCL_SUCCESS) {
                wr_ptr_opt(a[3], ev);
            }
            free(wl);
        }
        rax = (uint64_t)(uint32_t)st;
    } else if (strcmp(name, "clEnqueueMarker") == 0) {
        if (a[0] == 0) {
            st = OCL_INVALID_COMMAND_QUEUE;
        } else if (a[1] == 0) {
            st = OCL_INVALID_VALUE;
        } else {
            typedef int32_t (*fn_t)(void *, void **);
            fn_t fn = NULL;
            OCL_LOAD_FN(fn, name);
            void *ev = NULL;
            st = (fn != NULL) ? fn(u64_ptr(a[0]), &ev) : OCL_INVALID_OPERATION;
            if (st == OCL_SUCCESS) {
                wr_ptr_opt(a[1], ev);
            }
        }
        rax = (uint64_t)(uint32_t)st;
    } else if (strcmp(name, "clWaitForEvents") == 0) {
        int werr = 0;
        void **wl = stage_in_handles(a[1], (uint32_t)a[0], 4096u, &werr);
        if (werr != 0 || a[0] == 0) {
            st = (werr == 2) ? OCL_OUT_OF_HOST_MEMORY : OCL_INVALID_VALUE;
        } else {
            typedef int32_t (*fn_t)(uint32_t, const void *const *);
            fn_t fn = NULL;
            OCL_LOAD_FN(fn, name);
            st = (fn != NULL) ? fn((uint32_t)a[0], (const void *const *)wl) : OCL_INVALID_OPERATION;
        }
        free(wl);
        rax = (uint64_t)(uint32_t)st;
    } else if (strcmp(name, "clEnqueueWaitForEvents") == 0) {
        int werr = 0;
        void **wl = stage_in_handles(a[2], (uint32_t)a[1], 4096u, &werr);
        if (werr != 0 || a[1] == 0) {
            st = (werr == 2) ? OCL_OUT_OF_HOST_MEMORY : OCL_INVALID_VALUE;
        } else {
            typedef int32_t (*fn_t)(void *, uint32_t, const void *const *);
            fn_t fn = NULL;
            OCL_LOAD_FN(fn, name);
            st = (fn != NULL) ? fn(u64_ptr(a[0]), (uint32_t)a[1], (const void *const *)wl) : OCL_INVALID_OPERATION;
        }
        free(wl);
        rax = (uint64_t)(uint32_t)st;
    } else if (strcmp(name, "clCreateProgramWithSource") == 0) {
        int serr = 0;
        int lerr = 0;
        void *strs = stage_in_raw(a[2], sizeof(const char *), (size_t)(uint32_t)a[1], OCL_MAX_ARRAY_ELEMS, &serr);
        void *lens = (a[3] != 0) ? stage_in_raw(a[3], sizeof(size_t), (size_t)(uint32_t)a[1], OCL_MAX_ARRAY_ELEMS, &lerr) : NULL;
        void *prog = NULL;
        if (serr != 0 || lerr != 0 || a[1] == 0) {
            st = (serr == 2 || lerr == 2) ? OCL_OUT_OF_HOST_MEMORY : OCL_INVALID_VALUE;
        } else {
            typedef void *(*fn_t)(void *, uint32_t, const char **, const size_t *, int32_t *);
            fn_t fn = NULL;
            OCL_LOAD_FN(fn, name);
            prog = (fn != NULL) ? fn(u64_ptr(a[0]), (uint32_t)a[1], (const char **)strs, (const size_t *)lens, &st) : (st = OCL_INVALID_OPERATION, NULL);
        }
        free(lens);
        free(strs);
        wr_i32_opt(a[4], st);
        rax = (uint64_t)(uintptr_t)prog;
    } else if (strcmp(name, "clBuildProgram") == 0) {
        int derr = 0;
        void **devs = stage_in_handles(a[2], (uint32_t)a[1], 1024u, &derr);
        if (derr != 0) {
            st = (derr == 2) ? OCL_OUT_OF_HOST_MEMORY : OCL_INVALID_VALUE;
        } else {
            typedef int32_t (*fn_t)(void *, uint32_t, const void *const *, const char *, const void *, void *);
            fn_t fn = NULL;
            OCL_LOAD_FN(fn, name);
            // Run synchronously and have the caller invoke guest pfn_notify on the Win64 thread.
            st = (fn != NULL) ? fn(u64_ptr(a[0]), (uint32_t)a[1], (const void *const *)devs, (const char *)u64_cptr(a[3]), NULL, NULL) : OCL_INVALID_OPERATION;
            if (a[4] != 0 && (st == OCL_SUCCESS || st == OCL_BUILD_PROGRAM_FAILURE)) {
                rep_u64[1] = 1u;
            }
        }
        free(devs);
        rax = (uint64_t)(uint32_t)st;
    } else if (strcmp(name, "clGetProgramBuildInfo") == 0 ||
               strcmp(name, "clGetKernelWorkGroupInfo") == 0) {
        typedef int32_t (*fn_t)(void *, void *, uint32_t, size_t, void *, size_t *);
        fn_t fn = NULL;
        OCL_LOAD_FN(fn, name);
        size_t cap = (size_t)a[3];
        if (fn == NULL) {
            st = OCL_INVALID_OPERATION;
        } else if (a[4] == 0) {
            size_t actual = 0;
            st = fn(u64_ptr(a[0]), u64_ptr(a[1]), (uint32_t)a[2], 0, NULL, &actual);
            if (st == OCL_SUCCESS) {
                wr_size_opt(a[5], actual);
            }
        } else if (cap == 0) {
            st = OCL_INVALID_VALUE;
        } else if (cap > OCL_MAX_INFO_BYTES) {
            st = OCL_OUT_OF_HOST_MEMORY;
        } else {
            void *tmp = malloc(cap);
            if (tmp == NULL) {
                st = OCL_OUT_OF_HOST_MEMORY;
            } else {
                size_t actual = 0;
                st = fn(u64_ptr(a[0]), u64_ptr(a[1]), (uint32_t)a[2], cap, tmp, &actual);
                if (st == OCL_SUCCESS) {
                    size_t cp = (actual > 0 && actual <= cap) ? actual : (actual == 0 ? 0u : cap);
                    if (cp > 0) {
                        memcpy(u64_ptr(a[4]), tmp, cp);
                    }
                    wr_size_opt(a[5], actual);
                }
                free(tmp);
            }
        }
        rax = (uint64_t)(uint32_t)st;
    } else if (strcmp(name, "clGetKernelArgInfo") == 0) {
        typedef int32_t (*fn_t)(void *, uint32_t, uint32_t, size_t, void *, size_t *);
        fn_t fn = NULL;
        OCL_LOAD_FN(fn, name);
        size_t cap = (size_t)a[3];
        if (fn == NULL) {
            st = OCL_INVALID_OPERATION;
        } else if (a[4] == 0) {
            size_t actual = 0;
            st = fn(u64_ptr(a[0]), (uint32_t)a[1], (uint32_t)a[2], 0, NULL, &actual);
            if (st == OCL_SUCCESS) {
                wr_size_opt(a[5], actual);
            }
        } else if (cap == 0 || cap > OCL_MAX_INFO_BYTES) {
            st = (cap == 0) ? OCL_INVALID_VALUE : OCL_OUT_OF_HOST_MEMORY;
        } else {
            void *tmp = malloc(cap);
            if (tmp == NULL) {
                st = OCL_OUT_OF_HOST_MEMORY;
            } else {
                size_t actual = 0;
                st = fn(u64_ptr(a[0]), (uint32_t)a[1], (uint32_t)a[2], cap, tmp, &actual);
                if (st == OCL_SUCCESS) {
                    size_t cp = (actual > 0 && actual <= cap) ? actual : (actual == 0 ? 0u : cap);
                    if (cp > 0) {
                        memcpy(u64_ptr(a[4]), tmp, cp);
                    }
                    wr_size_opt(a[5], actual);
                }
                free(tmp);
            }
        }
        rax = (uint64_t)(uint32_t)st;
    } else if (strcmp(name, "clCreateKernel") == 0) {
        typedef void *(*fn_t)(void *, const char *, int32_t *);
        fn_t fn = NULL;
        OCL_LOAD_FN(fn, name);
        void *k = (fn != NULL) ? fn(u64_ptr(a[0]), (const char *)u64_cptr(a[1]), &st) : (st = OCL_INVALID_OPERATION, NULL);
        wr_i32_opt(a[2], st);
        rax = (uint64_t)(uintptr_t)k;
    } else if (strcmp(name, "clSetKernelArg") == 0) {
        typedef int32_t (*fn_t)(void *, uint32_t, size_t, const void *);
        fn_t fn = NULL;
        OCL_LOAD_FN(fn, name);
        size_t sz = (size_t)a[2];
        if (fn == NULL) {
            st = OCL_INVALID_OPERATION;
        } else if (a[3] != 0 && sz > 0 && sz <= 65536u && (a[3] & 15u) != 0) {
            void *tmp = malloc(sz);
            if (tmp == NULL) {
                st = OCL_OUT_OF_HOST_MEMORY;
            } else {
                memcpy(tmp, u64_cptr(a[3]), sz);
                st = fn(u64_ptr(a[0]), (uint32_t)a[1], sz, tmp);
                free(tmp);
            }
        } else {
            st = fn(u64_ptr(a[0]), (uint32_t)a[1], sz, u64_cptr(a[3]));
        }
        rax = (uint64_t)(uint32_t)st;
    } else if (strcmp(name, "clEnqueueNDRangeKernel") == 0) {
        uint32_t dim = (uint32_t)a[2];
        if (dim == 0 || dim > 64u) {
            st = OCL_INVALID_VALUE;
        } else {
            size_t gwo[64], gws[64], lws[64];
            if (a[3] != 0) { memcpy(gwo, u64_cptr(a[3]), (size_t)dim * sizeof(size_t)); }
            if (a[4] != 0) { memcpy(gws, u64_cptr(a[4]), (size_t)dim * sizeof(size_t)); }
            if (a[5] != 0) { memcpy(lws, u64_cptr(a[5]), (size_t)dim * sizeof(size_t)); }
            int werr = 0;
            void **wl = stage_in_handles(a[7], (uint32_t)a[6], 4096u, &werr);
            if (werr != 0) {
                st = (werr == 2) ? OCL_OUT_OF_HOST_MEMORY : OCL_INVALID_VALUE;
            } else {
                typedef int32_t (*fn_t)(void *, void *, uint32_t, const size_t *, const size_t *, const size_t *, uint32_t, const void *const *, void **);
                fn_t fn = NULL;
                OCL_LOAD_FN(fn, name);
                void *ev = NULL;
                st = (fn != NULL) ? fn(u64_ptr(a[0]), u64_ptr(a[1]), dim, a[3] != 0 ? gwo : NULL, a[4] != 0 ? gws : NULL, a[5] != 0 ? lws : NULL, (uint32_t)a[6], (const void *const *)wl, a[8] != 0 ? &ev : NULL) : OCL_INVALID_OPERATION;
                if (st == OCL_SUCCESS) {
                    wr_ptr_opt(a[8], ev);
                }
                free(wl);
            }
        }
        rax = (uint64_t)(uint32_t)st;
    } else if (strcmp(name, "clEnqueueTask") == 0) {
        int werr = 0;
        void **wl = stage_in_handles(a[3], (uint32_t)a[2], 4096u, &werr);
        if (werr != 0) {
            st = (werr == 2) ? OCL_OUT_OF_HOST_MEMORY : OCL_INVALID_VALUE;
        } else {
            typedef int32_t (*fn_t)(void *, void *, uint32_t, const void *const *, void **);
            fn_t fn = NULL;
            OCL_LOAD_FN(fn, name);
            void *ev = NULL;
            st = (fn != NULL) ? fn(u64_ptr(a[0]), u64_ptr(a[1]), (uint32_t)a[2], (const void *const *)wl, a[4] != 0 ? &ev : NULL) : OCL_INVALID_OPERATION;
            if (st == OCL_SUCCESS) {
                wr_ptr_opt(a[4], ev);
            }
            free(wl);
        }
        rax = (uint64_t)(uint32_t)st;
    } else if (strcmp(name, "clUnloadCompiler") == 0) {
        typedef int32_t (*fn_t)(void);
        fn_t fn = NULL;
        OCL_LOAD_FN(fn, name);
        st = (fn != NULL) ? fn() : OCL_SUCCESS;
        rax = (uint64_t)(uint32_t)st;
    } else {
        return 0;
    }

    rep_u64[0] = rax;
    rep_u64[5] = (uint64_t)(uint32_t)st;
    return 1;
}

static int ocl_dispatch_extended(
    const char *name,
    const uint64_t a[14],
    uint64_t rep_u64[6]
) {
    uint64_t rax = 0;
    int32_t st = OCL_SUCCESS;

    if (strcmp(name, "clCompileProgram") == 0) {
        if (a[0] == 0) {
            st = OCL_INVALID_PROGRAM;
        } else {
#if defined(__aarch64__)
            // Apple Silicon's OpenCL backend aborts inside gldCreateComputeModule
            // on separate compilation; match Rust `opencl.rs` behavior honestly.
            st = g_get_program_info(u64_ptr(a[0]), OCL_PROGRAM_CONTEXT, 0, NULL, NULL);
            if (st == OCL_SUCCESS) {
                st = OCL_COMPILER_NOT_AVAILABLE;
            }
#else
            int derr = 0, herr = 0, nerr = 0;
            void **devs = stage_in_handles(a[2], (uint32_t)a[1], 1024u, &derr);
            void **hdrs = stage_in_handles(a[5], (uint32_t)a[4], 4096u, &herr);
            void *hnames = stage_in_raw(a[6], sizeof(const char *), (size_t)(uint32_t)a[4], 4096u, &nerr);
            if (derr != 0 || herr != 0 || nerr != 0) {
                st = OCL_INVALID_VALUE;
            } else {
                typedef int32_t (*fn_t)(void *, uint32_t, const void *const *, const char *, uint32_t, const void *const *, const char **, const void *, void *);
                fn_t fn = NULL;
                OCL_LOAD_FN(fn, name);
                st = (fn != NULL) ? fn(u64_ptr(a[0]), (uint32_t)a[1], (const void *const *)devs, (const char *)u64_cptr(a[3]), (uint32_t)a[4], (const void *const *)hdrs, (const char **)hnames, NULL, NULL) : OCL_COMPILER_NOT_AVAILABLE;
            }
            free(hnames);
            free(hdrs);
            free(devs);
#endif
        }
        rax = (uint64_t)(uint32_t)st;
    } else if (strcmp(name, "clLinkProgram") == 0) {
        void *prog = NULL;
        if (a[0] == 0) {
            st = OCL_INVALID_CONTEXT;
        } else if (a[4] == 0 || a[5] == 0) {
            st = OCL_INVALID_VALUE;
        } else {
#if defined(__aarch64__)
            st = g_get_context_info(u64_ptr(a[0]), OCL_CONTEXT_NUM_DEVICES, 0, NULL, NULL);
            if (st == OCL_SUCCESS) {
                st = OCL_LINKER_NOT_AVAILABLE;
            }
#else
            int derr = 0, ierr = 0;
            void **devs = stage_in_handles(a[2], (uint32_t)a[1], 1024u, &derr);
            void **inps = stage_in_handles(a[5], (uint32_t)a[4], 4096u, &ierr);
            if (derr != 0 || ierr != 0) {
                st = OCL_INVALID_VALUE;
            } else {
                typedef void *(*fn_t)(void *, uint32_t, const void *const *, const char *, uint32_t, const void *const *, const void *, void *, int32_t *);
                fn_t fn = NULL;
                OCL_LOAD_FN(fn, name);
                prog = (fn != NULL) ? fn(u64_ptr(a[0]), (uint32_t)a[1], (const void *const *)devs, (const char *)u64_cptr(a[3]), (uint32_t)a[4], (const void *const *)inps, NULL, NULL, &st) : (st = OCL_LINKER_NOT_AVAILABLE, NULL);
            }
            free(inps);
            free(devs);
#endif
        }
        wr_i32_opt(a[8], st);
        rax = (uint64_t)(uintptr_t)prog;
    } else if (strcmp(name, "clSetEventCallback") == 0) {
        int32_t trig = (int32_t)(uint32_t)a[1];
        if (a[0] == 0) {
            st = OCL_INVALID_EVENT;
        } else if (trig < 0 || trig > 2 || a[2] == 0) {
            st = OCL_INVALID_VALUE;
        } else {
            // Honest: never forward raw Win64 function pointers onto async GCD threads.
            st = OCL_INVALID_OPERATION;
        }
        rax = (uint64_t)(uint32_t)st;
    } else if (strcmp(name, "clSetMemObjectDestructorCallback") == 0) {
        if (a[0] == 0) {
            st = OCL_INVALID_MEM_OBJECT;
        } else if (a[1] == 0) {
            st = OCL_INVALID_VALUE;
        } else {
            st = OCL_INVALID_OPERATION;
        }
        rax = (uint64_t)(uint32_t)st;
    } else if (strcmp(name, "clEnqueueNativeKernel") == 0) {
        if (a[0] == 0) {
            st = OCL_INVALID_COMMAND_QUEUE;
        } else if (a[1] == 0 || (a[3] > 0 && a[2] == 0) || (a[4] > 0 && (a[5] == 0 || a[6] == 0))) {
            st = OCL_INVALID_VALUE;
        } else {
            st = OCL_INVALID_OPERATION;
        }
        rax = (uint64_t)(uint32_t)st;
    } else if (strcmp(name, "clCreateProgramWithBinary") == 0) {
        uint32_t nd = (uint32_t)a[1];
        int derr = 0, lerr = 0, berr = 0;
        void **devs = stage_in_handles(a[2], nd, 1024u, &derr);
        void *lens = stage_in_raw(a[3], sizeof(size_t), nd, 1024u, &lerr);
        void *bins = stage_in_raw(a[4], sizeof(const uint8_t *), nd, 1024u, &berr);
        void *prog = NULL;
        if (derr != 0 || lerr != 0 || berr != 0 || nd == 0) {
            st = OCL_INVALID_VALUE;
        } else {
            int32_t *bst = (a[5] != 0) ? (int32_t *)calloc(nd, sizeof(int32_t)) : NULL;
            typedef void *(*fn_t)(void *, uint32_t, const void *const *, const size_t *, const uint8_t **, int32_t *, int32_t *);
            fn_t fn = NULL;
            OCL_LOAD_FN(fn, name);
            prog = (fn != NULL) ? fn(u64_ptr(a[0]), nd, (const void *const *)devs, (const size_t *)lens, (const uint8_t **)bins, bst, &st) : (st = OCL_INVALID_OPERATION, NULL);
            if (bst != NULL) {
                memcpy(u64_ptr(a[5]), bst, (size_t)nd * sizeof(int32_t));
                free(bst);
            }
        }
        free(bins);
        free(lens);
        free(devs);
        wr_i32_opt(a[6], st);
        rax = (uint64_t)(uintptr_t)prog;
    } else if (strcmp(name, "clCreateProgramWithBuiltInKernels") == 0) {
        int derr = 0;
        void **devs = stage_in_handles(a[2], (uint32_t)a[1], 1024u, &derr);
        void *prog = NULL;
        if (derr != 0 || a[1] == 0) {
            st = OCL_INVALID_VALUE;
        } else {
            typedef void *(*fn_t)(void *, uint32_t, const void *const *, const char *, int32_t *);
            fn_t fn = NULL;
            OCL_LOAD_FN(fn, name);
            prog = (fn != NULL) ? fn(u64_ptr(a[0]), (uint32_t)a[1], (const void *const *)devs, (const char *)u64_cptr(a[3]), &st) : (st = OCL_INVALID_OPERATION, NULL);
        }
        free(devs);
        wr_i32_opt(a[4], st);
        rax = (uint64_t)(uintptr_t)prog;
    } else if (strcmp(name, "clCreateKernelsInProgram") == 0) {
        uint32_t n = (uint32_t)a[1];
        uint32_t cap = (a[2] != 0) ? (n > 4096u ? 4096u : n) : 0u;
        void **ks = (cap > 0) ? (void **)calloc(cap, sizeof(void *)) : NULL;
        typedef int32_t (*fn_t)(void *, uint32_t, void **, uint32_t *);
        fn_t fn = NULL;
        OCL_LOAD_FN(fn, name);
        uint32_t actual = 0;
        if (cap > 0 && ks == NULL) {
            st = OCL_OUT_OF_HOST_MEMORY;
        } else {
            st = (fn != NULL) ? fn(u64_ptr(a[0]), cap, ks, &actual) : OCL_INVALID_OPERATION;
            if (st == OCL_SUCCESS) {
                if (ks != NULL) {
                    uint32_t cp = actual < cap ? actual : cap;
                    if (cp > 0) {
                        memcpy(u64_ptr(a[2]), ks, (size_t)cp * sizeof(void *));
                    }
                }
                wr_u32_opt(a[3], actual);
            }
        }
        free(ks);
        rax = (uint64_t)(uint32_t)st;
    } else if (strcmp(name, "clCreateSubDevices") == 0) {
        int perr = 0;
        intptr_t *props = ocl_read_z_props(a[1], 64u, &perr);
        uint32_t n = (uint32_t)a[2];
        if (perr != 0 || props == NULL) {
            st = (perr != 0) ? perr : OCL_INVALID_VALUE;
        } else {
            uint32_t cap = (a[3] != 0) ? (n > 1024u ? 1024u : n) : 0u;
            void **ds = (cap > 0) ? (void **)calloc(cap, sizeof(void *)) : NULL;
            typedef int32_t (*fn_t)(void *, const intptr_t *, uint32_t, void **, uint32_t *);
            fn_t fn = NULL;
            OCL_LOAD_FN(fn, name);
            uint32_t actual = 0;
            if (cap > 0 && ds == NULL) {
                st = OCL_OUT_OF_HOST_MEMORY;
            } else {
                st = (fn != NULL) ? fn(u64_ptr(a[0]), props, cap, ds, &actual) : OCL_INVALID_OPERATION;
                if (st == OCL_SUCCESS) {
                    if (ds != NULL) {
                        uint32_t cp = actual < cap ? actual : cap;
                        if (cp > 0) {
                            memcpy(u64_ptr(a[3]), ds, (size_t)cp * sizeof(void *));
                        }
                    }
                    wr_u32_opt(a[4], actual);
                }
            }
            free(ds);
        }
        free(props);
        rax = (uint64_t)(uint32_t)st;
    } else if (strcmp(name, "clSetCommandQueueProperty") == 0) {
        typedef int32_t (*fn_t)(void *, uint64_t, uint32_t, uint64_t *);
        fn_t fn = NULL;
        OCL_LOAD_FN(fn, name);
        uint64_t old_p = 0;
        st = (fn != NULL) ? fn(u64_ptr(a[0]), a[1], (uint32_t)a[2], a[3] != 0 ? &old_p : NULL) : OCL_INVALID_OPERATION;
        if (st == OCL_SUCCESS && a[3] != 0) {
            memcpy(u64_ptr(a[3]), &old_p, sizeof(old_p));
        }
        rax = (uint64_t)(uint32_t)st;
    } else if (strcmp(name, "clEnqueueMigrateMemObjects") == 0) {
        int merr = 0, werr = 0;
        void **ms = stage_in_handles(a[2], (uint32_t)a[1], 4096u, &merr);
        void **wl = stage_in_handles(a[5], (uint32_t)a[4], 4096u, &werr);
        if (merr != 0 || werr != 0 || a[1] == 0) {
            st = OCL_INVALID_VALUE;
        } else {
            typedef int32_t (*fn_t)(void *, uint32_t, const void *const *, uint64_t, uint32_t, const void *const *, void **);
            fn_t fn = NULL;
            OCL_LOAD_FN(fn, name);
            void *ev = NULL;
            st = (fn != NULL) ? fn(u64_ptr(a[0]), (uint32_t)a[1], (const void *const *)ms, a[3], (uint32_t)a[4], (const void *const *)wl, a[6] != 0 ? &ev : NULL) : OCL_INVALID_OPERATION;
            if (st == OCL_SUCCESS) {
                wr_ptr_opt(a[6], ev);
            }
        }
        free(wl);
        free(ms);
        rax = (uint64_t)(uint32_t)st;
    } else if (strcmp(name, "clEnqueueReadBufferRect") == 0 ||
               strcmp(name, "clEnqueueWriteBufferRect") == 0) {
        size_t bo[3], ho[3], reg[3];
        int werr = 0;
        void **wl = stage_in_handles(a[12], (uint32_t)a[11], 4096u, &werr);
        if (!stage_in_triple(a[3], bo) || !stage_in_triple(a[4], ho) || !stage_in_triple(a[5], reg) || werr != 0) {
            st = OCL_INVALID_VALUE;
        } else {
            typedef int32_t (*fn_t)(void *, void *, uint32_t, const size_t *, const size_t *, const size_t *, size_t, size_t, size_t, size_t, void *, uint32_t, const void *const *, void **);
            fn_t fn = NULL;
            OCL_LOAD_FN(fn, name);
            void *ev = NULL;
            st = (fn != NULL) ? fn(u64_ptr(a[0]), u64_ptr(a[1]), (uint32_t)a[2], bo, ho, reg, (size_t)a[6], (size_t)a[7], (size_t)a[8], (size_t)a[9], u64_ptr(a[10]), (uint32_t)a[11], (const void *const *)wl, a[13] != 0 ? &ev : NULL) : OCL_INVALID_OPERATION;
            if (st == OCL_SUCCESS) {
                wr_ptr_opt(a[13], ev);
            }
        }
        free(wl);
        rax = (uint64_t)(uint32_t)st;
    } else if (strcmp(name, "clEnqueueCopyBufferRect") == 0) {
        size_t so[3], do_[3], reg[3];
        int werr = 0;
        void **wl = stage_in_handles(a[11], (uint32_t)a[10], 4096u, &werr);
        if (!stage_in_triple(a[3], so) || !stage_in_triple(a[4], do_) || !stage_in_triple(a[5], reg) || werr != 0) {
            st = OCL_INVALID_VALUE;
        } else {
            typedef int32_t (*fn_t)(void *, void *, void *, const size_t *, const size_t *, const size_t *, size_t, size_t, size_t, size_t, uint32_t, const void *const *, void **);
            fn_t fn = NULL;
            OCL_LOAD_FN(fn, name);
            void *ev = NULL;
            st = (fn != NULL) ? fn(u64_ptr(a[0]), u64_ptr(a[1]), u64_ptr(a[2]), so, do_, reg, (size_t)a[6], (size_t)a[7], (size_t)a[8], (size_t)a[9], (uint32_t)a[10], (const void *const *)wl, a[12] != 0 ? &ev : NULL) : OCL_INVALID_OPERATION;
            if (st == OCL_SUCCESS) {
                wr_ptr_opt(a[12], ev);
            }
        }
        free(wl);
        rax = (uint64_t)(uint32_t)st;
    } else if (strcmp(name, "clGetSupportedImageFormats") == 0) {
        uint32_t n = (uint32_t)a[3];
        uint32_t cap = (a[4] != 0) ? (n > 4096u ? 4096u : n) : 0u;
        uint32_t *fmts = (cap > 0) ? (uint32_t *)calloc((size_t)cap * 2u, sizeof(uint32_t)) : NULL;
        typedef int32_t (*fn_t)(void *, uint64_t, uint32_t, uint32_t, void *, uint32_t *);
        fn_t fn = NULL;
        OCL_LOAD_FN(fn, name);
        uint32_t actual = 0;
        st = (cap > 0 && fmts == NULL) ? OCL_OUT_OF_HOST_MEMORY :
             (fn != NULL ? fn(u64_ptr(a[0]), a[1], (uint32_t)a[2], cap, fmts, &actual) : OCL_INVALID_OPERATION);
        if (st == OCL_SUCCESS) {
            if (fmts != NULL) {
                uint32_t cp = actual < cap ? actual : cap;
                if (cp > 0) {
                    memcpy(u64_ptr(a[4]), fmts, (size_t)cp * 8u);
                }
            }
            wr_u32_opt(a[5], actual);
        }
        free(fmts);
        rax = (uint64_t)(uint32_t)st;
    } else if (strcmp(name, "clCreateImage") == 0) {
        void *img = NULL;
        if (a[0] == 0) {
            st = OCL_INVALID_CONTEXT;
        } else if (a[2] == 0) {
            st = OCL_INVALID_IMAGE_FORMAT_DESCRIPTOR;
        } else if (a[3] == 0) {
            st = OCL_INVALID_IMAGE_DESCRIPTOR;
        } else {
            uint32_t fmt[2];
            alignas(8) uint8_t desc[72];
            memcpy(fmt, u64_cptr(a[2]), sizeof(fmt));
            memcpy(desc, u64_cptr(a[3]), sizeof(desc));
            typedef void *(*fn_t)(void *, uint64_t, const void *, const void *, void *, int32_t *);
            fn_t fn = NULL;
            OCL_LOAD_FN(fn, name);
            img = (fn != NULL) ? fn(u64_ptr(a[0]), a[1], fmt, desc, u64_ptr(a[4]), &st) : (st = OCL_INVALID_OPERATION, NULL);
        }
        wr_i32_opt(a[5], st);
        rax = (uint64_t)(uintptr_t)img;
    } else if (strcmp(name, "clCreateImage2D") == 0 || strcmp(name, "clCreateImage3D") == 0) {
        int is3 = (name[13] == '3');
        uint64_t err_va = is3 ? a[9] : a[7];
        void *img = NULL;
        if (a[0] == 0) {
            st = OCL_INVALID_CONTEXT;
        } else if (a[2] == 0) {
            st = OCL_INVALID_IMAGE_FORMAT_DESCRIPTOR;
        } else {
            uint32_t fmt[2];
            memcpy(fmt, u64_cptr(a[2]), sizeof(fmt));
            if (is3) {
                typedef void *(*fn_t)(void *, uint64_t, const void *, size_t, size_t, size_t, size_t, size_t, void *, int32_t *);
                fn_t fn = NULL;
                OCL_LOAD_FN(fn, name);
                img = (fn != NULL) ? fn(u64_ptr(a[0]), a[1], fmt, (size_t)a[3], (size_t)a[4], (size_t)a[5], (size_t)a[6], (size_t)a[7], u64_ptr(a[8]), &st) : (st = OCL_INVALID_OPERATION, NULL);
            } else {
                typedef void *(*fn_t)(void *, uint64_t, const void *, size_t, size_t, size_t, void *, int32_t *);
                fn_t fn = NULL;
                OCL_LOAD_FN(fn, name);
                img = (fn != NULL) ? fn(u64_ptr(a[0]), a[1], fmt, (size_t)a[3], (size_t)a[4], (size_t)a[5], u64_ptr(a[6]), &st) : (st = OCL_INVALID_OPERATION, NULL);
            }
        }
        wr_i32_opt(err_va, st);
        rax = (uint64_t)(uintptr_t)img;
    } else if (strcmp(name, "clCreateSampler") == 0) {
        typedef void *(*fn_t)(void *, uint32_t, uint32_t, uint32_t, int32_t *);
        fn_t fn = NULL;
        OCL_LOAD_FN(fn, name);
        void *sp = (fn != NULL) ? fn(u64_ptr(a[0]), (uint32_t)a[1], (uint32_t)a[2], (uint32_t)a[3], &st) : (st = OCL_INVALID_OPERATION, NULL);
        wr_i32_opt(a[4], st);
        rax = (uint64_t)(uintptr_t)sp;
    } else if (strcmp(name, "clEnqueueReadImage") == 0 || strcmp(name, "clEnqueueWriteImage") == 0) {
        size_t org[3], reg[3];
        int werr = 0;
        void **wl = stage_in_handles(a[9], (uint32_t)a[8], 4096u, &werr);
        if (!stage_in_triple(a[3], org) || !stage_in_triple(a[4], reg) || werr != 0) {
            st = OCL_INVALID_VALUE;
        } else {
            typedef int32_t (*fn_t)(void *, void *, uint32_t, const size_t *, const size_t *, size_t, size_t, void *, uint32_t, const void *const *, void **);
            fn_t fn = NULL;
            OCL_LOAD_FN(fn, name);
            void *ev = NULL;
            st = (fn != NULL) ? fn(u64_ptr(a[0]), u64_ptr(a[1]), (uint32_t)a[2], org, reg, (size_t)a[5], (size_t)a[6], u64_ptr(a[7]), (uint32_t)a[8], (const void *const *)wl, a[10] != 0 ? &ev : NULL) : OCL_INVALID_OPERATION;
            if (st == OCL_SUCCESS) {
                wr_ptr_opt(a[10], ev);
            }
        }
        free(wl);
        rax = (uint64_t)(uint32_t)st;
    } else if (strcmp(name, "clEnqueueFillImage") == 0) {
        size_t org[3], reg[3];
        alignas(16) uint8_t col[16];
        int werr = 0;
        void **wl = stage_in_handles(a[6], (uint32_t)a[5], 4096u, &werr);
        if (a[2] == 0 || !stage_in_triple(a[3], org) || !stage_in_triple(a[4], reg) || werr != 0) {
            st = OCL_INVALID_VALUE;
        } else {
            memcpy(col, u64_cptr(a[2]), sizeof(col));
            typedef int32_t (*fn_t)(void *, void *, const void *, const size_t *, const size_t *, uint32_t, const void *const *, void **);
            fn_t fn = NULL;
            OCL_LOAD_FN(fn, name);
            void *ev = NULL;
            st = (fn != NULL) ? fn(u64_ptr(a[0]), u64_ptr(a[1]), col, org, reg, (uint32_t)a[5], (const void *const *)wl, a[7] != 0 ? &ev : NULL) : OCL_INVALID_OPERATION;
            if (st == OCL_SUCCESS) {
                wr_ptr_opt(a[7], ev);
            }
        }
        free(wl);
        rax = (uint64_t)(uint32_t)st;
    } else if (strcmp(name, "clEnqueueCopyImage") == 0) {
        size_t so[3], do_[3], reg[3];
        int werr = 0;
        void **wl = stage_in_handles(a[7], (uint32_t)a[6], 4096u, &werr);
        if (!stage_in_triple(a[3], so) || !stage_in_triple(a[4], do_) || !stage_in_triple(a[5], reg) || werr != 0) {
            st = OCL_INVALID_VALUE;
        } else {
            typedef int32_t (*fn_t)(void *, void *, void *, const size_t *, const size_t *, const size_t *, uint32_t, const void *const *, void **);
            fn_t fn = NULL;
            OCL_LOAD_FN(fn, name);
            void *ev = NULL;
            st = (fn != NULL) ? fn(u64_ptr(a[0]), u64_ptr(a[1]), u64_ptr(a[2]), so, do_, reg, (uint32_t)a[6], (const void *const *)wl, a[8] != 0 ? &ev : NULL) : OCL_INVALID_OPERATION;
            if (st == OCL_SUCCESS) {
                wr_ptr_opt(a[8], ev);
            }
        }
        free(wl);
        rax = (uint64_t)(uint32_t)st;
    } else if (strcmp(name, "clEnqueueCopyImageToBuffer") == 0 ||
               strcmp(name, "clEnqueueCopyBufferToImage") == 0) {
        int i2b = (name[13] == 'I');
        size_t t0[3], t1[3];
        int werr = 0;
        void **wl = stage_in_handles(a[7], (uint32_t)a[6], 4096u, &werr);
        if (!stage_in_triple(i2b ? a[3] : a[4], t0) || !stage_in_triple(i2b ? a[4] : a[5], t1) || werr != 0) {
            st = OCL_INVALID_VALUE;
        } else {
            void *ev = NULL;
            if (i2b) {
                typedef int32_t (*fn_t)(void *, void *, void *, const size_t *, const size_t *, size_t, uint32_t, const void *const *, void **);
                fn_t fn = NULL;
                OCL_LOAD_FN(fn, name);
                st = (fn != NULL) ? fn(u64_ptr(a[0]), u64_ptr(a[1]), u64_ptr(a[2]), t0, t1, (size_t)a[5], (uint32_t)a[6], (const void *const *)wl, a[8] != 0 ? &ev : NULL) : OCL_INVALID_OPERATION;
            } else {
                typedef int32_t (*fn_t)(void *, void *, void *, size_t, const size_t *, const size_t *, uint32_t, const void *const *, void **);
                fn_t fn = NULL;
                OCL_LOAD_FN(fn, name);
                st = (fn != NULL) ? fn(u64_ptr(a[0]), u64_ptr(a[1]), u64_ptr(a[2]), (size_t)a[3], t0, t1, (uint32_t)a[6], (const void *const *)wl, a[8] != 0 ? &ev : NULL) : OCL_INVALID_OPERATION;
            }
            if (st == OCL_SUCCESS) {
                wr_ptr_opt(a[8], ev);
            }
        }
        free(wl);
        rax = (uint64_t)(uint32_t)st;
    } else if (strcmp(name, "clEnqueueMapImage") == 0) {
        size_t org[3], reg[3];
        void *mapped = NULL;
        int werr = 0;
        void **wl = stage_in_handles(a[9], (uint32_t)a[8], 4096u, &werr);
        if (!stage_in_triple(a[4], org) || !stage_in_triple(a[5], reg) || a[6] == 0 || werr != 0) {
            st = OCL_INVALID_VALUE;
        } else {
            typedef void *(*fn_t)(void *, void *, uint32_t, uint64_t, const size_t *, const size_t *, size_t *, size_t *, uint32_t, const void *const *, void **, int32_t *);
            fn_t fn = NULL;
            OCL_LOAD_FN(fn, name);
            size_t row_p = 0, slice_p = 0;
            void *ev = NULL;
            st = OCL_INVALID_OPERATION;
            if (fn != NULL) {
                mapped = fn(u64_ptr(a[0]), u64_ptr(a[1]), (uint32_t)a[2], a[3], org, reg, &row_p, a[7] != 0 ? &slice_p : NULL, (uint32_t)a[8], (const void *const *)wl, a[10] != 0 ? &ev : NULL, &st);
            }
            if (st == OCL_SUCCESS) {
                wr_size_opt(a[6], row_p);
                wr_size_opt(a[7], slice_p);
                wr_ptr_opt(a[10], ev);
            }
        }
        free(wl);
        wr_i32_opt(a[11], st);
        rax = (uint64_t)(uintptr_t)mapped;
    } else if (strcmp(name, "clCreateFromGLBuffer") == 0 ||
               strcmp(name, "clCreateFromGLRenderbuffer") == 0 ||
               strcmp(name, "clCreateFromGLTexture") == 0 ||
               strcmp(name, "clCreateFromGLTexture2D") == 0 ||
               strcmp(name, "clCreateFromGLTexture3D") == 0) {
        int is_tex = (name[14] == 'T');
        st = (a[0] == 0) ? OCL_INVALID_CONTEXT : OCL_INVALID_GL_OBJECT;
        wr_i32_opt(is_tex ? a[5] : a[3], st);
        rax = 0;
    } else if (strcmp(name, "clGetGLObjectInfo") == 0 || strcmp(name, "clGetGLTextureInfo") == 0) {
        st = (a[0] == 0) ? OCL_INVALID_MEM_OBJECT : OCL_INVALID_GL_OBJECT;
        rax = (uint64_t)(uint32_t)st;
    } else if (strcmp(name, "clEnqueueAcquireGLObjects") == 0 ||
               strcmp(name, "clEnqueueReleaseGLObjects") == 0) {
        st = (a[0] == 0) ? OCL_INVALID_COMMAND_QUEUE : OCL_INVALID_GL_OBJECT;
        rax = (uint64_t)(uint32_t)st;
    } else {
        return 0;
    }

    rep_u64[0] = rax;
    rep_u64[5] = (uint64_t)(uint32_t)st;
    return 1;
}

#endif // defined(__APPLE__) && !TARGET_OS_IPHONE

int32_t aspf_runner_opencl_dispatch(
    uint32_t subop,
    uint64_t a0,
    uint64_t a1,
    uint64_t a2,
    uint64_t a3,
    uint64_t a4,
    uint64_t a5,
    uint64_t a6,
    uint64_t a7,
    const uint8_t *in_buf,
    uint32_t in_len,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint64_t *rep_u64
) {
    (void)out_buf;
    (void)out_cap;
    if (rep_u64 == NULL) {
        return ASPF_OPENCL_INVALID_ARG;
    }
    for (int i = 0; i < 6; i++) {
        rep_u64[i] = 0u;
    }

#if defined(__APPLE__) && !TARGET_OS_IPHONE
    pthread_once(&g_ocl_once, ocl_init_once);
    if (subop == 0u) {
        if (!g_ocl_available) {
            return ASPF_OPENCL_UNAVAILABLE;
        }
        rep_u64[0] = 1u;
        return ASPF_OPENCL_OK;
    }
    if (subop == 1u) {
        if (!g_ocl_available) {
            return ASPF_OPENCL_UNAVAILABLE;
        }
        rep_u64[0] = ocl_has_apple_destructor(a0) ? 1u : 0u;
        return ASPF_OPENCL_OK;
    }
    if (subop == 2u) {
        if (!g_ocl_available) {
            return ASPF_OPENCL_UNAVAILABLE;
        }
        if (in_buf == NULL || in_len < 49u || in_len > 48u + 64u) {
            return ASPF_OPENCL_INVALID_ARG;
        }
        uint64_t args[14];
        args[0] = a0;
        args[1] = a1;
        args[2] = a2;
        args[3] = a3;
        args[4] = a4;
        args[5] = a5;
        args[6] = a6;
        args[7] = a7;
        for (size_t i = 0; i < 6u; i++) {
            uint64_t v = 0;
            memcpy(&v, in_buf + i * 8u, sizeof(v));
            args[8u + i] = v;
        }
        uint32_t nlen = in_len - 48u;
        char name[65];
        memcpy(name, in_buf + 48u, nlen);
        name[nlen] = '\0';
        for (uint32_t i = 0; i < nlen; i++) {
            if (name[i] == '\0') {
                return ASPF_OPENCL_INVALID_ARG;
            }
        }
        if (ocl_dispatch_core_and_enqueue(name, args, rep_u64) ||
            ocl_dispatch_extended(name, args, rep_u64)) {
            return ASPF_OPENCL_OK;
        }
        return ASPF_OPENCL_NOT_FOUND;
    }
    return ASPF_OPENCL_NOT_SUPPORTED;
#else
    (void)subop;
    (void)a0;
    (void)a1;
    (void)a2;
    (void)a3;
    (void)a4;
    (void)a5;
    (void)a6;
    (void)a7;
    (void)in_buf;
    (void)in_len;
    return ASPF_OPENCL_UNAVAILABLE;
#endif
}
