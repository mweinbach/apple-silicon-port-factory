#undef _WIN32_WINNT
#include "check.h"

#define BIND(module, ret, variable, symbol, args)                         \
    ret(__cdecl *variable) args = (void *)GetProcAddress(module, symbol); \
    CHECK(variable != NULL)

int main(void) {
    HMODULE u = LoadLibraryW(L"ucrtbase.dll");
    HMODULE m = LoadLibraryW(L"msvcr120.dll");
    CHECK(u && m && u != m);
    BIND(u, int, u_get, "fegetenv", (uint32_t *));
    BIND(u, int, u_set, "fesetenv", (const uint32_t *));
    BIND(u, int, u_get_flag, "fegetexceptflag", (uint32_t *, int));
    BIND(u, int, u_set_flag, "fesetexceptflag", (const uint32_t *, int));
    BIND(u, int, u_test, "fetestexcept", (int));
    BIND(u, int, u_round, "fegetround", (void));
    BIND(u, uint32_t, u_control87, "_control87", (uint32_t, uint32_t));
    BIND(u, uint32_t, u_control, "_controlfp", (uint32_t, uint32_t));
    BIND(u, int, u_get_fma, "_get_FMA3_enable", (void));
    BIND(u, int, u_set_fma, "_set_FMA3_enable", (int));
    BIND(m, int, m_get, "fegetenv", (uint32_t *));
    BIND(m, int, m_set, "fesetenv", (const uint32_t *));
    BIND(m, int, m_hold, "feholdexcept", (uint32_t *));
    BIND(m, int, m_update, "feupdateenv", (const uint32_t *));
    BIND(m, int, m_raise, "feraiseexcept", (int));
    BIND(m, int, m_get_flag, "fegetexceptflag", (uint32_t *, int));
    BIND(m, int, m_set_flag, "fesetexceptflag", (const uint32_t *, int));
    BIND(m, void, m_control, "_set_controlfp", (uint32_t, uint32_t));
    BIND(m, int, m_get_fma, "_get_FMA3_enable", (void));
    BIND(m, int, m_set_fma, "_set_FMA3_enable", (int));
    uint32_t saved[2], defaults[2] = {0}, env[2], flag = 0;
    unsigned char bytes[10];
    memset(bytes, 0xcc, sizeof(bytes));
    uint32_t *odd = (void *)(bytes + 1);
    CHECK(!u_get(saved) && !u_set(defaults));
    CHECK(!u_get(env) && env[0] == 0x3f00003fu && env[1] == 0);
    CHECK(!m_get(env) && env[0] == 31 && env[1] == 0);
    CHECK(u_control87(0, 0x80000u) == 31);
    m_control(0x80000u, 0x80000u);
    CHECK(u_control(0, 0) == 31);
    CHECK(!u_get(env) && env[0] == 0x1f00001fu && env[1] == 0);
    CHECK(u_control87(0x80000u, 0x80000u) == 0x8001fu);
    m_control(0x200u, 0x300u);
    CHECK(u_round() == 0x200);
    CHECK(!m_raise(0x18) && u_test(31) == 0x18);
    CHECK(!m_get_flag(&flag, 31) && flag == 0x18);
    CHECK(!u_get_flag(&flag, 31) && flag == 0x18000018u);
    CHECK(!m_hold(odd) && u_test(31) == 0);
    memcpy(env, bytes + 1, sizeof(env));
    CHECK(env[0] == 0x21f && env[1] == 0x18 && bytes[0] == 0xcc && bytes[9] == 0xcc);
    flag = 0x01000001u;
    CHECK(!u_set_flag(&flag, 1));
    CHECK(!m_update(odd) && u_test(31) == 0x19);
    CHECK(!u_get(env) && env[0] == 0xbf00023fu && env[1] == 0x19000019u);
    flag = 2;
    CHECK(!m_set_flag(&flag, 0x11) && u_test(31) == 8);
    CHECK(!m_set(odd) && u_test(31) == 0x18);
    CHECK(u_set(odd) != 0 && u_test(31) == 0x18 && u_round() == 0x200);
    CHECK(!u_set(saved));
    int old_u = u_get_fma(), old_m = m_get_fma();
    CHECK(!u_set_fma(0));
    int available = m_set_fma(1);
    CHECK(m_get_fma() == available && !u_get_fma());
    CHECK(u_set_fma(1) == available && !m_set_fma(0));
    CHECK(u_get_fma() == available && !m_get_fma());
    CHECK(u_set_fma(old_u) == old_u && m_set_fma(old_m) == old_m);
    CHECK(FreeLibrary(m) && FreeLibrary(u));
    puts("PASS ucrt_m120_fenv");
    return 0;
}
