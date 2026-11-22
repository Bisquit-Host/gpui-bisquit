//! Clearing an [`Arena`](crate::arena::Arena) without allocating when
//! nothing points into it.

use std::{cell::Cell, rc::Rc};

/// Invalidates every `ArenaBox` handed out since the arena was last cleared,
/// by failing the flag they share and giving the arena a new one. A box
/// holds a clone of the flag, so while the arena holds the only one no box
/// can see it, and it is kept: the app's event arena, cleared after every
/// update and usually empty, is then cleared without an allocation.
pub(crate) fn invalidate_boxes(valid: &mut Rc<Cell<bool>>) {
    if Rc::strong_count(valid) > 1 {
        valid.set(false);
        *valid = Rc::new(Cell::new(true));
    }
}

#[cfg(test)]
mod tests {
    use crate::arena::Arena;

    #[test]
    #[should_panic(expected = "after its Arena was cleared")]
    fn a_box_made_after_a_clear_that_kept_the_flag_is_invalidated_by_the_next() {
        let mut arena = Arena::new(1024);
        drop(arena.alloc(|| 1u64));
        arena.clear();
        let value = arena.alloc(|| 2u64);
        arena.clear();
        let _ = *value;
    }
}
