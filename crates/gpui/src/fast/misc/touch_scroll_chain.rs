//! Which scroll containers a touch pan may move.
//!
//! A pan belongs to the containers under the finger when it began, as in
//! Compose's nested scrolling. Its scroll events, momentum included, are all
//! hit-tested where it began, but against the frame as it is drawn now, so a
//! nested container that slides under that point while an ancestor scrolls
//! would take the rest of the pan: a page flung towards a list inside it
//! stops dead when the list arrives under the finger.
//!
//! Each scroll container reports itself for every scroll event. Those hit by
//! the event that starts a pan form its chain, and only they handle the rest.

use crate::{DispatchPhase, ScrollEvent, ScrollSource, TouchPhase, Window};

#[derive(Default)]
pub(crate) struct TouchScrollChain {
    /// The containers of the current pan, by the address of their scroll state.
    containers: Vec<usize>,
}

impl TouchScrollChain {
    /// A mouse event is about to be dispatched.
    pub(crate) fn begin_dispatch(window: &mut Window, event: &dyn std::any::Any) {
        if event
            .downcast_ref::<ScrollEvent>()
            .is_some_and(|event| Self::starts_pan(event))
        {
            window.fast_touch_scroll_chain.containers.clear();
        }
    }

    /// Whether the container `container`, `hit` by `event`, may handle it.
    /// Called by every scroll container in both phases of every scroll event.
    pub(crate) fn admits(
        window: &mut Window,
        event: &ScrollEvent,
        phase: DispatchPhase,
        container: usize,
        hit: bool,
    ) -> bool {
        if event.source != ScrollSource::Touch {
            return hit;
        }
        let chain = &mut window.fast_touch_scroll_chain.containers;
        if hit && phase == DispatchPhase::Capture && Self::starts_pan(event) {
            chain.push(container);
        }
        hit && chain.contains(&container)
    }

    fn starts_pan(event: &ScrollEvent) -> bool {
        event.source == ScrollSource::Touch && event.touch_phase == TouchPhase::Started
    }
}
