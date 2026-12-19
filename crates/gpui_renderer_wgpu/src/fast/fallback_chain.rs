//! Skip per-grapheme fallback lookup for runs that stay in the primary font.

use gpui::{FontId, SharedString};

/// Whether `run_text` stays in the primary font as a single span, without
/// walking its graphemes: when there is no chain, or no character in it is
/// outside ASCII, which the primary font always keeps.
pub(crate) fn only_primary(fallback_chain: &[(FontId, SharedString)], run_text: &str) -> bool {
    fallback_chain.is_empty() || run_text.is_ascii()
}
