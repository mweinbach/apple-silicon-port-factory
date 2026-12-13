//! xinput9_1_0.dll. Export availability follows Wine 12.0-rc2
//! dlls/xinput9_1_0/xinput9_1_0.spec (LGPL-2.1-or-later).
//! Winebuild assigns the unnamed ordinals in declaration order starting
//! at 1 (tools/winebuild/parser.c, assign_ordinals).

use super::xinput1_4 as shared;

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export {
        name: "XInputGetCapabilities",
        ptr: crate::Ptr(shared::XInputGetCapabilities as *const ()),
    },
    crate::Export {
        name: "XInputGetDSoundAudioDeviceGuids",
        ptr: crate::Ptr(super::xinput1_3::XInputGetDSoundAudioDeviceGuids as *const ()),
    },
    crate::Export {
        name: "XInputSetState",
        ptr: crate::Ptr(shared::XInputSetState as *const ()),
    },
    crate::Export {
        name: "XInputGetState",
        ptr: crate::Ptr(shared::XInputGetState as *const ()),
    },
];

pub static ORDINALS: &[(u16, &str)] = &[
    (1, "XInputGetCapabilities"),
    (2, "XInputGetDSoundAudioDeviceGuids"),
    (3, "XInputSetState"),
    (4, "XInputGetState"),
];
