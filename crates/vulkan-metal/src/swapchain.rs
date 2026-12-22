//! `VK_EXT_metal_surface` and `VK_KHR_swapchain` over `CAMetalLayer` (macOS & iOS).
//!
//! Each swapchain image is an owned `VkImageObj` (`MTLTexture`). On `vkQueuePresentKHR`,
//! we acquire the layer's `CAMetalDrawable`, copy the image onto the drawable's texture
//! on the queue, and present it. This avoids holding limited `CAMetalDrawable` slots across
//! arbitrary acquire/present intervals, supports readback (`TRANSFER_SRC`), and handles
//! resize and headless offscreen `CAMetalLayer`s cleanly on both macOS and iOS.

use crate::format::vk_format_to_mtl;
use crate::resource::VkImageObj;
use crate::sync::{VkFenceObj, VkSemaphoreObj};
use crate::vk::*;
use metal_core::sync::SharedEvent as MtlFence;
use metal_core::Device;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_core_foundation::CGSize;
use objc2_metal::*;
use objc2_quartz_core::{CAMetalDrawable, CAMetalLayer};
use std::ffi::c_void;
use std::sync::{Arc, Mutex};

struct SendLayer(Retained<CAMetalLayer>);
unsafe impl Send for SendLayer {}
unsafe impl Sync for SendLayer {}

pub struct VkSurfaceObj {
    layer: SendLayer,
}

impl VkSurfaceObj {
    pub unsafe fn from_raw_layer(raw: *const c_void) -> Option<Self> {
        let ptr = raw as *mut CAMetalLayer;
        let retained = Retained::retain(ptr)?;
        Some(Self {
            layer: SendLayer(retained),
        })
    }

    pub fn layer(&self) -> &CAMetalLayer {
        &self.layer.0
    }

    pub fn current_extent(&self) -> VkExtent2D {
        let ds = self.layer.0.drawableSize();
        let (w, h) = if ds.width >= 1.0 && ds.height >= 1.0 {
            (ds.width.round() as u32, ds.height.round() as u32)
        } else {
            let bounds = self.layer.0.bounds();
            let scale = self.layer.0.contentsScale();
            let scale = if scale > 0.0 && scale.is_finite() {
                scale
            } else {
                1.0
            };
            (
                (bounds.size.width * scale).round() as u32,
                (bounds.size.height * scale).round() as u32,
            )
        };
        VkExtent2D {
            width: w.max(1),
            height: h.max(1),
        }
    }

    pub fn capabilities(&self) -> VkSurfaceCapabilitiesKHR {
        let ext = self.current_extent();
        VkSurfaceCapabilitiesKHR {
            min_image_count: 2,
            max_image_count: 8,
            current_extent: ext,
            min_image_extent: VkExtent2D {
                width: 1,
                height: 1,
            },
            max_image_extent: VkExtent2D {
                width: 16384,
                height: 16384,
            },
            max_image_array_layers: 1,
            supported_transforms: VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR,
            current_transform: VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR,
            supported_composite_alpha: VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR,
            supported_usage_flags: VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT
                | VK_IMAGE_USAGE_TRANSFER_SRC_BIT
                | VK_IMAGE_USAGE_TRANSFER_DST_BIT
                | VK_IMAGE_USAGE_SAMPLED_BIT
                | VK_IMAGE_USAGE_STORAGE_BIT,
        }
    }

    pub fn next_drawable(&self) -> Option<Retained<ProtocolObject<dyn CAMetalDrawable>>> {
        self.layer.0.nextDrawable()
    }
}

pub const SUPPORTED_SURFACE_FORMATS: &[VkSurfaceFormatKHR] = &[
    VkSurfaceFormatKHR {
        format: 44, // B8G8R8A8_UNORM
        color_space: VK_COLOR_SPACE_SRGB_NONLINEAR_KHR,
    },
    VkSurfaceFormatKHR {
        format: 50, // B8G8R8A8_SRGB
        color_space: VK_COLOR_SPACE_SRGB_NONLINEAR_KHR,
    },
    VkSurfaceFormatKHR {
        format: 97, // R16G16B16A16_SFLOAT
        color_space: VK_COLOR_SPACE_SRGB_NONLINEAR_KHR,
    },
    VkSurfaceFormatKHR {
        format: 58, // A2R10G10B10_UNORM_PACK32 -> BGR10A2Unorm
        color_space: VK_COLOR_SPACE_SRGB_NONLINEAR_KHR,
    },
];

pub const SUPPORTED_PRESENT_MODES: &[u32] = &[
    VK_PRESENT_MODE_FIFO_KHR,
    VK_PRESENT_MODE_MAILBOX_KHR,
    VK_PRESENT_MODE_IMMEDIATE_KHR,
];

struct SwapchainState {
    next_index: usize,
    last_present: Vec<Option<(Arc<MtlFence>, u64)>>,
}

pub struct VkSwapchainObj {
    pub surface: Arc<VkSurfaceObj>,
    pub extent: VkExtent2D,
    pub images: Vec<Arc<VkImageObj>>,
    pub image_handles: Vec<u64>,
    state: Mutex<SwapchainState>,
}

impl VkSwapchainObj {
    pub fn new(
        dev: &'static Device,
        surface: Arc<VkSurfaceObj>,
        ci: &VkSwapchainCreateInfoKHR,
        register_image: impl Fn(Arc<VkImageObj>) -> u64,
    ) -> Result<Self, VkResult> {
        let mtl_format = vk_format_to_mtl(ci.image_format).ok_or(VK_ERROR_FORMAT_NOT_SUPPORTED)?;
        let width = ci.image_extent.width.max(1);
        let height = ci.image_extent.height.max(1);
        let count = (ci.min_image_count as usize).clamp(2, 8);

        let layer = surface.layer();
        layer.setDevice(Some(&dev.dev));
        if matches!(
            mtl_format,
            MTLPixelFormat::BGRA8Unorm
                | MTLPixelFormat::BGRA8Unorm_sRGB
                | MTLPixelFormat::RGBA16Float
                | MTLPixelFormat::BGR10A2Unorm
        ) {
            layer.setPixelFormat(mtl_format);
        } else {
            layer.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        }
        layer.setFramebufferOnly(true);
        layer.setDrawableSize(CGSize::new(width as f64, height as f64));
        #[cfg(target_os = "macos")]
        {
            layer.setDisplaySyncEnabled(ci.present_mode == VK_PRESENT_MODE_FIFO_KHR);
        }

        let mut images = Vec::with_capacity(count);
        let mut image_handles = Vec::with_capacity(count);
        for _ in 0..count {
            let img = Arc::new(VkImageObj::new_owned_swapchain(
                dev,
                ci.image_format,
                width,
                height,
                ci.image_usage,
            )?);
            image_handles.push(register_image(Arc::clone(&img)));
            images.push(img);
        }
        Ok(Self {
            surface,
            extent: VkExtent2D { width, height },
            images,
            image_handles,
            state: Mutex::new(SwapchainState {
                next_index: 0,
                last_present: vec![None; count],
            }),
        })
    }

    pub fn acquire(
        &self,
        timeout_ns: u64,
        semaphore: Option<Arc<VkSemaphoreObj>>,
        fence: Option<Arc<VkFenceObj>>,
    ) -> (u32, VkResult) {
        let mut st = self.state.lock().unwrap();
        let idx = st.next_index;
        let pending = st.last_present[idx].clone();
        let has_sync = semaphore.is_some() || fence.is_some();
        if let Some((ref ev, seq)) = pending {
            if seq > 0 && ev.completed() < seq && !has_sync {
                if timeout_ns == 0 {
                    return (0, VK_NOT_READY);
                }
                let ms = if timeout_ns == u64::MAX {
                    u64::MAX
                } else {
                    timeout_ns.div_ceil(1_000_000).max(1)
                };
                drop(st);
                if !ev.wait_cpu(seq, ms) {
                    return (0, VK_TIMEOUT);
                }
                st = self.state.lock().unwrap();
                if st.next_index != idx {
                    return (0, VK_NOT_READY);
                }
            }
        }
        st.next_index = (idx + 1) % self.images.len();
        drop(st);

        let still_pending = pending.as_ref().is_some_and(|(ev, seq)| *seq > 0 && ev.completed() < *seq);
        if still_pending {
            let (ev, seq) = pending.unwrap();
            if let Some(s) = semaphore {
                s.set_external_wait(Arc::clone(&ev), seq);
            }
            if let Some(f) = fence {
                f.signal_after(&ev, seq);
            }
        } else {
            if let Some(s) = semaphore {
                s.signal_cpu(0);
            }
            if let Some(f) = fence {
                f.signal_cpu();
            }
        }
        let cur = self.surface.current_extent();
        let status = if cur.width != self.extent.width || cur.height != self.extent.height {
            VK_SUBOPTIMAL_KHR
        } else {
            VK_SUCCESS
        };
        (idx as u32, status)
    }

    pub fn note_presented(&self, index: usize, timeline: Arc<MtlFence>, seq: u64) {
        let mut st = self.state.lock().unwrap();
        if let Some(slot) = st.last_present.get_mut(index) {
            *slot = Some((timeline, seq));
        }
    }
}

pub fn copy_swapchain_to_drawable(
    dev: &Device,
    cb: &ProtocolObject<dyn MTL4CommandBuffer>,
    table: &ProtocolObject<dyn MTL4ArgumentTable>,
    params_addr: u64,
    src: &ProtocolObject<dyn MTLTexture>,
    drawable: &ProtocolObject<dyn CAMetalDrawable>,
) -> bool {
    let dst = drawable.texture();
    let sw = src.width();
    let sh = src.height();
    let dw = dst.width();
    let dh = dst.height();
    let cw = sw.min(dw);
    let ch = sh.min(dh);
    if cw == 0 || ch == 0 {
        return false;
    }
    let exact = sw == dw && sh == dh;
    let Ok((pso, _)) = crate::blit::pipeline_for(
        dev,
        crate::blit::SrcDim::D2,
        crate::blit::SampleKind::Float,
        false,
        dst.pixelFormat(),
        1,
    ) else {
        log::warn!(
            target: "vulkan",
            "swapchain present render PSO unavailable for {:?}; falling back to skipped copy",
            dst.pixelFormat(),
        );
        return false;
    };
    let pass = MTL4RenderPassDescriptor::new();
    let ca = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
    ca.setTexture(Some(&dst));
    ca.setLoadAction(if exact {
        MTLLoadAction::DontCare
    } else {
        ca.setClearColor(MTLClearColor {
            red: 0.0,
            green: 0.0,
            blue: 0.0,
            alpha: 1.0,
        });
        MTLLoadAction::Clear
    });
    ca.setStoreAction(MTLStoreAction::Store);
    pass.setRenderTargetWidth(dw);
    pass.setRenderTargetHeight(dh);
    if let Some(re) = cb.renderCommandEncoderWithDescriptor(&pass) {
        re.barrierAfterQueueStages_beforeStages_visibilityOptions(
            MTLStages::All,
            MTLStages::Fragment,
            MTL4VisibilityOptions::Device,
        );
        re.setRenderPipelineState(&pso);
        re.setViewport(MTLViewport {
            originX: 0.0,
            originY: 0.0,
            width: cw as f64,
            height: ch as f64,
            znear: 0.0,
            zfar: 1.0,
        });
        re.setScissorRect(MTLScissorRect {
            x: 0,
            y: 0,
            width: cw,
            height: ch,
        });
        unsafe {
            table.setAddress_atIndex(params_addr, 0);
            table.setTexture_atIndex(src.gpuResourceID(), 0);
        }
        re.setArgumentTable_atStages(table, MTLRenderStages::Vertex | MTLRenderStages::Fragment);
        unsafe {
            re.drawPrimitives_vertexStart_vertexCount(MTLPrimitiveType::Triangle, 0, 3);
        }
        re.endEncoding();
    }
    exact
}
