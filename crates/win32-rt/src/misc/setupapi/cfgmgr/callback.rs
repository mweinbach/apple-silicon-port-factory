//! Keep the PE image containing a notification callback alive through its
//! final invocation. A process-lifetime pin would leak the module for clients
//! that create and destroy queries repeatedly.

pub(super) struct Callback {
    address: usize,
    image: Option<usize>,
}

impl Callback {
    pub(super) fn retain(address: usize) -> Option<Self> {
        if address == 0 {
            return None;
        }
        let image = if crate::has_guest_dispatcher() {
            let loader = crate::try_loader()?;
            let base = loader.module_from_address(address)?;
            // The loader retains dead image mappings for cached pointers.
            // add_ref_module atomically rejects a retired module. Also
            // reject data or dynamically allocated code with no image owner.
            if !loader.is_guest_pe_code(address) || !loader.add_ref_module(base, false) {
                return None;
            }
            Some(base)
        } else {
            // Without a guest dispatcher call_guest8 uses a native function
            // pointer. The runtime's shared validator requires executable
            // pages. Native embedders own the callback text for its lifetime.
            if !crate::kernel32::threadpool::valid_callback(address) {
                return None;
            }
            None
        };
        Some(Self { address, image })
    }

    pub(super) fn address(&self) -> usize {
        self.address
    }
}

impl Drop for Callback {
    fn drop(&mut self) {
        if let Some(base) = self.image {
            if !crate::loader().free_library(base) {
                log::warn!("Could not release the device callback module reference");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_callbacks_are_rejected_before_subscription() {
        assert!(Callback::retain(0).is_none());
        assert!(Callback::retain(1).is_none());
        if !crate::has_guest_dispatcher() {
            let data = [0x55u8; 8];
            assert!(Callback::retain(data.as_ptr() as usize).is_none());
        }
    }
}
