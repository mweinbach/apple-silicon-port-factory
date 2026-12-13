//! HID string indices are device-specific. USB's iManufacturer, iProduct and
//! iSerialNumber are not guaranteed to be 1, 2, 3. Match the USB ancestor of
//! the IOHID service, not another device with the same vendor and product IDs.
//!
//! References: macOS SDK IOKitLib.h, usb/IOUSBHostFamilyDefinitions.h,
//! Windows SDK hidsdi.h (HidD_GetIndexedString).

use super::DeviceDesc;

#[cfg(any(target_os = "macos", test))]
pub(super) fn select(desc: &DeviceDesc, indices: [Option<u8>; 3], index: u8) -> Option<String> {
    if desc.bluetooth || index == 0 {
        return None;
    }
    let labels = [&desc.manufacturer, &desc.product, &desc.serial];
    indices.into_iter().zip(labels).find_map(|(slot, label)| {
        if slot == Some(index) {
            label.clone()
        } else {
            None
        }
    })
}

#[cfg(not(target_os = "macos"))]
pub(super) fn usb_string(_: &DeviceDesc, _: u8) -> Option<String> {
    None
}

#[cfg(target_os = "macos")]
pub(super) fn usb_string(desc: &DeviceDesc, index: u8) -> Option<String> {
    if desc.bluetooth || index == 0 || desc.id == 0 {
        return None;
    }
    select(desc, registry::indices(desc)?, index)
}

#[cfg(target_os = "macos")]
mod registry {
    use super::*;
    use std::ffi::{c_char, c_void, CStr};
    use std::ptr;

    type CFRef = *const c_void;
    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        fn IORegistryEntryIDMatching(id: u64) -> CFRef;
        fn IOServiceGetMatchingService(port: u32, matching: CFRef) -> u32;
        fn IORegistryEntryGetParentEntry(entry: u32, plane: *const c_char, parent: *mut u32)
            -> i32;
        fn IORegistryEntryCreateCFProperty(
            entry: u32,
            key: CFRef,
            alloc: CFRef,
            options: u32,
        ) -> CFRef;
        fn IOObjectConformsTo(object: u32, name: *const c_char) -> i32;
        fn IOObjectRelease(object: u32) -> i32;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFStringCreateWithCString(alloc: CFRef, string: *const c_char, encoding: u32) -> CFRef;
        fn CFGetTypeID(object: CFRef) -> usize;
        fn CFNumberGetTypeID() -> usize;
        fn CFNumberGetValue(number: CFRef, kind: isize, value: *mut c_void) -> u8;
        fn CFRelease(object: CFRef);
    }

    struct Entry(u32);
    impl Drop for Entry {
        fn drop(&mut self) {
            unsafe {
                IOObjectRelease(self.0);
            }
        }
    }

    impl Entry {
        unsafe fn number(&self, key: &CStr) -> Option<u16> {
            const UTF8: u32 = 0x0800_0100;
            const SINT64: isize = 4;
            let key = CFStringCreateWithCString(ptr::null(), key.as_ptr(), UTF8);
            if key.is_null() {
                return None;
            }
            let property = IORegistryEntryCreateCFProperty(self.0, key, ptr::null(), 0);
            CFRelease(key);
            if property.is_null() {
                return None;
            }
            let mut value = 0i64;
            let valid = CFGetTypeID(property) == CFNumberGetTypeID()
                && CFNumberGetValue(property, SINT64, (&mut value as *mut i64).cast()) != 0;
            CFRelease(property);
            if valid {
                u16::try_from(value).ok()
            } else {
                None
            }
        }
    }

    pub(super) fn indices(desc: &DeviceDesc) -> Option<[Option<u8>; 3]> {
        unsafe {
            let matching = IORegistryEntryIDMatching(desc.id);
            if matching.is_null() {
                return None;
            }
            // IOServiceGetMatchingService consumes its matching dictionary.
            let service = IOServiceGetMatchingService(0, matching);
            if service == 0 {
                return None;
            }
            let mut entry = Entry(service);
            loop {
                if IOObjectConformsTo(entry.0, c"IOUSBHostDevice".as_ptr()) != 0
                    || IOObjectConformsTo(entry.0, c"IOUSBDevice".as_ptr()) != 0
                {
                    if entry.number(c"idVendor")? != desc.vendor_id
                        || entry.number(c"idProduct")? != desc.product_id
                    {
                        return None;
                    }
                    return Some(
                        [c"iManufacturer", c"iProduct", c"iSerialNumber"]
                            .map(|key| entry.number(key).and_then(|n| u8::try_from(n).ok())),
                    );
                }
                let mut parent = 0;
                if IORegistryEntryGetParentEntry(entry.0, c"IOService".as_ptr(), &mut parent) != 0
                    || parent == 0
                {
                    return None;
                }
                entry = Entry(parent);
            }
        }
    }
}
