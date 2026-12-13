//! Guest-only inclusive 64-bit resource ranges. See Wine 12.0-rc2
//! include/cfgmgr32.h and the SDK CM_ADD_RANGE flags. The SDK reserves
//! these entry points for system use. This implementation keeps normalized
//! occupied intervals and exposes opaque identifiers, never host addresses.
use super::*;

const INVALID_LIST: u32 = 0x11;
const INVALID_RANGE: u32 = 0x12;
const OUT_OF_MEMORY: u32 = 2;
const KEEP_NONCONFLICTING: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Span {
    low: u64,
    high: u64,
}

type ResultCode<T> = Result<T, u32>;

fn interval(low: u64, high: u64) -> ResultCode<Span> {
    if low > high {
        Err(INVALID_RANGE)
    } else {
        Ok(Span { low, high })
    }
}

// Sorted, disjoint. Adjacent occupied bytes also form a single range.
#[derive(Default, Clone, Debug, PartialEq, Eq)]
struct Occupied(Vec<Span>);

impl Occupied {
    fn push(&mut self, span: Span) {
        if let Some(tail) = self.0.last_mut() {
            if span.low <= tail.high.saturating_add(1) {
                tail.high = tail.high.max(span.high);
                return;
            }
        }
        self.0.push(span);
    }

    fn overlaps(&self, span: Span) -> bool {
        let index = self.0.partition_point(|s| s.high < span.low);
        self.0.get(index).is_some_and(|s| s.low <= span.high)
    }

    fn merge(&self, other: &Self) -> Self {
        let mut result = Self::default();
        let (mut left, mut right) = (self.0.iter().peekable(), other.0.iter().peekable());
        loop {
            match (left.peek(), right.peek()) {
                (None, None) => break,
                (Some(a), Some(b)) if a.low <= b.low => result.push(*left.next().unwrap()),
                (_, Some(_)) => result.push(*right.next().unwrap()),
                _ => result.push(*left.next().unwrap()),
            }
        }
        result
    }

    fn intersect(&self, other: &Self) -> Self {
        let mut result = Self::default();
        let (mut i, mut j) = (0, 0);
        while let (Some(a), Some(b)) = (self.0.get(i), other.0.get(j)) {
            if let Ok(span) = interval(a.low.max(b.low), a.high.min(b.high)) {
                result.push(span);
            }
            if a.high <= b.high {
                i += 1;
            }
            if b.high <= a.high {
                j += 1;
            }
        }
        result
    }

    fn invert(&self, maximum: u64) -> Self {
        let mut result = Self::default();
        let mut cursor = 0;
        for span in &self.0 {
            if span.low > maximum {
                break;
            }
            if cursor < span.low {
                result.push(Span {
                    low: cursor,
                    high: span.low - 1,
                });
            }
            if span.high >= maximum {
                return result;
            }
            cursor = span.high + 1;
        }
        result.push(Span {
            low: cursor,
            high: maximum,
        });
        result
    }

    fn find(&self, window: Span, length: u32, alignment: u64) -> ResultCode<u64> {
        if length == 0 {
            return Err(INVALID_RANGE);
        }
        // Accept the ordinary alignment size and the corresponding
        // high-bit mask used by CM resource range descriptors.
        let stride = if alignment == 0 {
            1
        } else if alignment.is_power_of_two() {
            alignment
        } else if alignment.wrapping_neg().is_power_of_two() {
            alignment.wrapping_neg()
        } else {
            return Err(INVALID_RANGE);
        };
        let align = |n: u64| {
            n.checked_add(stride - 1)
                .map(|v| v & !(stride - 1))
                .ok_or(CR_FAILURE)
        };
        let last = window
            .high
            .checked_sub(u64::from(length) - 1)
            .ok_or(CR_FAILURE)?;
        let mut position = align(window.low)?;
        for span in &self.0 {
            if position > last {
                return Err(CR_FAILURE);
            }
            if span.low > position + u64::from(length) - 1 {
                break;
            }
            if span.high >= position {
                position = align(span.high.checked_add(1).ok_or(CR_FAILURE)?)?;
            }
        }
        (position <= last).then_some(position).ok_or(CR_FAILURE)
    }
}

#[derive(Default)]
struct List {
    data: Occupied,
    tokens: Vec<usize>,
}

#[derive(Default)]
struct Store {
    lists: HashMap<usize, List>,
    elements: HashMap<usize, (usize, usize)>,
}

fn lists() -> &'static Mutex<Store> {
    static STORE: OnceLock<Mutex<Store>> = OnceLock::new();
    STORE.get_or_init(Default::default)
}

impl Store {
    fn data(&self, handle: usize) -> ResultCode<&Occupied> {
        self.lists
            .get(&handle)
            .map(|list| &list.data)
            .ok_or(INVALID_LIST)
    }

    fn replace(&mut self, handle: usize, data: Occupied) -> ResultCode<()> {
        let list = self.lists.get_mut(&handle).ok_or(INVALID_LIST)?;
        if list.data == data {
            return Ok(());
        }
        let n = data.0.len();
        let mut tokens = Vec::new();
        tokens.try_reserve_exact(n).map_err(|_| OUT_OF_MEMORY)?;
        self.elements.try_reserve(n).map_err(|_| OUT_OF_MEMORY)?;
        for token in &list.tokens {
            self.elements.remove(token);
        }
        for i in 0..n {
            let token = devices::new_cookie();
            self.elements.insert(token, (handle, i));
            tokens.push(token);
        }
        *list = List { data, tokens };
        Ok(())
    }
}

fn run(flags: u32, operation: impl FnOnce(&mut Store) -> ResultCode<()>) -> u32 {
    if flags != 0 {
        return CR_INVALID_FLAG;
    }
    operation(&mut lists().lock().unwrap())
        .err()
        .unwrap_or(CR_SUCCESS)
}

pub unsafe extern "win64" fn CM_Create_Range_List(out: *mut usize, flags: u32) -> u32 {
    run(flags, |store| {
        if !accessible(out as usize, 8, true) {
            return Err(CR_INVALID_POINTER);
        }
        store.lists.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
        let handle = devices::new_cookie();
        store.lists.insert(handle, List::default());
        out.write_unaligned(handle);
        Ok(())
    })
}

pub extern "win64" fn CM_Free_Range_List(handle: usize, flags: u32) -> u32 {
    run(flags, |store| {
        let list = store.lists.remove(&handle).ok_or(INVALID_LIST)?;
        for element in list.tokens {
            store.elements.remove(&element);
        }
        Ok(())
    })
}

pub extern "win64" fn CM_Add_Range(start: u64, end: u64, handle: usize, flags: u32) -> u32 {
    run(flags & !KEEP_NONCONFLICTING, |store| {
        let old = store.data(handle)?;
        let span = interval(start, end)?;
        if flags != 0 && old.overlaps(span) {
            return Err(CR_FAILURE);
        }
        let next = old.merge(&Occupied(vec![span]));
        store.replace(handle, next)
    })
}

pub extern "win64" fn CM_Delete_Range(start: u64, end: u64, handle: usize, flags: u32) -> u32 {
    run(flags, |store| {
        let old = store.data(handle)?;
        let span = interval(start, end)?;
        if !old.overlaps(span) {
            return Err(CR_FAILURE);
        }
        let keep = Occupied(vec![span]).invert(u64::MAX);
        let next = old.intersect(&keep);
        store.replace(handle, next)
    })
}

pub extern "win64" fn CM_Test_Range_Available(
    start: u64,
    end: u64,
    handle: usize,
    flags: u32,
) -> u32 {
    run(flags, |store| {
        if store.data(handle)?.overlaps(interval(start, end)?) {
            Err(CR_FAILURE)
        } else {
            Ok(())
        }
    })
}

pub extern "win64" fn CM_Dup_Range_List(source: usize, target: usize, flags: u32) -> u32 {
    run(flags, |store| {
        let copy = store.data(source)?.clone();
        store.replace(target, copy)
    })
}

pub extern "win64" fn CM_Intersect_Range_List(
    first: usize,
    second: usize,
    target: usize,
    flags: u32,
) -> u32 {
    run(flags, |store| {
        let result = store.data(first)?.intersect(store.data(second)?);
        store.replace(target, result)
    })
}

pub extern "win64" fn CM_Merge_Range_List(
    first: usize,
    second: usize,
    target: usize,
    flags: u32,
) -> u32 {
    run(flags, |store| {
        let result = store.data(first)?.merge(store.data(second)?);
        store.replace(target, result)
    })
}

pub extern "win64" fn CM_Invert_Range_List(
    source: usize,
    target: usize,
    maximum: u64,
    flags: u32,
) -> u32 {
    run(flags, |store| {
        let result = store.data(source)?.invert(maximum);
        store.replace(target, result)
    })
}

pub unsafe extern "win64" fn CM_Find_Range(
    out: *mut u64,
    start: u64,
    length: u32,
    alignment: u64,
    end: u64,
    handle: usize,
    flags: u32,
) -> u32 {
    run(flags, |store| {
        if !accessible(out as usize, 8, true) {
            return Err(CR_INVALID_POINTER);
        }
        let position = store
            .data(handle)?
            .find(interval(start, end)?, length, alignment)?;
        out.write_unaligned(position);
        Ok(())
    })
}

unsafe fn select(
    store: &Store,
    first: Option<usize>,
    start: *mut u64,
    end: *mut u64,
    cursor: *mut usize,
) -> ResultCode<()> {
    if !accessible(start as usize, 8, true)
        || !accessible(end as usize, 8, true)
        || !accessible(cursor as usize, 8, true)
    {
        return Err(CR_INVALID_POINTER);
    }
    let (handle, index) = if let Some(list) = first {
        (list, 0)
    } else {
        let &(list, index) = store
            .elements
            .get(&cursor.read_unaligned())
            .ok_or(INVALID_RANGE)?;
        (list, index + 1)
    };
    let list = store.lists.get(&handle).ok_or(INVALID_LIST)?;
    let span = list.data.0.get(index).ok_or(CR_FAILURE)?;
    start.write_unaligned(span.low);
    end.write_unaligned(span.high);
    cursor.write_unaligned(list.tokens[index]);
    Ok(())
}

pub unsafe extern "win64" fn CM_First_Range(
    handle: usize,
    start: *mut u64,
    end: *mut u64,
    cursor: *mut usize,
    flags: u32,
) -> u32 {
    run(flags, |store| {
        select(store, Some(handle), start, end, cursor)
    })
}

pub unsafe extern "win64" fn CM_Next_Range(
    cursor: *mut usize,
    start: *mut u64,
    end: *mut u64,
    flags: u32,
) -> u32 {
    run(flags, |store| select(store, None, start, end, cursor))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn occupied(mask: u8) -> Occupied {
        let mut result = Occupied::default();
        for n in 0..8 {
            if mask & (1 << n) != 0 {
                result.push(Span { low: n, high: n });
            }
        }
        result
    }

    #[test]
    fn range_algebra_agrees_with_all_pairs_of_byte_masks() {
        let sets: Vec<_> = (0..=255u8).map(occupied).collect();
        for (i, a) in sets.iter().enumerate() {
            assert_eq!(a.invert(7), sets[255 - i]);
            for (j, b) in sets.iter().enumerate() {
                assert_eq!(a.intersect(b), sets[i & j]);
                assert_eq!(a.merge(b), sets[i | j]);
            }
            for length in 1..=8 {
                for align in [1, 2, 4, 8] {
                    let reference = (0..=8 - length)
                        .find(|n| n % align == 0 && i & (((1 << length) - 1) << n) == 0);
                    let actual = a.find(Span { low: 0, high: 7 }, length as u32, align);
                    assert_eq!(actual, reference.ok_or(CR_FAILURE));
                }
            }
        }
    }

    #[test]
    fn operations_are_atomic_and_cursor_tokens_expire() {
        unsafe {
            let mut storage = [0xccu8; 42];
            let p = storage.as_mut_ptr().add(1);
            let handle = p.cast::<usize>();
            let low = p.add(8).cast::<u64>();
            let high = p.add(16).cast::<u64>();
            let cursor = p.add(24).cast::<usize>();
            assert_eq!(CM_Create_Range_List(handle, 1), CR_INVALID_FLAG);
            assert_eq!(storage, [0xcc; 42]);
            assert_eq!(CM_Create_Range_List(handle, 0), CR_SUCCESS);
            let h = handle.read_unaligned();
            assert_eq!(CM_Add_Range(1, u64::MAX, h, 0), CR_SUCCESS);
            assert_eq!(CM_Delete_Range(9, 31, h, 0), CR_SUCCESS);
            assert_eq!(CM_First_Range(h, low, high, cursor, 0), CR_SUCCESS);
            assert_eq!((low.read_unaligned(), high.read_unaligned()), (1, 8));
            assert_eq!(CM_Add_Range(8, 9, h, 1), CR_FAILURE);
            assert_eq!(CM_Next_Range(cursor, low, high, 0), CR_SUCCESS);
            assert_eq!(
                (low.read_unaligned(), high.read_unaligned()),
                (32, u64::MAX)
            );
            let before = storage;
            assert_eq!(CM_Next_Range(cursor, low, high, 0), CR_FAILURE);
            assert_eq!(
                CM_Find_Range(low, u64::MAX, 2, 1, u64::MAX, h, 0),
                CR_FAILURE
            );
            assert_eq!(storage, before);
            assert_eq!(CM_Find_Range(low, 0, 16, 16, u64::MAX, h, 0), CR_SUCCESS);
            assert_eq!(low.read_unaligned(), 16);
            assert_eq!(CM_Invert_Range_List(h, h, u64::MAX, 0), CR_SUCCESS);
            assert_eq!(CM_Next_Range(cursor, low, high, 0), INVALID_RANGE);
            assert_eq!(CM_First_Range(h, low, high, cursor, 0), CR_SUCCESS);
            assert_eq!((low.read_unaligned(), high.read_unaligned()), (0, 0));
            assert_eq!(CM_Free_Range_List(h, 0), CR_SUCCESS);
            assert_eq!(CM_Free_Range_List(h, 0), INVALID_LIST);
            assert_eq!(CM_Next_Range(cursor, low, high, 0), INVALID_RANGE);
            assert_eq!((storage[0], storage[33]), (0xcc, 0xcc));
        }
    }
}
