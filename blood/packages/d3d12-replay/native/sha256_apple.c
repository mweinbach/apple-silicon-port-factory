#include "sha256_apple.h"

#include <CommonCrypto/CommonDigest.h>
#include <stddef.h>

void aspf_d3d12r_sha256(const uint8_t *data, uint64_t len, uint8_t out[32]) {
    if (out == NULL) {
        return;
    }
    CC_SHA256_CTX ctx;
    (void)CC_SHA256_Init(&ctx);
    if (data != NULL) {
        uint64_t off = 0u;
        while (off < len) {
            uint64_t rem = len - off;
            CC_LONG chunk = rem > (uint64_t)UINT32_MAX ? (CC_LONG)UINT32_MAX : (CC_LONG)rem;
            (void)CC_SHA256_Update(&ctx, data + (size_t)off, chunk);
            off += (uint64_t)chunk;
        }
    }
    (void)CC_SHA256_Final(out, &ctx);
}
