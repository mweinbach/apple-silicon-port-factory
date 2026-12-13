//! HID string indices are device-specific. USB's iManufacturer, iProduct and
//! iSerialNumber are not guaranteed to be 1, 2, 3. A USB composite device
//! can also supply iInterface on the specific HID function. Match the actual
//! IOHID service's USB ancestors, including its own interface on that device.
//!
//! References: macOS SDK IOKitLib.h, usb/IOUSBHostFamilyDefinitions.h,
//! Windows SDK hidsdi.h (HidD_GetIndexedString and HidD_GetProductString).

use super::DeviceDesc;

#[cfg(any(target_os = "macos", test))]
pub(super) fn select(
    desc: &DeviceDesc,
    indices: [Option<u8>; 3],
    interface: Option<(u8, String)>,
    index: u8,
) -> Option<String> {
    if desc.bluetooth || index == 0 {
        return None;
    }
    if let Some((slot, name)) = interface {
        if slot == index {
            return Some(name);
        }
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
    let (indices, interface) = registry::strings(desc)?;
    select(desc, indices, interface, index)
}

/// Borrow the matched USB device only while its registry entry is alive.
/// Require a concrete HID interface below that same ancestor on composite USB devices.
#[cfg(target_os = "macos")]
pub(super) fn with_hid_interface<T>(
    desc: &DeviceDesc,
    read: impl FnOnce(u32, u8) -> T,
) -> Option<T> {
    if desc.bluetooth || desc.id == 0 {
        return None;
    }
    registry::with_hid_interface(desc, read)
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
        fn CFStringGetTypeID() -> usize;
        fn CFStringGetLength(string: CFRef) -> isize;
        fn CFStringGetCString(string: CFRef, buf: *mut u8, len: isize, encoding: u32) -> u8;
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
        unsafe fn property<T>(&self, key: &CStr, read: impl FnOnce(CFRef) -> Option<T>) -> Option<T> {
            const UTF8: u32 = 0x0800_0100;
            let key = CFStringCreateWithCString(ptr::null(), key.as_ptr(), UTF8);
            if key.is_null() {
                return None;
            }
            let property = IORegistryEntryCreateCFProperty(self.0, key, ptr::null(), 0);
            CFRelease(key);
            if property.is_null() {
                return None;
            }
            let value = read(property);
            CFRelease(property);
            value
        }

        unsafe fn number(&self, key: &CStr) -> Option<u16> {
            self.property(key, |property| {
                const SINT64: isize = 4;
                let mut value = 0i64;
                if CFGetTypeID(property) != CFNumberGetTypeID()
                    || CFNumberGetValue(property, SINT64, (&mut value as *mut i64).cast()) == 0
                {
                    return None;
                }
                u16::try_from(value).ok()
            })
        }

        unsafe fn interface_string(&self) -> Option<(u8, String)> {
            let index = u8::try_from(self.number(c"iInterface")?).ok()?;
            if index == 0 {
                return None;
            }
            self.property(c"kUSBString", |property| {
                if CFGetTypeID(property) != CFStringGetTypeID() {
                    return None;
                }
                // USB's one-byte descriptor length leaves at most 126 UTF-16
                // code units. Reject embedded NULs and truncated conversions.
                let units = usize::try_from(CFStringGetLength(property)).ok()?;
                if !(1..=126).contains(&units) {
                    return None;
                }
                let mut text = [0u8; 126 * 3 + 1];
                if CFStringGetCString(property, text.as_mut_ptr(), text.len() as isize, 0x0800_0100) == 0 {
                    return None;
                }
                let name = CStr::from_bytes_until_nul(&text).ok()?.to_str().ok()?;
                (name.encode_utf16().count() == units).then(|| (index, name.to_owned()))
            })
        }
    }

    pub(super) fn strings(desc: &DeviceDesc) -> Option<([Option<u8>; 3], Option<(u8, String)>)> {
        let (entry, interface) = device(desc)?;
        let slots = [c"iManufacturer", c"iProduct", c"iSerialNumber"]
            .map(|key| unsafe { entry.number(key) }.and_then(|n| u8::try_from(n).ok()));
        let name = interface.and_then(|iface| unsafe { iface.interface_string() });
        Some((slots, name))
    }

    pub(super) fn with_hid_interface<T>(
        desc: &DeviceDesc,
        read: impl FnOnce(u32, u8) -> T,
    ) -> Option<T> {
        let (entry, interface) = device(desc)?;
        let number = u8::try_from(unsafe { interface?.number(c"bInterfaceNumber")? }).ok()?;
        Some(read(entry.0, number))
    }

    fn device(desc: &DeviceDesc) -> Option<(Entry, Option<Entry>)> {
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
            let mut interface = None;
            loop {
                if IOObjectConformsTo(entry.0, c"IOUSBHostDevice".as_ptr()) != 0
                    || IOObjectConformsTo(entry.0, c"IOUSBDevice".as_ptr()) != 0
                {
                    if entry.number(c"idVendor")? != desc.vendor_id
                        || entry.number(c"idProduct")? != desc.product_id
                    {
                        return None;
                    }
                    return Some((entry, interface));
                }
                let mut parent = 0;
                if IORegistryEntryGetParentEntry(entry.0, c"IOService".as_ptr(), &mut parent) != 0
                    || parent == 0
                {
                    return None;
                }
                if interface.is_none()
                    && (IOObjectConformsTo(entry.0, c"IOUSBHostInterface".as_ptr()) != 0
                        || IOObjectConformsTo(entry.0, c"IOUSBInterface".as_ptr()) != 0)
                    && entry.number(c"bInterfaceClass") == Some(3)
                {
                    interface = Some(entry);
                }
                entry = Entry(parent);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interface_names_belong_to_their_own_nonzero_index() {
        let desc = DeviceDesc {
            product: Some("Composite".into()),
            ..DeviceDesc::default()
        };
        let get = |device: &DeviceDesc, index| {
            select(device, [None, Some(40), None], Some((7, "Gamepad".into())), index)
        };
        assert_eq!(get(&desc, 0), None);
        assert_eq!(get(&desc, 1), None);
        assert_eq!(get(&desc, 7).as_deref(), Some("Gamepad"));
        assert_eq!(get(&desc, 40).as_deref(), Some("Composite"));
        let other = DeviceDesc { bluetooth: true, ..desc };
        assert_eq!(get(&other, 7), None);
        assert_eq!(get(&other, 40), None);
    }
}
