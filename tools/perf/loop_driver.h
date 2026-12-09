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
