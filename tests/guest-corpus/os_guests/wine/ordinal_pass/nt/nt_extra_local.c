// Local NTDLL CSR capture-buffer, timeout, Unicode run-encoding and process
// heap validation helpers must match Win64 layouts and odd-pointer safety.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

typedef struct {
    ULONG size;
    void *previous;
    ULONG pointer_count;
    BYTE *buffer_end;
    ULONG_PTR offsets[1];
} csr_buf;

typedef struct { USHORT len, max; char *buf; } ansi_str;
typedef struct { USHORT len, max; WCHAR *buf; } unicode_str;

typedef csr_buf *(WINAPI *csr_alloc_t)(ULONG, ULONG);
typedef void (WINAPI *csr_free_t)(csr_buf *);
typedef ULONG (WINAPI *csr_msg_ptr_t)(csr_buf *, ULONG, void **);
typedef void (WINAPI *csr_cap_buf_t)(csr_buf *, const void *, ULONG, void **);
typedef void (WINAPI *csr_cap_str_t)(csr_buf *, const char *, ULONG, ULONG, ansi_str *);
typedef LONGLONG *(WINAPI *csr_timeout_t)(ULONG, LONGLONG *);
typedef void (WINAPI *run_encode_t)(BYTE *, unicode_str *);
typedef void (WINAPI *run_decode_t)(BYTE, unicode_str *);
typedef BYTE (WINAPI *validate_heaps_t)(void);

#define LOAD(type, local, symbol) type local = (type)(void *)GetProcAddress(nt, #symbol); CHECK(local)

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE nt = LoadLibraryW(L"ntdll.dll");
    CHECK(nt);

    CHECK(sizeof(csr_buf) == 40 && offsetof(csr_buf, offsets) == 32);
    CHECK(sizeof(ansi_str) == 16 && sizeof(unicode_str) == 16);

    LOAD(csr_alloc_t, csr_alloc, CsrAllocateCaptureBuffer);
    LOAD(csr_free_t, csr_free, CsrFreeCaptureBuffer);
    LOAD(csr_msg_ptr_t, csr_msg_ptr, CsrAllocateMessagePointer);
    LOAD(csr_cap_buf_t, csr_cap_buf, CsrCaptureMessageBuffer);
    LOAD(csr_cap_str_t, csr_cap_str, CsrCaptureMessageString);
    LOAD(csr_timeout_t, csr_timeout, CsrCaptureTimeout);
    LOAD(run_encode_t, run_encode, RtlRunEncodeUnicodeString);
    LOAD(run_decode_t, run_decode, RtlRunDecodeUnicodeString);
    LOAD(validate_heaps_t, validate_heaps, RtlValidateProcessHeaps);

    CHECK(!csr_alloc(0x20000000u, 0));
    CHECK(!csr_alloc(1u, 0x7fffffe0u));

    csr_buf *empty = csr_alloc(0, 0);
    CHECK(empty && empty->size == 32 && !empty->previous && empty->pointer_count == 0);
    CHECK(empty->buffer_end == (BYTE *)empty + 32);
    void *probe = (void *)(ULONG_PTR)0x1234;
    CHECK(csr_msg_ptr(empty, 0, &probe) == 0 && !probe);
    probe = (void *)(ULONG_PTR)0x1234;
    CHECK(csr_msg_ptr(empty, 4, &probe) == 0 && !probe);
    csr_free(empty);
    csr_free(empty);
    csr_free(NULL);

    csr_buf *cap = csr_alloc(5, 32);
    CHECK(cap && cap->size == 120 && !cap->previous && cap->pointer_count == 0);
    BYTE *data_base = (BYTE *)cap + 32 + 5 * sizeof(ULONG_PTR);
    CHECK(cap->buffer_end == data_base);

    void *p1 = NULL;
    CHECK(csr_msg_ptr(cap, 5, &p1) == 8 && (BYTE *)p1 == data_base);

    BYTE p2_raw[10];
    memset(p2_raw, 0xee, sizeof(p2_raw));
    void **p2 = (void **)(p2_raw + 1);
    const BYTE src[5] = { 0x11, 0x22, 0x33, 0x44, 0x55 };
    csr_cap_buf(cap, src, 5, p2);
    BYTE *p2_val = NULL;
    memcpy(&p2_val, p2, sizeof(p2_val));
    CHECK(p2_val == data_base + 8 && !memcmp(p2_val, src, 5));
    CHECK(p2_val[5] == 0 && p2_val[6] == 0 && p2_val[7] == 0);
    CHECK(p2_raw[0] == 0xee && p2_raw[9] == 0xee);

    BYTE s1_raw[18];
    memset(s1_raw, 0xcc, sizeof(s1_raw));
    ansi_str *s1 = (ansi_str *)(s1_raw + 1);
    csr_cap_str(cap, "hello!", 6, 5, s1);
    ansi_str s1_val;
    memcpy(&s1_val, s1, sizeof(s1_val));
    CHECK(s1_val.len == 5 && s1_val.max == 8 && (BYTE *)s1_val.buf == data_base + 16);
    CHECK(!memcmp(s1_val.buf, "hello\0", 6) && s1_raw[0] == 0xcc && s1_raw[17] == 0xcc);

    ansi_str s2 = { 9, 9, (char *)(ULONG_PTR)0xdead };
    csr_cap_str(cap, NULL, 0, 3, &s2);
    CHECK(s2.len == 0 && s2.max == 3 && (BYTE *)s2.buf == data_base + 24);
    CHECK(s2.buf[0] == 0 && s2.buf[1] == 0 && s2.buf[2] == 0 && s2.buf[3] == 0);

    ansi_str s3 = { 0, 0, NULL };
    csr_cap_str(cap, "ABCD", 4, 4, &s3);
    CHECK(s3.len == 4 && s3.max == 4 && (BYTE *)s3.buf == data_base + 28);
    CHECK(!memcmp(s3.buf, "ABCD", 4));

    void *overflow = (void *)(ULONG_PTR)0x5555;
    CHECK(csr_msg_ptr(cap, 4, &overflow) == 0 && !overflow);
    CHECK(cap->pointer_count == 5 && cap->buffer_end == data_base + 32);
    CHECK(cap->offsets[0] == (ULONG_PTR)&p1);
    CHECK(cap->offsets[1] == (ULONG_PTR)p2);
    CHECK(cap->offsets[2] == (ULONG_PTR)(s1_raw + 1 + 8));
    CHECK(cap->offsets[3] == (ULONG_PTR)&s2.buf);
    CHECK(cap->offsets[4] == (ULONG_PTR)&s3.buf);
    csr_free(cap);

    BYTE to_raw[10];
    memset(to_raw, 0xab, sizeof(to_raw));
    LONGLONG *odd_to = (LONGLONG *)(to_raw + 1);
    CHECK(!csr_timeout(0xffffffffu, odd_to));
    for (int i = 0; i < 10; ++i) CHECK(to_raw[i] == 0xab);
    CHECK(!csr_timeout(0xffffffffu, NULL) && !csr_timeout(5, NULL));
    CHECK(csr_timeout(250, odd_to) == odd_to);
    LONGLONG val = 0;
    memcpy(&val, odd_to, sizeof(val));
    CHECK(val == -2500000LL && to_raw[0] == 0xab && to_raw[9] == 0xab);
    CHECK(csr_timeout(0, odd_to) == odd_to);
    memcpy(&val, odd_to, sizeof(val));
    CHECK(val == 0);

    BYTE vec_raw[6] = { 0xee, 0x41, 0x00, 0x42, 0x00, 0xee };
    const BYTE expected_enc[4] = { 0x12, 0x00, 0x50, 0x42 };
    const BYTE expected_dec[4] = { 0x41, 0x00, 0x42, 0x00 };
    BYTE us_raw[18];
    memset(us_raw, 0xdd, sizeof(us_raw));
    unicode_str us_val = { 4, 4, (WCHAR *)(vec_raw + 1) };
    memcpy(us_raw + 1, &us_val, sizeof(us_val));
    BYTE seed = 0x12;
    run_encode(&seed, (unicode_str *)(us_raw + 1));
    CHECK(seed == 0x12 && !memcmp(vec_raw + 1, expected_enc, 4));
    CHECK(vec_raw[0] == 0xee && vec_raw[5] == 0xee);
    run_decode(seed, (unicode_str *)(us_raw + 1));
    CHECK(!memcmp(vec_raw + 1, expected_dec, 4) && us_raw[0] == 0xdd && us_raw[17] == 0xdd);

    WCHAR secret[] = L"Secret123!";
    unicode_str dyn = { (USHORT)(sizeof(secret) - 2), (USHORT)sizeof(secret), secret };
    BYTE auto_seed = 0;
    run_encode(&auto_seed, &dyn);
    CHECK(auto_seed != 0 && memcmp(secret, L"Secret123!", sizeof(secret) - 2) != 0);
    run_decode(auto_seed, &dyn);
    CHECK(!memcmp(secret, L"Secret123!", sizeof(secret)));

    CHECK(validate_heaps() == 1);
    HANDLE h = HeapCreate(0, 0, 0);
    CHECK(h);
    void *blk = HeapAlloc(h, HEAP_ZERO_MEMORY, 64);
    CHECK(blk && validate_heaps() == 1);
    CHECK(HeapFree(h, 0, blk) && HeapDestroy(h) && validate_heaps() == 1);

    puts("PASS nt_extra_local");
    return 0;
}
