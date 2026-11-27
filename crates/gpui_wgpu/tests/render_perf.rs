use gpui::{PlatformHeadlessRenderer, Scene};
use gpui_wgpu::WgpuHeadlessRenderer;

#[test]
fn renderer_shaders_validate() -> anyhow::Result<()> {
    use gpui_wgpu::wgpu::naga;
    for source in [
        include_str!("../src/shaders_backdrop.wgsl"),
        concat!(
            include_str!("../src/shaders.wgsl"),
            include_str!("../src/shaders_storage.wgsl")
        ),
        concat!(
            include_str!("../src/shaders.wgsl"),
            include_str!("../src/shaders_webgl.wgsl")
        ),
    ] {
        let module = naga::front::wgsl::parse_str(source)?;
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)?;
    }
    Ok(())
}

/// The uniform struct must match `backdrop::Uniforms`, which asserts the same size.
#[test]
fn backdrop_uniforms_match_rust_layout() -> anyhow::Result<()> {
    use gpui_wgpu::wgpu::naga;
    let module = naga::front::wgsl::parse_str(include_str!("../src/shaders_backdrop.wgsl"))?;
    let mut layouter = naga::proc::Layouter::default();
    layouter.update(module.to_ctx())?;
    let (handle, _) = module
        .types
        .iter()
        .find(|(_, ty)| ty.name.as_deref() == Some("Backdrop"))
        .ok_or_else(|| anyhow::anyhow!("no Backdrop struct"))?;
    assert_eq!(layouter[handle].size, 304);
    Ok(())
}

fn quad(x: f32, width: f32, color: gpui::Hsla) -> gpui::Quad {
    let bounds = gpui::Bounds {
        origin: gpui::point(x.into(), 0.0.into()),
        size: gpui::size(width.into(), 32.0.into()),
    };
    gpui::Quad {
        order: 0,
        border_style: gpui::BorderStyle::Solid,
        bounds,
        content_mask: gpui::ContentMask { bounds },
        background: color.into(),
        border_color: color,
        corner_radii: gpui::Corners::default(),
        border_widths: gpui::Edges::default(),
    }
}

#[test]
fn batches_keep_equal_order_ties_and_ranges() {
    use gpui::PrimitiveBatch;
    let mut scene = Scene::default();
    for order in [0, 2, 2, 5, u32::MAX - 1] {
        let mut quad = quad(0., 32., gpui::red());
        quad.order = order;
        scene.quads.push(quad);
    }
    for order in [0, 1, 2, 6, u32::MAX - 1] {
        scene.backdrops.push(gpui::Backdrop {
            order,
            ..Default::default()
        });
    }
    scene.finish();
    let mut actual = Vec::new();
    for batch in scene.batches() {
        match batch {
            PrimitiveBatch::Quads(range) => {
                actual.extend(scene.quads[range].iter().map(|quad| (quad.order, 0)));
            }
            PrimitiveBatch::Backdrops(range) => {
                actual.extend(
                    scene.backdrops[range]
                        .iter()
                        .map(|backdrop| (backdrop.order, 1)),
                );
            }
            _ => panic!("Unexpected batch in quad/backdrop scene"),
        }
    }
    let mut expected: Vec<_> = scene
        .quads
        .iter()
        .map(|quad| (quad.order, 0))
        .chain(scene.backdrops.iter().map(|backdrop| (backdrop.order, 1)))
        .collect();
    expected.sort();
    assert_eq!(actual, expected);
    assert_eq!(Scene::default().batches().count(), 0);
}

fn glass(order: u32, y: f32, source: u8) -> gpui::Backdrop {
    let bounds = gpui::Bounds {
        origin: gpui::point(0.0.into(), y.into()),
        size: gpui::size(100.0.into(), 40.0.into()),
    };
    gpui::Backdrop {
        order,
        bounds,
        content_mask: gpui::ContentMask { bounds },
        kind: gpui::BackdropKind::Glass,
        effect: gpui::BackdropEffect {
            shape: bounds,
            source,
            ..Default::default()
        },
    }
}

fn capture(order: u32, y: f32, slot: u8) -> gpui::Backdrop {
    let mut backdrop = glass(order, y, 0);
    backdrop.kind = gpui::BackdropKind::Capture;
    backdrop.effect.slot = slot;
    backdrop
}

#[test]
fn backdrops_share_a_break_unless_their_source_changed() {
    let starts = |quads: &[(u32, f32)], backdrops: Vec<gpui::Backdrop>| {
        let mut scene = Scene::default();
        for &(order, y) in quads {
            let mut quad = quad(0., 100., gpui::red());
            quad.order = order;
            quad.bounds.origin.y = y.into();
            quad.content_mask.bounds = quad.bounds;
            scene.quads.push(quad);
        }
        scene.backdrops = backdrops;
        scene.finish();
        gpui_wgpu::backdrop_group_starts(&scene, 100, 400)
    };
    // Content drawn between two glasses elsewhere on screen leaves one break.
    assert_eq!(
        starts(&[(2, 300.)], vec![glass(1, 0., 0), glass(3, 100., 0)]),
        [0]
    );
    // Content over the second glass's source must be drawn before it is read.
    assert_eq!(
        starts(&[(2, 100.)], vec![glass(1, 0., 0), glass(3, 100., 0)]),
        [0, 1]
    );
    // A glass drawn over the next one's source counts as content too.
    assert_eq!(starts(&[], vec![glass(1, 0., 0), glass(2, 20., 0)]), [0, 1]);
    // A glass reading a slot does not read the target, so overdraw is fine.
    assert_eq!(
        starts(
            &[(3, 100.)],
            vec![capture(1, 100., 7), glass(2, 0., 0), glass(4, 100., 7)]
        ),
        [0]
    );
    // Recapturing a slot the group used needs a new break.
    assert_eq!(
        starts(
            &[],
            vec![capture(1, 0., 7), glass(2, 200., 7), capture(3, 300., 7)]
        ),
        [0, 2]
    );
}

/// Glass drawn after other frames has the pixels it has in a renderer's
/// first frame, whether or not the frame before had the same glass.
#[test]
fn glass_follows_its_uniforms_across_frames() {
    let Ok(mut renderer) = WgpuHeadlessRenderer::new() else {
        eprintln!("skipped: no wgpu adapter");
        return;
    };
    let size = gpui::size(gpui::DevicePixels(200), gpui::DevicePixels(200));
    let scene = |y: f32| {
        let mut scene = Scene::default();
        for (index, color) in [gpui::red(), gpui::blue(), gpui::green()]
            .into_iter()
            .enumerate()
        {
            let mut stripe = quad(0., 200., color);
            stripe.bounds.origin.y = (index as f32 * 64.).into();
            stripe.bounds.size.height = 64.0.into();
            stripe.content_mask.bounds = stripe.bounds;
            scene.insert_primitive(stripe);
        }
        let mut bar = glass(0, y, 0);
        bar.effect.blur_radius = 8.;
        bar.effect.corner_radius = 12.;
        bar.effect.layer_scale = [1., 1.];
        bar.effect.saturation = 1.;
        bar.effect.opacity = 1.;
        bar.effect.surface = [[1., 1., 1., 0.5]; 2];
        scene.insert_primitive(bar);
        scene.finish();
        scene
    };
    let render = |renderer: &mut WgpuHeadlessRenderer, y| {
        renderer
            .render_scene_to_image(&scene(y), size)
            .expect("frame rendered")
            .into_raw()
    };
    for y in [40., 120., 120., 40.] {
        let first = render(&mut WgpuHeadlessRenderer::new().expect("adapter"), y);
        assert!(render(&mut renderer, y) == first, "glass at {y}");
    }
}

/// Glass blurs only what was painted before it: an opaque quad painted over
/// part of the glass, which the renderer's opaque pass would otherwise draw
/// before every other batch, does not bleed into the rest of the glass.
#[test]
fn glass_does_not_read_opaque_quads_painted_after_it() {
    let Ok(mut renderer) = WgpuHeadlessRenderer::new() else {
        eprintln!("skipped: no wgpu adapter");
        return;
    };
    let size = gpui::size(gpui::DevicePixels(200), gpui::DevicePixels(200));
    let mut render = |cover: bool| {
        let mut scene = Scene::default();
        for (index, color) in [gpui::red(), gpui::blue(), gpui::green()]
            .into_iter()
            .enumerate()
        {
            let mut stripe = quad(0., 200., color);
            stripe.bounds.origin.y = (index as f32 * 64.).into();
            stripe.bounds.size.height = 64.0.into();
            stripe.content_mask.bounds = stripe.bounds;
            scene.insert_primitive(stripe);
        }
        let mut bar = glass(0, 40., 0);
        bar.effect.blur_radius = 8.;
        bar.effect.layer_scale = [1., 1.];
        bar.effect.saturation = 1.;
        bar.effect.opacity = 1.;
        scene.insert_primitive(bar);
        if cover {
            let mut cover = quad(60., 40., gpui::yellow());
            cover.bounds.origin.y = 40.0.into();
            cover.bounds.size.height = 40.0.into();
            cover.content_mask.bounds = cover.bounds;
            scene.insert_primitive(cover);
        }
        scene.finish();
        renderer
            .render_scene_to_image(&scene, size)
            .expect("frame rendered")
    };
    let bare = render(false);
    let covered = render(true);
    for y in 40..80 {
        for x in 0..58 {
            assert_eq!(
                covered.get_pixel(x, y),
                bare.get_pixel(x, y),
                "glass pixel ({x}, {y})"
            );
        }
    }
}

#[test]
#[ignore = "Requires a headless wgpu adapter; run with --ignored on a GPU host"]
fn renderer_reuses_bindings_after_instance_counts_and_target_sizes_change() -> anyhow::Result<()> {
    let mut renderer = WgpuHeadlessRenderer::new()?;
    for width in [64, 32, 64] {
        for count in [1, 20, 1] {
            let mut scene = Scene::default();
            for _ in 0..count {
                scene.insert_primitive(quad(0., width as f32, gpui::red()));
            }
            scene.finish();
            let image = renderer.render_scene_to_image(
                &scene,
                gpui::size(gpui::DevicePixels(width), gpui::DevicePixels(32)),
            )?;
            assert_eq!(image.dimensions(), (width as u32, 32));
            assert_eq!(image.get_pixel(8, 8).0, [255, 0, 0, 255]);
        }
    }
    Ok(())
}

/// Counts the test binary's allocations, for `frame_cost`.
mod allocations {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;

    thread_local! {
        static COUNTS: Cell<(u64, u64)> = const { Cell::new((0, 0)) };
    }

    struct Counting;

    // SAFETY: forwards to the system allocator.
    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            let _ = COUNTS.try_with(|c| {
                let (n, bytes) = c.get();
                c.set((n + 1, bytes + layout.size() as u64));
            });
            unsafe { System.alloc(layout) }
        }
        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            unsafe { System.dealloc(ptr, layout) }
        }
        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            let _ = COUNTS.try_with(|c| {
                let (n, bytes) = c.get();
                c.set((n + 1, bytes + new_size as u64));
            });
            unsafe { System.realloc(ptr, layout, new_size) }
        }
    }

    #[global_allocator]
    static ALLOCATOR: Counting = Counting;

    /// Allocations and allocated bytes of the calling thread so far.
    pub fn counts() -> (u64, u64) {
        COUNTS.with(|c| c.get())
    }
}

/// Instructions the calling thread has retired, where the CPU counts them.
fn instructions() -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" {
            fn thread_selfcounts(kind: i32, buffer: *mut u64, size: usize) -> i32;
        }
        let mut counts = [0u64; 2];
        // SAFETY: kind 1 writes instructions and cycles into the two counters.
        let status = unsafe { thread_selfcounts(1, counts.as_mut_ptr(), size_of_val(&counts)) };
        (status == 0).then_some(counts[0])
    }
    #[cfg(not(target_os = "macos"))]
    None
}

fn glyph_tile(atlas: &dyn gpui::PlatformAtlas, glyph: u32) -> gpui::AtlasTile {
    let key = gpui::AtlasKey::Glyph(gpui::RenderGlyphParams {
        font_id: gpui::FontId(9_999),
        glyph_id: gpui::GlyphId(glyph),
        font_size: gpui::px(12.),
        subpixel_variant: gpui::point(0, 0),
        scale_factor: 1.,
        is_emoji: false,
        subpixel_rendering: false,
        dilation: 0,
    });
    let bytes: Vec<u8> = (0..10 * 14).map(|i| ((i * 37) % 256) as u8).collect();
    atlas
        .get_or_insert_with(key, &mut || {
            Ok(Some((
                gpui::size(gpui::DevicePixels(10), gpui::DevicePixels(14)),
                std::borrow::Cow::Owned(bytes.clone()),
            )))
        })
        .expect("glyph uploaded")
        .expect("glyph tile")
}

fn sp(x: f32, y: f32, width: f32, height: f32) -> gpui::Bounds<gpui::ScaledPixels> {
    gpui::Bounds {
        origin: gpui::point(gpui::ScaledPixels(x), gpui::ScaledPixels(y)),
        size: gpui::size(gpui::ScaledPixels(width), gpui::ScaledPixels(height)),
    }
}

/// A phone screen of cards: a background, a bordered rounded card with a
/// shadow per row, and two lines of glyphs on each. `paths` adds a sparkline
/// per row; `glass` a tab bar of liquid glass over it. The cards start at
/// `top`.
fn ui_scene(
    atlas: &dyn gpui::PlatformAtlas,
    width: f32,
    height: f32,
    top: f32,
    paths: bool,
    glass: bool,
) -> Scene {
    let everywhere = gpui::ContentMask {
        bounds: sp(0., 0., width, height),
    };
    let mut scene = Scene::default();
    scene.insert_primitive(gpui::Quad {
        bounds: sp(0., 0., width, height),
        content_mask: everywhere,
        background: gpui::rgba(0xf4f4f6ff).into(),
        ..Default::default()
    });
    let tiles: Vec<_> = (0..40).map(|glyph| glyph_tile(atlas, glyph)).collect();
    let mut y = top;
    let mut row = 0;
    while y + 120. < height {
        let card = sp(32., y, width - 64., 112.);
        scene.insert_primitive(gpui::Shadow {
            order: 0,
            blur_radius: gpui::ScaledPixels(12.),
            bounds: card,
            corner_radii: gpui::Corners::all(gpui::ScaledPixels(24.)),
            content_mask: everywhere,
            color: gpui::rgba(0x00000020).into(),
            shape_bounds: card,
            shape_corner_radii: gpui::Corners::all(gpui::ScaledPixels(24.)),
            inset: false.into(),
            pad: 0,
        });
        scene.insert_primitive(gpui::Quad {
            bounds: card,
            content_mask: everywhere,
            background: gpui::rgba(0xffffffff).into(),
            border_color: gpui::rgba(0xddddddff).into(),
            corner_radii: gpui::Corners::all(gpui::ScaledPixels(24.)),
            border_widths: gpui::Edges::all(gpui::ScaledPixels(2.)),
            ..Default::default()
        });
        // A status dot and a badge with a different radius per corner.
        scene.insert_primitive(gpui::Quad {
            bounds: sp(56., y + 20., 16., 16.),
            content_mask: everywhere,
            background: gpui::rgba(0x22aa55ff).into(),
            corner_radii: gpui::Corners::all(gpui::ScaledPixels(8.)),
            ..Default::default()
        });
        scene.insert_primitive(gpui::Quad {
            bounds: sp(width - 200., y + 20., 120., 32.),
            content_mask: everywhere,
            background: gpui::rgba(0x3366ccff).into(),
            corner_radii: gpui::Corners {
                top_left: gpui::ScaledPixels(16.),
                top_right: gpui::ScaledPixels(4.),
                bottom_right: gpui::ScaledPixels(16.),
                bottom_left: gpui::ScaledPixels(4.),
            },
            ..Default::default()
        });
        for line in 0..2 {
            for glyph in 0..30 {
                scene.insert_primitive(gpui::MonochromeSprite {
                    order: 0,
                    animation: Default::default(),
                    bounds: sp(
                        88. + glyph as f32 * 11.,
                        y + 18. + line as f32 * 30.,
                        10.,
                        14.,
                    ),
                    content_mask: everywhere,
                    color: gpui::rgba(0x111111ff).into(),
                    tile: tiles[(glyph * 7 + line + row) % tiles.len()],
                    transformation: gpui::TransformationMatrix::unit(),
                });
            }
        }
        if paths {
            let mut path = gpui::PathBuilder::fill();
            path.move_to(gpui::point(gpui::px(60.), gpui::px(y + 100.)));
            for step in 1..24 {
                path.line_to(gpui::point(
                    gpui::px(60. + step as f32 * 12.),
                    gpui::px(y + 90. - ((step * 37 + row) % 13) as f32),
                ));
            }
            path.line_to(gpui::point(gpui::px(60. + 23. * 12.), gpui::px(y + 100.)));
            path.close();
            scene.insert_primitive(gpui::PaintedPath::new(
                path.build().expect("a closed path"),
                1.,
                gpui::ContentMask {
                    bounds: everywhere.bounds.map(|c| gpui::px(c.0)),
                },
                gpui::rgba(0x3366cc80).into(),
            ));
        }
        y += 136.;
        row += 1;
    }
    if glass {
        let mut bar = self::glass(0, height - 200., 0);
        bar.bounds = sp(48., height - 200., width - 96., 140.);
        bar.content_mask = everywhere;
        bar.effect.shape = bar.bounds;
        scene.insert_primitive(bar);
    }
    scene.finish();
    scene
}

/// Draws `scenes` in turn, a frame each, and prints what a frame cost.
fn measure(
    name: &str,
    renderer: &mut WgpuHeadlessRenderer,
    scenes: &[&Scene],
    size: gpui::Size<gpui::DevicePixels>,
) {
    let scene = |frame: u64| scenes[frame as usize % scenes.len()];
    if std::env::var("FRAME_COST_ONLY").is_ok_and(|only| only != name) {
        return;
    }
    for frame in 0..30 {
        renderer
            .render_scene(scene(frame), size)
            .expect("frame rendered");
    }
    renderer
        .render_scene_to_image(scene(0), size)
        .expect("frame rendered");
    let frames: u64 = std::env::var("FRAME_COST_FRAMES")
        .ok()
        .and_then(|f| f.parse().ok())
        .unwrap_or(200);
    let (mut instructions_total, mut allocations_total, mut bytes_total) = (0, 0, 0);
    let mut times = Vec::new();
    for frame in 0..frames {
        let (allocations, bytes) = allocations::counts();
        let start = instructions().unwrap_or(0);
        let started = std::time::Instant::now();
        renderer
            .render_scene(scene(frame), size)
            .expect("frame rendered");
        times.push(started.elapsed());
        instructions_total += instructions().unwrap_or(0) - start;
        let (allocations_after, bytes_after) = allocations::counts();
        allocations_total += allocations_after - allocations;
        bytes_total += bytes_after - bytes;
        if frame % 20 == 19 {
            // Lets the GPU catch up, outside the measurement.
            renderer
                .render_scene_to_image(scene(frame + 1), size)
                .expect("frame rendered");
        }
    }
    times.sort();
    println!(
        "{name:<10} {:>9.3} Minstr/frame {:>8.1} allocs/frame {:>9.1} KiB/frame {:>7.1} us median",
        instructions_total as f64 / frames as f64 / 1e6,
        allocations_total as f64 / frames as f64,
        bytes_total as f64 / frames as f64 / 1024.,
        times[times.len() / 2].as_secs_f64() * 1e6,
    );
}

/// The CPU cost of drawing a steady phone-sized frame: instructions,
/// allocations and allocated bytes of `render_scene` on the calling thread.
#[gpui::test]
#[ignore = "Manual measurement; requires a headless wgpu adapter"]
fn frame_cost(cx: &mut gpui::TestAppContext) {
    use gpui::{ParentElement as _, Styled as _};
    let mut renderer = WgpuHeadlessRenderer::new().expect("frame_cost requires a GPU");
    let size = gpui::size(gpui::DevicePixels(1080), gpui::DevicePixels(2400));
    let atlas = renderer.sprite_atlas();
    for (name, paths, glass) in [
        ("ui", false, false),
        ("paths", true, false),
        ("glass", false, true),
    ] {
        let scene = ui_scene(atlas.as_ref(), 1080., 2400., 40., paths, glass);
        measure(name, &mut renderer, &[&scene], size);
    }
    // Every primitive moves every frame, as in a scroll drawn without layers.
    let scenes = [40., 41.].map(|top| ui_scene(atlas.as_ref(), 1080., 2400., top, false, false));
    measure("moving", &mut renderer, &[&scenes[0], &scenes[1]], size);

    // Cards clipped to their rounded corners, as `overflow_hidden` draws them.
    struct Cards;
    impl gpui::Render for Cards {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            gpui::div()
                .size_full()
                .flex()
                .flex_col()
                .gap(gpui::px(8.))
                .bg(gpui::white())
                .children((0..12).map(|row| {
                    gpui::div()
                        .h(gpui::px(48.))
                        .flex_shrink_0()
                        .rounded(gpui::px(12. + row as f32 * 0.1))
                        .overflow_hidden()
                        .bg(gpui::rgba(0xeeeeeeff))
                        .child(gpui::div().h(gpui::px(16.)).bg(gpui::rgba(0x3366ccff)))
                }))
        }
    }
    use gpui::AppContext as _;
    let window = cx.update(|cx| {
        cx.open_window(Default::default(), |_, cx| cx.new(|_| Cards))
            .unwrap()
    });
    window
        .update(cx, |_, window, cx| {
            window.draw(cx).clear(cx);
            let scene = window.painted_scene();
            let bounds = window
                .viewport_size()
                .map(|p| gpui::DevicePixels((f32::from(p) * window.scale_factor()) as i32));
            measure("rounded", &mut renderer, &[scene], bounds);
        })
        .unwrap();
}
