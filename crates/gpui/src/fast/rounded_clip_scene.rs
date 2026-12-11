//! Transport rounded clip groups through the existing renderer layer graph.
//! No public primitive or ContentMask layout changes. Texture ids in
//! 0xF1000000.. identify clip groups, not atlas sprites or scroll tiles. Such a
//! group's LayerFrame has tile_size=0 and contains its drawable scene plus
//! a geometry LayerFrame (key u32::MAX). Horizontal radii are on the group
//! sprite and vertical radii occupy that frame's background RGBA, in
//! TL/TR/BR/BL order. This frame is metadata and is never composited.
//! Renderers evaluate the independent padding edges in colour fragments;
//! rounded groups do not allocate intermediate render targets.

use std::{mem, rc::Rc};

use crate::fast::rounded_clip::{ClipOperation, Shape};
use crate::{
    AtlasTextureId, AtlasTextureKind, AtlasTile, ContentMask, LayerContent, LayerFrame, LayerKey,
    PolychromeSprite, Rgba, Scene, TileId,
    scene::{PaintOperation, Primitive},
};

const CLIP_TEXTURE_BASE: u32 = 0xF100_0000;
const GEOMETRY_KEY: LayerKey = LayerKey(u32::MAX);

/// Materialize private paint scopes as existing, renderer-readable layer
/// objects. Preserve the original operation stream for retained paint ranges.
pub(crate) fn compile(scene: &mut Scene) {
    if scene.fast_rounded_clip.scopes.is_empty() || scene.fast_rounded_clip.compiled {
        return;
    }
    // The platform reads the original placements for layout, stacking, and
    // input. Only the renderer traverses holes inside clip groups.
    scene.native_views.sort_by_key(|view| view.order);
    scene.keep_first_painted_native_views();
    let operations = mem::take(&mut scene.paint_operations);
    let layers: Vec<LayerFrame> = scene
        .layers
        .frames
        .iter()
        .filter(|frame| frame.tile_size != 0)
        .cloned()
        .collect();
    let mut spare_groups = mem::take(&mut scene.fast_rounded_clip.spare_groups).into_iter();
    let mut new_group = || {
        let mut group = spare_groups.next().unwrap_or_default();
        unshared(&mut group).layers.frames.clone_from(&layers);
        group
    };
    let holds_backdrop = scopes_holding_backdrops(&operations);
    let mut begins = 0;
    let mut root = scene.fast_rounded_clip.spare.take().unwrap_or_default();
    root.layers.frames.clone_from(&layers);
    // The groups open around the operation at hand, innermost last.
    let mut open: Vec<Rc<Scene>> = Vec::new();
    let mut shapes = Vec::new();
    let mut redundant = Vec::new();
    // What popups painted goes in their bands again (see
    // `fast::beyond_window::bands`).
    let popups = mem::take(&mut scene.fast_popups);
    for (index, operation) in operations.iter().enumerate() {
        if !popups.operations.is_empty() {
            root.fast_popups.forced = Some(popups.operations.band_at(index));
        }
        match operation {
            PaintOperation::FastRoundedClip(ClipOperation::Begin(shape)) => {
                // Glass reads the pixels drawn before it in the frame, which a
                // clip group's own scene does not hold: a scope with a backdrop
                // is drawn inline, clipped to its content mask as upstream does.
                let inline = shapes.contains(shape) || holds_backdrop[begins];
                begins += 1;
                redundant.push(inline);
                shapes.push(*shape);
                if !inline {
                    open.push(new_group());
                }
            }
            PaintOperation::FastRoundedClip(ClipOperation::End) => {
                let shape = shapes.pop().expect("balanced rounded clips");
                if redundant.pop().expect("rounded clip ownership") {
                    continue;
                }
                let mut child = open.pop().expect("rounded clip scene");
                let group = unshared(&mut child);
                if group.is_empty() {
                    continue;
                }
                group.layers.frames.push(geometry(shape));
                group.finish();
                let parent = innermost(&mut root, &mut open);
                let key = LayerKey(0x0100_0000 + parent.layers.frames.len() as u32);
                parent.layers.frames.push(LayerFrame {
                    key,
                    generation: 0,
                    background: Rgba::default(),
                    tile_size: 0,
                    content: LayerContent::from(child),
                    dirty_tiles: Vec::new(),
                });
                parent.insert_primitive(PolychromeSprite {
                    order: 0,
                    pad: 0,
                    grayscale: false.into(),
                    opacity: 1.,
                    bounds: shape.bounds,
                    content_mask: ContentMask {
                        bounds: shape.bounds,
                    },
                    corner_radii: shape.radii.map(|radius| radius.width),
                    tile: AtlasTile {
                        texture_id: AtlasTextureId {
                            index: CLIP_TEXTURE_BASE + key.0 - 0x0100_0000,
                            kind: AtlasTextureKind::Polychrome,
                        },
                        tile_id: TileId(0),
                        padding: 0,
                        bounds: Default::default(),
                    },
                });
            }
            PaintOperation::Primitive(Primitive::NativeView(view)) => {
                // AppKit hosts one occurrence of each view. Keep its first paint
                // across sibling clip groups as well as within any one scene.
                if scene
                    .native_views
                    .iter()
                    .any(|first| first.id == view.id && first.hitbox_id == view.hitbox_id)
                {
                    innermost(&mut root, &mut open).insert_primitive(*view);
                }
            }
            PaintOperation::Primitive(primitive) => match open.last_mut() {
                Some(group) => unshared(group).insert_primitive(primitive.clone()),
                None => insert_drawn(&mut root, primitive),
            },
            PaintOperation::StartLayer(bounds) => {
                innermost(&mut root, &mut open).push_layer(*bounds)
            }
            PaintOperation::EndLayer => innermost(&mut root, &mut open).pop_layer(),
        }
    }
    assert!(
        shapes.is_empty() && open.is_empty(),
        "balanced rounded clips"
    );
    root.paint_operations = operations;
    root.fast_popups = popups;
    root.fast_rounded_clip = mem::take(&mut scene.fast_rounded_clip);
    if scene.native_views.len() != root.native_views.len() {
        let mut direct = mem::replace(&mut root.native_views, mem::take(&mut scene.native_views));
        direct.sort_by_key(|view| view.order);
        let indices = direct
            .iter()
            .map(|view| {
                root.native_views
                    .iter()
                    .position(|placement| {
                        placement.id == view.id && placement.hitbox_id == view.hitbox_id
                    })
                    .expect("every directly drawn native view has a placement")
            })
            .collect();
        root.fast_rounded_clip.native_batches = Some(Box::new(NativeBatches { direct, indices }));
    }
    root.fast_rounded_clip.compiled = true;
    root.sort_scratch = mem::take(&mut scene.sort_scratch);
    // The next frame painted into this scene replays the orderings this one
    // was painted with, and the next compiled here those of this root.
    mem::swap(&mut root.primitive_bounds, &mut scene.primitive_bounds);
    mem::swap(scene, &mut *root);
    let mut painted = root;
    painted.clear();
    painted.stretch = None;
    scene.fast_rounded_clip.spare = Some(painted);
}

/// The scene of the innermost open group, or the root's when none is open.
fn innermost<'a>(root: &'a mut Scene, open: &'a mut [Rc<Scene>]) -> &'a mut Scene {
    match open.last_mut() {
        Some(group) => unshared(group),
        None => root,
    }
}

/// A group's scene while it is being compiled, which nothing else holds yet.
fn unshared(group: &mut Rc<Scene>) -> &mut Scene {
    Rc::get_mut(group).expect("a clip group being compiled is not shared")
}

/// Inserts `primitive` into the root scene being compiled as
/// [`Scene::insert_primitive`] does, but outside a layer only among the
/// primitives it draws: the root's paint operations are the ones it was
/// painted with, put back once it is compiled. A layer's primitives are
/// inserted as it ends, from the paint operations it holds.
fn insert_drawn(root: &mut Scene, primitive: &Primitive) {
    debug_assert!(root.stretch.is_none());
    if !root.fast_top_level() {
        root.insert_primitive(primitive.clone());
        return;
    }
    let clipped_bounds = primitive.clipped_bounds();
    if clipped_bounds.is_empty() {
        return;
    }
    let order = crate::fast::beyond_window::bands::order(root, clipped_bounds, 0);
    root.push_primitive(primitive.clone(), order);
}

/// Takes the clip groups' scenes out of a scene compiled before it is
/// cleared, cleared themselves and in the order their scopes began, so the
/// next frame compiled into it reuses their memory and replays their
/// orderings. A group's scene something else still holds is left to it.
pub(crate) fn reclaim_groups(scene: &mut Scene) {
    let mut groups = mem::take(&mut scene.fast_rounded_clip.spare_groups);
    reclaim_from(&mut scene.layers.frames, &mut groups);
    scene.fast_rounded_clip.spare_groups = groups;
}

fn reclaim_from(frames: &mut Vec<LayerFrame>, groups: &mut Vec<Rc<Scene>>) {
    for frame in frames.drain(..) {
        if frame.tile_size != 0 || frame.key == GEOMETRY_KEY {
            continue;
        }
        let Some(mut group) = frame.content.into_scene() else {
            continue;
        };
        let Some(scene) = Rc::get_mut(&mut group) else {
            continue;
        };
        let mut nested = mem::take(&mut scene.layers.frames);
        scene.clear();
        groups.push(group);
        reclaim_from(&mut nested, groups);
    }
}

/// For each rounded clip scope, in the order the scopes begin, whether a
/// backdrop is painted inside it, directly or in a scope nested in it.
fn scopes_holding_backdrops(operations: &[PaintOperation]) -> Vec<bool> {
    let mut holds = Vec::new();
    let mut open = Vec::new();
    for operation in operations {
        match operation {
            PaintOperation::FastRoundedClip(ClipOperation::Begin(_)) => {
                open.push(holds.len());
                holds.push(false);
            }
            PaintOperation::FastRoundedClip(ClipOperation::End) => {
                open.pop();
            }
            PaintOperation::Primitive(crate::scene::Primitive::Backdrop(_)) => {
                for &scope in &open {
                    holds[scope] = true;
                }
            }
            _ => {}
        }
    }
    holds
}

/// A clip's child scene draws its own native view holes. The root retains
/// all placements in upstream draw order for platform layout and input, and
/// emits GPU batches for just the views directly painted into that scene.
pub(crate) struct NativeBatches {
    direct: Vec<crate::PaintNativeView>,
    indices: Vec<usize>,
}

pub(crate) fn native_batches(scene: &Scene) -> (&[crate::PaintNativeView], Option<&[usize]>) {
    match scene.fast_rounded_clip.native_batches.as_deref() {
        Some(batches) => (&batches.direct, Some(&batches.indices)),
        None => (&scene.native_views, None),
    }
}

fn geometry(shape: Shape) -> LayerFrame {
    let r = shape.radii;
    LayerFrame {
        key: GEOMETRY_KEY,
        generation: 0,
        // Private analytic geometry: horizontal radii are on the group sprite;
        // this non-composited frame carries the corresponding vertical radii.
        background: Rgba {
            r: r.top_left.height.0,
            g: r.top_right.height.0,
            b: r.bottom_right.height.0,
            a: r.bottom_left.height.0,
        },
        tile_size: 0,
        content: Scene::default().into(),
        dirty_tiles: Vec::new(),
    }
}
