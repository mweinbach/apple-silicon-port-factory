//! Check the actual process after the last shader request and GPU submission.

pub fn assert_no_converters() {
    // <mach-o/dyld.h>
    unsafe extern "C" {
        fn _dyld_image_count() -> u32;
        fn _dyld_get_image_name(index: u32) -> *const std::ffi::c_char;
    }
    for i in 0..unsafe { _dyld_image_count() } {
        let ptr = unsafe { _dyld_get_image_name(i) };
        if !ptr.is_null() {
            let name = unsafe { std::ffi::CStr::from_ptr(ptr) }
                .to_string_lossy()
                .to_ascii_lowercase();
            assert!(
                !name.contains("libmetalirconverter") && !name.contains("libdxilconv"),
                "strict or cache-only process loaded {name}"
            );
        }
    }
    eprintln!("dyld has neither converter loaded");
}
