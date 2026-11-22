//! Splitting a font run between its font and its user fallback chain.
//!
//! `layout_line` walks a run with a fallback chain grapheme by grapheme to
//! find which font covers each one, and looked each font's character map up
//! again for every non-ASCII grapheme. Here an ASCII run, which the walk
//! always leaves whole in the primary font, skips it, and the walk builds each
//! font's character map once per run.

use gpui::{FontId, SharedString};
use smallvec::SmallVec;
use swash::Charmap;

use crate::cosmic_text_system::LoadedFont;

/// Whether `run_text` stays in the primary font as a single span, without
/// walking its graphemes: when there is no chain, or no character in it is
/// outside ASCII, which the primary font always keeps.
pub(crate) fn only_primary(fallback_chain: &[(FontId, SharedString)], run_text: &str) -> bool {
    fallback_chain.is_empty() || run_text.is_ascii()
}

/// The character maps of a run's primary font and its fallback chain.
pub(crate) struct Charmaps<'a>(SmallVec<[(FontId, Charmap<'a>); 4]>);

impl<'a> Charmaps<'a> {
    pub(crate) fn new(
        loaded_fonts: &'a [LoadedFont],
        primary: FontId,
        fallback_chain: &[(FontId, SharedString)],
    ) -> Self {
        Self(
            std::iter::once(primary)
                .chain(fallback_chain.iter().map(|(font_id, _)| *font_id))
                .filter_map(|font_id| {
                    let loaded = loaded_fonts.get(font_id.0)?;
                    Some((font_id, loaded.font.as_swash().charmap()))
                })
                .collect(),
        )
    }

    /// Whether the font `font_id` has a glyph for `ch`.
    pub(crate) fn covers(&self, font_id: FontId, ch: char) -> bool {
        self.0
            .iter()
            .find(|(id, _)| *id == font_id)
            .is_some_and(|(_, charmap)| charmap.map(ch) != 0)
    }
}
