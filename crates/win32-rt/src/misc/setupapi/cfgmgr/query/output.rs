//! One allocation owner per result. A caller receives a const Win64 view,
//! never a pointer into the device table or a live registry or HID object.

use super::*;

pub(super) struct Output {
    objects: Vec<Object>,
    props: Vec<Vec<Property>>,
    ids: Vec<Vec<u16>>,
    buffers: Vec<Vec<u64>>,
    remaining: usize,
}

impl Output {
    pub(super) fn new() -> Self {
        Self {
            objects: Vec::new(),
            props: Vec::new(),
            ids: Vec::new(),
            buffers: Vec::new(),
            remaining: MAX_RESULT_BYTES,
        }
    }

    fn reserve(&mut self, size: usize) -> Fallible<()> {
        self.remaining = self.remaining.checked_sub(size).ok_or(E_OUTOFMEMORY)?;
        Ok(())
    }

    fn data(&mut self, bytes: &[u8]) -> Fallible<usize> {
        if bytes.is_empty() {
            return Ok(0);
        }
        self.reserve(bytes.len() + size_of::<Vec<u64>>())?;
        // The host may have stricter alignment requirements than the guest.
        let mut buffer = vec![0u64; bytes.len().div_ceil(8)];
        let ptr = buffer.as_mut_ptr().cast::<u8>();
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
        }
        self.buffers.push(buffer);
        Ok(ptr as usize)
    }

    pub(super) fn push(&mut self, row: &Row) -> Fallible<()> {
        let mut id = to_wide_z(&row.id);
        self.reserve(size_of::<Object>() + id.len() * 2)?;
        self.reserve(
            row.fields
                .len()
                .checked_mul(size_of::<Property>())
                .ok_or(E_OUTOFMEMORY)?,
        )?;
        let mut properties = Vec::with_capacity(row.fields.len());
        for (key, value) in &row.fields {
            let mut prop = Property {
                key: *key,
                ..Default::default()
            };
            if let Some((ty, data)) = value {
                prop.ty = *ty;
                prop.size = u32::try_from(data.len()).map_err(|_| E_OUTOFMEMORY)?;
                prop.data = self.data(data)?;
            }
            properties.push(prop);
        }
        self.objects.push(Object {
            kind: row.kind,
            id: id.as_mut_ptr() as usize,
            count: properties.len() as u32,
            properties: if properties.is_empty() {
                0
            } else {
                properties.as_mut_ptr() as usize
            },
            ..Default::default()
        });
        self.ids.push(id);
        self.props.push(properties);
        Ok(())
    }

    pub(super) fn first(&self) -> Object {
        self.objects[0]
    }

    pub(super) unsafe fn publish(
        mut self,
        properties: bool,
        count: *mut u32,
        ptr: *mut *const u8,
    ) -> HRESULT {
        let (n, base) = if properties {
            self.objects
                .first()
                .map_or((0, 0), |o| (o.count, o.properties))
        } else {
            (
                self.objects.len() as u32,
                self.objects.as_mut_ptr() as usize,
            )
        };
        if n == 0 {
            count.write_unaligned(0);
            ptr.write_unaligned(null());
            return S_OK;
        }
        let mut registry = allocations().lock().unwrap();
        if registry.try_reserve(1).is_err() {
            return E_OUTOFMEMORY;
        }
        registry.insert((properties, n, base), self);
        count.write_unaligned(n);
        ptr.write_unaligned(base as *const u8);
        S_OK
    }
}

// Free only top-level allocations issued by the corresponding API. Do not
// trust mutable guest counts, nested pointers or addresses from other heaps.
type Allocations = HashMap<(bool, u32, usize), Output>;
fn allocations() -> &'static Mutex<Allocations> {
    static TABLE: OnceLock<Mutex<Allocations>> = OnceLock::new();
    TABLE.get_or_init(Default::default)
}

pub(super) fn release(properties: bool, count: u32, ptr: *const u8) {
    if !ptr.is_null() {
        let output = allocations()
            .lock()
            .unwrap()
            .remove(&(properties, count, ptr as usize));
        drop(output);
    }
}

#[cfg(test)]
pub(super) fn owns(properties: bool, count: u32, ptr: *const u8) -> bool {
    allocations()
        .lock()
        .unwrap()
        .contains_key(&(properties, count, ptr as usize))
}
