// Portable, freestanding inputs for the interpreter benchmark. The compiler
// chooses register allocation, instruction selection, unrolling and control
// flow. Keep this source independent of the assembly fixtures and optimizer.
typedef unsigned char u8;
typedef unsigned int u32;
typedef unsigned long long u64;

extern const u8 source[];
#define NOINLINE __attribute__((noinline))

static inline u32 word(const u8 *p) {
    u32 x;
    __builtin_memcpy(&x, p, sizeof(x));
    return x;
}

static NOINLINE u64 checksum(const u8 *p, u32 n, u64 salt) {
    for (u32 i = 0; i < n; ++i)
        salt += p[i];
    return salt;
}

static NOINLINE u64 dot(const u8 *p, u32 n, u64 salt) {
    u32 acc = (u32)salt;
    for (u32 i = 0; i < n; ++i)
        acc += (u32)p[i] * p[n + i];
    return acc;
}

static NOINLINE u64 hash_bytes(const u8 *p, u32 n, u64 salt) {
    for (u32 i = 0; i < n; ++i)
        salt = (salt ^ p[i]) * 1099511628211ULL;
    return salt;
}

static NOINLINE u64 rolling(const u8 *p, u32 n, u64 salt) {
    for (u32 i = 0; i < n; ++i)
        salt = ((salt << 5) + salt) ^ p[i];
    return salt;
}

static NOINLINE u64 ascii_fold(const u8 *p, u32 n, u64 salt) {
    for (u32 i = 0; i < n; ++i) {
        u32 c = p[i];
        if (c - 'A' <= 'Z' - 'A')
            c += 'a' - 'A';
        salt = salt * 31 + c;
    }
    return salt;
}

static NOINLINE u64 count_runs(const u8 *p, u32 n, u64 salt) {
    u32 count = 0;
    u32 high = 0;
    u32 threshold = (u32)salt & 255;
    for (u32 i = 0; i < n; ++i) {
        if (p[i] > threshold) {
            count += !high;
            high = 1;
        } else {
            high = 0;
        }
    }
    return count;
}

static NOINLINE u64 random_walk(const u8 *p, u32 n, u64 salt) {
    u32 cursor = (u32)salt & 1023;
    for (u32 i = 0; i < n; ++i)
        cursor = word(p + 4 * cursor) & 1023;
    return cursor;
}

static NOINLINE u64 histogram(const u8 *p, u32 n, u64 salt) {
    u32 bins[16] = {0};
    for (u32 i = 0; i < n; ++i)
        ++bins[p[i] >> 4];
    for (u32 i = 0; i < 16; ++i)
        salt = salt * 65599 + bins[i];
    return salt;
}

static NOINLINE u64 integrate(const u8 *p, u32 n, u64 salt) {
    u32 a = (u32)salt;
    u32 b = (u32)(salt >> 32);
    for (u32 i = 0; i < n; ++i) {
        a += word(p + 4*i + 1);
        b += a;
    }
    return ((u64)b << 32) | a;
}

static NOINLINE u64 mix32(const u8 *p, u32 n, u64 salt) {
    u32 x = (u32)salt;
    for (u32 i = 0; i < n; ++i) {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
    }
    return x + p[0];
}

static NOINLINE u64 polynomial(const u8 *p, u32 n, u64 salt) {
    for (u32 i = 0; i < n; ++i)
        salt = salt * 0x5bd1e995U + word(p + 4*i);
    return salt;
}

static NOINLINE u64 maximum(const u8 *p, u32 n, u64 salt) {
    u32 best = (u32)salt;
    for (u32 i = 0; i < n; ++i) {
        u32 x = word(p + 4*i);
        if (x > best)
            best = x;
    }
    return best;
}

// The digest feeds the next call, so all repetitions contribute to the
// checked result. The input address and length are identical on both hosts.
#define WORKLOAD(name) \
    u64 bench_##name(void) { \
        u64 digest = 0x7f4a7c159e3779b9ULL; \
        for (u32 j = 0; j < REPEATS; ++j) { \
            u64 value = name(source, ELEMENTS, digest + j); \
            digest = (digest ^ value) * 0xd6e8feb86659fd93ULL; \
        } \
        return digest; \
    }
WORKLOAD(checksum)
WORKLOAD(dot)
WORKLOAD(hash_bytes)
WORKLOAD(rolling)
WORKLOAD(ascii_fold)
WORKLOAD(count_runs)
WORKLOAD(random_walk)
WORKLOAD(histogram)
WORKLOAD(integrate)
WORKLOAD(mix32)
WORKLOAD(polynomial)
WORKLOAD(maximum)
