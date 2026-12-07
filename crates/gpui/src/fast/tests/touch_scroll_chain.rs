//! Tests of which scroll containers a touch pan moves. See
//! [`crate::fast::misc::touch_scroll_chain`].

use crate::{
    AppContext as _, Context, Element as _, InteractiveElement as _, IntoElement, ListAlignment,
    ListState, ParentElement as _, PlatformInput, Render, ScrollDelta, ScrollEvent, ScrollHandle,
    ScrollSource, StatefulInteractiveElement as _, Styled as _, TestAppContext, TouchPhase, Window,
    div, list, point, px,
};

/// A page that scrolls a list below its first screen: the list sits one
/// viewport down and is as tall as the viewport.
struct Page {
    page: ScrollHandle,
    list: ListState,
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("page")
            .w(px(100.))
            .h(px(200.))
            .overflow_y_scroll()
            .track_scroll(&self.page)
            .child(div().h(px(200.)).w_full().flex_shrink_0())
            .child(
                list(self.list.clone(), |_, _, _| {
                    div().h(px(50.)).w_full().into_any()
                })
                .h(px(200.))
                .w_full()
                .flex_shrink_0(),
            )
            .child(div().h(px(400.)).w_full().flex_shrink_0())
    }
}

fn pan(phase: TouchPhase, dy: f32, source: ScrollSource) -> PlatformInput {
    PlatformInput::Scroll(ScrollEvent {
        position: point(px(50.), px(150.)),
        delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
        modifiers: Default::default(),
        touch_phase: phase,
        source,
    })
}

/// Scrolls the page with `source` until the list is under the scroll's
/// position, then once more. Returns how far the page and the list scrolled.
fn scroll_list_under_position(cx: &mut TestAppContext, source: ScrollSource) -> (f32, f32) {
    let page = ScrollHandle::new();
    let list = ListState::new(20, ListAlignment::Top, px(1000.));
    let window = cx.add_window({
        let (page, list) = (page.clone(), list.clone());
        move |_, _| Page { page, list }
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
        for (phase, dy) in [
            (TouchPhase::Started, 0.),
            (TouchPhase::Moved, -100.),
            (TouchPhase::Moved, -50.),
        ] {
            window.dispatch_event(pan(phase, dy, source), cx);
            window.draw(cx).clear(cx);
        }
    })
    .unwrap();
    (
        -f32::from(page.offset().y),
        -f32::from(list.scroll_px_offset_for_scrollbar().y),
    )
}

#[crate::test]
fn a_touch_pan_stays_with_the_containers_it_began_on(cx: &mut TestAppContext) {
    assert_eq!(
        scroll_list_under_position(cx, ScrollSource::Touch),
        (150., 0.),
        "the page keeps the pan that began on it"
    );
}

#[crate::test]
fn a_wheel_scrolls_the_container_under_it(cx: &mut TestAppContext) {
    assert_eq!(
        scroll_list_under_position(cx, ScrollSource::Pointer),
        (100., 50.),
        "a wheel has no pan to belong to"
    );
}
