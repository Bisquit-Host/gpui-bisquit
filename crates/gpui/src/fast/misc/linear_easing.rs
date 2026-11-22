//! An animation's default easing, shared rather than allocated.
//!
//! `Animation::new` boxed `linear` into a fresh `Rc` each time, and an
//! element animated with `with_animation` builds its `Animation` each time
//! its view renders: one allocation an animation, every animation frame.

use std::rc::Rc;

thread_local! {
    static LINEAR: Rc<dyn Fn(f32) -> f32> = Rc::new(crate::linear);
}

/// The `linear` easing, as `Animation::new` holds it.
pub(crate) fn shared() -> Rc<dyn Fn(f32) -> f32> {
    LINEAR.with(Rc::clone)
}
