//! `Window::with_vertical_stretch` stretches what is painted inside it once:
//! the pieces a bordered quad is split into, kept to be inserted together
//! (in a layer, one by one), and a path, which is stretched before it is
//! binned into tiles, and text normally recorded directly into a layer.

use crate::{
    AppContext as _, BorderStyle, Bounds, Context, IntoElement, PathBuilder, Pixels, Render,
    ScaledPixels, Scene, Styled as _, TestAppContext, Window, blue, canvas, point, px, quad, red,
    size,
};

/// Paints a bordered, rounded quad and a rectangular path, the path either
/// stretched 2x about the window's top or painted where that stretch puts it.
struct Painted {
    stretched: bool,
}

impl Render for Painted {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let stretched = self.stretched;
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let clip = Bounds::new(point(px(0.), px(0.)), size(px(500.), px(500.)));
                let paint = |window: &mut Window, y: Pixels, height: Pixels| {
                    let mut path = PathBuilder::fill();
                    path.move_to(point(px(100.), y));
                    path.line_to(point(px(140.), y));
                    path.line_to(point(px(140.), y + height));
                    path.line_to(point(px(100.), y + height));
                    path.close();
                    window.paint_path(path.build().unwrap(), red());
                };
                if stretched {
                    window.with_vertical_stretch(clip, px(0.), 2., |window| {
                        // In a layer, where the pieces are inserted one by one.
                        window.paint_layer(clip, |window| {
                            let bounds =
                                Bounds::new(point(px(10.), px(10.)), size(px(40.), px(20.)))
                                    .scale(window.scale_factor());
                            let glyph = super::layers::glyph(bounds);
                            window.next_frame.scene.insert_layer_text(
                                glyph,
                                bounds,
                                glyph.content_mask.bounds,
                            );
                            window.paint_quad(quad(
                                Bounds::new(point(px(10.), px(10.)), size(px(40.), px(20.))),
                                px(4.),
                                red(),
                                px(1.),
                                blue(),
                                BorderStyle::Solid,
                            ));
                        });
                        paint(window, px(10.), px(20.));
                    });
                } else {
                    paint(window, px(20.), px(40.));
                }
            },
        )
        .size_full()
    }
}

fn draw(stretched: bool, read: impl FnOnce(&Scene, f32)) {
    let mut cx = TestAppContext::single();
    let window = cx.add_window(move |_, _| Painted { stretched });
    cx.update_window(window.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
        read(&window.rendered_frame.scene, window.scale_factor());
    })
    .unwrap();
}

#[test]
fn layer_text_stretches_with_its_row() {
    draw(true, |scene, factor| {
        let expected = Bounds::new(point(px(10.), px(20.)), size(px(40.), px(40.))).scale(factor);
        assert_eq!(scene.monochrome_sprites[0].bounds, expected);
    });
}

#[test]
fn a_split_quad_is_stretched_once() {
    draw(true, |scene, factor| {
        assert!(scene.quads.len() > 1, "the bordered quad is split");
        let stretched = Bounds::new(point(px(10.), px(20.)), size(px(40.), px(40.))).scale(factor);
        for quad in &scene.quads {
            assert_eq!(quad.bounds, stretched);
        }
    });
}

#[test]
fn a_path_is_stretched_before_it_is_binned() {
    let mut expected: Option<(Bounds<ScaledPixels>, usize)> = None;
    draw(false, |scene, _| {
        let path = &scene.paths[0];
        expected = Some((path.painted_bounds(), path.tile_count()));
    });
    draw(true, |scene, _| {
        let path = &scene.paths[0];
        assert_eq!(Some((path.painted_bounds(), path.tile_count())), expected);
    });
}
