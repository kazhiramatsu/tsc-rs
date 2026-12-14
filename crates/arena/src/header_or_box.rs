//! One machine word for an inline list header or an owned record.
//!
//! Unlike a payload decoded from integer bits, a single inline element can
//! be borrowed in place. The pointer variant keeps its original provenance.

use crate::Element;
use std::marker::PhantomData;
use std::mem::MaybeUninit;

#[repr(C)]
#[derive(Clone, Copy)]
struct Header<I: Copy> {
    #[cfg(target_endian = "big")]
    count: u32,
    // Initialized with zeros for an empty list. A zero identity need
    // not be valid, so the item is read only for a nonempty list.
    item: MaybeUninit<I>,
    #[cfg(target_endian = "little")]
    count: u32,
}

#[repr(C)]
union Word<I: Copy, T> {
    header: Header<I>,
    owned: *mut T,
}

/// A four-byte element and 31-bit count, or a box whose alignment is at
/// least two. The all-zero word is an empty header, even when the
/// element type is a nonzero identity. The ordinary header's count
/// stays unchanged. Only an owned pointer needs to be encoded.
pub struct HeaderOrBox<I: Element + Copy, T> {
    word: Word<I, T>,
    marker: PhantomData<Box<T>>,
}

// SAFETY: each word owns either I or Box<T>.
unsafe impl<I: Element + Copy + Send, T: Send> Send for HeaderOrBox<I, T> {}
// SAFETY: a shared word only exposes shared references to I or T.
unsafe impl<I: Element + Copy + Sync, T: Sync> Sync for HeaderOrBox<I, T> {}

impl<I: Element + Copy, T> HeaderOrBox<I, T> {
    const CHECK: () = {
        assert!(std::mem::size_of::<I>() == 4);
        assert!(std::mem::size_of::<Header<I>>() == 8);
        assert!(std::mem::align_of::<T>() >= 2);
    };

    pub const MAX_COUNT: u32 = u32::MAX >> 1;

    const OWNED: usize = 1 << 63;

    #[inline]
    pub fn inline(item: Option<I>, count: u32) -> Self {
        let () = Self::CHECK;
        assert!(count <= Self::MAX_COUNT);
        assert!(item.is_some() == (count != 0), "inconsistent inline header");
        Self {
            word: Word {
                header: Header {
                    item: item.map_or_else(MaybeUninit::zeroed, MaybeUninit::new),
                    count,
                },
            },
            marker: PhantomData,
        }
    }

    #[inline]
    pub fn boxed(value: T) -> Self {
        let () = Self::CHECK;
        let ptr = Box::into_raw(Box::new(value));
        // Alignment leaves bit zero free. Shift that bit out and mark
        // the top bit. No restriction on the original address range.
        Self {
            word: Word {
                owned: ptr.map_addr(|a| (a >> 1) | Self::OWNED),
            },
            marker: PhantomData,
        }
    }

    #[inline]
    fn word(&self) -> *mut T {
        // SAFETY: both variants initialize all eight bytes. Element has
        // no padding, and the empty header explicitly zeros its item.
        // Read an entire raw pointer so a box retains its provenance.
        unsafe { self.word.owned }
    }

    #[inline]
    fn pointer(&self) -> Option<*mut T> {
        let word = self.word();
        (word.addr() & Self::OWNED != 0).then(|| word.map_addr(|a| a << 1))
    }

    #[inline]
    pub fn as_inline(&self) -> Option<(Option<&I>, u32)> {
        if self.pointer().is_some() {
            return None;
        }
        // SAFETY: the top bit is clear only for an inline header.
        let header = unsafe { &self.word.header };
        // SAFETY: a nonempty header stores the initialized I verbatim.
        let item = (header.count != 0).then(|| unsafe { header.item.assume_init_ref() });
        Some((item, header.count))
    }

    /// The element's bits and the count, for copying a header without
    /// forming a reference to the element. Empty lists carry zero for
    /// both fields, including for an identity with a nonzero encoding.
    #[inline]
    pub fn inline_words(&self) -> Option<(u32, u32)> {
        let word = self.word().addr();
        (word & Self::OWNED == 0).then_some((word as u32, (word >> 32) as u32))
    }

    #[inline]
    pub fn as_boxed(&self) -> Option<&T> {
        // SAFETY: pointer() has recovered the exact address of the
        // live box. Its borrow cannot outlive this word.
        self.pointer().map(|ptr| unsafe { &*ptr })
    }

    #[inline]
    pub fn as_boxed_mut(&mut self) -> Option<&mut T> {
        // SAFETY: as in as_boxed, with exclusive access to the owner.
        self.pointer().map(|ptr| unsafe { &mut *ptr })
    }
}

impl<I: Element + Copy, T: Clone> Clone for HeaderOrBox<I, T> {
    // Callers that already tested the tag can copy the inline word
    // without setting up the stack frame for a deep clone.
    #[inline(always)]
    fn clone(&self) -> Self {
        if let Some(value) = self.as_boxed() {
            return Self::boxed(value.clone());
        }
        // SAFETY: this is the inline variant. Its initialized bytes
        // carry no ownership and the header is Copy.
        let header = unsafe { self.word.header };
        Self {
            word: Word { header },
            marker: PhantomData,
        }
    }
}

impl<I: Element + Copy, T> Drop for HeaderOrBox<I, T> {
    fn drop(&mut self) {
        if let Some(ptr) = self.pointer() {
            // SAFETY: this is the exact pointer from Box::into_raw.
            // A clone owns a separate allocation.
            drop(unsafe { Box::from_raw(ptr) });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[derive(Clone, Copy, Debug, PartialEq)]
    #[repr(transparent)]
    struct Id(std::num::NonZeroU32);
    crate::identity_element!(Id, 0);

    type Cell = HeaderOrBox<Id, (Arc<()>, u64)>;

    #[test]
    fn zeroed_store_word_is_an_empty_header() {
        // SAFETY: a zero word is an inline header with count zero. Its
        // item is never viewed as a nonzero identity.
        let mut word: Cell = unsafe { std::mem::zeroed() };
        assert_eq!(word.as_inline(), Some((None, 0)));
        assert!(word.as_boxed_mut().is_none());
        assert_eq!(word.clone().as_inline(), Some((None, 0)));
        word = Cell::boxed((Arc::new(()), 9));
        assert_eq!(word.as_boxed().unwrap().1, 9);
    }

    #[test]
    fn borrowing_and_replacing_both_variants() {
        assert_eq!(std::mem::size_of::<Cell>(), 8);
        let id = Id(std::num::NonZeroU32::MAX);
        let mut word = Cell::inline(Some(id), Cell::MAX_COUNT);
        let shared = word.clone();
        assert_eq!(shared.as_inline(), Some((Some(&id), Cell::MAX_COUNT)));
        assert!(word.as_boxed_mut().is_none());

        assert_eq!(word.inline_words(), Some((u32::MAX, Cell::MAX_COUNT)));
        let owner = Arc::new(());
        word = Cell::boxed((owner.clone(), 7));
        let copy = word.clone();
        assert!(copy.as_inline().is_none());
        assert!(word.inline_words().is_none());
        word.as_boxed_mut().unwrap().1 = 8;
        assert_eq!(copy.as_boxed().unwrap().1, 7);
        assert_eq!(Arc::strong_count(&owner), 3);
        std::thread::spawn(move || assert_eq!(copy.as_boxed().unwrap().1, 7))
            .join()
            .unwrap();
        word = Cell::inline(None, 0);
        assert_eq!(word.as_inline(), Some((None, 0)));
        assert_eq!(word.inline_words(), Some((0, 0)));
        assert_eq!(Arc::strong_count(&owner), 1);
    }
}
