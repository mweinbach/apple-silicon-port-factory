//! OpenCL 1.2. ABI verified against the Khronos host API, the Apple SDK's
//! OpenCL/{cl,cl_gl}.h and Wine 12.0-rc2 dlls/opencl/opencl.spec. In Win64
//! size_t, intptr_t and bitfields are eight bytes, even where the spec file
//! spells a size parameter "long". Opaque handles are never dereferenced here.
use super::cpu_fallback::commands as cpu;
use super::*;
use std::ptr::{null, null_mut};
pub(super) type Handle = *mut c_void;
pub(super) type Handles = *const Handle;
pub(super) type Out = *mut Handle;
pub(super) type Input = *const c_void;
pub(super) type Triple = *const usize;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Kind {
    Context,
    Device,
    Queue,
    Mem,
    Image,
    Program,
    Kernel,
    Event,
    Profile,
    Sampler,
}
impl Kind {
    pub(super) fn error(self) -> i32 {
        match self {
            Self::Context => CL_INVALID_CONTEXT,
            Self::Device => CL_INVALID_DEVICE,
            Self::Queue => CL_INVALID_COMMAND_QUEUE,
            Self::Mem | Self::Image => CL_INVALID_MEM_OBJECT,
            Self::Program => CL_INVALID_PROGRAM,
            Self::Kernel => CL_INVALID_KERNEL,
            Self::Event | Self::Profile => CL_INVALID_EVENT,
            Self::Sampler => CL_INVALID_SAMPLER,
        }
    }
}

pub(super) unsafe fn fail(err: *mut i32, code: i32) -> Handle {
    write_opt(err, code);
    null_mut()
}

pub(super) fn readable<T>(ptr: *const T, count: usize) -> bool {
    !ptr.is_null()
        && count
            .checked_mul(std::mem::size_of::<T>())
            .is_some_and(|bytes| {
                bytes <= isize::MAX as usize
                    && crate::kernel32::memory::inaccessible(ptr as usize, bytes, false).is_none()
            })
}

pub(super) fn writable<T>(ptr: *mut T, count: usize) -> bool {
    !ptr.is_null()
        && count
            .checked_mul(std::mem::size_of::<T>())
            .is_some_and(|bytes| {
                bytes <= isize::MAX as usize
                    && crate::kernel32::memory::inaccessible(ptr as usize, bytes, true).is_none()
            })
}

unsafe fn array<T: Copy>(ptr: *const T, n: u32, invalid: i32) -> Result<Vec<T>, i32> {
    if n == 0 && ptr.is_null() {
        return Ok(vec![]);
    }
    if n == 0 || n > 1 << 20 || !readable(ptr, n as usize) {
        return Err(invalid);
    }
    Ok((0..n as usize)
        .map(|i| ptr.add(i).read_unaligned())
        .collect())
}

pub(super) unsafe fn handles(n: u32, ptr: Handles, invalid: i32) -> Result<Vec<Handle>, i32> {
    let list = array(ptr, n, invalid)?;
    if list.iter().any(|h| h.is_null()) {
        return Err(invalid);
    }
    Ok(list)
}

#[cfg(target_os = "macos")]
fn input<T>(a: &[T]) -> *const T {
    if a.is_empty() {
        null()
    } else {
        a.as_ptr()
    }
}

pub(super) unsafe fn callback(addr: usize, a: usize, b: usize, c: usize) {
    let _ = crate::teb::current(); // OpenCL workers can be foreign host threads.
    if !crate::kernel32::threadpool::valid_callback(addr) {
        log::warn!("opencl: callback target is no longer callable");
        return;
    }
    let error = crate::teb::last_error();
    crate::call_guest8(addr, a as u64, b as u64, c as u64, 0, 0, 0, 0, 0);
    crate::teb::set_last_error(error);
}

// Optional symbols must not make a working core backend disappear. Resolve
// each once against the framework handle retained for the process lifetime.
#[cfg(target_os = "macos")]
macro_rules! host {
    ($cl:expr,$func:ident($($arg:ty),* $(,)?) -> $ret:ty, $fallback:expr) => {{
        type F=unsafe extern "C" fn($($arg),*)->$ret;
        static FNC:std::sync::OnceLock<Option<F>>=std::sync::OnceLock::new();
        let Some(f)=*FNC.get_or_init(||native::sym::<F>($cl._handle as Handle,
            std::ffi::CStr::from_bytes_with_nul_unchecked(concat!(stringify!($func),"\0").as_bytes()))) else {
            log::warn!(concat!("OpenCL.framework does not export ",stringify!($func)));
            return $fallback;
        };
        f
    }};
    ($cl:expr,$func:ident($($arg:ty),* $(,)?)) => {
        host!($cl,$func($($arg),*) -> i32, CL_INVALID_OPERATION)
    };
    ($cl:expr,$func:ident($($arg:ty),* $(,)?),$err:expr) => {
        host!($cl,$func($($arg),*) -> Handle, fail($err,CL_INVALID_OPERATION))
    };
}
macro_rules! status {
    ($exp:expr) => {
        match $exp {
            Ok(val) => val,
            Err(e) => return e,
        }
    };
}
macro_rules! created {
    ($exp:expr,$err:expr) => {
        match $exp {
            Ok(val) => val,
            Err(e) => return fail($err, e),
        }
    };
}

#[cfg(target_os = "macos")]
unsafe fn create(err: *mut i32, call: impl FnOnce(*mut i32) -> Handle) -> Handle {
    let mut code = CL_INVALID_OPERATION;
    let obj = call(&mut code);
    write_opt(err, code);
    obj
}

#[cfg(target_os = "macos")]
unsafe fn enqueued(n: u32, wait: Handles, out: Out, call: impl FnOnce(Handles, Out) -> i32) -> i32 {
    let deps = status!(handles(n, wait, CL_INVALID_EVENT_WAIT_LIST));
    let mut result = null_mut();
    let code = call(
        input(&deps),
        if out.is_null() {
            null_mut()
        } else {
            &mut result
        },
    );
    if code == CL_SUCCESS {
        write_opt(out, result);
    }
    code
}

#[cfg(target_os = "macos")]
unsafe fn counted<T: Copy + Default>(
    n: u32,
    values: *mut T,
    count: *mut u32,
    call: impl FnOnce(*mut T, *mut u32) -> i32,
) -> i32 {
    if (values.is_null() && count.is_null()) || (!values.is_null() && (n == 0 || n > 1 << 20)) {
        return CL_INVALID_VALUE;
    }
    let mut items = vec![T::default(); if values.is_null() { 0 } else { n as usize }];
    let mut actual = 0;
    let code = call(
        if items.is_empty() {
            null_mut()
        } else {
            items.as_mut_ptr()
        },
        &mut actual,
    );
    if code == CL_SUCCESS {
        for (i, &item) in items.iter().take(actual as usize).enumerate() {
            values.add(i).write_unaligned(item);
        }
        write_opt(count, actual);
    }
    code
}

mod buffers;
mod images;
mod objects;
mod programs;
pub use buffers::*;
pub use images::*;
pub use objects::*;
pub use programs::*;

#[cfg(test)]
mod tests;
