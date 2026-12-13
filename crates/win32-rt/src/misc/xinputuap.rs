//! xinputuap.dll. Export availability follows Wine 12.0-rc2
//! dlls/xinputuap/xinputuap.spec (LGPL-2.1-or-later).

use super::xinput1_4 as shared;

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export {
        name: "DllMain",
        ptr: crate::Ptr(shared::DllMain as *const ()),
    },
    crate::Export {
        name: "XInputEnable",
        ptr: crate::Ptr(shared::XInputEnable as *const ()),
    },
    crate::Export {
        name: "XInputGetAudioDeviceIds",
        ptr: crate::Ptr(shared::XInputGetAudioDeviceIds as *const ()),
    },
    crate::Export {
        name: "XInputGetBatteryInformation",
        ptr: crate::Ptr(shared::XInputGetBatteryInformation as *const ()),
    },
    crate::Export {
        name: "XInputGetCapabilities",
        ptr: crate::Ptr(shared::XInputGetCapabilities as *const ()),
    },
    crate::Export {
        name: "XInputGetKeystroke",
        ptr: crate::Ptr(shared::XInputGetKeystroke as *const ()),
    },
    crate::Export {
        name: "XInputGetState",
        ptr: crate::Ptr(shared::XInputGetState as *const ()),
    },
    crate::Export {
        name: "XInputSetState",
        ptr: crate::Ptr(shared::XInputSetState as *const ()),
    },
];

pub static ORDINALS: &[(u16, &str)] = &[
    (1, "DllMain"),
    (2, "XInputEnable"),
    (3, "XInputGetAudioDeviceIds"),
    (4, "XInputGetBatteryInformation"),
    (5, "XInputGetCapabilities"),
    (6, "XInputGetKeystroke"),
    (7, "XInputGetState"),
    (8, "XInputSetState"),
];
