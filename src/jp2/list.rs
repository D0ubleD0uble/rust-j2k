//! [`MetadataList`], the list type of the boxes the JP2 metadata reports.

use std::sync::{Arc, OnceLock};

/// The items in a block: every block but the last of a list holds this many.
const BLOCK: usize = 64;

/// The table of a list's full blocks, each slot set once.
type Table<T> = Arc<[OnceLock<Arc<[T]>>]>;

/// An immutable list of the boxes of one type that the JP2 metadata reports,
/// in file order, such as [`Jp2Metadata::xml`](crate::Jp2Metadata::xml).
///
/// A clone shares the items and never copies them. The lists of the headers
/// that [`IncrementalDecoder::header`](crate::IncrementalDecoder::header)
/// returns share the items they have in common, so a call costs the boxes
/// fed since the last call, not all of them. The items are not held in one
/// slice: read them with [`iter`](Self::iter), [`get`](Self::get) or an
/// index, or copy them out with [`to_vec`](Self::to_vec). Equality and the
/// `Debug` text are those of the items in order, as for a slice.
///
/// ```
/// use rust_j2k::read_header;
///
/// # fn jp2_with_xml(codestream: &[u8]) -> Result<Vec<u8>, rust_j2k::Error> {
/// #     fn boxed(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
/// #         let mut out = (8 + payload.len() as u32).to_be_bytes().to_vec();
/// #         out.extend_from_slice(kind);
/// #         out.extend_from_slice(payload);
/// #         out
/// #     }
/// #     let header = read_header(codestream)?;
/// #     let mut ihdr = header.height.to_be_bytes().to_vec();
/// #     ihdr.extend_from_slice(&header.width.to_be_bytes());
/// #     ihdr.extend_from_slice(&(header.components.len() as u16).to_be_bytes());
/// #     ihdr.extend_from_slice(&[header.components[0].bit_depth - 1, 7, 0, 0]);
/// #     let mut file = boxed(b"jP  ", &[0x0D, 0x0A, 0x87, 0x0A]);
/// #     file.extend(boxed(b"ftyp", b"jp2 \0\0\0\0jp2 "));
/// #     let colr = boxed(b"colr", &[1, 0, 0, 0, 0, 0, 17]);
/// #     file.extend(boxed(b"jp2h", &[boxed(b"ihdr", &ihdr), colr].concat()));
/// #     file.extend(boxed(b"xml ", b"<a/>"));
/// #     file.extend(boxed(b"xml ", b"<b/>"));
/// #     file.extend(boxed(b"jp2c", codestream));
/// #     Ok(file)
/// # }
/// # fn main() -> Result<(), rust_j2k::Error> {
/// # let codestream = std::fs::read("tests/fixtures/derived_quant_lossy.j2k").unwrap();
/// let bytes = jp2_with_xml(&codestream)?;
/// let jp2 = read_header(&bytes)?.jp2.expect("a JP2 file");
/// assert_eq!(jp2.xml.len(), 2);
/// assert_eq!(&jp2.xml[1].payload[..], b"<b/>");
/// let texts: Vec<&[u8]> = jp2.xml.iter().map(|xml| &xml.payload[..]).collect();
/// assert_eq!(texts, [b"<a/>", b"<b/>"]);
/// let owned = jp2.xml.to_vec();
/// assert_eq!(owned.len(), 2);
/// assert_eq!(owned, jp2.xml);
/// assert_eq!(jp2.xml, owned);
/// assert_eq!(owned[..], jp2.xml);
/// assert_eq!(&owned[..], jp2.xml);
/// let lengths = jp2.xml.iter().map(|xml| xml.payload.len()).collect::<Vec<_>>();
/// assert_eq!([4, 4], lengths[..]);
/// assert!(jp2.xml != [jp2.xml[1].clone()]);
/// assert!([jp2.xml[0].clone(), jp2.xml[1].clone()] == jp2.xml);
/// assert_eq!(Vec::from(jp2.xml.clone()), owned);
/// let payloads: Vec<_> = jp2.xml.into_iter().map(|xml| xml.payload).collect();
/// assert_eq!(payloads[0], *b"<a/>");
/// # Ok(())
/// # }
/// ```
pub struct MetadataList<T> {
    /// The full blocks, each of [`BLOCK`] items, in a table of room for
    /// more. The first `full` slots are set. A slot is set once, so a list
    /// that shares the table sees the same blocks there, and one that
    /// extends it sets the next slot only where no other list has.
    blocks: Option<Table<T>>,
    /// How many of the blocks are this list's.
    full: usize,
    /// The items after the full blocks, fewer than [`BLOCK`].
    tail: Option<Arc<[T]>>,
}

impl<T> MetadataList<T> {
    /// The number of items.
    pub fn len(&self) -> usize {
        self.full * BLOCK + self.tail.as_deref().map_or(0, <[T]>::len)
    }

    /// Whether the list holds no item.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The item at `index`, or `None` past the end.
    #[must_use]
    pub fn get(&self, index: usize) -> Option<&T> {
        let block = index / BLOCK;
        if block < self.full {
            let blocks = self.blocks.as_deref()?;
            blocks.get(block)?.get()?.get(index % BLOCK)
        } else {
            self.tail.as_deref()?.get(index - self.full * BLOCK)
        }
    }

    /// The first item.
    #[must_use]
    pub fn first(&self) -> Option<&T> {
        self.get(0)
    }

    /// The last item.
    #[must_use]
    pub fn last(&self) -> Option<&T> {
        self.get(self.len().checked_sub(1)?)
    }

    /// The items, in order.
    #[must_use]
    pub fn iter(&self) -> MetadataListIter<'_, T> {
        MetadataListIter {
            list: self,
            front: 0,
            back: self.len(),
        }
    }

    /// The items copied into a `Vec`.
    #[must_use]
    pub fn to_vec(&self) -> Vec<T>
    where
        T: Clone,
    {
        self.iter().cloned().collect()
    }
}

impl<T> MetadataList<T> {
    /// The items as the slices they are held in: each full block, then the
    /// tail. Reading them this way costs no lookup for each item.
    pub(crate) fn blocks(&self) -> impl Iterator<Item = &[T]> {
        let full = self.blocks.as_deref().unwrap_or_default();
        full.iter()
            .take(self.full)
            .filter_map(|slot| slot.get().map(|block| &block[..]))
            .chain(self.tail.as_deref())
    }
}

impl<T: Clone> MetadataList<T> {
    /// This list with `items` after its own. The full blocks are shared with
    /// every list this one was cloned from, and only the tail, under
    /// [`BLOCK`] items, is copied, so it costs `items` and a block at most.
    /// A table with no room, or whose next slot another list has set, is
    /// copied into one of twice the room, which costs a pointer for each
    /// block: once each time the table doubles, and once more for a list
    /// that another one has extended past where it ends. The metadata
    /// extends a clone of its kept lists only by the last box of length 0,
    /// after which no box comes, so the kept lists cost the boxes in them
    /// over all the calls.
    pub(crate) fn extend(&mut self, items: impl IntoIterator<Item = T>) {
        let mut items = items.into_iter().peekable();
        if items.peek().is_none() {
            return;
        }
        let mut extender = Extender::of(core::mem::take(self));
        for item in items {
            extender.push(item);
        }
        *self = extender.finish();
    }

    /// Add a full block after this list's.
    fn push_block(&mut self, block: Arc<[T]>) {
        let block = match self
            .blocks
            .as_deref()
            .and_then(|blocks| blocks.get(self.full))
        {
            Some(slot) => match slot.set(block) {
                Ok(()) => {
                    self.full += 1;
                    return;
                }
                Err(block) => block,
            },
            None => block,
        };
        let room = (self.full * 2).max(4);
        let table: Table<T> = (0..room)
            .map(|at| {
                let slot = OnceLock::new();
                if let Some(kept) = self
                    .blocks
                    .as_deref()
                    .filter(|_| at < self.full)
                    .and_then(|blocks| blocks[at].get())
                {
                    let _ = slot.set(Arc::clone(kept));
                } else if at == self.full {
                    let _ = slot.set(Arc::clone(&block));
                }
                slot
            })
            .collect();
        self.blocks = Some(table);
        self.full += 1;
    }
}

/// A [`MetadataList`] being extended an item at a time, at the cost of the
/// item: its tail is held as a `Vec` until [`finish`](Self::finish). The
/// list's own tail is copied into it only at the first push, so a list with
/// nothing pushed keeps its tail and costs nothing. A list empty at the first
/// push grows its first block as `Vec` does, as most lists hold a few items;
/// any later block is reserved whole.
#[derive(Clone)]
pub(crate) struct Extender<T> {
    list: MetadataList<T>,
    tail: Vec<T>,
}

impl<T> Default for Extender<T> {
    fn default() -> Self {
        Extender {
            list: MetadataList::default(),
            tail: Vec::new(),
        }
    }
}

impl<T: Clone> Extender<T> {
    /// `list`, to extend.
    pub(crate) fn of(list: MetadataList<T>) -> Self {
        Extender {
            list,
            tail: Vec::new(),
        }
    }

    /// Add `item` after the others.
    pub(crate) fn push(&mut self, item: T) {
        if self.tail.capacity() == 0 && !self.list.is_empty() {
            self.tail.reserve_exact(BLOCK);
            if let Some(kept) = self.list.tail.take() {
                self.tail.extend_from_slice(&kept);
            }
        }
        self.tail.push(item);
        if self.tail.len() == BLOCK {
            let block = core::mem::take(&mut self.tail);
            self.list.push_block(Arc::from(block));
        }
    }

    /// How many items the list holds with those pushed.
    pub(crate) fn len(&self) -> usize {
        self.list.len() + self.tail.len()
    }

    /// The items, as [`MetadataList::blocks`]: the list's, then those
    /// pushed after its last full block. Before the first push the list
    /// still holds its own tail and none is pushed; after it, the tail is
    /// here.
    pub(crate) fn blocks(&self) -> impl Iterator<Item = &[T]> {
        self.list
            .blocks()
            .chain(Some(&self.tail[..]).filter(|tail| !tail.is_empty()))
    }

    /// The list with the items pushed. With no room in the tail, nothing was
    /// pushed since the last full block or at all, and the list's own tail
    /// is what it should be: taken at the first push, or kept.
    pub(crate) fn finish(mut self) -> MetadataList<T> {
        if self.tail.capacity() != 0 {
            self.list.tail = (!self.tail.is_empty()).then(|| Arc::from(self.tail));
        }
        self.list
    }
}

impl<T> Default for MetadataList<T> {
    fn default() -> Self {
        MetadataList {
            blocks: None,
            full: 0,
            tail: None,
        }
    }
}

impl<T> Clone for MetadataList<T> {
    fn clone(&self) -> Self {
        MetadataList {
            blocks: self.blocks.clone(),
            full: self.full,
            tail: self.tail.clone(),
        }
    }
}

impl<T: core::fmt::Debug> core::fmt::Debug for MetadataList<T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

impl<T: PartialEq> PartialEq for MetadataList<T> {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.iter().eq(other.iter())
    }
}

impl<T: Eq> Eq for MetadataList<T> {}

impl<T: PartialEq> PartialEq<[T]> for MetadataList<T> {
    fn eq(&self, other: &[T]) -> bool {
        self.len() == other.len() && self.iter().eq(other.iter())
    }
}

impl<T: PartialEq> PartialEq<&[T]> for MetadataList<T> {
    fn eq(&self, other: &&[T]) -> bool {
        *self == **other
    }
}

impl<T: PartialEq> PartialEq<Vec<T>> for MetadataList<T> {
    fn eq(&self, other: &Vec<T>) -> bool {
        *self == **other
    }
}

impl<T: PartialEq, const N: usize> PartialEq<[T; N]> for MetadataList<T> {
    fn eq(&self, other: &[T; N]) -> bool {
        *self == other[..]
    }
}

impl<T: PartialEq> PartialEq<MetadataList<T>> for [T] {
    fn eq(&self, other: &MetadataList<T>) -> bool {
        *other == *self
    }
}

impl<T: PartialEq> PartialEq<MetadataList<T>> for &[T] {
    fn eq(&self, other: &MetadataList<T>) -> bool {
        *other == **self
    }
}

impl<T: PartialEq> PartialEq<MetadataList<T>> for Vec<T> {
    fn eq(&self, other: &MetadataList<T>) -> bool {
        *other == **self
    }
}

impl<T: PartialEq, const N: usize> PartialEq<MetadataList<T>> for [T; N] {
    fn eq(&self, other: &MetadataList<T>) -> bool {
        *other == self[..]
    }
}

/// The items copied into a `Vec`, as [`MetadataList::to_vec`] gives.
impl<T: Clone> From<MetadataList<T>> for Vec<T> {
    fn from(list: MetadataList<T>) -> Vec<T> {
        list.to_vec()
    }
}

/// The items copied out, in order. A list shares its items with its
/// clones, so they are cloned, as [`MetadataList::to_vec`] does.
impl<T: Clone> IntoIterator for MetadataList<T> {
    type Item = T;
    type IntoIter = MetadataListIntoIter<T>;

    fn into_iter(self) -> Self::IntoIter {
        MetadataListIntoIter(self.to_vec().into_iter())
    }
}

/// The items of a [`MetadataList`] taken by value, in order: the owned
/// `IntoIterator` of the list.
pub struct MetadataListIntoIter<T>(std::vec::IntoIter<T>);

impl<T: Clone> Clone for MetadataListIntoIter<T> {
    fn clone(&self) -> Self {
        MetadataListIntoIter(self.0.clone())
    }
}

impl<T: core::fmt::Debug> core::fmt::Debug for MetadataListIntoIter<T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_list().entries(self.0.as_slice()).finish()
    }
}

impl<T> Iterator for MetadataListIntoIter<T> {
    type Item = T;

    fn next(&mut self) -> Option<T> {
        self.0.next()
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.0.size_hint()
    }
}

impl<T> DoubleEndedIterator for MetadataListIntoIter<T> {
    fn next_back(&mut self) -> Option<T> {
        self.0.next_back()
    }
}

impl<T> ExactSizeIterator for MetadataListIntoIter<T> {}

impl<T> core::iter::FusedIterator for MetadataListIntoIter<T> {}

impl<T> core::ops::Index<usize> for MetadataList<T> {
    type Output = T;

    /// The item at `index`. It panics past the end, as a slice does, with a
    /// fixed message that names neither the index nor the length.
    fn index(&self, index: usize) -> &T {
        match self.get(index) {
            Some(item) => item,
            None => panic!("index past the end of a MetadataList"),
        }
    }
}

impl<'a, T> IntoIterator for &'a MetadataList<T> {
    type Item = &'a T;
    type IntoIter = MetadataListIter<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

/// The items of a [`MetadataList`], in order ([`MetadataList::iter`]).
pub struct MetadataListIter<'a, T> {
    list: &'a MetadataList<T>,
    /// The next item from the front, and one past the next from the back.
    front: usize,
    back: usize,
}

impl<T> Clone for MetadataListIter<'_, T> {
    fn clone(&self) -> Self {
        MetadataListIter {
            list: self.list,
            front: self.front,
            back: self.back,
        }
    }
}

impl<T: core::fmt::Debug> core::fmt::Debug for MetadataListIter<'_, T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_list().entries(self.clone()).finish()
    }
}

impl<'a, T> Iterator for MetadataListIter<'a, T> {
    type Item = &'a T;

    fn next(&mut self) -> Option<&'a T> {
        if self.front == self.back {
            return None;
        }
        let item = self.list.get(self.front);
        self.front += 1;
        item
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let left = self.back - self.front;
        (left, Some(left))
    }
}

impl<T> DoubleEndedIterator for MetadataListIter<'_, T> {
    fn next_back(&mut self) -> Option<Self::Item> {
        if self.front == self.back {
            return None;
        }
        self.back -= 1;
        self.list.get(self.back)
    }
}

impl<T> ExactSizeIterator for MetadataListIter<'_, T> {}

impl<T> core::iter::FusedIterator for MetadataListIter<'_, T> {}

#[cfg(test)]
mod tests {
    use super::*;

    /// A list's blocks are its own, not those a clone extended past it
    /// set in the table they share.
    #[test]
    fn the_blocks_of_a_list_stop_where_its_items_do() {
        let mut list = MetadataList::default();
        list.extend(0..64);
        let mut longer = list.clone();
        longer.extend(64..200);
        assert!(list.blocks().flatten().copied().eq(0..64));
        assert!(longer.blocks().flatten().copied().eq(0..200));
    }

    /// A list extended in pieces holds every item in order, across blocks,
    /// and a clone taken before an extension keeps what it had.
    #[test]
    fn a_list_extended_in_pieces_holds_its_items_and_a_clone_keeps_its_own() {
        let mut list = MetadataList::default();
        let mut clones = Vec::new();
        let mut at = 0u32;
        for piece in [0, 1, 63, 1, 64, 130, 7, 300] {
            list.extend(at..at + piece);
            at += piece;
            clones.push((list.clone(), at));
        }
        for (clone, len) in &clones {
            assert_eq!(clone.len(), *len as usize);
            assert!(clone.iter().copied().eq(0..*len));
            assert!(clone.iter().rev().copied().eq((0..*len).rev()));
            assert_eq!(clone.get(*len as usize), None);
        }
        assert_eq!(list[500], 500);
        assert_eq!(list.last(), Some(&(at - 1)));
        // The blocks are shared: the first block of every clone past it is
        // the same allocation.
        let first = |list: &MetadataList<u32>| list.get(0).map(core::ptr::from_ref);
        assert_eq!(first(&clones[3].0), first(&clones[7].0));
    }

    /// A block goes in the next slot of the table while there is room, and
    /// a clone held from before shares that table: the table is copied
    /// only when it doubles, so extending a list costs its new items.
    #[test]
    fn a_list_extended_block_by_block_copies_its_table_only_as_it_doubles() {
        let table = |list: &MetadataList<u32>| list.blocks.as_ref().map(Arc::as_ptr);
        let mut list = MetadataList::default();
        let mut tables = Vec::new();
        for block in 0..1000u32 {
            let held = list.clone();
            list.extend(block * 64..(block + 1) * 64);
            if held.full > 0 && held.blocks.as_ref().is_some_and(|t| t.len() > held.full) {
                assert_eq!(table(&held), table(&list), "block {block}");
            }
            if tables.last() != Some(&table(&list)) {
                tables.push(table(&list));
            }
        }
        // 4, 8, ... 1024 slots.
        assert_eq!(tables.len(), 9, "{}", tables.len());
        assert!(list.iter().copied().eq(0..64_000));
    }

    /// Two lists extended from one clone each get their own items, though
    /// they share the table: the second's block goes in a new table.
    #[test]
    fn lists_extended_apart_from_one_clone_keep_their_own_items() {
        let mut base = MetadataList::default();
        base.extend(0..(BLOCK as u32 - 1));
        let mut a = base.clone();
        let mut b = base.clone();
        a.extend([1000, 1001]);
        b.extend([2000, 2001]);
        assert_eq!(a[BLOCK - 1], 1000);
        assert_eq!(b[BLOCK - 1], 2000);
        assert_eq!(a[BLOCK], 1001);
        assert_eq!(b[BLOCK], 2001);
        assert_eq!(base.len(), BLOCK - 1);
        assert_eq!(a, a.clone());
        assert_ne!(a, b);
    }

    /// An index past the end panics with a message that holds nothing of
    /// the list.
    #[test]
    #[should_panic(expected = "index past the end of a MetadataList")]
    fn an_index_past_the_end_panics() {
        let mut list = MetadataList::default();
        list.extend([1u8]);
        let _ = list[1];
    }

    /// The owned iterator gives the items in order from either end, knows
    /// how many are left, and clones and prints as what is left.
    #[test]
    fn the_owned_iterator_gives_the_items_from_both_ends() {
        let mut list = MetadataList::default();
        list.extend(0..(2 * BLOCK as u32 + 5));
        assert!(list.clone().into_iter().eq(0..(2 * BLOCK as u32 + 5)));
        let mut items = list.into_iter();
        assert_eq!(items.len(), 2 * BLOCK + 5);
        assert_eq!(items.next(), Some(0));
        assert_eq!(items.next_back(), Some(2 * BLOCK as u32 + 4));
        assert_eq!(items.len(), 2 * BLOCK + 3);
        let rest = items.clone();
        assert!(rest.eq(items.by_ref()));
        assert_eq!(items.next(), None);
        assert_eq!(items.next(), None);
        let mut short = MetadataList::default();
        short.extend([7u8, 8]);
        assert_eq!(format!("{:?}", short.into_iter()), "[7, 8]");
    }
}
