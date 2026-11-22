//! Grow an element's child list once instead of a step per child.

use smallvec::SmallVec;

/// The capacity a child list first spills to the heap with.
///
/// Children are added one `child` call at a time, so a list growing by
/// doubling from its inline capacity reallocates at every power of two: a row
/// of six cells cost two allocations per frame. Spilling straight to this
/// capacity builds a row of up to eight with one.
const SPILL_CAPACITY: usize = 8;

/// Adds `elements` to `children`, as [`Extend::extend`] does.
pub(crate) fn extend<T, const N: usize>(
    children: &mut SmallVec<[T; N]>,
    elements: impl IntoIterator<Item = T>,
) {
    let elements = elements.into_iter();
    let needed = children.len() + elements.size_hint().0;
    if !children.spilled() && needed > N {
        children.reserve(needed.max(SPILL_CAPACITY) - children.len());
    }
    children.extend(elements);
}
