//! xinput1_3.dll. Export availability follows Wine 12.0-rc2
//! dlls/xinput1_3/xinput1_3.spec (LGPL-2.1-or-later).

use super::xinput1_4 as shared;

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export {
        name: "DllMain",
        ptr: crate::Ptr(shared::DllMain as *const ()),
    },
    crate::Export {
        name: "XInputGetState",
        ptr: crate::Ptr(shared::XInputGetState as *const ()),
    },
    crate::Export {
        name: "XInputSetState",
        ptr: crate::Ptr(shared::XInputSetState as *const ()),
    },
    crate::Export {
        name: "XInputGetCapabilities",
        ptr: crate::Ptr(shared::XInputGetCapabilities as *const ()),
    },
    crate::Export {
        name: "XInputEnable",
        ptr: crate::Ptr(shared::XInputEnable as *const ()),
    },
    crate::Export {
        name: "XInputGetBatteryInformation",
        ptr: crate::Ptr(shared::XInputGetBatteryInformation as *const ()),
    },
    crate::Export {
        name: "XInputGetKeystroke",
        ptr: crate::Ptr(shared::XInputGetKeystroke as *const ()),
    },
    crate::Export {
        name: "XInputGetStateEx",
        ptr: crate::Ptr(shared::XInputGetStateEx as *const ()),
    },
];

pub static ORDINALS: &[(u16, &str)] = &[
    (1, "DllMain"),
    (2, "XInputGetState"),
    (3, "XInputSetState"),
    (4, "XInputGetCapabilities"),
    (5, "XInputEnable"),
    (6, "XInputGetDSoundAudioDeviceGuids"),
    (7, "XInputGetBatteryInformation"),
    (8, "XInputGetKeystroke"),
    (100, "XInputGetStateEx"),
];

/// DirectSound returns GUID_NULL for controllers without headset endpoints.
/// Adapted from Wine 12.0-rc2 dlls/xinput9_1_0/main.c (LGPL-2.1-or-later),
/// Copyright 2025 Brendan Shanks for CodeWeavers.
pub unsafe extern "win64" fn XInputGetDSoundAudioDeviceGuids(
    user: u32,
    render: *mut crate::types::GUID,
    capture: *mut crate::types::GUID,
) -> u32 {
    if render.is_null() || capture.is_null() {
        return 160; // ERROR_BAD_ARGUMENTS
    }
    let mut state = shared::State::default();
    let status = shared::XInputGetState(user, &mut state);
    if status != 0 {
        return status;
    }
    const GUID_NULL: crate::types::GUID = crate::types::GUID {
        data1: 0,
        data2: 0,
        data3: 0,
        data4: [0; 8],
    };
    render.write_unaligned(GUID_NULL);
    capture.write_unaligned(GUID_NULL);
    0
}
