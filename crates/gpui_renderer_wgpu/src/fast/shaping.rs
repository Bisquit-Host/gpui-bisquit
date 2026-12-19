//! Shaping one line with cosmic-text without rebuilding its buffers.
//!
//! Upstream shapes each line into a new `ShapeLine` and lays it out into a new
//! `Vec<LayoutLine>`, so every span, word and glyph vector is allocated again
//! and dropped after the call. `ShapeLine::build` also runs the bidi algorithm
//! and shapes an ellipsis, which GPUI never asks cosmic-text to draw: for a
//! short label that ellipsis is a seventh of the shaping. Here one `ShapeLine`
//! and its layout buffers are kept for the next line, and a line of ASCII text,
//! which is always one left-to-right run, is shaped as that one span. A line in
//! one font hands cosmic-text its attributes as defaults rather than as a span,
//! so they are not looked up in a range map for every glyph.

use std::{mem, ops::Range};

use cosmic_text::{
    Attrs, AttrsList, Ellipsize, FontSystem, Hinting, LayoutLine, ShapeLine, ShapeSpan, Shaping,
    Wrap,
};
use gpui::{FontId, GlyphId, LineLayout, Pixels, ShapedGlyph, ShapedRun, point};

use crate::cosmic_text_system::CosmicTextSystemState;

const TAB_WIDTH: u16 = 4;

/// Shaping buffers kept between `layout_line` calls.
#[derive(Default)]
pub(crate) struct ShapeScratch {
    line: Option<ShapeLine>,
    layout_lines: Vec<LayoutLine>,
}

impl ShapeScratch {
    /// Returns `layout`, keeping the vector [`shape`] returned so its glyph
    /// buffers are reused by the next line.
    pub(crate) fn finish(
        &mut self,
        layout: LineLayout,
        layout_lines: Vec<LayoutLine>,
    ) -> LineLayout {
        self.layout_lines = layout_lines;
        layout
    }
}

/// `AttrsList::add_span`, except that the first span, when it covers the whole
/// line, becomes the list's defaults. cosmic-text looks a glyph's attributes up
/// in the spans for every glyph and grapheme it shapes; with none it reads the
/// defaults straight away, which are then those same attributes.
pub(crate) fn add_span(list: &mut AttrsList, range: Range<usize>, attrs: &Attrs, line_len: usize) {
    if !range.is_empty() && range == (0..line_len) && list.spans_iter().next().is_none() {
        *list = AttrsList::new(attrs);
    } else {
        list.add_span(range, attrs);
    }
}

/// Shapes `text` as one unwrapped line, as `ShapeLine::new` followed by
/// `layout_to_buffer` would. Pass the result back to [`ShapeScratch::finish`].
pub(crate) fn shape(
    state: &mut CosmicTextSystemState,
    text: &str,
    attrs_list: &AttrsList,
    font_size: Pixels,
) -> Vec<LayoutLine> {
    let scratch = &mut state.fast_shaping;
    let font_system = &mut state.font_system;
    let line = match &mut scratch.line {
        Some(line) => {
            build(line, font_system, text, attrs_list);
            line
        }
        None => scratch.line.insert(ShapeLine::new(
            font_system,
            text,
            attrs_list,
            Shaping::Advanced,
            TAB_WIDTH,
        )),
    };
    let mut layout_lines = mem::take(&mut scratch.layout_lines);
    line.layout_to_buffer(
        &mut state.scratch,
        f32::from(font_size),
        None,
        Wrap::None,
        Ellipsize::None,
        None,
        &mut layout_lines,
        None,
        Hinting::Disabled,
    );
    layout_lines
}

/// Groups a laid out line's glyphs into runs of one font, as upstream did,
/// with each run's vector allocated once at its length instead of grown glyph
/// by glyph.
pub(crate) fn shaped_runs(
    state: &mut CosmicTextSystemState,
    layout: &LayoutLine,
    font_size: Pixels,
) -> Vec<ShapedRun> {
    let mut runs: Vec<ShapedRun> = Vec::new();
    for (ix, glyph) in layout.glyphs.iter().enumerate() {
        let mut font_id = FontId(glyph.metadata);
        let mut loaded_font = state.loaded_font(font_id);
        if loaded_font.font.id() != glyph.font_id
            || (loaded_font.weight_axis.is_some() && loaded_font.weight != glyph.font_weight)
        {
            match state.font_id_for_cosmic_id(glyph.font_id, glyph.font_weight) {
                Ok(resolved_id) => {
                    font_id =
                        crate::fast::synthetic_italic::for_fallback(state, font_id, resolved_id);
                    loaded_font = state.loaded_font(font_id);
                }
                Err(error) => {
                    log::warn!(
                        "failed to resolve cosmic font id {:?}: {error:#}",
                        glyph.font_id
                    );
                    continue;
                }
            }
        }
        let is_emoji = loaded_font
            .face_info
            .is_color_glyph(GlyphId(glyph.glyph_id.into()));

        let shaped_glyph = ShapedGlyph {
            id: GlyphId(glyph.glyph_id as u32),
            position: point(
                (glyph.x + glyph.x_offset * f32::from(font_size)).into(),
                (glyph.y - glyph.y_offset * f32::from(font_size)).into(),
            ),
            index: glyph.start,
            is_emoji,
        };

        if let Some(last_run) = runs
            .last_mut()
            .filter(|last_run| last_run.font_id == font_id)
        {
            last_run.glyphs.push(shaped_glyph);
        } else {
            // Glyphs with the same requested and shaped font resolve to the same `FontId`.
            let same_font = layout.glyphs[ix + 1..]
                .iter()
                .take_while(|next| next.metadata == glyph.metadata && next.font_id == glyph.font_id)
                .count();
            let mut glyphs = Vec::with_capacity(1 + same_font);
            glyphs.push(shaped_glyph);
            runs.push(ShapedRun {
                font_id,
                glyphs: gpui::ShapedGlyphs::from_vec(glyphs),
            });
        }
    }
    runs
}

/// `ShapeLine::build` for ASCII text without control characters other than
/// tabs, which the bidi algorithm always resolves to one left-to-right
/// paragraph at level 0. A paragraph separator (a carriage return, say) would
/// start another span. Leaves the ellipsis of an earlier line in place; layout
/// reads it only when asked to ellipsize.
fn build(line: &mut ShapeLine, font_system: &mut FontSystem, text: &str, attrs_list: &AttrsList) {
    let one_paragraph = text
        .bytes()
        .all(|byte| (b' '..0x7f).contains(&byte) || byte == b'\t');
    if !one_paragraph {
        line.build(font_system, text, attrs_list, Shaping::Advanced, TAB_WIDTH);
        return;
    }
    line.rtl = false;
    line.metrics_opt = attrs_list.defaults().metrics_opt.map(Into::into);
    if text.is_empty() {
        line.spans.clear();
        return;
    }
    line.spans.truncate(1);
    let level = unicode_bidi::Level::ltr();
    match line.spans.first_mut() {
        Some(span) => span.build(
            font_system,
            text,
            attrs_list,
            0..text.len(),
            false,
            level,
            Shaping::Advanced,
        ),
        None => line.spans.push(ShapeSpan::new(
            font_system,
            text,
            attrs_list,
            0..text.len(),
            false,
            level,
            Shaping::Advanced,
        )),
    }

    // Tabs are shaped as spaces and advance to the next tab stop, as in `ShapeLine::build`.
    if !text.contains('\t') {
        return;
    }
    let mut x = 0.0;
    for glyph in line
        .spans
        .iter_mut()
        .flat_map(|span| &mut span.words)
        .flat_map(|word| &mut word.glyphs)
    {
        if text.get(glyph.start..glyph.end) == Some("\t") {
            let tab_x_advance = f32::from(TAB_WIDTH) * glyph.x_advance;
            let tab_stop = ((x / tab_x_advance).floor() + 1.0) * tab_x_advance;
            glyph.x_advance = tab_stop - x;
        }
        x += glyph.x_advance;
    }
}

#[cfg(test)]
mod tests {
    use super::{TAB_WIDTH, build};
    use cosmic_text::{
        Attrs, AttrsList, Ellipsize, Family, FontSystem, Hinting, LayoutLine, ShapeBuffer,
        ShapeLine, Shaping, Wrap, fontdb,
    };
    use std::sync::Arc;

    fn layout(line: &ShapeLine, buffer: &mut ShapeBuffer) -> String {
        let mut lines: Vec<LayoutLine> = Vec::new();
        line.layout_to_buffer(
            buffer,
            14.,
            None,
            Wrap::None,
            Ellipsize::None,
            None,
            &mut lines,
            None,
            Hinting::Disabled,
        );
        format!("{lines:?}")
    }

    fn font_system() -> FontSystem {
        let mut database = fontdb::Database::new();
        database.load_font_source(fontdb::Source::Binary(Arc::new(include_bytes!(
            "../../../../assets/fonts/lilex/Lilex-Regular.ttf"
        ))));
        FontSystem::new_with_locale_and_db("en-US".into(), database)
    }

    #[test]
    fn a_reused_line_lays_out_as_a_new_one() {
        let mut font_system = font_system();
        let attrs_list = AttrsList::new(&Attrs::new().family(Family::Name("Lilex")));
        let mut buffer = ShapeBuffer::default();
        let mut reused = ShapeLine::new(
            &mut font_system,
            "",
            &attrs_list,
            Shaping::Advanced,
            TAB_WIDTH,
        );
        for text in [
            "\u{5d0}\u{5d1} abc",
            "let x = a->b != c;",
            "\tcol\t1\t\tend",
            "  ",
            "",
            "one two three four five six seven",
            "x",
            "a\nb",
            "line one\r\nline two",
            "a\rb c",
            "a\u{1c}b\u{1d}c\u{1e}d \u{1f}e",
            "\n",
            "tab\tthen\nnew\tline",
            "nul\u{0}del\u{7f} esc\u{1b}[0m",
        ] {
            build(&mut reused, &mut font_system, text, &attrs_list);
            let fresh = ShapeLine::new(
                &mut font_system,
                text,
                &attrs_list,
                Shaping::Advanced,
                TAB_WIDTH,
            );
            assert_eq!(
                layout(&reused, &mut buffer),
                layout(&fresh, &mut buffer),
                "{text:?}"
            );
        }
    }

    #[test]
    fn a_span_over_the_whole_line_lays_out_as_one_in_the_spans() {
        let mut font_system = font_system();
        let mut buffer = ShapeBuffer::default();
        let attrs = Attrs::new().family(Family::Name("Lilex")).metadata(7);
        for text in ["plain ascii -> text", "e\u{301} \u{5d0}\u{5d1} \u{4f60}"] {
            let mut in_spans = AttrsList::new(&Attrs::new());
            in_spans.add_span(0..text.len(), &attrs);
            let mut as_defaults = AttrsList::new(&Attrs::new());
            super::add_span(&mut as_defaults, 0..text.len(), &attrs, text.len());
            assert!(as_defaults.spans_iter().next().is_none());
            let shape = |font_system: &mut FontSystem, list: &AttrsList| {
                ShapeLine::new(font_system, text, list, Shaping::Advanced, TAB_WIDTH)
            };
            let expected = shape(&mut font_system, &in_spans);
            let actual = shape(&mut font_system, &as_defaults);
            assert_eq!(
                layout(&actual, &mut buffer),
                layout(&expected, &mut buffer),
                "{text:?}"
            );
        }
    }
}
