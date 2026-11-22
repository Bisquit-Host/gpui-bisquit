use std::sync::Arc;

use image::{Frame, ImageBuffer, Rgba};
use smallvec::SmallVec;

use crate::{
    AtlasKey, ImageSource, IntoElement, ParentElement as _, RenderImage, RenderImageParams,
    Styled as _, TestAppContext, div, img, point, px, size,
};

fn image() -> Arc<RenderImage> {
    let frame = Frame::new(ImageBuffer::from_pixel(4, 4, Rgba([0, 0, 0, 255])));
    Arc::new(RenderImage::new(SmallVec::from_elem(frame, 1)))
}

fn key(image: &RenderImage) -> AtlasKey {
    RenderImageParams {
        image_id: image.id,
        frame_index: 0,
    }
    .into()
}

#[crate::test]
fn an_image_clipped_out_of_view_is_not_uploaded(cx: &mut TestAppContext) {
    let window = cx.add_empty_window();
    let (shown, hidden) = (image(), image());
    window.draw(point(px(0.), px(0.)), size(px(100.), px(100.)), |_, _| {
        div()
            .size(px(100.))
            .overflow_hidden()
            .child(img(ImageSource::Render(shown.clone())).size(px(40.)))
            .child(div().h(px(200.)))
            .child(img(ImageSource::Render(hidden.clone())).size(px(40.)))
            .into_any_element()
    });
    window.update(|window, _| {
        assert!(window.sprite_atlas.contains(&key(&shown)));
        assert!(!window.sprite_atlas.contains(&key(&hidden)));
    });
}

#[test]
fn a_string_names_the_resource_url_parsing_names() {
    use std::str::FromStr as _;

    for source in [
        "avatars/0.png",
        "oauth-google",
        "https://cdn.example.com/icon.png",
        "https://",
        "C:\\icons\\a.png",
        " \thttps://example.com",
        "data:image/png;base64,AAAA",
        "a:b",
        ":",
        "",
    ] {
        let parses = url::Url::from_str(source).is_ok();
        assert_eq!(crate::fast::images::is_uri(source), parses, "{source:?}");
        let resource = match crate::fast::images::source_of(source.into()) {
            ImageSource::Resource(resource) => resource,
            _ => unreachable!("a string is a resource"),
        };
        assert_eq!(
            matches!(resource, crate::Resource::Uri(_)),
            parses,
            "{source:?}"
        );
    }
}
