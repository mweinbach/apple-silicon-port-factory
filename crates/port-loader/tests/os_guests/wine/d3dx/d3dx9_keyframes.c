// Exercise the 7-argument factory, the 9-argument registration method,
// positional XMM1, DOUBLE return values, and guest-owned callback keys.
#undef _WIN32_WINNT
#include "check.h"
#include <d3dx9.h>
#include <stddef.h>
_Static_assert(sizeof(D3DXKEY_CALLBACK) == 16 && offsetof(D3DXKEY_CALLBACK, pCallbackData) == 8,
               "callback ABI");
_Static_assert(sizeof(D3DXKEY_QUATERNION) == 20 && sizeof(D3DXKEY_VECTOR3) == 16, "SRT key ABI");
_Static_assert(sizeof(ID3DXKeyframedAnimationSetVtbl) == 35 * 8, "keyframe table size");
_Static_assert(offsetof(ID3DXKeyframedAnimationSetVtbl, RegisterAnimationSRTKeys) == 32 * 8,
               "registration index");
_Static_assert(offsetof(ID3DXKeyframedAnimationSetVtbl, GetSRT) == 9 * 8, "pose index");
_Static_assert(offsetof(ID3DXKeyframedAnimationSetVtbl, GetCallback) == 10 * 8, "callback index");

int main(void) {
    HMODULE lib = LoadLibraryA("d3dx9_43.dll");
    CHECK(lib);
    __typeof__(&D3DXCreateKeyframedAnimationSet) create =
        (void *)GetProcAddress(lib, "D3DXCreateKeyframedAnimationSet");
    CHECK(create);
    ID3DXKeyframedAnimationSet *set = NULL;
    int left, right;
    D3DXKEY_CALLBACK callbacks[2] = {{5, &left}, {15, &right}};
    char clip[] = "clip";
    CHECK(create(clip, 5.0, D3DXPLAY_LOOP, 0, 0, NULL, &set) == D3DERR_INVALIDCALL);
    CHECK(create(clip, 5.0, D3DXPLAY_LOOP, 2, 2, callbacks, &set) == S_OK && set);
    ID3DXKeyframedAnimationSetVtbl *vt = set->lpVtbl;
    memset(clip, 0, sizeof(clip));
    memset(callbacks, 0, sizeof(callbacks));
    CHECK(strcmp(vt->GetName(set), "clip") == 0 && vt->GetNumAnimations(set) == 0);
    CHECK(vt->GetSourceTicksPerSecond(set) == 5.0 && vt->GetPlaybackType(set) == D3DXPLAY_LOOP);
    CHECK(vt->GetNumCallbackKeys(set) == 2 && vt->GetCallbackKeys(set, callbacks) == S_OK);
    CHECK(callbacks[0].pCallbackData == &left && callbacks[1].Time == 15);
    const GUID iid = {0x698cfb3f, 0x9289, 0x4d95, {0x9a, 0x57, 0x33, 0xa9, 0x4b, 0x5a, 0x65, 0xf9}};
    void *base = NULL;
    CHECK(vt->QueryInterface(set, &iid, &base) == S_OK && base == set);
    CHECK(vt->Release(set) == 1);
    D3DXKEY_QUATERNION rotations[2] = {{0, {0, 0, 0, 1}}, {20, {0, 0, 1, 0}}};
    D3DXKEY_VECTOR3 translations[2] = {{0, {1, 2, 3}}, {20, {9, 4, -1}}};
    DWORD index = ~0u;
    CHECK(vt->RegisterAnimationSRTKeys(set, "bone", 0, 2, 2, NULL, rotations, translations, &index) == S_OK);
    CHECK(index == 0 && vt->GetNumAnimations(set) == 1);
    CHECK(vt->GetPeriod(set) == 4.0 && vt->GetPeriodicPosition(set, 10.0) == 2.0);
    UINT byname = ~0u;
    CHECK(vt->GetAnimationIndexByName(set, "bone", &byname) == S_OK && byname == index);
    CHECK(vt->GetNumTranslationKeys(set, 0) == 2 && vt->GetNumRotationKeys(set, 0) == 2);
    D3DXVECTOR3 scale = {0}, translation = {0};
    D3DXQUATERNION rotation = {0};
    memset(rotations, 0, sizeof(rotations));
    memset(translations, 0, sizeof(translations));
    CHECK(vt->GetSRT(set, 2.0, 0, &scale, &rotation, &translation) == S_OK);
    CHECK(translation.x == 5 && translation.y == 3 && translation.z == 1);
    CHECK(scale.x == 1 && scale.y == 1 && scale.z == 1);
    CHECK(rotation.z > 0.7070f && rotation.z < 0.7072f && rotation.w > 0.7070f && rotation.w < 0.7072f);
    double at = -1;
    void *data = NULL;
    CHECK(vt->GetCallback(set, 3.0, D3DXCALLBACK_SEARCH_EXCLUDING_INITIAL_POSITION, &at, &data) == S_OK);
    CHECK(at == 5 && data == &left);
    CHECK(vt->GetCallback(set, 2.5, D3DXCALLBACK_SEARCH_BEHIND_INITIAL_POSITION, &at, &data) == S_OK);
    CHECK(at == 1 && data == &left);
    CHECK(vt->GetTranslationKey(set, 0, 1, &translations[1]) == S_OK && translations[1].Time == 20);
    translations[1].Time = 30;
    CHECK(vt->SetTranslationKey(set, 0, 1, &translations[1]) == S_OK && vt->GetPeriod(set) == 6.0);
    CHECK(vt->UnregisterTranslationKey(set, 0, 1) == S_OK && vt->GetPeriod(set) == 4.0);
    CHECK(vt->UnregisterAnimation(set, 0) == S_OK && vt->GetNumAnimations(set) == 0);
    CHECK(vt->Release(set) == 0 && FreeLibrary(lib));
    puts("PASS d3dx9_keyframes");
    return 0;
}
