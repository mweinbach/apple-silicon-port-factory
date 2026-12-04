//! Minimal caller for the real guest COM slots. This test runs on ARM64, where
//! win64-abi emits C entry points for these integer/pointer-only signatures.
pub(super) use d3d12_metal::types::*;
pub(super) use dxil_metal::{RootParameter, RootParameterKind, RootSignatureDesc, RootSignatureVersion};
pub(super) use std::{
    ffi::c_void,
    ptr::{null, null_mut},
};
pub(super) use win32_rt::{
    d3d12::{self, com::*, vtables::*},
    types::{E_FAIL, E_INVALIDARG, HRESULT, S_OK},
};
use win32_rt::{
    kernel32::threads::{CloseHandle, CreateEventW, WaitForSingleObject},
    types::{FALSE, TRUE, WAIT_OBJECT_0},
};

pub(super) type P = *mut c_void;
type Slots = &'static [&'static str];

pub(super) struct Com(pub P, Slots);
impl Com {
    pub fn slot(&self, name: &str) -> usize {
        let i = self.1.iter().position(|s| *s == name).unwrap();
        unsafe {
            self.0
                .cast::<*const usize>()
                .read_unaligned()
                .add(i)
                .read_unaligned()
        }
    }
}

macro_rules! call {
    ($o:expr, $method:ident ($($arg:expr => $ty:ty),* $(,)?) -> $ret:ty) => {{
        let obj = &$o;
        let method: unsafe extern "C" fn(P, $($ty),*) -> $ret =
            unsafe { std::mem::transmute(obj.slot(stringify!($method))) };
        unsafe { method(obj.0, $($arg),*) }
    }};
}
pub(super) use call;

impl Drop for Com {
    fn drop(&mut self) {
        call!(self, Release() -> u32);
    }
}

pub(super) fn create(slots: Slots, f: impl FnOnce(*mut P) -> HRESULT) -> Com {
    let mut p = null_mut();
    let hr = f(&mut p);
    assert_eq!(hr, S_OK, "COM creation failed ({hr:#010x})");
    assert!(!p.is_null());
    Com(p, slots)
}

pub(super) fn device() -> Com {
    create(ID3D12Device14, |out| unsafe {
        d3d12::D3D12CreateDevice(null_mut(), 0xb000, &IID_ID3D12Device14, out)
    })
}

impl Com {
    pub fn reason(&self) -> HRESULT {
        call!(self, GetDeviceRemovedReason() -> HRESULT)
    }
    pub fn diagnostic(&self) -> &str {
        unsafe {
            Obj::get(self.0 as d3d12::device::PD)
                .removal_diagnostic()
                .unwrap()
        }
    }
    pub fn queue(&self) -> Com {
        create(ID3D12CommandQueue1, |out| {
            call!(self, CreateCommandQueue(
            &CommandQueueDesc::default() => *const CommandQueueDesc,
            &IID_ID3D12CommandQueue => *const Guid, out => *mut P) -> HRESULT)
        })
    }
    pub fn alloc(&self) -> Com {
        create(ID3D12CommandAllocator, |out| {
            call!(self, CreateCommandAllocator(
            0 => u32, &IID_ID3D12CommandAllocator => *const Guid, out => *mut P) -> HRESULT)
        })
    }
    pub fn list(&self, alloc: &Com, pso: P) -> Com {
        create(ID3D12GraphicsCommandList10, |out| {
            call!(self, CreateCommandList(
            0 => u32, 0 => u32, alloc.0 => P, pso => P,
            &IID_ID3D12GraphicsCommandList => *const Guid, out => *mut P) -> HRESULT)
        })
    }
    pub fn close(&self) -> HRESULT {
        call!(self, Close() -> HRESULT)
    }
    pub fn reset_list(&self, alloc: &Com) -> HRESULT {
        call!(self, Reset(alloc.0 => P, null_mut() => P) -> HRESULT)
    }
    pub fn reset_alloc(&self) -> HRESULT {
        call!(self, Reset() -> HRESULT)
    }
    pub fn execute(&self, lists: &[&Com]) {
        // Deliberately pass an unaligned Windows pointer array.
        let mut bytes = vec![0u8; 1 + lists.len() * size_of::<P>()];
        let ptr = unsafe { bytes.as_mut_ptr().add(1).cast::<P>() };
        for (i, l) in lists.iter().enumerate() {
            unsafe { ptr.add(i).write_unaligned(l.0) };
        }
        call!(self, ExecuteCommandLists(lists.len() as u32 => u32, ptr => *const P) -> ());
    }
    pub fn metal_queue(&self) -> &d3d12_metal::metal::queue::Queue {
        unsafe { &d3d12::queue::from_ptr(self.0).unwrap().q }
    }
    pub fn swapchain(&self) -> Com {
        use win32_rt::dxgi;
        let factory = create(&["QueryInterface", "AddRef", "Release"], |out| unsafe {
            dxgi::CreateDXGIFactory1(&dxgi::IID_IDXGIFactory1, out)
        });
        let desc = dxgi::swapchain::SwapChainDesc1 {
            width: 64,
            height: 64,
            format: 28,
            sample_count: 1,
            buffer_usage: 0x20,
            buffer_count: 2,
            swap_effect: 4,
            ..Default::default()
        };
        const SLOTS: Slots = &[
            "QueryInterface",
            "AddRef",
            "Release",
            "SetPrivateData",
            "SetPrivateDataInterface",
            "GetPrivateData",
            "GetParent",
            "GetDevice",
            "Present",
        ];
        create(SLOTS, |out| unsafe {
            d3d12::swapchain::create(factory.0.cast(), self.0, 0, desc, None, out)
        })
    }
    pub fn fence(&self) -> Com {
        create(ID3D12Fence1, |out| self.create_fence(out))
    }
    pub fn create_fence(&self, out: *mut P) -> HRESULT {
        call!(self, CreateFence(0 => u64, 0 => u32, &IID_ID3D12Fence => *const Guid, out => *mut P) -> HRESULT)
    }
    pub fn race_removal(&self, mut last: Com) {
        // Exercise registration and final Release against the removal walk.
        // A successful registration must participate in the terminal signal.
        loop {
            let mut ptr = null_mut();
            match self.create_fence(&mut ptr) {
                S_OK => last = Com(ptr, ID3D12Fence1),
                DXGI_ERROR_DEVICE_REMOVED => {
                    assert!(ptr.is_null());
                    Event::on(&last, u64::MAX).wait();
                    assert_eq!(last.completed(), u64::MAX);
                    break;
                }
                hr => panic!("unexpected CreateFence result {hr:#x}"),
            }
            std::thread::yield_now();
        }
    }
    pub fn signal(&self, f: &Com, v: u64) -> HRESULT {
        call!(self, Signal(f.0 => P, v => u64) -> HRESULT)
    }
    pub fn wait(&self, f: &Com, v: u64) -> HRESULT {
        call!(self, Wait(f.0 => P, v => u64) -> HRESULT)
    }
    pub fn cpu_signal(&self, v: u64) -> HRESULT {
        call!(self, Signal(v => u64) -> HRESULT)
    }
    pub fn completed(&self) -> u64 {
        call!(self, GetCompletedValue() -> u64)
    }
    pub fn arm(&self, value: u64, handle: P) {
        assert_eq!(
            call!(self, SetEventOnCompletion(value => u64, handle => P) -> HRESULT),
            S_OK
        );
    }
    pub fn sync(&self, f: &Com, v: u64) {
        let event = Event::on(f, v);
        assert_eq!(self.signal(f, v), S_OK);
        event.wait();
        assert_eq!(f.completed(), v);
    }
    pub fn root(&self, parameters: Vec<RootParameterKind>) -> Com {
        let blob = RootSignatureDesc {
            version: RootSignatureVersion::V1_1,
            flags: 0,
            parameters: parameters
                .into_iter()
                .map(|kind| RootParameter { visibility: 0, kind })
                .collect(),
            static_samplers: vec![],
        }
        .to_blob();
        self.root_blob(&blob)
    }
    pub fn root_blob(&self, blob: &[u8]) -> Com {
        create(ID3D12RootSignature, |out| {
            call!(self, CreateRootSignature(
            0 => u32, blob.as_ptr() => *const u8, blob.len() => usize,
            &IID_ID3D12RootSignature => *const Guid, out => *mut P) -> HRESULT)
        })
    }
    pub fn buffer(&self, words: usize, heap: u32, flags: u32, state: u32) -> Com {
        let props = HeapProperties {
            Type: heap,
            CreationNodeMask: 1,
            VisibleNodeMask: 1,
            ..Default::default()
        };
        let desc = ResourceDesc {
            Dimension: dim::BUFFER,
            Width: (words * 4) as u64,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleCount: 1,
            Layout: 1,
            Flags: flags,
            ..Default::default()
        };
        create(ID3D12Resource2, |out| {
            call!(self, CreateCommittedResource(
            &props => *const HeapProperties, 0 => u32, &desc => *const ResourceDesc,
            state => u32, null() => *const ClearValue, &IID_ID3D12Resource => *const Guid, out => *mut P) -> HRESULT)
        })
    }
    fn map(&self) -> *mut u32 {
        let mut p = null_mut();
        assert_eq!(
            call!(self, Map(0 => u32, null() => *const c_void, &mut p => *mut P) -> HRESULT),
            S_OK
        );
        assert!(!p.is_null());
        p.cast()
    }
    fn unmap(&self) {
        call!(self, Unmap(0 => u32, null() => *const c_void) -> ());
    }
    pub fn upload(&self, words: &[u32]) -> Com {
        let buf = self.buffer(words.len(), heap_type::UPLOAD, 0, 0xac3);
        unsafe { std::ptr::copy_nonoverlapping(words.as_ptr(), buf.map(), words.len()) };
        buf.unmap();
        buf
    }
    pub fn read<const N: usize>(&self) -> [u32; N] {
        let words = unsafe { self.map().cast::<[u32; N]>().read_unaligned() };
        self.unmap();
        words
    }
    pub fn check_words(&self, expected: &[u32]) {
        let p = self.map();
        for (i, &word) in expected.iter().enumerate() {
            assert_eq!(unsafe { p.add(i).read_unaligned() }, word, "readback word {i}");
        }
        self.unmap();
    }
    pub fn copy(&self, dst: &Com, src: &Com, bytes: u64) {
        call!(self, CopyBufferRegion(dst.0 => P, 0 => u64, src.0 => P, 0 => u64, bytes => u64) -> ());
    }
    pub fn transition(&self, target: &Com, before: u32, after: u32) {
        let b = ResourceBarrier {
            Type: 0,
            Flags: 0,
            u: [target.0 as u64, (before as u64) << 32, after as u64],
        };
        call!(self, ResourceBarrier(1 => u32, &b => *const ResourceBarrier) -> ());
    }
}

pub(super) struct Event(P);
impl Event {
    pub fn on(f: &Com, v: u64) -> Self {
        let h = unsafe { CreateEventW(null_mut(), FALSE, FALSE, null()) };
        assert!(!h.is_null());
        f.arm(v, h);
        Self(h)
    }
    pub fn wait(&self) {
        assert_eq!(unsafe { WaitForSingleObject(self.0, 10_000) }, WAIT_OBJECT_0);
    }
}
impl Drop for Event {
    fn drop(&mut self) {
        assert_eq!(unsafe { CloseHandle(self.0) }, TRUE);
    }
}

// Test threads only transfer owned references to free-threaded device/fence
// objects. Command list recording is always confined to the calling thread.
unsafe impl Send for Com {}
impl Clone for Com {
    fn clone(&self) -> Self {
        call!(self, AddRef() -> u32);
        Self(self.0, self.1)
    }
}

// Race a child GetDevice and D3D12CreateDevice with the last Release. A
// successful acquisition keeps the original allocation alive until Release.
// A replacement can coexist with the old fence but cannot become its parent.
pub(super) fn race_last_release() {
    for _ in 0..32 {
        let old = device();
        let fence = old.fence();
        let start = std::sync::Arc::new(std::sync::Barrier::new(2));
        let barrier = start.clone();
        let reader = std::thread::spawn(move || {
            barrier.wait();
            let mut p = null_mut();
            match call!(fence, GetDevice(&IID_ID3D12Device => *const Guid, &mut p => *mut P) -> HRESULT) {
                S_OK => {
                    let acquired = Com(p, ID3D12Device14);
                    assert_eq!(acquired.reason(), S_OK);
                    assert_eq!(device().0, acquired.0);
                }
                E_FAIL => assert!(p.is_null()),
                hr => panic!("unexpected GetDevice result {hr:#x}"),
            }
        });
        start.wait();
        drop(old);
        let current = device();
        reader.join().unwrap();
        assert_eq!(device().0, current.0);
    }
}
