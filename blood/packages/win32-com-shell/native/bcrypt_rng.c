#if defined(__APPLE__)
#define _DARWIN_C_SOURCE 1
#else
#define _DEFAULT_SOURCE 1
#endif

#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>

int32_t aspf_bcrypt_gen_random(uint8_t *buf, uint64_t len);

/* Fill `buf[0..len)` with OS CSPRNG bytes via `arc4random_buf`. */
int32_t aspf_bcrypt_gen_random(uint8_t *buf, uint64_t len) {
    if (len == 0u) {
        return 0;
    }
    if (buf == NULL || len > (uint64_t)SIZE_MAX) {
        return -1;
    }
    arc4random_buf(buf, (size_t)len);
    return 0;
}
