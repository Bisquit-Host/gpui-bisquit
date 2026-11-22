//! Image painting that leaves the sprite atlas alone for an image the
//! content mask hides.

use crate::{Bounds, Pixels, Window};

/// Whether an image whose visible part is `visible_bounds` would paint
/// nothing: its sprite, snapped as `Window::paint_image` snaps it, misses the
/// content mask, so `Scene::insert_primitive` would drop it. Upstream looks
/// the image up in the atlas first, uploading every frame of a list's images
/// scrolled out of view the first time they are painted.
pub(crate) fn is_hidden(window: &Window, visible_bounds: Bounds<Pixels>) -> bool {
    window
        .snap_bounds(visible_bounds)
        .intersect(&window.snapped_content_mask().bounds)
        .is_empty()
}
