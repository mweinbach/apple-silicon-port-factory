// SPDX-License-Identifier: MIT OR Apache-2.0
// Clean-room, strictly opt-in, macOS-only IOKit WinUSB Tier-1 descriptor
// snapshot bridge for `WAVE_OP_SETUPAPI_DEV_OP` (`0x1503` subops `40..=43, 49`).
//
// Invariants:
//   - Active ONLY when host `PORT_WINUSB` is `"1"`, `"true"`, `"yes"`, or `"on"`
//     (case-insensitive). Otherwise every dispatch call returns
//     `ASPF_WINUSB_UNAVAILABLE` (`-38`) immediately with zero IOKit calls.
//   - Bounded 64-slot generational handle slab protected by `pthread_mutex_t`,
//     tagged with `owner_scope`. Never opens devices exclusively and never
//     seizes kernel-claimed interfaces.
//   - All IOKit/CoreFoundation objects are released outside the slab mutex;
//     descriptor TLVs are strictly bounds-checked.
//   - On iOS (`TARGET_OS_IPHONE`) and non-Apple hosts, compiles to fail-closed
//     stubs with zero IOKit, CoreFoundation, or ExternalAccessory references.
#include "winusb_iokit.h"

#include <stddef.h>
#include <stdint.h>
#include <string.h>

#if defined(__APPLE__)
#include <TargetConditionals.h>
#endif

#if defined(__APPLE__) && !(defined(TARGET_OS_IPHONE) && TARGET_OS_IPHONE)

#include <CoreFoundation/CoreFoundation.h>
#include <IOKit/IOCFPlugIn.h>
#include <IOKit/IOKitLib.h>
#include <IOKit/IOReturn.h>
#include <IOKit/usb/IOUSBLib.h>
#include <pthread.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>

// ---------------------------------------------------------------------------
// Constants and Win32 error codes
// ---------------------------------------------------------------------------

#define WUSB_ERR_SUCCESS UINT32_C(0)
#define WUSB_ERR_FILE_NOT_FOUND UINT32_C(2)
#define WUSB_ERR_ACCESS_DENIED UINT32_C(5)
#define WUSB_ERR_INVALID_HANDLE UINT32_C(6)
#define WUSB_ERR_NOT_ENOUGH_MEMORY UINT32_C(8)
#define WUSB_ERR_GEN_FAILURE UINT32_C(31)
#define WUSB_ERR_NOT_SUPPORTED UINT32_C(50)
#define WUSB_ERR_INVALID_PARAMETER UINT32_C(87)
#define WUSB_ERR_DEVICE_NOT_CONNECTED UINT32_C(1167)

#define WUSB_MAX_ALTS 64u
#define WUSB_MAX_PIPES_PER_ALT 32u
#define WUSB_MAX_STR_CHARS 126u
#define WUSB_MAX_STR_DESC_BYTES (2u + WUSB_MAX_STR_CHARS * 2u)
#define WUSB_ENUM_PATH_CAP 96u
#define WUSB_HUB_CLASS UINT8_C(0x09)
#define WUSB_DESC_TYPE_DEVICE UINT8_C(0x01)
#define WUSB_DESC_TYPE_CONFIG UINT8_C(0x02)
#define WUSB_DESC_TYPE_STRING UINT8_C(0x03)
#define WUSB_DESC_TYPE_INTERFACE UINT8_C(0x04)
#define WUSB_DESC_TYPE_ENDPOINT UINT8_C(0x05)

// Standard GUID_DEVINTERFACE_WINUSB (used when formatting enumerated paths).
static const char k_winusb_iface_guid[] = "{dee824ef-729b-4a0e-9c14-b7117d33a817}";

// ---------------------------------------------------------------------------
// Small ASCII, endian, and two-pass bounded writer helpers
// ---------------------------------------------------------------------------

static inline uint8_t wusb_ascii_lo(uint8_t c) {
    return (c >= (uint8_t)'A' && c <= (uint8_t)'Z') ? (uint8_t)(c + 32u) : c;
}

static bool wusb_streq_ci(const char *a, const char *b) {
    if (a == NULL || b == NULL) {
        return false;
    }
    while (*a != '\0' && *b != '\0') {
        if (wusb_ascii_lo((uint8_t)*a) != wusb_ascii_lo((uint8_t)*b)) {
            return false;
        }
        ++a;
        ++b;
    }
    return *a == '\0' && *b == '\0';
}

static bool wusb_memeq_ci(const uint8_t *buf, size_t len, const char *lit) {
    size_t lit_len = strlen(lit);
    if (len < lit_len) {
        return false;
    }
    for (size_t i = 0u; i < lit_len; ++i) {
        if (wusb_ascii_lo(buf[i]) != wusb_ascii_lo((uint8_t)lit[i])) {
            return false;
        }
    }
    return true;
}

static int32_t wusb_hex_val(uint8_t c) {
    if (c >= (uint8_t)'0' && c <= (uint8_t)'9') {
        return (int32_t)(c - (uint8_t)'0');
    }
    uint8_t lo = wusb_ascii_lo(c);
    if (lo >= (uint8_t)'a' && lo <= (uint8_t)'f') {
        return (int32_t)(10u + (unsigned)(lo - (uint8_t)'a'));
    }
    return -1;
}

static bool wusb_parse_hex_exact(const uint8_t *buf, size_t digits, uint32_t *out) {
    if (digits == 0u || digits > 8u) {
        return false;
    }
    uint32_t acc = 0u;
    for (size_t i = 0u; i < digits; ++i) {
        int32_t d = wusb_hex_val(buf[i]);
        if (d < 0) {
            return false;
        }
        acc = (acc << 4u) | (uint32_t)d;
    }
    *out = acc;
    return true;
}

static bool wusb_env_enabled(void) {
    const char *v = getenv("PORT_WINUSB");
    if (v == NULL || v[0] == '\0') {
        return false;
    }
    return wusb_streq_ci(v, "1") || wusb_streq_ci(v, "true") ||
           wusb_streq_ci(v, "yes") || wusb_streq_ci(v, "on");
}

static inline uint16_t wusb_rd_u16_le(const uint8_t *p) {
    return (uint16_t)((uint16_t)p[0] | ((uint16_t)p[1] << 8u));
}

typedef struct {
    uint8_t *dst;
    size_t cap;
    size_t pos;
    bool overflow;
} WusbWriter;

static void wusb_wr_bytes(WusbWriter *w, const uint8_t *src, size_t n) {
    if (w->overflow) {
        return;
    }
    if (n > SIZE_MAX - w->pos) {
        w->overflow = true;
        return;
    }
    if (w->dst != NULL && n > 0u) {
        if (w->pos > w->cap || n > w->cap - w->pos) {
            w->overflow = true;
            return;
        }
        memcpy(w->dst + w->pos, src, n);
    }
    w->pos += n;
}

static void wusb_wr_u8(WusbWriter *w, uint8_t v) {
    wusb_wr_bytes(w, &v, 1u);
}

static void wusb_wr_u16_le(WusbWriter *w, uint16_t v) {
    uint8_t b[2] = {
        (uint8_t)(v & UINT16_C(0xFF)),
        (uint8_t)((v >> 8u) & UINT16_C(0xFF)),
    };
    wusb_wr_bytes(w, b, sizeof(b));
}

static void wusb_wr_u32_le(WusbWriter *w, uint32_t v) {
    uint8_t b[4] = {
        (uint8_t)(v & UINT32_C(0xFF)),
        (uint8_t)((v >> 8u) & UINT32_C(0xFF)),
        (uint8_t)((v >> 16u) & UINT32_C(0xFF)),
        (uint8_t)((v >> 24u) & UINT32_C(0xFF)),
    };
    wusb_wr_bytes(w, b, sizeof(b));
}

// ---------------------------------------------------------------------------
// Bounded 64-slot generational handle slab
// ---------------------------------------------------------------------------

typedef struct {
    bool active;
    uint32_t gen;
    uint64_t owner_scope;
    io_service_t service;
    bool has_mi;
    uint8_t mi;
} WusbHandleSlot;

static pthread_mutex_t g_usb_mu = PTHREAD_MUTEX_INITIALIZER;
static WusbHandleSlot g_usb_slots[ASPF_WINUSB_MAX_HANDLES];

static inline uint32_t wusb_next_gen(uint32_t g) {
    uint32_t n = (g + 1u) & UINT32_C(0x00FFFFFF);
    return (n == 0u) ? 1u : n;
}

static bool wusb_decode_id(uint64_t raw_id, uint32_t *out_idx, uint32_t *out_gen) {
    if (raw_id == 0u || raw_id > UINT32_MAX) {
        return false;
    }
    uint32_t id = (uint32_t)raw_id;
    uint32_t idx = id & UINT32_C(0xFF);
    uint32_t gen = id >> 8u;
    if (idx >= ASPF_WINUSB_MAX_HANDLES || gen == 0u) {
        return false;
    }
    *out_idx = idx;
    *out_gen = gen;
    return true;
}

static uint32_t wusb_cleanup_scope_locked_free(uint64_t owner_scope) {
    if (owner_scope == 0u) {
        return 0u;
    }
    io_service_t dead[ASPF_WINUSB_MAX_HANDLES];
    uint32_t count = 0u;
    pthread_mutex_lock(&g_usb_mu);
    for (uint32_t i = 0u; i < ASPF_WINUSB_MAX_HANDLES; ++i) {
        WusbHandleSlot *s = &g_usb_slots[i];
        if (s->active && s->owner_scope == owner_scope) {
            dead[count++] = s->service;
            s->service = IO_OBJECT_NULL;
            s->active = false;
            s->owner_scope = 0u;
            s->has_mi = false;
            s->mi = 0u;
            s->gen = wusb_next_gen(s->gen);
        }
    }
    pthread_mutex_unlock(&g_usb_mu);
    for (uint32_t i = 0u; i < count; ++i) {
        if (dead[i] != IO_OBJECT_NULL) {
            IOObjectRelease(dead[i]);
        }
    }
    return count;
}

// ---------------------------------------------------------------------------
// Path parser: `\\?\usb#vid_XXXX&pid_YYYY[&mi_ZZ][#<loc_hex>[#{guid}]]`
// ---------------------------------------------------------------------------

typedef struct {
    uint16_t vid;
    uint16_t pid;
    bool has_mi;
    uint8_t mi;
    bool has_loc;
    uint32_t loc;
} WusbParsedPath;

// Validate `{xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx}` (38 bytes, case-insensitive).
// Accepts `GUID_DEVINTERFACE_WINUSB`, `GUID_DEVINTERFACE_USB_DEVICE`, and any
// syntactically valid custom WinUSB device interface GUID.
static bool wusb_is_valid_braced_guid(const uint8_t *buf, size_t len) {
    if (len != 38u || buf[0] != (uint8_t)'{' || buf[37] != (uint8_t)'}') {
        return false;
    }
    for (size_t i = 1u; i < 37u; ++i) {
        if (i == 9u || i == 14u || i == 19u || i == 24u) {
            if (buf[i] != (uint8_t)'-') {
                return false;
            }
        } else if (wusb_hex_val(buf[i]) < 0) {
            return false;
        }
    }
    return true;
}

static bool wusb_parse_path(const uint8_t *buf, size_t len, WusbParsedPath *out) {
    memset(out, 0, sizeof(*out));
    if (buf == NULL || len == 0u || len > ASPF_WINUSB_MAX_PATH_BYTES) {
        return false;
    }
    for (size_t i = 0u; i < len; ++i) {
        if (buf[i] == 0u) {
            return false;
        }
    }
    if (!wusb_memeq_ci(buf, len, "\\\\?\\usb#") && !wusb_memeq_ci(buf, len, "\\\\.\\usb#")) {
        return false;
    }
    size_t pos = 8u;

    // `vid_XXXX&pid_YYYY`
    if (len - pos < 17u) {
        return false;
    }
    if (!wusb_memeq_ci(buf + pos, len - pos, "vid_")) {
        return false;
    }
    pos += 4u;
    uint32_t vid = 0u;
    if (!wusb_parse_hex_exact(buf + pos, 4u, &vid)) {
        return false;
    }
    pos += 4u;
    if (!wusb_memeq_ci(buf + pos, len - pos, "&pid_")) {
        return false;
    }
    pos += 5u;
    uint32_t pid = 0u;
    if (!wusb_parse_hex_exact(buf + pos, 4u, &pid)) {
        return false;
    }
    pos += 4u;
    out->vid = (uint16_t)vid;
    out->pid = (uint16_t)pid;

    // Optional `&mi_ZZ`
    if (pos < len && buf[pos] == (uint8_t)'&') {
        if (len - pos < 6u || !wusb_memeq_ci(buf + pos, len - pos, "&mi_")) {
            return false;
        }
        pos += 4u;
        uint32_t mi = 0u;
        if (!wusb_parse_hex_exact(buf + pos, 2u, &mi)) {
            return false;
        }
        pos += 2u;
        out->has_mi = true;
        out->mi = (uint8_t)mi;
    }

    if (pos == len) {
        return true;
    }
    if (buf[pos] != (uint8_t)'#') {
        return false;
    }
    pos += 1u;

    // Optional `#<loc_hex>` (1..8 hex digits)
    size_t loc_start = pos;
    while (pos < len && buf[pos] != (uint8_t)'#') {
        pos += 1u;
    }
    size_t loc_len = pos - loc_start;
    if (loc_len == 0u || loc_len > 8u) {
        return false;
    }
    uint32_t loc = 0u;
    if (!wusb_parse_hex_exact(buf + loc_start, loc_len, &loc)) {
        return false;
    }
    out->has_loc = true;
    out->loc = loc;

    if (pos == len) {
        return true;
    }
    // Optional `#{<guid>}` (must be the final segment)
    pos += 1u;
    return wusb_is_valid_braced_guid(buf + pos, len - pos);
}

// ---------------------------------------------------------------------------
// CoreFoundation / IOKit property and descriptor helpers
// ---------------------------------------------------------------------------

static bool wusb_cf_get_u64(CFDictionaryRef dict, CFStringRef key, uint64_t *out) {
    if (dict == NULL || key == NULL) {
        return false;
    }
    const void *val = CFDictionaryGetValue(dict, key);
    if (val == NULL || CFGetTypeID(val) != CFNumberGetTypeID()) {
        return false;
    }
    int64_t num = 0;
    if (!CFNumberGetValue((CFNumberRef)val, kCFNumberSInt64Type, &num)) {
        return false;
    }
    *out = (uint64_t)num;
    return true;
}

static bool wusb_cf_get_u8(CFDictionaryRef dict, CFStringRef key, uint8_t *out) {
    uint64_t v = 0u;
    if (!wusb_cf_get_u64(dict, key, &v)) {
        return false;
    }
    *out = (uint8_t)(v & UINT64_C(0xFF));
    return true;
}

static bool wusb_cf_get_u16(CFDictionaryRef dict, CFStringRef key, uint16_t *out) {
    uint64_t v = 0u;
    if (!wusb_cf_get_u64(dict, key, &v)) {
        return false;
    }
    *out = (uint16_t)(v & UINT64_C(0xFFFF));
    return true;
}

static bool wusb_cf_get_u32(CFDictionaryRef dict, CFStringRef key, uint32_t *out) {
    uint64_t v = 0u;
    if (!wusb_cf_get_u64(dict, key, &v)) {
        return false;
    }
    *out = (uint32_t)(v & UINT64_C(0xFFFFFFFF));
    return true;
}

// Encode a CFString property as a USB string descriptor (type `0x03`, UTF-16LE).
// Returns total descriptor length in bytes (`0` if absent, non-string, or empty).
static size_t wusb_cf_encode_str_desc(
    CFDictionaryRef dict,
    CFStringRef key,
    uint8_t out_buf[WUSB_MAX_STR_DESC_BYTES]
) {
    if (dict == NULL || key == NULL) {
        return 0u;
    }
    const void *val = CFDictionaryGetValue(dict, key);
    if (val == NULL || CFGetTypeID(val) != CFStringGetTypeID()) {
        return 0u;
    }
    CFStringRef s = (CFStringRef)val;
    CFIndex n = CFStringGetLength(s);
    if (n <= 0) {
        return 0u;
    }
    if ((size_t)n > WUSB_MAX_STR_CHARS) {
        n = (CFIndex)WUSB_MAX_STR_CHARS;
    }
    UniChar chars[WUSB_MAX_STR_CHARS];
    CFStringGetCharacters(s, CFRangeMake(0, n), chars);
    size_t total = 2u + (size_t)n * 2u;
    out_buf[0] = (uint8_t)total;
    out_buf[1] = WUSB_DESC_TYPE_STRING;
    for (CFIndex i = 0; i < n; ++i) {
        uint16_t cu = (uint16_t)chars[i];
        out_buf[2u + (size_t)i * 2u] = (uint8_t)(cu & UINT16_C(0xFF));
        out_buf[2u + (size_t)i * 2u + 1u] = (uint8_t)((cu >> 8u) & UINT16_C(0xFF));
    }
    return total;
}

static uint32_t wusb_err_from_ioreturn(IOReturn kr) {
    if (kr == kIOReturnNoDevice || kr == kIOReturnNotResponding) {
        return WUSB_ERR_DEVICE_NOT_CONNECTED;
    }
    if (kr == kIOReturnNotPrivileged || kr == kIOReturnExclusiveAccess) {
        return WUSB_ERR_ACCESS_DENIED;
    }
    if (kr == kIOReturnNoMemory) {
        return WUSB_ERR_NOT_ENOUGH_MEMORY;
    }
    if (kr == kIOReturnUnsupported) {
        return WUSB_ERR_NOT_SUPPORTED;
    }
    return WUSB_ERR_GEN_FAILURE;
}

static uint8_t wusb_map_speed(uint8_t darwin_speed) {
    if (darwin_speed == kUSBDeviceSpeedLow) {
        return 1u;
    }
    if (darwin_speed == kUSBDeviceSpeedFull) {
        return 2u;
    }
    return 3u;
}

// ---------------------------------------------------------------------------
// Subop 40: `USB_ENUM`
// ---------------------------------------------------------------------------

typedef struct {
    uint16_t vid;
    uint16_t pid;
    uint16_t rev;
    uint32_t loc;
    uint8_t cls;
    uint8_t sub;
    uint8_t proto;
    uint16_t path_len;
    char path[WUSB_ENUM_PATH_CAP];
} WusbEnumItem;

static int32_t wusb_op_enum(uint8_t *out_buf, uint32_t out_cap, uint64_t *rep_u64) {
    CFMutableDictionaryRef matching = IOServiceMatching(kIOUSBDeviceClassName);
    if (matching == NULL) {
        rep_u64[5] = WUSB_ERR_NOT_ENOUGH_MEMORY;
        return ASPF_WINUSB_OK;
    }
    io_iterator_t iter = IO_OBJECT_NULL;
    kern_return_t kr = IOServiceGetMatchingServices(kIOMainPortDefault, matching, &iter);
    // `IOServiceGetMatchingServices` always consumes `matching`.
    if (kr != KERN_SUCCESS && kr != kIOReturnNotFound) {
        rep_u64[5] = wusb_err_from_ioreturn(kr);
        return ASPF_WINUSB_OK;
    }

    WusbEnumItem items[ASPF_WINUSB_MAX_HANDLES];
    uint32_t count = 0u;
    if (kr == KERN_SUCCESS && iter != IO_OBJECT_NULL) {
        io_service_t svc = IO_OBJECT_NULL;
        while ((svc = IOIteratorNext(iter)) != IO_OBJECT_NULL) {
            if (count >= ASPF_WINUSB_MAX_HANDLES) {
                IOObjectRelease(svc);
                break;
            }
            CFMutableDictionaryRef props = NULL;
            kern_return_t pkr =
                IORegistryEntryCreateCFProperties(svc, &props, kCFAllocatorDefault, 0u);
            IOObjectRelease(svc);
            if (pkr != KERN_SUCCESS || props == NULL) {
                if (props != NULL) {
                    CFRelease(props);
                }
                continue;
            }
            uint16_t vid = 0u;
            uint16_t pid = 0u;
            uint16_t rev = 0u;
            uint32_t loc = 0u;
            uint8_t cls = 0u;
            uint8_t sub = 0u;
            uint8_t proto = 0u;
            bool has_vid = wusb_cf_get_u16(props, CFSTR("idVendor"), &vid);
            bool has_pid = wusb_cf_get_u16(props, CFSTR("idProduct"), &pid);
            (void)wusb_cf_get_u16(props, CFSTR("bcdDevice"), &rev);
            (void)wusb_cf_get_u32(props, CFSTR("locationID"), &loc);
            (void)wusb_cf_get_u8(props, CFSTR("bDeviceClass"), &cls);
            (void)wusb_cf_get_u8(props, CFSTR("bDeviceSubClass"), &sub);
            (void)wusb_cf_get_u8(props, CFSTR("bDeviceProtocol"), &proto);
            CFRelease(props);

            if (!has_vid || !has_pid || cls == WUSB_HUB_CLASS) {
                continue;
            }
            WusbEnumItem *it = &items[count];
            int plen = snprintf(
                it->path,
                sizeof(it->path),
                "\\\\?\\usb#vid_%04x&pid_%04x#%08x#%s",
                (unsigned)vid,
                (unsigned)pid,
                (unsigned)loc,
                k_winusb_iface_guid
            );
            if (plen <= 0 || (size_t)plen >= sizeof(it->path) || plen > UINT16_MAX) {
                continue;
            }
            it->vid = vid;
            it->pid = pid;
            it->rev = rev;
            it->loc = loc;
            it->cls = cls;
            it->sub = sub;
            it->proto = proto;
            it->path_len = (uint16_t)plen;
            count += 1u;
        }
        IOObjectRelease(iter);
    }

    size_t need = 4u;
    for (uint32_t i = 0u; i < count; ++i) {
        size_t rec = 16u + (size_t)items[i].path_len;
        if (rec > SIZE_MAX - need) {
            rep_u64[5] = WUSB_ERR_NOT_ENOUGH_MEMORY;
            return ASPF_WINUSB_OK;
        }
        need += rec;
    }
    if (need > UINT32_MAX) {
        rep_u64[5] = WUSB_ERR_NOT_ENOUGH_MEMORY;
        return ASPF_WINUSB_OK;
    }

    uint32_t eff_cap = (out_buf != NULL) ? out_cap : 0u;
    rep_u64[0] = (uint64_t)count;
    rep_u64[4] = (uint64_t)need;
    rep_u64[5] = WUSB_ERR_SUCCESS;
    if ((size_t)eff_cap < need) {
        return ASPF_WINUSB_TOO_SMALL;
    }

    WusbWriter w = { out_buf, eff_cap, 0u, false };
    wusb_wr_u32_le(&w, count);
    for (uint32_t i = 0u; i < count; ++i) {
        const WusbEnumItem *it = &items[i];
        wusb_wr_u16_le(&w, it->vid);
        wusb_wr_u16_le(&w, it->pid);
        wusb_wr_u16_le(&w, it->rev);
        wusb_wr_u32_le(&w, it->loc);
        wusb_wr_u8(&w, it->cls);
        wusb_wr_u8(&w, it->sub);
        wusb_wr_u8(&w, it->proto);
        wusb_wr_u8(&w, 0u);
        wusb_wr_u16_le(&w, it->path_len);
        wusb_wr_bytes(&w, (const uint8_t *)it->path, (size_t)it->path_len);
    }
    if (w.overflow) {
        rep_u64[5] = WUSB_ERR_GEN_FAILURE;
        return ASPF_WINUSB_OK;
    }
    return ASPF_WINUSB_OK;
}

// ---------------------------------------------------------------------------
// Subop 41: `USB_OPEN_PATH`
// ---------------------------------------------------------------------------

static int32_t wusb_op_open_path(
    uint64_t owner_scope,
    const uint8_t *in_buf,
    uint32_t in_len,
    uint64_t *rep_u64
) {
    WusbParsedPath parsed;
    if (!wusb_parse_path(in_buf, (size_t)in_len, &parsed)) {
        rep_u64[5] = WUSB_ERR_INVALID_PARAMETER;
        return ASPF_WINUSB_OK;
    }

    CFMutableDictionaryRef matching = IOServiceMatching(kIOUSBDeviceClassName);
    if (matching == NULL) {
        rep_u64[5] = WUSB_ERR_NOT_ENOUGH_MEMORY;
        return ASPF_WINUSB_OK;
    }
    io_iterator_t iter = IO_OBJECT_NULL;
    kern_return_t kr = IOServiceGetMatchingServices(kIOMainPortDefault, matching, &iter);
    if (kr != KERN_SUCCESS) {
        rep_u64[5] = (kr == kIOReturnNotFound) ? WUSB_ERR_FILE_NOT_FOUND
                                               : wusb_err_from_ioreturn(kr);
        return ASPF_WINUSB_OK;
    }

    io_service_t matched = IO_OBJECT_NULL;
    if (iter != IO_OBJECT_NULL) {
        io_service_t svc = IO_OBJECT_NULL;
        while ((svc = IOIteratorNext(iter)) != IO_OBJECT_NULL) {
            if (matched != IO_OBJECT_NULL) {
                IOObjectRelease(svc);
                continue;
            }
            CFMutableDictionaryRef props = NULL;
            kern_return_t pkr =
                IORegistryEntryCreateCFProperties(svc, &props, kCFAllocatorDefault, 0u);
            if (pkr != KERN_SUCCESS || props == NULL) {
                if (props != NULL) {
                    CFRelease(props);
                }
                IOObjectRelease(svc);
                continue;
            }
            uint16_t vid = 0u;
            uint16_t pid = 0u;
            uint32_t loc = 0u;
            uint8_t cls = 0u;
            bool has_vid = wusb_cf_get_u16(props, CFSTR("idVendor"), &vid);
            bool has_pid = wusb_cf_get_u16(props, CFSTR("idProduct"), &pid);
            bool has_loc = wusb_cf_get_u32(props, CFSTR("locationID"), &loc);
            (void)wusb_cf_get_u8(props, CFSTR("bDeviceClass"), &cls);
            CFRelease(props);

            bool ok = has_vid && has_pid && cls != WUSB_HUB_CLASS &&
                      vid == parsed.vid && pid == parsed.pid &&
                      (!parsed.has_loc || (has_loc && loc == parsed.loc));
            if (ok) {
                matched = svc; // Retain iterator's reference for the slab.
            } else {
                IOObjectRelease(svc);
            }
        }
        IOObjectRelease(iter);
    }

    if (matched == IO_OBJECT_NULL) {
        rep_u64[5] = WUSB_ERR_FILE_NOT_FOUND;
        return ASPF_WINUSB_OK;
    }

    uint32_t gen_id = 0u;
    pthread_mutex_lock(&g_usb_mu);
    for (uint32_t i = 0u; i < ASPF_WINUSB_MAX_HANDLES; ++i) {
        WusbHandleSlot *s = &g_usb_slots[i];
        if (!s->active) {
            s->gen = wusb_next_gen(s->gen);
            s->active = true;
            s->owner_scope = owner_scope;
            s->service = matched;
            s->has_mi = parsed.has_mi;
            s->mi = parsed.mi;
            gen_id = (s->gen << 8u) | i;
            break;
        }
    }
    pthread_mutex_unlock(&g_usb_mu);

    if (gen_id == 0u) {
        IOObjectRelease(matched);
        rep_u64[5] = WUSB_ERR_NOT_ENOUGH_MEMORY;
        return ASPF_WINUSB_OK;
    }

    rep_u64[0] = (uint64_t)gen_id;
    rep_u64[5] = WUSB_ERR_SUCCESS;
    return ASPF_WINUSB_OK;
}

// ---------------------------------------------------------------------------
// Subop 42: `USB_CLOSE`
// ---------------------------------------------------------------------------

static int32_t wusb_op_close(uint64_t owner_scope, uint64_t raw_id, uint64_t *rep_u64) {
    uint32_t idx = 0u;
    uint32_t gen = 0u;
    if (!wusb_decode_id(raw_id, &idx, &gen)) {
        rep_u64[0] = 0u;
        rep_u64[5] = WUSB_ERR_INVALID_HANDLE;
        return ASPF_WINUSB_OK;
    }

    io_service_t dead = IO_OBJECT_NULL;
    bool closed = false;
    pthread_mutex_lock(&g_usb_mu);
    WusbHandleSlot *s = &g_usb_slots[idx];
    if (s->active && s->gen == gen && s->owner_scope == owner_scope) {
        dead = s->service;
        s->service = IO_OBJECT_NULL;
        s->active = false;
        s->owner_scope = 0u;
        s->has_mi = false;
        s->mi = 0u;
        s->gen = wusb_next_gen(s->gen);
        closed = true;
    }
    pthread_mutex_unlock(&g_usb_mu);

    if (dead != IO_OBJECT_NULL) {
        IOObjectRelease(dead);
    }
    rep_u64[0] = closed ? 1u : 0u;
    rep_u64[5] = closed ? WUSB_ERR_SUCCESS : WUSB_ERR_INVALID_HANDLE;
    return ASPF_WINUSB_OK;
}

// ---------------------------------------------------------------------------
// Subop 43: `USB_INIT_WINUSB` (non-exclusive descriptor/alt/pipe snapshot)
// ---------------------------------------------------------------------------

static uint8_t wusb_count_matching_alts(
    const uint8_t *cfg,
    size_t cfg_len,
    uint8_t target_if
) {
    if (cfg == NULL || cfg_len < 9u) {
        return 0u;
    }
    size_t off = (size_t)cfg[0];
    if (off < 9u || off > cfg_len) {
        return 0u;
    }
    uint8_t count = 0u;
    while (cfg_len - off >= 2u) {
        uint8_t blen = cfg[off];
        uint8_t btype = cfg[off + 1u];
        if (blen < 2u || (size_t)blen > cfg_len - off) {
            break;
        }
        if (btype == WUSB_DESC_TYPE_INTERFACE && blen >= 9u && cfg[off + 2u] == target_if) {
            if (count < WUSB_MAX_ALTS) {
                count += 1u;
            }
        }
        off += (size_t)blen;
    }
    return count;
}

static uint8_t wusb_count_alt_pipes(const uint8_t *cfg, size_t cfg_len, size_t start_off) {
    size_t off = start_off;
    uint8_t count = 0u;
    while (cfg_len - off >= 2u) {
        uint8_t blen = cfg[off];
        uint8_t btype = cfg[off + 1u];
        if (blen < 2u || (size_t)blen > cfg_len - off) {
            break;
        }
        if (btype == WUSB_DESC_TYPE_INTERFACE) {
            break;
        }
        if (btype == WUSB_DESC_TYPE_ENDPOINT && blen >= 7u) {
            if (count < WUSB_MAX_PIPES_PER_ALT) {
                count += 1u;
            }
        }
        off += (size_t)blen;
    }
    return count;
}

static void wusb_emit_snapshot(
    WusbWriter *w,
    uint8_t speed,
    uint8_t alt_count,
    uint8_t target_if,
    const uint8_t dev_desc[18],
    const uint8_t *cfg,
    size_t cfg_len,
    uint8_t mfr_idx,
    const uint8_t *mfr_desc,
    size_t mfr_len,
    uint8_t prod_idx,
    const uint8_t *prod_desc,
    size_t prod_len
) {
    wusb_wr_u8(w, speed);
    wusb_wr_u8(w, alt_count);

    if (cfg != NULL && cfg_len >= 9u && alt_count > 0u) {
        size_t off = (size_t)cfg[0];
        uint8_t emitted_alts = 0u;
        while (emitted_alts < alt_count && off <= cfg_len && cfg_len - off >= 2u) {
            uint8_t blen = cfg[off];
            uint8_t btype = cfg[off + 1u];
            if (blen < 2u || (size_t)blen > cfg_len - off) {
                break;
            }
            size_t next_off = off + (size_t)blen;
            if (btype == WUSB_DESC_TYPE_INTERFACE && blen >= 9u && cfg[off + 2u] == target_if) {
                wusb_wr_bytes(w, cfg + off, 9u);
                uint8_t pipe_count = wusb_count_alt_pipes(cfg, cfg_len, next_off);
                wusb_wr_u8(w, pipe_count);
                size_t poff = next_off;
                uint8_t emitted_pipes = 0u;
                while (emitted_pipes < pipe_count && cfg_len - poff >= 2u) {
                    uint8_t pblen = cfg[poff];
                    uint8_t pbtype = cfg[poff + 1u];
                    if (pblen < 2u || (size_t)pblen > cfg_len - poff) {
                        break;
                    }
                    if (pbtype == WUSB_DESC_TYPE_INTERFACE) {
                        break;
                    }
                    if (pbtype == WUSB_DESC_TYPE_ENDPOINT && pblen >= 7u) {
                        uint8_t ep_addr = cfg[poff + 2u];
                        uint8_t bm_attr = cfg[poff + 3u];
                        uint16_t max_pkt = wusb_rd_u16_le(cfg + poff + 4u);
                        uint8_t interval = cfg[poff + 6u];
                        wusb_wr_u32_le(w, (uint32_t)(bm_attr & UINT8_C(0x03)));
                        wusb_wr_u8(w, ep_addr);
                        wusb_wr_u16_le(w, max_pkt);
                        wusb_wr_u8(w, interval);
                        emitted_pipes += 1u;
                    }
                    poff += (size_t)pblen;
                }
                emitted_alts += 1u;
            }
            off = next_off;
        }
    }

    uint16_t desc_count = 1u; // `(0x01, 0)` device descriptor
    bool has_cfg_desc = (cfg != NULL && cfg_len >= 9u && cfg_len <= UINT16_MAX);
    bool has_mfr_desc = (mfr_idx != 0u && mfr_len >= 2u && mfr_len <= UINT16_MAX);
    bool has_prod_desc = (prod_idx != 0u && prod_idx != mfr_idx && prod_len >= 2u &&
                          prod_len <= UINT16_MAX);
    if (has_cfg_desc) {
        desc_count += 1u;
    }
    if (has_mfr_desc) {
        desc_count += 1u;
    }
    if (has_prod_desc) {
        desc_count += 1u;
    }
    wusb_wr_u16_le(w, desc_count);

    // Device descriptor `(0x01, 0)`
    wusb_wr_u8(w, WUSB_DESC_TYPE_DEVICE);
    wusb_wr_u8(w, 0u);
    wusb_wr_u16_le(w, 18u);
    wusb_wr_bytes(w, dev_desc, 18u);

    // Configuration descriptor `(0x02, 0)`
    if (has_cfg_desc) {
        wusb_wr_u8(w, WUSB_DESC_TYPE_CONFIG);
        wusb_wr_u8(w, 0u);
        wusb_wr_u16_le(w, (uint16_t)cfg_len);
        wusb_wr_bytes(w, cfg, cfg_len);
    }

    // Optional string descriptors `(0x03, iManufacturer / iProduct)`
    if (has_mfr_desc) {
        wusb_wr_u8(w, WUSB_DESC_TYPE_STRING);
        wusb_wr_u8(w, mfr_idx);
        wusb_wr_u16_le(w, (uint16_t)mfr_len);
        wusb_wr_bytes(w, mfr_desc, mfr_len);
    }
    if (has_prod_desc) {
        wusb_wr_u8(w, WUSB_DESC_TYPE_STRING);
        wusb_wr_u8(w, prod_idx);
        wusb_wr_u16_le(w, (uint16_t)prod_len);
        wusb_wr_bytes(w, prod_desc, prod_len);
    }
}

static int32_t wusb_op_init_winusb(
    uint64_t owner_scope,
    uint64_t raw_id,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint64_t *rep_u64
) {
    uint32_t idx = 0u;
    uint32_t gen = 0u;
    if (!wusb_decode_id(raw_id, &idx, &gen)) {
        rep_u64[5] = WUSB_ERR_INVALID_HANDLE;
        return ASPF_WINUSB_OK;
    }

    io_service_t svc = IO_OBJECT_NULL;
    bool has_mi = false;
    uint8_t mi = 0u;
    pthread_mutex_lock(&g_usb_mu);
    WusbHandleSlot *s = &g_usb_slots[idx];
    if (s->active && s->gen == gen && s->owner_scope == owner_scope &&
        s->service != IO_OBJECT_NULL) {
        svc = s->service;
        IOObjectRetain(svc);
        has_mi = s->has_mi;
        mi = s->mi;
    }
    pthread_mutex_unlock(&g_usb_mu);

    if (svc == IO_OBJECT_NULL) {
        rep_u64[5] = WUSB_ERR_INVALID_HANDLE;
        return ASPF_WINUSB_OK;
    }

    int32_t rc = ASPF_WINUSB_OK;
    CFMutableDictionaryRef props = NULL;
    IOCFPlugInInterface **plug = NULL;
    IOUSBDeviceInterface **dev = NULL;

    kern_return_t pkr = IORegistryEntryCreateCFProperties(svc, &props, kCFAllocatorDefault, 0u);
    if (pkr == kIOReturnNoDevice || pkr == kIOReturnNotResponding) {
        rep_u64[5] = WUSB_ERR_DEVICE_NOT_CONNECTED;
        goto done;
    }

    SInt32 score = 0;
    kern_return_t ckr = IOCreatePlugInInterfaceForService(
        svc,
        kIOUSBDeviceUserClientTypeID,
        kIOCFPlugInInterfaceID,
        &plug,
        &score
    );
    if (ckr != KERN_SUCCESS || plug == NULL) {
        rep_u64[5] = wusb_err_from_ioreturn(ckr);
        goto done;
    }

    void *raw_dev = NULL;
    HRESULT hr = (*plug)->QueryInterface(
        plug,
        CFUUIDGetUUIDBytes(kIOUSBDeviceInterfaceID),
        &raw_dev
    );
    if (hr != S_OK || raw_dev == NULL) {
        rep_u64[5] = WUSB_ERR_GEN_FAILURE;
        goto done;
    }
    dev = (IOUSBDeviceInterface **)raw_dev;

    // Non-exclusive reads only: never open or seize the device.
    UInt8 darwin_speed = 0u;
    IOReturn skr = (*dev)->GetDeviceSpeed(dev, &darwin_speed);
    if (skr != kIOReturnSuccess) {
        rep_u64[5] = wusb_err_from_ioreturn(skr);
        goto done;
    }
    uint8_t win_speed = wusb_map_speed((uint8_t)darwin_speed);

    UInt8 num_cfg = 0u;
    IOReturn nkr = (*dev)->GetNumberOfConfigurations(dev, &num_cfg);
    if (nkr != kIOReturnSuccess) {
        rep_u64[5] = wusb_err_from_ioreturn(nkr);
        goto done;
    }

    const uint8_t *cfg_bytes = NULL;
    size_t cfg_len = 0u;
    if (num_cfg > 0u) {
        IOUSBConfigurationDescriptorPtr cfg_ptr = NULL;
        IOReturn gkr = (*dev)->GetConfigurationDescriptorPtr(dev, 0u, &cfg_ptr);
        if (gkr != kIOReturnSuccess) {
            rep_u64[5] = wusb_err_from_ioreturn(gkr);
            goto done;
        }
        if (cfg_ptr != NULL) {
            const uint8_t *raw = (const uint8_t *)cfg_ptr;
            uint8_t hdr_len = raw[0];
            uint8_t hdr_type = raw[1];
            uint16_t total_len = wusb_rd_u16_le(raw + 2u);
            if (hdr_len >= 9u && hdr_type == WUSB_DESC_TYPE_CONFIG && total_len >= hdr_len) {
                cfg_bytes = raw;
                cfg_len = (size_t)total_len;
            }
        }
    }

    uint16_t bcd_usb = 0u;
    uint16_t vid = 0u;
    uint16_t pid = 0u;
    uint16_t bcd_dev = 0u;
    uint8_t dev_cls = 0u;
    uint8_t dev_sub = 0u;
    uint8_t dev_proto = 0u;
    uint8_t max_pkt0 = 0u;
    uint8_t i_mfr = 0u;
    uint8_t i_prod = 0u;
    uint8_t i_ser = 0u;
    uint8_t prop_num_cfg = (uint8_t)num_cfg;
    bool has_vid = false;
    bool has_pid = false;
    bool has_rev = false;
    bool has_cls = false;
    bool has_sub = false;
    bool has_proto = false;
    if (props != NULL) {
        (void)wusb_cf_get_u16(props, CFSTR("bcdUSB"), &bcd_usb);
        has_vid = wusb_cf_get_u16(props, CFSTR("idVendor"), &vid);
        has_pid = wusb_cf_get_u16(props, CFSTR("idProduct"), &pid);
        has_rev = wusb_cf_get_u16(props, CFSTR("bcdDevice"), &bcd_dev);
        has_cls = wusb_cf_get_u8(props, CFSTR("bDeviceClass"), &dev_cls);
        has_sub = wusb_cf_get_u8(props, CFSTR("bDeviceSubClass"), &dev_sub);
        has_proto = wusb_cf_get_u8(props, CFSTR("bDeviceProtocol"), &dev_proto);
        (void)wusb_cf_get_u8(props, CFSTR("bMaxPacketSize0"), &max_pkt0);
        (void)wusb_cf_get_u8(props, CFSTR("iManufacturer"), &i_mfr);
        (void)wusb_cf_get_u8(props, CFSTR("iProduct"), &i_prod);
        (void)wusb_cf_get_u8(props, CFSTR("iSerialNumber"), &i_ser);
        (void)wusb_cf_get_u8(props, CFSTR("bNumConfigurations"), &prop_num_cfg);
    }
    if (!has_vid) {
        UInt16 v = 0u;
        if ((*dev)->GetDeviceVendor(dev, &v) == kIOReturnSuccess) {
            vid = (uint16_t)v;
        }
    }
    if (!has_pid) {
        UInt16 p = 0u;
        if ((*dev)->GetDeviceProduct(dev, &p) == kIOReturnSuccess) {
            pid = (uint16_t)p;
        }
    }
    if (!has_rev) {
        UInt16 r = 0u;
        if ((*dev)->GetDeviceReleaseNumber(dev, &r) == kIOReturnSuccess) {
            bcd_dev = (uint16_t)r;
        }
    }
    if (!has_cls) {
        UInt8 c = 0u;
        if ((*dev)->GetDeviceClass(dev, &c) == kIOReturnSuccess) {
            dev_cls = (uint8_t)c;
        }
    }
    if (!has_sub) {
        UInt8 sb = 0u;
        if ((*dev)->GetDeviceSubClass(dev, &sb) == kIOReturnSuccess) {
            dev_sub = (uint8_t)sb;
        }
    }
    if (!has_proto) {
        UInt8 pr = 0u;
        if ((*dev)->GetDeviceProtocol(dev, &pr) == kIOReturnSuccess) {
            dev_proto = (uint8_t)pr;
        }
    }

    uint8_t dev_desc[18];
    dev_desc[0] = 18u;
    dev_desc[1] = WUSB_DESC_TYPE_DEVICE;
    dev_desc[2] = (uint8_t)(bcd_usb & UINT16_C(0xFF));
    dev_desc[3] = (uint8_t)((bcd_usb >> 8u) & UINT16_C(0xFF));
    dev_desc[4] = dev_cls;
    dev_desc[5] = dev_sub;
    dev_desc[6] = dev_proto;
    dev_desc[7] = max_pkt0;
    dev_desc[8] = (uint8_t)(vid & UINT16_C(0xFF));
    dev_desc[9] = (uint8_t)((vid >> 8u) & UINT16_C(0xFF));
    dev_desc[10] = (uint8_t)(pid & UINT16_C(0xFF));
    dev_desc[11] = (uint8_t)((pid >> 8u) & UINT16_C(0xFF));
    dev_desc[12] = (uint8_t)(bcd_dev & UINT16_C(0xFF));
    dev_desc[13] = (uint8_t)((bcd_dev >> 8u) & UINT16_C(0xFF));
    dev_desc[14] = i_mfr;
    dev_desc[15] = i_prod;
    dev_desc[16] = i_ser;
    dev_desc[17] = prop_num_cfg;

    uint8_t mfr_desc[WUSB_MAX_STR_DESC_BYTES];
    uint8_t prod_desc[WUSB_MAX_STR_DESC_BYTES];
    size_t mfr_len = (i_mfr != 0u && props != NULL)
                         ? wusb_cf_encode_str_desc(props, CFSTR("USB Vendor Name"), mfr_desc)
                         : 0u;
    size_t prod_len = (i_prod != 0u && i_prod != i_mfr && props != NULL)
                          ? wusb_cf_encode_str_desc(props, CFSTR("USB Product Name"), prod_desc)
                          : 0u;

    uint8_t target_if = has_mi ? mi : 0u;
    uint8_t alt_count = wusb_count_matching_alts(cfg_bytes, cfg_len, target_if);
    if (has_mi && cfg_bytes != NULL && alt_count == 0u) {
        rep_u64[5] = WUSB_ERR_FILE_NOT_FOUND;
        goto done;
    }

    WusbWriter sizer = { NULL, 0u, 0u, false };
    wusb_emit_snapshot(
        &sizer,
        win_speed,
        alt_count,
        target_if,
        dev_desc,
        cfg_bytes,
        cfg_len,
        i_mfr,
        mfr_desc,
        mfr_len,
        i_prod,
        prod_desc,
        prod_len
    );
    if (sizer.overflow || sizer.pos > UINT32_MAX) {
        rep_u64[5] = WUSB_ERR_NOT_ENOUGH_MEMORY;
        goto done;
    }

    uint32_t eff_cap = (out_buf != NULL) ? out_cap : 0u;
    rep_u64[0] = (uint64_t)alt_count;
    rep_u64[4] = (uint64_t)sizer.pos;
    rep_u64[5] = WUSB_ERR_SUCCESS;
    if ((size_t)eff_cap < sizer.pos) {
        rc = ASPF_WINUSB_TOO_SMALL;
        goto done;
    }

    WusbWriter out_w = { out_buf, eff_cap, 0u, false };
    wusb_emit_snapshot(
        &out_w,
        win_speed,
        alt_count,
        target_if,
        dev_desc,
        cfg_bytes,
        cfg_len,
        i_mfr,
        mfr_desc,
        mfr_len,
        i_prod,
        prod_desc,
        prod_len
    );
    if (out_w.overflow || out_w.pos != sizer.pos) {
        rep_u64[4] = 0u;
        rep_u64[5] = WUSB_ERR_GEN_FAILURE;
        goto done;
    }

done:
    if (dev != NULL) {
        (*dev)->Release(dev);
    }
    if (plug != NULL) {
        (void)IODestroyPlugInInterface(plug);
    }
    if (props != NULL) {
        CFRelease(props);
    }
    IOObjectRelease(svc);
    return rc;
}

// ---------------------------------------------------------------------------
// Public C entry points (`aspf_runner_winusb_*`)
// ---------------------------------------------------------------------------

int32_t aspf_runner_winusb_dispatch(
    uint64_t owner_scope,
    uint32_t subop,
    uint64_t a0,
    uint64_t a1,
    uint64_t a2,
    uint64_t a3,
    const uint8_t *in_buf,
    uint32_t in_len,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint64_t *rep_u64
) {
    (void)a1;
    (void)a2;
    (void)a3;
    if (rep_u64 == NULL) {
        return ASPF_WINUSB_INVALID_ARG;
    }
    memset(rep_u64, 0, 6u * sizeof(uint64_t));
    if (in_len > 0u && in_buf == NULL) {
        return ASPF_WINUSB_INVALID_ARG;
    }
    if (!wusb_env_enabled()) {
        return ASPF_WINUSB_UNAVAILABLE;
    }

    switch (subop) {
        case ASPF_WINUSB_SUBOP_ENUM:
            if (in_len != 0u) {
                return ASPF_WINUSB_INVALID_ARG;
            }
            return wusb_op_enum(out_buf, out_cap, rep_u64);
        case ASPF_WINUSB_SUBOP_OPEN_PATH:
            return wusb_op_open_path(owner_scope, in_buf, in_len, rep_u64);
        case ASPF_WINUSB_SUBOP_CLOSE:
            if (in_len != 0u) {
                return ASPF_WINUSB_INVALID_ARG;
            }
            return wusb_op_close(owner_scope, a0, rep_u64);
        case ASPF_WINUSB_SUBOP_INIT_WINUSB:
            if (in_len != 0u) {
                return ASPF_WINUSB_INVALID_ARG;
            }
            return wusb_op_init_winusb(owner_scope, a0, out_buf, out_cap, rep_u64);
        case ASPF_WINUSB_SUBOP_CLEANUP_OWNER:
            if (in_len != 0u) {
                return ASPF_WINUSB_INVALID_ARG;
            }
            rep_u64[0] = (uint64_t)wusb_cleanup_scope_locked_free(owner_scope);
            rep_u64[5] = WUSB_ERR_SUCCESS;
            return ASPF_WINUSB_OK;
        default:
            return ASPF_WINUSB_INVALID_ARG;
    }
}

void aspf_runner_winusb_clear_scope(uint64_t owner_scope) {
    (void)wusb_cleanup_scope_locked_free(owner_scope);
}

#else

// iOS (`TARGET_OS_IPHONE`) and non-Apple hosts: fail closed with zero IOKit,
// CoreFoundation, or ExternalAccessory includes/symbols.
int32_t aspf_runner_winusb_dispatch(
    uint64_t owner_scope,
    uint32_t subop,
    uint64_t a0,
    uint64_t a1,
    uint64_t a2,
    uint64_t a3,
    const uint8_t *in_buf,
    uint32_t in_len,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint64_t *rep_u64
) {
    (void)owner_scope;
    (void)subop;
    (void)a0;
    (void)a1;
    (void)a2;
    (void)a3;
    (void)in_buf;
    (void)in_len;
    (void)out_buf;
    (void)out_cap;
    if (rep_u64 != NULL) {
        memset(rep_u64, 0, 6u * sizeof(uint64_t));
    }
    return ASPF_WINUSB_UNAVAILABLE;
}

void aspf_runner_winusb_clear_scope(uint64_t owner_scope) {
    (void)owner_scope;
}

#endif
