//! The frame's instance data written only where it differs from what the
//! instance buffer already holds.
//!
//! Every frame used to write all of its instance data: on native backends a
//! write allocates a staging buffer of its size (on Metal, an IOKit call and
//! fresh pages to fault in) and records a copy of all of it, though most
//! frames redraw primitives that did not change, or changed in a few places.
//! A copy of the buffer's bytes is kept on the CPU instead, and a frame
//! writes the one span from the first to the last byte that differs.

use std::ops::Range;

/// The bytes written to the instance buffer, which wgpu creates zeroed.
#[derive(Default)]
pub(crate) struct UploadedInstances {
    buffer: Option<wgpu::Buffer>,
    bytes: Vec<u8>,
}

/// Bytes compared at a time when looking for the first or last difference.
const CHUNK: usize = 64;

impl UploadedInstances {
    /// Makes `buffer` hold each of `arrays` at its offset in `offsets`, with
    /// at most one write.
    pub(crate) fn write(
        &mut self,
        queue: &wgpu::Queue,
        buffer: &wgpu::Buffer,
        arrays: &[&[u8]],
        offsets: &[u64],
    ) {
        if self.buffer.as_ref() != Some(buffer) {
            self.buffer = Some(buffer.clone());
            self.bytes.clear();
        }
        let mut dirty: Option<Range<usize>> = None;
        for (data, &offset) in arrays.iter().zip(offsets) {
            let start = offset as usize;
            let end = start + data.len();
            let aligned_end = end.next_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT as usize);
            if self.bytes.len() < aligned_end {
                self.bytes.resize(aligned_end, 0);
            }
            let held = &mut self.bytes[start..end];
            let Some(changed) = differing(held, data) else {
                continue;
            };
            held[changed.clone()].copy_from_slice(&data[changed.clone()]);
            let changed = start + changed.start..start + changed.end;
            dirty = Some(match dirty {
                Some(dirty) => dirty.start.min(changed.start)..dirty.end.max(changed.end),
                None => changed,
            });
        }
        if let Some(dirty) = dirty {
            let alignment = wgpu::COPY_BUFFER_ALIGNMENT as usize;
            let start = dirty.start / alignment * alignment;
            let end = dirty.end.next_multiple_of(alignment);
            queue.write_buffer(buffer, start as u64, &self.bytes[start..end]);
        }
    }
}

/// The range from the first to the last byte where `held` and `new`, of the
/// same length, differ.
fn differing(held: &[u8], new: &[u8]) -> Option<Range<usize>> {
    let chunks = || held.chunks(CHUNK).zip(new.chunks(CHUNK));
    let first = chunks().position(|(held, new)| held != new)? * CHUNK;
    let last = chunks().rposition(|(held, new)| held != new)? * CHUNK;
    let bytes = |range: Range<usize>| held[range.clone()].iter().zip(&new[range]);
    let first = first + bytes(first..held.len()).position(|(a, b)| a != b)?;
    let end = (last + CHUNK).min(held.len());
    let end = last + bytes(last..end).rposition(|(a, b)| a != b)? + 1;
    Some(first..end)
}

#[cfg(test)]
mod tests {
    use super::differing;

    #[test]
    fn differing_spans_the_first_to_the_last_changed_byte() {
        let held = vec![0u8; 300];
        assert_eq!(differing(&held, &held), None);
        for (first, last) in [(0, 0), (5, 5), (63, 64), (10, 250), (299, 299), (0, 299)] {
            let mut new = held.clone();
            new[first] = 1;
            new[last] = 1;
            assert_eq!(differing(&held, &new), Some(first..last + 1));
        }
    }
}

#[cfg(all(test, feature = "test-support", not(target_family = "wasm")))]
mod pixel_tests {
    use gpui::{PlatformHeadlessRenderer as _, Quad, ScaledPixels, Scene, point, size};

    use crate::WgpuHeadlessRenderer;

    /// Twenty quads in a row; `changed` gets another color and `count` how many.
    fn scene(changed: usize, count: usize) -> Scene {
        let mut scene = Scene::default();
        for index in 0..count {
            let bounds = gpui::Bounds {
                origin: point(ScaledPixels(index as f32 * 8.), ScaledPixels(0.)),
                size: size(ScaledPixels(8.), ScaledPixels(8.)),
            };
            let color = if index == changed {
                0x00ff00ff
            } else {
                0xff0000ff
            };
            scene.insert_primitive(Quad {
                bounds,
                content_mask: gpui::ContentMask { bounds },
                background: gpui::Hsla::from(gpui::rgba(color)).into(),
                ..Default::default()
            });
        }
        scene.finish();
        scene
    }

    /// A frame drawn after others, which leave their instances in the
    /// buffer, draws its own quads.
    #[test]
    fn a_frame_after_others_draws_its_own_quads() {
        let Ok(mut renderer) = WgpuHeadlessRenderer::new() else {
            eprintln!("skipped: no wgpu adapter");
            return;
        };
        let target = size(gpui::DevicePixels(160), gpui::DevicePixels(8));
        for (changed, count) in [(3, 20), (17, 20), (17, 12), (0, 20), (3, 20)] {
            let image = renderer
                .render_scene_to_image(&scene(changed, count), target)
                .expect("frame rendered");
            for index in 0..20 {
                let expected = match index {
                    index if index >= count => [0, 0, 0, 255],
                    index if index == changed => [0, 255, 0, 255],
                    _ => [255, 0, 0, 255],
                };
                let pixel = image.get_pixel(index as u32 * 8 + 4, 4).0;
                assert_eq!(
                    pixel, expected,
                    "quad {index} of frame ({changed}, {count})"
                );
            }
        }
    }
}
