//! A list's item height hint, kept for the items it makes after the first.
//!
//! Upstream's `ListState::with_uniform_item_height` and
//! `reset_with_uniform_height` give the items the list holds then a height
//! hint, so the scrollbar is sized before they are measured. The items spliced
//! in later, and the items a change of width makes unmeasured, got none: they
//! counted for nothing until measured. A paged list asks for its next page when
//! it is within a viewport of its end; with the content ending where the
//! measured rows end, a page appended to it was worth nothing, and the list was
//! "near the end" again at once, whatever the position.
//!
//! Here the state keeps the hint it was given ([`set`]), and every item it
//! makes unmeasured from then on takes it ([`size_hint`]). A list that was
//! never given a hint is as it was.
//!
//! A new or reset list and a width change can share whole blocks of
//! unmeasured rows when the rows have no individual focus handles.

use crate::{ListItem, Pixels, Size, StateInner, px};
use sum_tree::SumTree;

/// A reset or width change can leave a large list with the same placeholder
/// in every row. SumTree is copy-on-write, so doubling a block shares its
/// descendants until a row is measured or spliced.
pub(crate) fn unmeasured_items(count: usize, size_hint: Option<Size<Pixels>>) -> SumTree<ListItem> {
    let placeholder = || ListItem::Unmeasured {
        size_hint,
        focus_handle: None,
    };
    // Pack small lists directly. Keep the original grouping of f32
    // additions whenever changing it could change the scrollbar height.
    if count <= 128 || size_hint.is_some_and(|hint| !sums_exactly(hint.height, count)) {
        return SumTree::from_iter((0..count).map(|_| placeholder()), ());
    }

    let mut items = unmeasured_items(count / 2, size_hint);
    items.append(items.clone(), ());
    if !count.is_multiple_of(2) {
        items.push(placeholder(), ());
    }
    items
}

/// Every partial sum must fit in the significand. Powers of two only
/// change the exponent, so 24px, for instance, needs just 3 units per row.
fn sums_exactly(height: Pixels, count: usize) -> bool {
    let height = f32::from(height).abs();
    if height == 0. {
        return true;
    }
    if height.fract() != 0. || height >= u32::MAX as f32 {
        return false;
    }
    let pixels = height as u32;
    let units = pixels >> pixels.trailing_zeros();
    count <= (1 << f32::MANTISSA_DIGITS) / units as usize
}

pub(crate) fn invalidate_width(state: &StateInner) -> SumTree<ListItem> {
    let summary = state.items.summary();
    let size_hint = size_hint(state);
    if !summary.has_focus_handles {
        return unmeasured_items(summary.count, size_hint);
    }
    SumTree::from_iter(
        state.items.iter().map(|item| ListItem::Unmeasured {
            size_hint,
            focus_handle: item.focus_handle(),
        }),
        (),
    )
}

/// The height (a hint, not a measurement) an item has until it is measured,
/// held by the list's state once it was given one.
#[derive(Default)]
pub(crate) struct ItemHeightHint(Option<Pixels>);

/// Makes `height` the hint of the items `state` makes from here on.
pub(crate) fn set(state: &mut StateInner, height: Pixels) {
    state.fast_item_height_hint.0 = Some(height);
}

/// What a new item, or one whose height is forgotten, is given as its size
/// until it is measured: the state's height hint, if it has one.
pub(crate) fn size_hint(state: &StateInner) -> Option<Size<Pixels>> {
    state.fast_item_height_hint.0.map(|height| Size {
        width: px(0.),
        height,
    })
}
