//! Native command lists allow changing every eligible descriptor up to
//! submission. Publish the exact retained view using an ID whose pool can
//! be checked against the pools present before the list began.
use super::*;
use crate::metal::view_pool::{self, PooledView};

impl Resource {
    pub(super) fn native_texture_id(&self, key: ViewKey, view: &MtlTexture) -> Option<u64> {
        // Never publish a depth view with different channels from the
        // requested ones. Admission relies on the swizzle surviving the copy.
        if crate::metal::views::depth_srv_format(MTLPixelFormat(key.format)).is_some()
            && key.ty == MTLTextureType::Type2D.0
            && key.swizzle == crate::metal::views::DEPTH_SRV_SWIZZLE
            && view.swizzle() != unpack_swizzle(key.swizzle)
        {
            return None;
        }
        self.publish_view(&self.pooled_views, key, view, |_id| {
            #[cfg(target_os = "macos")]
            crate::metal::dispatch_snapshot::record_view(self, key, || _id);
        })
    }

    pub(super) fn native_buffer_id(
        &self,
        key: BufferViewKey,
        counter: bool,
        view: &MtlTexture,
    ) -> Option<u64> {
        self.publish_view(&self.pooled_buffer_views, (key, counter), view, |_id| {
            #[cfg(target_os = "macos")]
            crate::metal::dispatch_snapshot::record_view(self, key, || _id);
        })
    }

    fn publish_view<K: Eq + std::hash::Hash>(
        &self,
        cache: &Mutex<HashMap<K, PooledView>>,
        key: K,
        view: &MtlTexture,
        record: impl FnOnce(u64),
    ) -> Option<u64> {
        let native = self.native.as_ref()?;
        // Create the source before taking the pool cache lock, respecting
        // register_ptr's view -> pool -> resource registry lock order.
        let mut cache = cache.lock().unwrap();
        if let Some(p) = cache.get(&key) {
            return Some(p.id);
        }
        let p = view_pool::copy_native(view)?;
        let source = mtl_tex_id(view);
        native.publish(p, source, view);
        let rk = self.registered_key.load(Ordering::Relaxed);
        if rk != 0 {
            let mut reg = res_registry().write().unwrap();
            reg.insert_tex_id(p.id, rk);
            if let Some(linear) = reg.linear.get_mut(&rk) {
                if linear.texture == Some(source) {
                    linear.published = Some(p.id);
                }
            }
        }
        record(p.id);
        cache.insert(key, p);
        Some(p.id)
    }
}
