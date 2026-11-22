//! Images: what `img`'s sources cost each render, and painting that leaves
//! the sprite atlas alone for an image the content mask hides.

use std::str::FromStr as _;

use crate::{Bounds, ImageSource, Pixels, Resource, SharedString, Window};

/// Whether `uri` parses as an absolute URL, which `img` asks of every string
/// it is given, each render. Such a URL has a scheme ended by `:`, so a
/// string without one, as an embedded asset's path, is not one, unparsed.
pub(crate) fn is_uri(uri: &str) -> bool {
    uri.contains(':') && url::Url::from_str(uri).is_ok()
}

/// `img`'s source for a shared string, a URI or an embedded resource as
/// upstream chooses, holding the string itself where upstream copied it.
pub(crate) fn source_of(s: SharedString) -> ImageSource {
    if is_uri(&s) {
        ImageSource::Resource(Resource::Uri(s.into()))
    } else {
        ImageSource::Resource(Resource::Embedded(s))
    }
}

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
