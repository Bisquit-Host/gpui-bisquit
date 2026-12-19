//! Native fonts made once per size and kept, so CoreText's shaping caches survive from line to line.

use core_foundation::{
    attributed_string::{CFAttributedString, CFMutableAttributedString},
    base::{CFRange, CFType, TCFType},
    dictionary::CFDictionary,
    string::{CFString, CFStringRef},
};
use core_foundation_sys::{
    attributed_string::CFAttributedStringCreate,
    base::kCFAllocatorDefault,
    dictionary::{
        CFDictionaryCreate, kCFTypeDictionaryKeyCallBacks, kCFTypeDictionaryValueCallBacks,
    },
};
use core_text::{
    font::{CTFont, CTFontRef},
    string_attributes::kCTFontAttributeName,
};
use font_kit::font::Font as FontKitFont;
use gpui::{FontId, FontRun, Pixels, px};
use gpui_util::collections::FxHashMap as HashMap;
use std::{borrow::Cow, ffi::c_void, ops::Range};

use super::synthetic_italic::{Italics, record_range};
use crate::text_system::StringIndexConverter;

/// CoreText returns decreasing indices through a right-to-left run. Rewind
/// over the intervening scalars instead of scanning the prefix for each glyph.
/// The forward seek that follows handles a target inside a surrogate pair.
pub(crate) fn rewind(cursor: &mut StringIndexConverter<'_>, target: usize) {
    for ch in cursor.text[..cursor.utf8_ix].chars().rev() {
        cursor.utf8_ix -= ch.len_utf8();
        cursor.utf16_ix -= ch.len_utf16();
        if cursor.utf16_ix <= target {
            break;
        }
    }
}

fn sized_font(
    cache: &mut HashMap<(FontId, u32), CTFont>,
    font_id: FontId,
    font: &FontKitFont,
    font_size: Pixels,
    italic: bool,
) -> CTFont {
    let key = (font_id, f32::from(font_size).to_bits());
    if let Some(font) = cache.get(&key) {
        return font.clone();
    }
    if cache.len() >= crate::text_system::MAX_SIZED_FONTS {
        cache.clear();
    }
    let font = super::synthetic_italic::sized(font, f32::from(font_size).into(), italic);
    cache.insert(key, font.clone());
    font
}

/// The attributed string CoreText shapes `text` from, set in `font_runs`,
/// with the line's largest ascent and descent and the UTF-16 ranges set in
/// an italic face or a synthetic italic (`crate::fast::synthetic_italic`).
///
/// A line in one run, most labels and numbers, is made in one call with its
/// font attribute; building it in a mutable string, as a line of several runs
/// is, cost a few thousand instructions more for the string and for CoreText
/// reading it back.
pub(crate) fn attributed_line(
    sized_fonts: &mut HashMap<(FontId, u32), CTFont>,
    paragraph_style: Option<&CFType>,
    fonts: &[FontKitFont],
    italics: &Italics,
    text: &str,
    font_size: Pixels,
    font_runs: &[FontRun],
) -> (CFAttributedString, f32, f32, Vec<Range<isize>>) {
    let mut max_ascent = 0.0f32;
    let mut max_descent = 0.0f32;
    let mut italic_ranges = Vec::new();

    if let [run] = font_runs
        && run.len == text.len()
    {
        let font = &fonts[run.font_id.0];
        extend_line_extents(font, font_size, &mut max_ascent, &mut max_descent);
        let italic = italics.contains(run.font_id);
        let sized = sized_font(sized_fonts, run.font_id, font, font_size, italic);
        let text = if text.starts_with('\u{feff}') {
            crate::text_system::utf16_cf_string(text)
        } else {
            CFString::new(text)
        };
        record_range(&mut italic_ranges, 0..text.char_len(), font, italic);
        // SAFETY: the arrays hold one CF object each, which the dictionary
        // retains; both results follow the create rule.
        let string = unsafe {
            let keys = [
                kCTFontAttributeName.cast::<c_void>(),
                core_text::string_attributes::kCTParagraphStyleAttributeName.cast(),
            ];
            let values = [
                sized.as_CFTypeRef(),
                paragraph_style.map_or(std::ptr::null(), |style| style.as_CFTypeRef()),
            ];
            let attributes =
                CFDictionary::<CFString, CFType>::wrap_under_create_rule(CFDictionaryCreate(
                    kCFAllocatorDefault,
                    keys.as_ptr(),
                    values.as_ptr(),
                    if paragraph_style.is_some() { 2 } else { 1 },
                    &kCFTypeDictionaryKeyCallBacks,
                    &kCFTypeDictionaryValueCallBacks,
                ));
            CFAttributedString::wrap_under_create_rule(CFAttributedStringCreate(
                kCFAllocatorDefault,
                text.as_concrete_TypeRef(),
                attributes.as_concrete_TypeRef(),
            ))
        };
        return (string, max_ascent, max_descent, italic_ranges);
    }

    // Construct the attributed string, converting UTF8 ranges to UTF16 ranges.
    let mut string = CFMutableAttributedString::new();
    let mut text = text;
    // CoreText merges adjacent runs that end up in equal fonts, including runs of
    // different fonts that fall back to the same one, so every other run that inserts
    // text is set a hair larger to keep ligatures from forming across them. The first
    // run keeps its exact size: SF tracks by its exact point size, and a nudged size
    // draws wider or narrower than AppKit sets the same text.
    let mut break_ligature = false;
    for run in font_runs {
        let text_run;
        (text_run, text) = text.split_at(run.len);

        let utf16_start = string.char_len(); // insert at end of string
        string.replace_str(
            &crate::text_system::utf16_cf_string(text_run),
            CFRange::init(utf16_start, 0),
        );
        let utf16_end = string.char_len();

        let italic = italics.contains(run.font_id);
        let font = &fonts[run.font_id.0];
        record_range(&mut italic_ranges, utf16_start..utf16_end, font, italic);
        let length = utf16_end - utf16_start;
        let cf_range = CFRange::init(utf16_start, length);
        extend_line_extents(font, font_size, &mut max_ascent, &mut max_descent);

        let font_size = if break_ligature {
            px(f32::from(font_size).next_up())
        } else {
            font_size
        };
        // SAFETY: `kCTFontAttributeName` is a constant CoreText string and the
        // value is the CTFont it names.
        unsafe {
            string.set_attribute(
                cf_range,
                kCTFontAttributeName,
                &sized_font(sized_fonts, run.font_id, font, font_size, italic),
            );
        }
        if length > 0 && !(utf16_start == 0 && text_run == "\u{feff}") {
            break_ligature = !break_ligature;
        }
    }
    if let Some(style) = paragraph_style {
        unsafe {
            string.set_attribute(
                CFRange::init(0, string.char_len()),
                core_text::string_attributes::kCTParagraphStyleAttributeName,
                style,
            );
        }
    }
    // SAFETY: a mutable attributed string is an attributed string; this retains it.
    let string = unsafe { CFAttributedString::wrap_under_get_rule(string.as_concrete_TypeRef()) };
    (string, max_ascent, max_descent, italic_ranges)
}

/// The id of the loaded font with `font`'s PostScript name, or the name to
/// load it under. The font of a shaped run is almost always loaded already,
/// and its name is then looked up in place rather than copied into a
/// `String` for every run of every line.
pub(crate) fn loaded_font_id(
    font_ids_by_postscript_name: &HashMap<String, FontId>,
    font: &CTFont,
) -> Result<FontId, String> {
    unsafe extern "C" {
        static kCTFontPostScriptNameKey: CFStringRef;
        fn CTFontCopyName(font: CTFontRef, name_key: CFStringRef) -> CFStringRef;
    }
    // SAFETY: `font` is a live CTFont and the key a constant CoreText string;
    // the returned name follows the create rule and may be absent.
    let raw = unsafe { CTFontCopyName(font.as_concrete_TypeRef(), kCTFontPostScriptNameKey) };
    if raw.is_null() {
        return Err(String::new());
    }
    let name = unsafe { CFString::wrap_under_create_rule(raw) };
    let name = Cow::from(&name);
    font_ids_by_postscript_name
        .get(&*name)
        .copied()
        .ok_or_else(|| name.into_owned())
}

/// Raises `max_ascent` and `max_descent` to `font`'s at `font_size`, as
/// `font.metrics()` would give them, without the rest of the metrics: the
/// underline position and thickness CoreText works out for them cost more
/// than the two values a line needs.
fn extend_line_extents(
    font: &FontKitFont,
    font_size: Pixels,
    max_ascent: &mut f32,
    max_descent: &mut f32,
) {
    let native = font.native_font();
    let units_per_em = native.units_per_em();
    let units_per_point = units_per_em as f64 / native.pt_size();
    let ascent = (native.ascent() * units_per_point) as f32;
    let descent = (-native.descent() * units_per_point) as f32;
    let font_scale = f32::from(font_size) / units_per_em as f32;
    *max_ascent = max_ascent.max(ascent * font_scale);
    *max_descent = max_descent.max(-descent * font_scale);
}

/// A glyph drawn at dilation 0 is smoothed only when the user allows smoothing.
///
/// `glyph_dilation_for_color` gives 0 both for dark text and when
/// `AppleFontSmoothing` is 0, but CoreGraphics' own smoothing flag defaults to
/// on and CoreGraphics reads only the persistent value of the preference: an
/// app that turns smoothing off for itself (a launch argument, the argument
/// domain) still got every dark glyph dilated, 10–22 % more ink than the same
/// glyph with smoothing off. With smoothing allowed this keeps CoreGraphics'
/// default, so the usual look does not change.
#[cfg(target_os = "macos")]
pub(crate) fn smooth_undilated(cx: &core_graphics::context::CGContext, allowed: bool) {
    if !allowed {
        cx.set_should_smooth_fonts(false);
    }
}

#[cfg(test)]
mod tests {
    use super::{StringIndexConverter, rewind};
    use crate::AppleTextSystem;
    use gpui::{FontRun, PlatformTextSystem, font, px};

    #[test]
    fn backward_seeks_match_restarting_from_the_start() {
        let text = "a😀שלום سلام e\u{301}";
        let mut cursor = StringIndexConverter::new(text);
        let end = text.encode_utf16().count();
        for target in (0..=end).rev().chain([3, 10, 4, 4, 0, end, 2]) {
            let mut reference = StringIndexConverter::new(text);
            reference.advance_to_utf16_ix(target);
            if cursor.utf16_ix > target {
                rewind(&mut cursor, target);
            }
            cursor.advance_to_utf16_ix(target);
            assert_eq!(cursor.utf8_ix, reference.utf8_ix);
            assert_eq!(cursor.utf16_ix, reference.utf16_ix);
        }
    }

    /// Fonts are made once per size and kept, so a line laid out with a kept
    /// font has to come out exactly as it did with a new one: the same glyphs
    /// in the same places, however many runs split it into sizes a hair
    /// apart, and never mixed up with the same font at another size.
    #[test]
    fn lines_laid_out_with_kept_fonts_match_the_first_layout() {
        let fonts = AppleTextSystem::new();
        let font_id = fonts.font_id(&font("Helvetica")).unwrap();
        let line = "AVAWAY fi ffi 12.5 office";
        // Runs alternate between two sizes a hair apart, to keep ligatures
        // from joining across them.
        let runs = [5, 3, 4, 5, 8].map(|len| FontRun { font_id, len });
        let shape = |size| {
            let layout = fonts.layout_line(line, px(size), &runs);
            let glyphs = layout
                .runs
                .iter()
                .flat_map(|run| run.glyphs.iter().map(|glyph| (glyph.id, glyph.position)))
                .collect::<Vec<_>>();
            (layout.width, glyphs)
        };

        let first = shape(16.);
        assert_eq!(shape(16.), first, "a kept font shapes differently");
        let larger = shape(24.);
        assert_ne!(larger.0, first.0, "another size has to be another font");
        assert_eq!(shape(16.), first, "a size laid out again after another");
        assert_eq!(shape(24.), larger);
    }

    /// A font is loaded whether or not it has an `m`: most fonts for scripts
    /// other than Latin have none, among them the system's own Arial Hebrew
    /// and Geeza Pro, and upstream refused to load them at all.
    #[test]
    fn fonts_without_an_m_load_and_lay_out_their_script() {
        let fonts = AppleTextSystem::new();
        for (family, text) in [("Arial Hebrew", "שלום"), ("Geeza Pro", "سلام")] {
            let font_id = fonts
                .font_id(&font(family))
                .unwrap_or_else(|error| panic!("{family} did not load: {error}"));
            assert!(
                fonts.glyph_for_char(font_id, 'm').is_none(),
                "{family} has an m"
            );
            let runs = [FontRun {
                font_id,
                len: text.len(),
            }];
            let layout = fonts.layout_line(text, px(16.), &runs);
            assert!(
                layout.runs.iter().all(|run| run.font_id == font_id),
                "{family} was not used for its own script"
            );
            assert!(layout.width > px(0.));
        }
    }
}
