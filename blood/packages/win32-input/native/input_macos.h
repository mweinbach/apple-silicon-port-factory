#ifndef ASPF_WIN32_INPUT_MACOS_H
#define ASPF_WIN32_INPUT_MACOS_H

/*
 * Clean-room MIT/Apache-2.0 Apple GameController, CoreHaptics, and macOS
 * IOHIDManager bridge for `win32_input`.
 *
 * Threading:
 *   - No entrypoint ever calls `dispatch_sync`.
 *   - All public functions are safe to call from any thread.
 *   - `aspf_in_start` / `aspf_in_stop` are explicit and idempotent; before
 *     `aspf_in_start`, no GameController or IOHIDManager resources are touched.
 *   - On macOS, `IOHIDManager` runs on a dedicated `CFRunLoop` pthread; on
 *     non-macOS Apple targets (iOS/iPadOS), HID entrypoints return 0 /
 *     `ASPF_IN_ERR_UNSUPPORTED` while GameController + CoreHaptics remain live.
 */

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define ASPF_IN_ABI_VERSION          1u
#define ASPF_IN_MAX_GAMEPADS         4u
#define ASPF_IN_MAX_HID_DEVICES      64u
#define ASPF_IN_MAX_REPORT_BYTES     512u
#define ASPF_IN_STR_CAP              128u
#define ASPF_IN_PATH_CAP             256u
#define ASPF_IN_CONTAINER_CAP        64u

#define ASPF_IN_OK                   0
#define ASPF_IN_ERR_INVALID         -1
#define ASPF_IN_ERR_NOT_FOUND       -2
#define ASPF_IN_ERR_UNSUPPORTED     -3
#define ASPF_IN_ERR_TOO_SMALL       -4
#define ASPF_IN_ERR_IO              -5
#define ASPF_IN_ERR_OBJC            -6
#define ASPF_IN_ERR_NOT_STARTED     -7

/* XInput-compatible button bits. */
#define ASPF_IN_BTN_DPAD_UP          0x0001u
#define ASPF_IN_BTN_DPAD_DOWN        0x0002u
#define ASPF_IN_BTN_DPAD_LEFT        0x0004u
#define ASPF_IN_BTN_DPAD_RIGHT       0x0008u
#define ASPF_IN_BTN_START            0x0010u
#define ASPF_IN_BTN_BACK             0x0020u
#define ASPF_IN_BTN_LEFT_THUMB       0x0040u
#define ASPF_IN_BTN_RIGHT_THUMB      0x0080u
#define ASPF_IN_BTN_LEFT_SHOULDER    0x0100u
#define ASPF_IN_BTN_RIGHT_SHOULDER   0x0200u
#define ASPF_IN_BTN_GUIDE            0x0400u
#define ASPF_IN_BTN_A                0x1000u
#define ASPF_IN_BTN_B                0x2000u
#define ASPF_IN_BTN_X                0x4000u
#define ASPF_IN_BTN_Y                0x8000u

/* XInput-compatible battery type/level constants. */
#define ASPF_IN_BAT_DISCONNECTED     0u
#define ASPF_IN_BAT_WIRED            1u
#define ASPF_IN_BAT_ALKALINE         2u
#define ASPF_IN_BAT_NIMH             3u
#define ASPF_IN_BAT_UNKNOWN          255u

#define ASPF_IN_BAT_LVL_EMPTY        0u
#define ASPF_IN_BAT_LVL_LOW          1u
#define ASPF_IN_BAT_LVL_MEDIUM       2u
#define ASPF_IN_BAT_LVL_FULL         3u

/* Gamepad slot snapshot (156 bytes, align 4, zero implicit padding). */
typedef struct AspfInGamepadSnapshot {
    uint32_t connected;
    uint16_t buttons;
    uint8_t  left_trigger;
    uint8_t  right_trigger;
    int16_t  thumb_lx;
    int16_t  thumb_ly;
    int16_t  thumb_rx;
    int16_t  thumb_ry;
    uint8_t  battery_type;
    uint8_t  battery_level;
    uint8_t  is_wireless;
    uint8_t  is_sony_hid;
    uint16_t vendor_id;
    uint16_t product_id;
    uint32_t name_len;
    uint8_t  name_utf8[ASPF_IN_STR_CAP];
} AspfInGamepadSnapshot;

/* HID device descriptor (752 bytes, align 8, zero implicit padding). */
typedef struct AspfInHidDeviceInfo {
    uint64_t device_id;
    uint16_t vendor_id;
    uint16_t product_id;
    uint16_t version_number;
    uint16_t usage_page;
    uint16_t usage;
    uint16_t input_report_len;
    uint16_t output_report_len;
    uint16_t feature_report_len;
    uint32_t path_len;
    uint32_t serial_len;
    uint32_t product_len;
    uint32_t manufacturer_len;
    uint32_t container_id_len;
    uint32_t reserved;
    uint8_t  path_utf8[ASPF_IN_PATH_CAP];
    uint8_t  serial_utf8[ASPF_IN_STR_CAP];
    uint8_t  product_utf8[ASPF_IN_STR_CAP];
    uint8_t  manufacturer_utf8[ASPF_IN_STR_CAP];
    uint8_t  container_id_utf8[ASPF_IN_CONTAINER_CAP];
} AspfInHidDeviceInfo;

/* Host rumble callback (`left`/`right` motor speeds 0..65535) for slot 0 fallback. */
typedef void (*AspfInRumbleCallback)(uint16_t left_u16, uint16_t right_u16);

/* Virtual slot-0 touch-overlay gamepad snapshot (20 bytes, align 4, zero padding). */
typedef struct AspfInVirtualGamepad {
    uint32_t connected;
    uint32_t packet;
    uint16_t buttons;
    uint8_t  left_trigger;
    uint8_t  right_trigger;
    int16_t  thumb_lx;
    int16_t  thumb_ly;
    int16_t  thumb_rx;
    int16_t  thumb_ry;
} AspfInVirtualGamepad;

#if defined(__STDC_VERSION__) && __STDC_VERSION__ >= 201112L
_Static_assert(sizeof(AspfInGamepadSnapshot) == 156u, "AspfInGamepadSnapshot must be 156 bytes");
_Static_assert(offsetof(AspfInGamepadSnapshot, buttons) == 4u, "buttons offset");
_Static_assert(offsetof(AspfInGamepadSnapshot, thumb_lx) == 8u, "thumb_lx offset");
_Static_assert(offsetof(AspfInGamepadSnapshot, battery_type) == 16u, "battery_type offset");
_Static_assert(offsetof(AspfInGamepadSnapshot, name_len) == 24u, "name_len offset");
_Static_assert(offsetof(AspfInGamepadSnapshot, name_utf8) == 28u, "name_utf8 offset");

_Static_assert(sizeof(AspfInHidDeviceInfo) == 752u, "AspfInHidDeviceInfo must be 752 bytes");
_Static_assert(offsetof(AspfInHidDeviceInfo, vendor_id) == 8u, "vendor_id offset");
_Static_assert(offsetof(AspfInHidDeviceInfo, path_len) == 24u, "path_len offset");
_Static_assert(offsetof(AspfInHidDeviceInfo, path_utf8) == 48u, "path_utf8 offset");
_Static_assert(offsetof(AspfInHidDeviceInfo, serial_utf8) == 304u, "serial_utf8 offset");
_Static_assert(offsetof(AspfInHidDeviceInfo, product_utf8) == 432u, "product_utf8 offset");
_Static_assert(offsetof(AspfInHidDeviceInfo, manufacturer_utf8) == 560u, "manufacturer_utf8 offset");
_Static_assert(offsetof(AspfInHidDeviceInfo, container_id_utf8) == 688u, "container_id_utf8 offset");

_Static_assert(sizeof(AspfInVirtualGamepad) == 20u, "AspfInVirtualGamepad must be 20 bytes");
_Static_assert(offsetof(AspfInVirtualGamepad, packet) == 4u, "packet offset");
_Static_assert(offsetof(AspfInVirtualGamepad, buttons) == 8u, "buttons offset");
_Static_assert(offsetof(AspfInVirtualGamepad, thumb_lx) == 12u, "thumb_lx offset");
#endif

uint32_t aspf_in_abi_version(void);
int32_t  aspf_in_start(void);
int32_t  aspf_in_stop(void);

int32_t  aspf_in_gamepad_snapshot(uint32_t slot, AspfInGamepadSnapshot *out);
int32_t  aspf_in_gamepad_rumble(uint32_t slot, uint16_t left_u16, uint16_t right_u16);

/* Virtual slot-0 gamepad override, host rumble callback, and periodic poll tick. */
void     aspf_in_set_virtual_gamepad(int32_t connected, uint16_t buttons,
                                     uint8_t left_trigger, uint8_t right_trigger,
                                     int16_t thumb_lx, int16_t thumb_ly,
                                     int16_t thumb_rx, int16_t thumb_ry);
int32_t  aspf_in_get_virtual_gamepad(AspfInVirtualGamepad *out);
void     aspf_in_set_rumble_callback(uint64_t cb_raw);
void     aspf_in_set_rumble_callback_fn(AspfInRumbleCallback cb);
int32_t  aspf_in_has_rumble_callback(void);
int32_t  aspf_in_dispatch_host_rumble(uint16_t left_u16, uint16_t right_u16);
void     aspf_in_tick(void);
void     aspf_in_start_for_host_surface(void);

uint32_t aspf_in_hid_device_count(void);
int32_t  aspf_in_hid_device_info(uint32_t idx, AspfInHidDeviceInfo *out_info);
int32_t  aspf_in_hid_report_descriptor(uint32_t idx, uint8_t *out_buf,
                                       uint32_t cap, uint32_t *out_len);
int32_t  aspf_in_hid_read_input_report(uint32_t idx, uint8_t report_id,
                                       uint8_t *out_buf, uint32_t cap,
                                       uint32_t *out_len);
int32_t  aspf_in_hid_write_output_report(uint32_t idx, const uint8_t *buf, uint32_t len);
int32_t  aspf_in_hid_get_feature_report(uint32_t idx, uint8_t report_id,
                                        uint8_t *out_buf, uint32_t cap,
                                        uint32_t *out_len);
int32_t  aspf_in_hid_set_feature_report(uint32_t idx, const uint8_t *buf, uint32_t len);

#ifdef __cplusplus
}
#endif

#endif /* ASPF_WIN32_INPUT_MACOS_H */
