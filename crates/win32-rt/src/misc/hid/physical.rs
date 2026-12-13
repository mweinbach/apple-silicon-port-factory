//! Optional HID physical descriptor, distinct from the report descriptor.
//!
//! Windows SDK hidsdi.h and hidclass.h (IOCTL_GET_PHYSICAL_DESCRIPTOR).
//! USB HID 1.11 sections 6.2.1, 6.2.3 and 7.1.1 define the HID descriptor,
//! the physical descriptor directory at index 0,
//! then the sets starting at index 1. HidD has no argument to select a set.
//! Restrict USB to an unambiguous single set until we can verify the Windows
//! layout for devices with alternate mappings.

use super::{err, DeviceDesc};

#[cfg(not(target_os = "macos"))]
pub(super) fn read(_: &DeviceDesc, _: usize) -> Result<Vec<u8>, u32> {
    Err(err::ERROR_NOT_SUPPORTED)
}

#[cfg(target_os = "macos")]
pub(super) fn read(desc: &DeviceDesc, capacity: usize) -> Result<Vec<u8>, u32> {
    super::indexed::with_hid_interface(desc, |service, interface| {
        let device = usb::Device::for_service(service)?;
        advertised_set(capacity, |kind, data| device.get(interface, kind, data))
    })
    .ok_or(err::ERROR_NOT_SUPPORTED)?
}

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
enum Descriptor {
    Hid = 0x2100,
    PhysicalDirectory = 0x2300,
    PhysicalSet = 0x2301,
}

// Most HID devices have only the required report descriptor. Check the
// class descriptor before sending an optional request that could stall
// endpoint zero on hardware that never advertised a physical descriptor.
#[cfg(any(target_os = "macos", test))]
fn advertised_set(
    capacity: usize,
    mut get: impl FnMut(Descriptor, &mut [u8]) -> Result<usize, u32>,
) -> Result<Vec<u8>, u32> {
    let mut hid = [0u8; u8::MAX as usize];
    let received = get(Descriptor::Hid, &mut hid)?;
    if received < 9
        || received != hid[0] as usize
        || hid[1] != 0x21
        || received != 6 + 3 * hid[5] as usize
        || hid[6] != 0x22
    {
        return Err(err::ERROR_INVALID_DATA);
    }
    let mut physical = hid[9..received].chunks_exact(3).filter(|d| d[0] == 0x23);
    let Some(first) = physical.next() else {
        return Err(err::ERROR_NOT_SUPPORTED);
    };
    if u16::from_le_bytes([first[1], first[2]]) < 3 {
        return Err(err::ERROR_INVALID_DATA);
    }
    if physical.next().is_some() {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    single_set(capacity, get)
}

#[cfg(any(target_os = "macos", test))]
fn single_set(
    capacity: usize,
    mut get: impl FnMut(Descriptor, &mut [u8]) -> Result<usize, u32>,
) -> Result<Vec<u8>, u32> {
    let mut header = [0u8; 3];
    if get(Descriptor::PhysicalDirectory, &mut header)? != header.len() {
        return Err(err::ERROR_INVALID_DATA);
    }
    if header[0] != 1 {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let len = u16::from_le_bytes([header[1], header[2]]) as usize;
    // One bPhysicalInfo followed by one or more two-byte designator / flags pairs.
    if len < 3 || len % 2 == 0 {
        return Err(err::ERROR_INVALID_DATA);
    }
    if len > capacity {
        return Err(err::ERROR_INSUFFICIENT_BUFFER);
    }
    let mut data = vec![0; len];
    if get(Descriptor::PhysicalSet, &mut data)? != len {
        return Err(err::ERROR_INVALID_DATA);
    }
    Ok(data)
}

#[cfg(target_os = "macos")]
mod usb {
    use super::super::{err, ERROR_DEVICE_NOT_CONNECTED, ERROR_IO_DEVICE, ERROR_SEM_TIMEOUT};
    use super::Descriptor;
    use std::ffi::c_void;
    use std::ptr;

    // macOS SDK IOKit/IOCFPlugIn.h, usb/IOUSBLib.h and usb/USB.h.
    // IOUSBDeviceInterface182::DeviceRequestTO supports non-mutating control
    // reads without opening or seizing the device from its active HID driver.
    #[repr(C)]
    struct Uuid([u8; 16]);
    const CLIENT: Uuid = Uuid([
        0x9d, 0xc7, 0xb7, 0x80, 0x9e, 0xc0, 0x11, 0xd4, 0xa5, 0x4f, 0x00, 0x0a, 0x27, 0x05, 0x28,
        0x61,
    ]);
    const PLUGIN: Uuid = Uuid([
        0xc2, 0x44, 0xe8, 0x58, 0x10, 0x9c, 0x11, 0xd4, 0x91, 0xd4, 0x00, 0x50, 0xe4, 0xc6, 0x42,
        0x6f,
    ]);
    const DEVICE_182: Uuid = Uuid([
        0x15, 0x2f, 0xc4, 0x96, 0x48, 0x91, 0x11, 0xd5, 0x9d, 0x52, 0x00, 0x0a, 0x27, 0x80, 0x1e,
        0x86,
    ]);

    type CFRef = *const c_void;
    type Plugin = *mut *const PluginVtbl;
    type DevicePtr = *mut *const DeviceVtbl;
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFUUIDCreateFromUUIDBytes(alloc: CFRef, bytes: Uuid) -> CFRef;
        fn CFRelease(object: CFRef);
    }
    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        fn IOCreatePlugInInterfaceForService(
            service: u32,
            plugin_id: CFRef,
            interface_id: CFRef,
            plugin: *mut Plugin,
            score: *mut i32,
        ) -> i32;
        fn IODestroyPlugInInterface(plugin: Plugin) -> i32;
    }

    #[repr(C)]
    struct PluginVtbl {
        _reserved: usize,
        query_interface: unsafe extern "C" fn(Plugin, Uuid, *mut DevicePtr) -> i32,
    }
    #[repr(C)]
    struct DeviceVtbl {
        _unused: [usize; 3],
        release: unsafe extern "C" fn(DevicePtr) -> u32,
        _unused_device_methods: [usize; 26],
        request_to: unsafe extern "C" fn(DevicePtr, *mut Request) -> i32,
    }
    #[repr(C)]
    struct Request {
        request_type: u8,
        request: u8,
        value: u16,
        index: u16,
        length: u16,
        data: *mut u8,
        transferred: u32,
        no_data_timeout: u32,
        completion_timeout: u32,
    }
    const _: () = assert!(std::mem::size_of::<Request>() == 32);
    const _: () = assert!(std::mem::offset_of!(Request, transferred) == 16);
    const _: () = assert!(std::mem::offset_of!(DeviceVtbl, request_to) == 30 * 8);

    // Keep the provider alive until all requests and the queried device
    // interface are finished. No Open, Seize, Reset, or Close is needed.
    struct Provider(Plugin);
    impl Drop for Provider {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { IODestroyPlugInInterface(self.0) };
            }
        }
    }

    pub(super) struct Device {
        interface: DevicePtr,
        _provider: Provider,
    }
    impl Drop for Device {
        fn drop(&mut self) {
            unsafe { ((**self.interface).release)(self.interface) };
        }
    }

    impl Device {
        pub(super) fn for_service(service: u32) -> Result<Self, u32> {
            unsafe {
                let client = CFUUIDCreateFromUUIDBytes(ptr::null(), CLIENT);
                let iid = CFUUIDCreateFromUUIDBytes(ptr::null(), PLUGIN);
                let mut plugin = ptr::null_mut();
                let mut score = 0;
                let ok = !client.is_null()
                    && !iid.is_null()
                    && IOCreatePlugInInterfaceForService(
                        service,
                        client,
                        iid,
                        &mut plugin,
                        &mut score,
                    ) == 0;
                if !client.is_null() {
                    CFRelease(client);
                }
                if !iid.is_null() {
                    CFRelease(iid);
                }
                let provider = Provider(plugin);
                if !ok || plugin.is_null() {
                    return Err(err::ERROR_NOT_SUPPORTED);
                }
                let mut device = ptr::null_mut();
                let result = ((**plugin).query_interface)(plugin, DEVICE_182, &mut device);
                if result != 0 || device.is_null() {
                    return Err(err::ERROR_NOT_SUPPORTED);
                }
                Ok(Self {
                    interface: device,
                    _provider: provider,
                })
            }
        }

        pub(super) fn get(
            &self,
            interface: u8,
            kind: Descriptor,
            data: &mut [u8],
        ) -> Result<usize, u32> {
            let mut req = Request {
                request_type: 0x81, // standard, device to host, interface
                request: 0x06,      // GET_DESCRIPTOR
                value: kind as u16,
                index: u16::from(interface),
                length: u16::try_from(data.len()).map_err(|_| err::ERROR_INVALID_PARAMETER)?,
                data: data.as_mut_ptr(),
                transferred: 0,
                no_data_timeout: 500,
                completion_timeout: 1000,
            };
            match unsafe { ((**self.interface).request_to)(self.interface, &mut req) } as u32 {
                0 if req.transferred as usize <= data.len() => Ok(req.transferred as usize),
                0 => Err(err::ERROR_INVALID_DATA),
                0xe000_02c0 | 0xe000_02d7 => Err(ERROR_DEVICE_NOT_CONNECTED),
                0xe000_02c1 | 0xe000_02e2 => Err(err::ERROR_ACCESS_DENIED),
                0xe000_02eb | 0xe000_4050 => Err(995), // ERROR_OPERATION_ABORTED
                0xe000_02d6 | 0xe000_4051 => Err(ERROR_SEM_TIMEOUT),
                0xe000_02c7 | 0xe000_02cd | 0xe000_404f => Err(err::ERROR_NOT_SUPPORTED),
                _ => Err(ERROR_IO_DEVICE),
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn physical_request_is_input_only_and_scoped_to_the_matched_interface() {
            unsafe extern "C" fn release(_: DevicePtr) -> u32 {
                0
            }
            unsafe extern "C" fn get(_: DevicePtr, request: *mut Request) -> i32 {
                let r = &mut *request;
                if (r.request_type, r.request, r.value, r.index, r.length)
                    != (0x81, 6, 0x2301, 17, 5)
                {
                    return -1;
                }
                ptr::copy_nonoverlapping([0, 1, 2, 3, 4].as_ptr(), r.data, 5);
                r.transferred = 5;
                0
            }
            let vtable = DeviceVtbl {
                _unused: [0; 3],
                release,
                _unused_device_methods: [0; 26],
                request_to: get,
            };
            let mut iface = &vtable as *const _;
            let device = Device {
                interface: &mut iface,
                _provider: Provider(ptr::null_mut()),
            };
            let mut out = [0xaa; 5];
            assert_eq!(device.get(17, Descriptor::PhysicalSet, &mut out), Ok(5));
            assert_eq!(out, [0, 1, 2, 3, 4]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_advertised_physical_sets_issue_optional_control_requests() {
        let report_only = [9, 0x21, 0x11, 1, 0, 1, 0x22, 40, 0];
        let with_physical = [12, 0x21, 0x11, 1, 0, 2, 0x22, 40, 0, 0x23, 5, 0];
        let read = |descriptor: &[u8], requests: &mut Vec<u16>| {
            advertised_set(5, |kind, out| {
                requests.push(kind as u16);
                let data: &[u8] = match kind {
                    Descriptor::Hid => descriptor,
                    Descriptor::PhysicalDirectory => &[1, 5, 0],
                    Descriptor::PhysicalSet => &[0x20, 1, 0, 2, 0],
                };
                out[..data.len()].copy_from_slice(data);
                Ok(data.len())
            })
        };
        let mut requests = Vec::new();
        assert_eq!(
            read(&report_only, &mut requests),
            Err(err::ERROR_NOT_SUPPORTED)
        );
        assert_eq!(requests, [0x2100]);
        requests.clear();
        assert_eq!(
            read(&with_physical[..11], &mut requests),
            Err(err::ERROR_INVALID_DATA)
        );
        assert_eq!(requests, [0x2100]);
        requests.clear();
        assert_eq!(
            read(&with_physical, &mut requests),
            Ok(vec![0x20, 1, 0, 2, 0])
        );
        assert_eq!(requests, [0x2100, 0x2300, 0x2301]);
    }

    #[test]
    fn physical_descriptor_requires_exact_single_set_and_complete_data() {
        let read = |header: [u8; 3], capacity: usize, returned: usize| {
            single_set(capacity, |index, bytes| {
                if index == Descriptor::PhysicalDirectory {
                    bytes.copy_from_slice(&header);
                    Ok(3)
                } else {
                    assert!(index == Descriptor::PhysicalSet);
                    bytes.copy_from_slice(&[0x20, 1, 0, 2, 0]);
                    Ok(returned)
                }
            })
        };
        assert_eq!(read([1, 5, 0], 5, 5), Ok(vec![0x20, 1, 0, 2, 0]));
        assert_eq!(read([1, 5, 0], 4, 5), Err(err::ERROR_INSUFFICIENT_BUFFER));
        assert_eq!(read([1, 5, 0], 5, 4), Err(err::ERROR_INVALID_DATA));
        assert_eq!(read([1, 4, 0], 5, 4), Err(err::ERROR_INVALID_DATA));
        assert_eq!(read([0, 5, 0], 5, 5), Err(err::ERROR_NOT_SUPPORTED));
        assert_eq!(read([2, 5, 0], 5, 5), Err(err::ERROR_NOT_SUPPORTED));
        assert_eq!(single_set(5, |_, _| Ok(2)), Err(err::ERROR_INVALID_DATA));
        assert_eq!(single_set(5, |_, _| Err(55)), Err(55));
    }
}
