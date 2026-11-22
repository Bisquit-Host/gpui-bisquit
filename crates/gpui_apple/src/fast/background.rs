//! A frame whose first primitive is an opaque, square, borderless quad over
//! the whole target, as a window's root background usually is, clears the
//! target to that quad's colour instead of drawing it, as `gpui_wgpu`'s
//! `fast::frame` does. The clear is free; the quad runs the quad fragment
//! shader on every pixel of the target, about a seventh of a busy frame's GPU
//! time at 2400×1600.

use std::ops::Range;

use gpui::{Bounds, DevicePixels, PrimitiveBatch, ScaledPixels, Scene, Size};
use objc2_metal::MTLClearColor;

/// The colour to clear the target to in place of `scene.quads[0]`, when the
/// frame's first batch starts with a quad that, drawn over any clear colour,
/// writes the same bytes to every pixel of a `viewport`-sized target.
pub(crate) fn clear(scene: &Scene, viewport: Size<DevicePixels>) -> Option<MTLClearColor> {
    let quad = scene.quads.first()?;
    if !matches!(
        scene.batches().next(),
        Some(PrimitiveBatch::Quads(range)) if range.start == 0 && !range.is_empty()
    ) {
        return None;
    }
    let color = quad.background.as_solid()?;
    let covers = |bounds: Bounds<ScaledPixels>| {
        bounds.origin.x.0 <= 0.0
            && bounds.origin.y.0 <= 0.0
            && bounds.origin.x.0 + bounds.size.width.0 >= viewport.width.0 as f32
            && bounds.origin.y.0 + bounds.size.height.0 >= viewport.height.0 as f32
    };
    let radii = quad.corner_radii;
    let widths = quad.border_widths;
    let square = [
        radii.top_left,
        radii.top_right,
        radii.bottom_right,
        radii.bottom_left,
    ]
    .iter()
    .all(|radius| radius.0 == 0.0);
    let borderless = [widths.top, widths.right, widths.bottom, widths.left]
        .iter()
        .all(|width| width.0 == 0.0);
    if color.a < 1.0
        || !square
        || !borderless
        || !covers(quad.bounds)
        || !covers(quad.content_mask.bounds)
    {
        return None;
    }
    // The shader's `hsla_to_rgba`, so the clear matches the drawn quad.
    let h = color.h * 6.0;
    let c = (1.0 - (2.0 * color.l - 1.0).abs()) * color.s;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let m = color.l - c / 2.0;
    let (r, g, b) = match h {
        h if (0.0..1.0).contains(&h) => (c, x, 0.0),
        h if (1.0..2.0).contains(&h) => (x, c, 0.0),
        h if (2.0..3.0).contains(&h) => (0.0, c, x),
        h if (3.0..4.0).contains(&h) => (0.0, x, c),
        h if (4.0..5.0).contains(&h) => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    Some(MTLClearColor {
        red: f64::from(r + m),
        green: f64::from(g + m),
        blue: f64::from(b + m),
        alpha: 1.0,
    })
}

/// `range` of the frame's quads less the one `clear` replaced.
pub(crate) fn skip_cleared(range: Range<usize>, cleared: bool) -> Range<usize> {
    if cleared && range.start == 0 {
        1..range.end
    } else {
        range
    }
}

#[cfg(test)]
mod tests {
    use gpui::{
        Bounds, ContentMask, DevicePixels, Hsla, Quad, ScaledPixels, Scene, Shadow, Size, point,
        size,
    };

    use crate::metal_renderer::MetalRenderer;

    const VIEWPORT: Size<DevicePixels> = size(DevicePixels(8), DevicePixels(6));

    fn bounds(x: f32, y: f32, w: f32, h: f32) -> Bounds<ScaledPixels> {
        Bounds {
            origin: point(ScaledPixels(x), ScaledPixels(y)),
            size: size(ScaledPixels(w), ScaledPixels(h)),
        }
    }

    /// A window background of `color` with a translucent quad over part of
    /// it, preceded by a shadow that draws nothing when `drawn`, which keeps
    /// the background from being the frame's first batch.
    fn scene(color: Hsla, drawn: bool) -> Scene {
        let mut scene = Scene::default();
        if drawn {
            let outside = bounds(-100., -100., 1., 1.);
            scene.insert_primitive(Shadow {
                order: 0,
                blur_radius: ScaledPixels(0.),
                bounds: outside,
                corner_radii: Default::default(),
                content_mask: ContentMask { bounds: outside },
                color: Hsla::transparent_black(),
                element_bounds: outside,
                element_corner_radii: Default::default(),
                inset: 0,
                pad: 0,
            });
        }
        let window = bounds(0., 0., 8., 6.);
        scene.insert_primitive(Quad {
            bounds: window,
            content_mask: ContentMask { bounds: window },
            background: color.into(),
            ..Default::default()
        });
        scene.insert_primitive(Quad {
            bounds: bounds(2., 2., 3., 3.),
            content_mask: ContentMask { bounds: window },
            background: Hsla {
                a: 0.5,
                ..color.opacity(1.)
            }
            .into(),
            ..Default::default()
        });
        scene.finish();
        scene
    }

    #[test]
    fn a_cleared_background_has_the_drawn_backgrounds_pixels() -> anyhow::Result<()> {
        let mut renderer = MetalRenderer::new_headless(Default::default())?;
        let mut seed = 0x9e37_79b9_u32;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed >> 8) as f32 / (1 << 24) as f32
        };
        for index in 0..2000 {
            let color = if index < 64 {
                // Every hue sector's edges, at the extremes of s and l.
                Hsla {
                    h: (index / 8) as f32 / 6.,
                    s: [0., 1.][index % 2],
                    l: [0., 0.5, 1., 0.25][(index / 2) % 4],
                    a: 1.,
                }
            } else {
                Hsla {
                    h: next(),
                    s: next(),
                    l: next(),
                    a: 1.,
                }
            };
            let cleared = scene(color, false);
            assert!(super::clear(&cleared, VIEWPORT).is_some());
            assert!(super::clear(&scene(color, true), VIEWPORT).is_none());
            for opaque in [true, false] {
                renderer.opaque = opaque;
                let expected = renderer.render_scene_to_image(&scene(color, true), VIEWPORT)?;
                let actual = renderer.render_scene_to_image(&cleared, VIEWPORT)?;
                assert_eq!(actual, expected, "{color:?}, opaque: {opaque}");
            }
        }
        Ok(())
    }

    #[test]
    fn only_an_opaque_square_borderless_quad_over_the_target_is_cleared() {
        let window = bounds(0., 0., 8., 6.);
        let base = Quad {
            bounds: window,
            content_mask: ContentMask { bounds: window },
            background: Hsla::white().into(),
            ..Default::default()
        };
        let cases = [
            (base, true),
            (
                Quad {
                    bounds: bounds(0., 0., 8., 5.),
                    ..base
                },
                false,
            ),
            (
                Quad {
                    content_mask: ContentMask {
                        bounds: bounds(1., 0., 7., 6.),
                    },
                    ..base
                },
                false,
            ),
            (
                Quad {
                    background: Hsla::white().opacity(0.9).into(),
                    ..base
                },
                false,
            ),
            (
                Quad {
                    corner_radii: gpui::Corners::all(ScaledPixels(1.)),
                    ..base
                },
                false,
            ),
            (
                Quad {
                    border_widths: gpui::Edges::all(ScaledPixels(1.)),
                    ..base
                },
                false,
            ),
        ];
        for (quad, cleared) in cases {
            let mut scene = Scene::default();
            scene.insert_primitive(quad);
            scene.finish();
            assert_eq!(
                super::clear(&scene, VIEWPORT).is_some(),
                cleared,
                "{quad:?}"
            );
        }
    }
}
