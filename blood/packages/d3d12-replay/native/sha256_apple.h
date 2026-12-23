#ifndef ASPF_D3D12_REPLAY_SHA256_APPLE_H
#define ASPF_D3D12_REPLAY_SHA256_APPLE_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

// Compute the 32-byte SHA-256 digest of `data[0..len)` into `out` via Apple's
// CommonCrypto (`libSystem.B.dylib`, zero extra frameworks or dylibs).
void aspf_d3d12r_sha256(const uint8_t *data, uint64_t len, uint8_t out[32]);

#ifdef __cplusplus
}
#endif

#endif // ASPF_D3D12_REPLAY_SHA256_APPLE_H
