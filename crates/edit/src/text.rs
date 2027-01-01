//! Edit a PDF ▸ Edit text: the text lines already on a page, and replacing a line's text in place.
//!
//! A *line* is a run of compatible text-showing operators on the same baseline, read
//! from one content stream. Replacing it rewrites only that stream (as a new object, since content
//! streams may be shared): the first operator of the line shows the new text, the others are
//! dropped, and every positioning operator stays, so the lines after it keep their places
//! (`Td`, `T*` and friends move from the line matrix, which showing text doesn't change).
//!
//! The new text uses the line's own font when every character has a code and a glyph in it;
//! otherwise it is set in Helvetica (WinAnsi), and the result says the font was substituted.
//! Reflowing a paragraph to a new width is not done here (see `edit.text-reflow`).

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use pdfcraft_content::{Matrix, Op, Pieces, parse, serialize_ops};
use pdfcraft_cos::{DecodeBudget, Dict, Document, Object, PdfString, Stream};
use pdfcraft_fonts::pdf::Metrics;
use pdfcraft_fonts::{CraftFont, GlyphError, japanese_glyph_from};

use crate::EditError;

#[path = "text_containers.rs"]
mod containers;
#[path = "text_regions.rs"]
mod regions;
#[path = "text_row_style.rs"]
mod row_style;

/// Whether `text[at]` is one of the spaces a row opens with (after a newline, before its first
/// letter): an indent drawn with spaces, which a wrap rejoining the row leaves out.
pub(crate) fn indent_space(text: &[char], at: usize) -> bool {
    if text.get(at) != Some(&' ') {
        return false;
    }
    text.get(..at).unwrap_or_default().iter().rev().find(|c| **c != ' ') == Some(&'\n')
}
#[path = "text_session.rs"]
mod session;
pub use fallback::strip_subset_tag;
pub(crate) use regions::justified_edge;
use regions::{
    GapStretch, LOOSE_GAP_STRETCH, alignment_frame, among_small_capitals, beside_edge, drawn_word_gap, gap_widening, group_blocks_around, is_centred,
    rewrite_changed_words, rewrite_styled_block, row_limits, source_glyphs,
};
pub use session::TextSession;

mod author;
pub use author::{convert_text_to_outlines, create_text_block, join_text_blocks, remove_kerning, split_text_block};
mod blocks;
mod boxes;
mod clips;
mod decor;
pub(crate) use decor::{marks_rule, marks_script};
#[cfg(test)]
pub(crate) use push::painted_paths;
mod editor;
mod emptied;
pub(crate) use emptied::emptied;
mod fallback;
mod formatting;
pub mod forms;
pub(crate) mod ids;
mod interp;
mod join;
pub use join::rewrite_joined;
mod laid_out;
pub use laid_out::page_is_laid_out;
mod lines;
mod links;
pub use links::links_follow_text;
mod painted;
pub(crate) use painted::{PagePaint, page_paint};
pub use painted::{content_bounds, drop_outside, group_parts, page_is_blank};
mod margins;
pub(crate) use margins::{alignment_column, break_room, column, side_margins};
pub use margins::{page_margins, set_page_margins};
mod pull;
pub use pull::{
    Onward, first_band_start, page_ends_short, page_lowest, page_overflows, page_overflows_from, pull_from_next_page, pull_from_next_page_until,
    push_onward, push_to_next_page, push_to_next_page_from, text_is_away,
};
mod push;
pub(crate) use ids::paragraph_mark;
pub use push::{PageDrawing, delete_drawing, page_drawings, page_furniture};
mod rewrite;
mod settings;
pub(crate) use rewrite::line_end_added;
pub(crate) use settings::in_place as settings_in_place;
pub use settings::{ParagraphSettings, paragraph_rows, paragraph_settings};
mod unflow;
mod wrap;
pub use wrap::{PageLayout, flow_around, make_room, page_layout, restore_layout, straighten_text, wrap_around_added};

/// The paragraphs `lines` (read from `page` of `doc`) make, judging each row that ends early by
/// what the page draws beside it ([`group_blocks_around`]). `lines` must be [`text_lines`] of
/// that page: what they make is remembered against the document's state, like the lines.
pub(crate) fn page_blocks(doc: &Document, page: usize, lines: &[TextLine]) -> Vec<TextBlock> {
    let found = REMEMBERED_BLOCKS.with(|r| {
        let mut r = r.borrow_mut();
        let at = r.iter().position(|(state, p, _)| *p == page && state.matches(doc))?;
        let entry = r.remove(at);
        let blocks = entry.2.clone();
        r.push(entry);
        Some(blocks)
    });
    if let Some(blocks) = found {
        return blocks;
    }
    let state = doc.read_state();
    let blocks = group_blocks_around(lines, &|| push::drawn_boxes(doc, page));
    REMEMBERED_BLOCKS.with(|r| {
        let mut r = r.borrow_mut();
        if r.len() >= REMEMBERED_BLOCK_PAGES {
            r.remove(0);
        }
        r.push((state, page, blocks.clone()));
    });
    blocks
}

/// How many pages' paragraphs [`page_blocks`] keeps on each thread.
const REMEMBERED_BLOCK_PAGES: usize = 4;

thread_local! {
    /// The paragraphs of the pages grouped last, newest last, with what the document read as
    /// then: a paragraph edit groups its page's lines several times before it changes anything.
    static REMEMBERED_BLOCKS: std::cell::RefCell<Vec<(pdfcraft_cos::ReadState, usize, Vec<TextBlock>)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}
mod structure;

#[cfg(test)]
#[cfg(test)]
use blocks::wrap;
pub use blocks::{
    BlockKey, BlockStyle, InColumn, JoinedBody, NextBody, RangeStyle, ReadingBlocks, RunSources, TextBlock, TextRenderMode, TextScript, Unflow,
    block_alignment, block_overlapping, clear_block, last_drawn_block, reading_blocks, reading_blocks_checked, replace_block, text_blocks,
};
use blocks::{kept_words, paragraph_separator, row_break};
pub use editor::{TextEditLayout, TextEditorFont, register_text_font, text_edit_layout, text_editor_fonts};
use editor::{builtin_thai_choice, layout_draft, layout_draft_kept};
use fallback::{
    MAX_TYPE3_GLYPHS, Type3Glyph, fallback_face, needs_type3, no_fallback_font, no_glyph_for, same_base_font, same_font, source_encodes,
    source_family, source_program, source_show, source_space, source_width, type3_faces, type3_glyph, write_type3_glyphs,
};
#[cfg(test)]
pub(crate) use fallback::{SOURCE_SPACE_CALLS, take_source_character_measurements};
#[cfg(test)]
use fallback::{add_type3_font, is_type3_fallback};
pub(crate) use fallback::{glyph_path, type3_font_dict, unique_font_name};
pub use formatting::{changes_formatting, is_plain_formatting, merged_formatting, without_own_formatting};
#[cfg(test)]
pub(crate) use interp::METRICS_BUILT;
pub(crate) use interp::NO_CODE;
pub(crate) use interp::opens_region;
use interp::{Origin, Paint, union};
#[cfg(test)]
pub(crate) use lines::dropped_advances_within;
pub(crate) use lines::neighbour_lines;
use lines::neighbour_shapes;
pub(crate) use lines::{
    ContentStream, FormBudget, Read, content_streams, content_streams_within, dict_in_place, drawn_before_damage, dropped_advances,
    dropped_side_effects, first_op_after_damage, form_call, joined, reopen_text_object, resource_dict, rewritten_contents, show_side_effects, splice,
};
pub use lines::{MAX_FORM_DEPTH, MAX_FORM_VISITS, glyph_text_lines, text_lines};
use lines::{page_dict, word_lines};
#[cfg(test)]
pub(crate) use rewrite::TEST_INSTALLED_FONTS;
pub use rewrite::{FontSubstitute, LineEdit, SubstituteKind, delete_blocks, indent_limit, replace_line, rewrite_block, with_fallback_font};
#[cfg(test)]
pub(crate) use rewrite::{KeptText, replace_line_with_limit, rewrite_block_with_limit};
use rewrite::{blank_marker, blank_marker_ops, coincident_ops, rewrite_block_from, rewrite_block_unchecked};
pub(crate) use rewrite::{bullet_sign, installed_fonts, note_substitute, preferred_fallback_font, set_standard_font};
pub(crate) use rewrite::{paragraph_ops, reveal_ops, selectable_blocks, show_starts, translate_blocks, translate_shows};

/// One line of existing text.
#[derive(Clone, Debug, PartialEq)]
pub struct TextLine {
    /// The line's text as shown.
    pub text: String,
    /// Its box in user space.
    pub rect: [f64; 4],
    /// The boxes of the words it draws, in user space: from each word's first glyph to the end of
    /// its last, without the spaces and `TJ` adjustments around it. `rect` also spans gaps that
    /// draw nothing, such as the adjustment an applied redaction leaves where text was removed.
    pub ink: Vec<[f64; 4]>,
    /// Where each character of `text` starts along x, in user space, for an upright line read
    /// in drawing order; empty when that can't be told (turned or vertical text, `/ActualText`,
    /// text put into another order). Valid only while it has one entry per character.
    pub(crate) char_x: Vec<f64>,
    /// The code each character of `text` was drawn with, in the font of the run it is in
    /// ([`interp::NO_CODE`] for a space no glyph drew); empty when that can't be told
    /// (`/ActualText`). Valid only while it has one entry per character. A rewrite draws the
    /// letters an edit left alone with these codes: a font can show one character with several
    /// glyphs, and would otherwise draw each as the first of them.
    pub(crate) char_code: Vec<u32>,
    /// The font's resource name and `/BaseFont` (or Type 3 descriptor's `/FontName`), and its size in text space.
    pub font: String,
    pub base_font: String,
    pub size: f64,
    pub bold: bool,
    pub italic: bool,
    /// The current fill colour as RGB.
    pub color: [f64; 3],
    /// Whether new text in this font can only be shown by substituting another font (no
    /// Unicode mapping for the line, so nothing could be reused).
    pub decodable: bool,
    /// Whether the font requires visual-order Indic text.
    pub visual_order: bool,
    /// The Japanese or Hebrew fallback face the font subsets, when the line is in one (see [`same_font`]).
    face: Option<String>,
    /// How wide its font draws the plain letters: tells two weights of one name apart (see [`same_font`]).
    letters: fallback::LetterWidths,
    /// Its box along and across its baseline, `[along0, across0, along1, across1]` (see
    /// [`TextLine::frame_rect`]). Upright text has `rect`; turned text has its own box, which is
    /// narrower than `rect` turned into the same frame.
    frame: [f64; 4],
    /// The content stream piece the line starts in, and its operators (indices into the page's
    /// streams parsed joined).
    stream: usize,
    ops: Vec<usize>,
    /// Where the line starts: text matrix (text space), the state there, and its `BT`.
    origin: Origin,
    /// Explicit marked-content scope (when present); distinct scopes must not be guessed into one paragraph.
    scope: Option<usize>,
    /// The layers and graphics state parameters it is drawn in; see [`Paint`].
    paint: Paint,
    /// The filled panels it stands on ([`containers::Containers::membership`]).
    containers: Vec<usize>,
    /// Right-to-left `/ActualText` already supplies typing order; glyph text still needs bidi
    /// recovery. Left-to-right ActualText (e.g. a Latin ligature) joins its line as usual.
    logical_order: bool,
    /// Some of the line's text is `/ActualText`, which is already in logical order: visual-order
    /// Indic recovery would scramble it.
    actual_text: bool,
    /// Whether any of the line's runs draws in a clipping mode (`4 Tr` to `7 Tr`). The join below
    /// does not require one rendering mode, so a line that starts as ink can continue as a mask;
    /// [`refuse_clipping_text`] reads this rather than the origin's mode alone.
    clips: bool,
    /// Why the line can't be edited: its font's writing mode (its CMap's `WMode`) couldn't be read,
    /// so which way its glyphs advance is unknown. The line is listed as horizontal text.
    unreadable_mode: Option<String>,
    /// The runs the line joins, in content order: each one's text, the end of its words in
    /// `ink`, and whether joining put a space before it. Empty when the line's text was put
    /// into another order (see [`TextLine::runs`]).
    runs: Vec<(String, usize, bool)>,
    /// This line continues the previous one because a rewrite wrapped it (`/PCSoft`).
    soft_break: bool,
    /// This line starts after a break a rewrite kept on purpose (`/PCHard`).
    hard_break: bool,
    /// When `soft_break`: the exact number of separator characters the wrap consumed (0 for a
    /// Chinese/Japanese word split), from `/PCSoft`'s `/N`; 1 when the marker carried none
    /// (#2529). Meaningless otherwise.
    soft_gap: usize,
    /// The number of the paragraph this line opens a row of, when the page says (`/PCPara`, see
    /// `text/ids.rs`).
    para: Option<u64>,
    /// The settings that paragraph has, when the page says them (`text/settings.rs`).
    settings: Option<ParagraphSettings>,
    /// How many empty rows a rewrite wrote after this line (`/PCBlank` markers): rows Dokuman
    /// typed on purpose, which the paragraph's text ends with when it is read back. Never
    /// guessed from the gap to the next paragraph.
    blank_after: usize,
    /// The last of those empty rows hangs: its caret stands where the item's text starts (the
    /// marker of an item with no bullet or number any more, Dokuman).
    blank_hang: bool,
    /// The room that last empty row has besides its row, in points (`/Gap`): what an item's
    /// empty row keeps of the space between the items it was made from.
    blank_gap: f64,
    /// Its width in user space as its glyphs and text state lay it out, without its TJ kerning
    /// (the sum of its runs' [`interp::Shown::natural`] and the gaps between them). `None` when
    /// a run's can't be told.
    natural: Option<f64>,
    /// Some of its runs (not only spaces) are drawn with another font resource than the first:
    /// several subsets of one face, which all go by the same name (InDesign).
    mixed_fonts: bool,
    /// Whether the run is underlined or struck through by a line a rewrite drew for it
    /// ([`BlockStyle::underline`], [`RangeStyle::underline`] and their `strikethrough`), also in a
    /// file saved and opened again. A line another program or a table drew there doesn't count.
    pub underline: bool,
    pub strikethrough: bool,
    /// Whether a rewrite set the run as a superscript or a subscript ([`TextScript`]). Text another
    /// program raised is `Normal`.
    pub script: TextScript,
    /// How the run's glyphs are painted. Invisible text is `Fill` ([`TextBlock::invisible`] tells
    /// it), and so is text used as a clipping path only.
    pub render_mode: TextRenderMode,
    /// The colour drawn behind its letters, as another program or a rewrite drew it
    /// ([`decor::Highlight`]). Its box is in `rules`, and goes with the run as its lines do.
    pub(crate) highlight: Option<decor::Highlight>,
    /// The operators of its underlines and strikethrough lines (see [`decor`]), as `ops`. A line
    /// may run along several runs, and is then in each.
    rules: Vec<usize>,
}

impl TextLine {
    /// Refuses editing a line whose font's writing mode couldn't be read (§9.7.4.3).
    fn ensure_editable(&self) -> Result<(), EditError> {
        self.unreadable_mode.as_ref().map_or(Ok(()), |why| Err(EditError::Invalid(why.clone())))
    }

    /// Where the line's letters start along x: past the spaces it opens with, which set an
    /// indent (a lesson book's list item whose rows after the first start with four spaces, so
    /// they stand under the item's text and not under its number). Its box's left edge otherwise,
    /// also for a line opening with a tab: the rewrite sets a tab's advance itself.
    pub(crate) fn visible_left(&self) -> f64 {
        match self.ink.first() {
            Some(word) if self.text.starts_with(' ') => word[0].max(self.rect[0]),
            _ => self.rect[0],
        }
    }

    /// Origin of the source baseline in PDF user space, independent of font ascent/descent.
    pub fn baseline(&self) -> [f64; 2] {
        [self.origin.x, self.origin.baseline]
    }

    /// Leading used when a single source run wraps into additional rows.
    pub fn wrap_leading(&self) -> f64 {
        if self.origin.state.leading > 0.0 { self.origin.state.leading * self.origin.k } else { self.size * 1.2 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The clip regions reading uses (#3503): intersected regions keep only what both cover,
    /// regions apart leave nothing, turned ones keep their shape, and touching is not showing.
    #[test]
    fn clip_regions_intersect_and_show_what_they_cover() {
        use interp::{intersect, region, shows};
        let square = |x: f64, y: f64| region(&Matrix::IDENTITY, [x, y, x + 10.0, y + 10.0]).unwrap();
        let area = |p: &[[f64; 2]]| p.iter().zip(p.iter().cycle().skip(1)).map(|(a, b)| a[0] * b[1] - b[0] * a[1]).sum::<f64>().abs() / 2.0;
        // Squares overlapping by half each way share a quarter.
        let both = intersect(&square(0.0, 0.0), &square(5.0, 5.0));
        assert!((area(&both) - 25.0).abs() < 1e-9, "{both:?}");
        assert!(shows([6.0, 6.0, 7.0, 7.0], &both) && !shows([1.0, 1.0, 2.0, 2.0], &both));
        // Squares apart share nothing, so nothing shows, not even a box across both.
        let none = intersect(&square(0.0, 0.0), &square(20.0, 0.0));
        assert!(!shows([-100.0, -100.0, 100.0, 100.0], &none), "{none:?}");
        // Squares that meet only along an edge share no area either: a box across that edge
        // does not show (#5075 review).
        let edge = intersect(&square(0.0, 0.0), &square(10.0, 0.0));
        assert!(!shows([8.0, 2.0, 12.0, 4.0], &edge), "{edge:?}");
        // Nothing intersected with anything is nothing, whichever side it is on.
        assert!(!shows([1.0, 1.0, 2.0, 2.0], &intersect(&square(0.0, 0.0), &Vec::new())));
        assert!(!shows([1.0, 1.0, 2.0, 2.0], &intersect(&Vec::new(), &square(0.0, 0.0))));
        // A box touching an edge shares no area; one a hair inside does.
        assert!(!shows([10.0, 0.0, 12.0, 5.0], &square(0.0, 0.0)));
        assert!(shows([9.99, 0.0, 12.0, 5.0], &square(0.0, 0.0)));
        // A square turned 45° keeps its diamond shape: a box in the corner of its bounding box is
        // outside it, the centre is inside.
        let c = std::f64::consts::FRAC_1_SQRT_2;
        let diamond = region(&Matrix([c, c, -c, c, 0.0, 0.0]), [0.0, 0.0, 10.0, 10.0]).unwrap();
        assert!(!shows([-7.0, 0.0, -6.5, 0.5], &diamond) && shows([-0.5, 6.5, 0.5, 7.5], &diamond));
        // A corner repeated (an edge of no length) does not hide what the region covers.
        let doubled = vec![[0.0, 0.0], [10.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]];
        assert!(shows([4.0, 4.0, 6.0, 6.0], &doubled));
        // A rectangle of no area is a region that covers nothing; a corner that isn't finite
        // gives no region to clip with at all.
        let flat = region(&Matrix::IDENTITY, [0.0, 0.0, 10.0, 0.0]).unwrap();
        assert!(!shows([-100.0, -100.0, 100.0, 100.0], &flat), "{flat:?}");
        assert!(region(&Matrix::IDENTITY, [0.0, 0.0, f64::INFINITY, 10.0]).is_none());
        // However thin, a rectangle with area keeps it, and so does one far from the origin.
        let thin = region(&Matrix::IDENTITY, [0.0, 0.0, 1.0, 1e-10]).unwrap();
        assert!(shows([0.25, 0.0, 0.75, 1.0], &thin) && !shows([0.25, 1.0, 0.75, 2.0], &thin));
        let far = region(&Matrix([1.0, 0.0, 0.0, 1.0, 1e12, 1e12]), [0.0, 0.0, 100.0, 100.0]).unwrap();
        assert!(shows([1e12 + 10.0, 1e12 + 10.0, 1e12 + 20.0, 1e12 + 20.0], &far) && !shows([1e12 + 200.0, 1e12, 1e12 + 300.0, 1e12 + 10.0], &far));
    }

    /// A stream that sets clip after clip, each turned a little more, keeps its region bounded:
    /// past the corner cap a region becomes its bounding box, which still holds all it held.
    #[test]
    fn clip_after_clip_keeps_the_region_bounded() {
        use interp::{intersect, region, shows};
        let mut clip = region(&Matrix::IDENTITY, [-100.0, -100.0, 100.0, 100.0]).unwrap();
        for i in 1..=10_000 {
            let (s, c) = (f64::from(i) * 0.001).sin_cos();
            let turned = region(&Matrix([c, s, -s, c, 0.0, 0.0]), [-60.0, -60.0, 60.0, 60.0]).unwrap();
            clip = intersect(&clip, &turned);
            assert!(clip.len() <= 32 && clip.iter().flatten().all(|v| v.is_finite()), "clip {i}: {} corners", clip.len());
        }
        // Every square is centred on the origin, so the middle still shows.
        assert!(shows([-1.0, -1.0, 1.0, 1.0], &clip));
    }

    fn block(text: &str, rect: [f64; 4]) -> TextBlock {
        TextBlock {
            id: None,
            settings: None,
            blank_hang: false,
            blank_gap: 0.0,
            text: text.into(),
            rect,
            base_font: String::new(),
            size: 12.0,
            bold: false,
            italic: false,
            color: [0.0; 3],
            rotation: 0.0,
            lines: Vec::new(),
            rows: Vec::new(),
            editor_text: text.into(),
            reflow_text: text.into(),
            reflow_origin: Vec::new(),
            spans: Vec::new(),
            invisible: false,
        }
    }

    #[test]
    fn a_block_key_finds_its_paragraph_after_others_move_and_not_a_neighbour_in_its_place() {
        let (a, b, c) = (block("Alpha", [0.0, 80.0, 50.0, 100.0]), block("Bravo", [0.0, 50.0, 50.0, 60.0]), block("Charlie", [0.0, 0.0, 50.0, 20.0]));
        let key = BlockKey::of(&b);
        assert_eq!(key.find(&[a.clone(), b.clone(), c.clone()], 1), Some(1));
        // Alpha and Bravo became one paragraph: Bravo's number now belongs to Charlie.
        let merged = block("Alpha Bravo", [0.0, 50.0, 50.0, 100.0]);
        assert_eq!(key.find(&[merged, c.clone()], 1), None);
        // A paragraph that split in two shifts the others down.
        assert_eq!(key.find(&[a.clone(), block("x", [0.0; 4]), b.clone(), c], 1), Some(2));
        // The same words somewhere else, or other words in the same place, are not the paragraph.
        assert_eq!(key.find(&[block("Bravo", [0.0, 40.0, 50.0, 50.0])], 0), None);
        assert_eq!(key.find(&[block("Bravo!", b.rect)], 0), None);
        assert_eq!(key.find(&[], 0), None);
        // Two paragraphs drawn on top of one another are told apart by the hint.
        assert_eq!(key.find(&[b.clone(), b], 1), Some(1));
        // A box that is not a number matches nothing, and cannot panic.
        let nan = BlockKey::of(&block("Bravo", [f64::NAN; 4]));
        assert_eq!(nan.find(&[block("Bravo", [f64::NAN; 4])], 0), None);
    }

    #[test]
    fn the_block_that_overlaps_most_is_the_edited_paragraph() {
        let blocks = [block("a", [0.0, 80.0, 50.0, 100.0]), block("b", [0.0, 40.0, 50.0, 70.0])];
        assert_eq!(block_overlapping(&blocks, [0.0, 60.0, 50.0, 95.0]), Some(0));
        assert_eq!(block_overlapping(&blocks, [0.0, 35.0, 50.0, 75.0]), Some(1));
        assert_eq!(block_overlapping(&blocks, [200.0, 0.0, 250.0, 10.0]), None, "a box that overlaps nothing");
        assert_eq!(block_overlapping(&[], [0.0, 0.0, 1.0, 1.0]), None);
        assert_eq!(block_overlapping(&blocks, [f64::NAN; 4]), None);
    }

    #[test]
    fn a_subset_tag_is_the_only_difference_between_subsets_of_one_font() {
        assert!(same_base_font("ABCDEF+Arial", "GHIJKL+Arial"));
        assert!(same_base_font("Arial", "ABCDEF+Arial"));
        assert!(same_base_font("Arial", "Arial"));
        assert!(!same_base_font("ABCDEF+Arial", "GHIJKL+Helvetica"));
        // Five letters are part of the name, not a subset tag.
        assert!(!same_base_font("ABCDE+Helvetica-Bold", "Helvetica-Bold"));
        // A tag with no name after it, or no name at all, names no font.
        assert!(!same_base_font("ABCDEF+", "GHIJKL+"));
        assert!(!same_base_font("", ""));
        assert!(!same_base_font("Arial", ""));
    }

    fn wrapped(text: &str, width: f64) -> Vec<String> {
        wrap(text, width, |s| s.chars().count() as f64).into_iter().map(|(line, _, _)| line).collect()
    }

    #[test]
    fn paragraph_wrapping_keeps_ideographic_spaces() {
        assert_eq!(wrapped("A　　B C", 4.0), ["A　　B", "C"]);
        assert_eq!(wrapped("A\u{a0}B C", 3.0), ["A B", "C"]);
        assert_eq!(wrapped("A\u{2028}B C", 3.0), ["A B", "C"]);
        // `wrap` treats every whitespace character, including `\r`, as a separator to keep
        // (#4199); the caller turns `\r\n` and `\r` into `\n` before calling it.
        assert_eq!(wrapped(" \tA  B\r\nC ", 3.0), ["  A", "B ", "C "]);
    }

    #[test]
    fn a_wrap_is_marked_soft_and_a_newline_is_not() {
        let width = |s: &str| s.chars().count() as f64;
        assert_eq!(wrap("Page 1", 5.0, width), [("Page".into(), false, 0), ("1".into(), true, 1)]);
        assert_eq!(wrap("One\nTwo", 10.0, width), [("One".into(), false, 0), ("Two".into(), false, 0)]);
    }

    /// #2529: a run of spaces that happens to fall at a wrap point is recorded exactly, not
    /// assumed to be one space; a Chinese/Japanese word split, which has no space of its own,
    /// is recorded as none.
    #[test]
    fn a_wrap_records_how_many_spaces_it_consumed() {
        let width = |s: &str| s.chars().count() as f64;
        assert_eq!(wrap("One  Two", 5.0, width), [("One".into(), false, 0), ("Two".into(), true, 2)]);
        assert_eq!(wrap("One   Two", 5.0, width), [("One".into(), false, 0), ("Two".into(), true, 3)]);
        assert_eq!(wrap("日本語の文章です", 3.0, width), [("日本語".into(), false, 0), ("の文章".into(), true, 0), ("です".into(), true, 0)]);
    }

    /// #4199: a run of spaces stays a run, before, between and after words; the spaces where a
    /// row wraps go, and each other white-space character is one space.
    #[test]
    fn paragraph_wrapping_keeps_every_space_typed() {
        assert_eq!(wrapped("a  b   c", 20.0), ["a  b   c"]);
        assert_eq!(wrapped("  a b  ", 20.0), ["  a b  "]);
        assert_eq!(wrapped("a\t\tb", 20.0), ["a  b"]);
        assert_eq!(wrapped("aa  bb  cc", 6.0), ["aa  bb", "cc"]);
        // An indent alone on a row doesn't wrap before its first word.
        assert_eq!(wrapped("    abc", 3.0), ["    abc"]);
        // The rewrite turns `\r\n` and `\r` into `\n` before wrapping.
        assert_eq!(wrapped(" \tA  B\nC ", 3.0), ["  A", "B", "C "]);
        assert_eq!(wrapped("   ", 3.0), ["   "]);
        assert_eq!(wrapped("", 3.0), [""]);
    }

    #[test]
    fn japanese_text_wraps_between_characters_but_not_before_closing_marks() {
        assert_eq!(wrapped("日本語の文章です。", 3.0), ["日本語", "の文章", "です。"]);
        // The comma can't begin a row, so the character before it moves down with it.
        assert_eq!(wrapped("あいう、えお", 3.0), ["あい", "う、え", "お"]);
        // Pieces of one word join without a space; separate words keep theirs.
        assert_eq!(wrapped("Edit PDFを編集", 6.0), ["Edit", "PDFを編集"]);
        assert_eq!(wrapped("一行目　二行目", 4.0), ["一行目　", "二行目"]);
    }

    #[test]
    fn thai_text_wraps_between_dictionary_words_and_keeps_marks_on_their_word() {
        // Without word breaks the whole run is one word and overflows a single row.
        assert_eq!(wrapped("ภาษาไทยไม่มีช่องว่าง", 8.0), ["ภาษาไทย", "ไม่มี", "ช่องว่าง"]);
        // Mai Yamok stays with the word it repeats; pieces join without a space, words keep theirs.
        assert_eq!(wrapped("เด็กๆชอบกิน ขนม", 6.0), ["เด็กๆ", "ชอบกิน", "ขนม"]);
        assert_eq!(wrapped("ไฟล์ PDF ประปาส่วนภูมิภาค", 9.0), ["ไฟล์ PDF", "ประปาส่วน", "ภูมิภาค"]);
        // A wrap between Thai words consumed no separator, so a rejoin puts back no space.
        let rows = wrap("ภาษาไทยไม่มีช่องว่าง", 8.0, |s| s.chars().count() as f64);
        assert_eq!(rows.iter().map(|(_, soft, gap)| (*soft, *gap)).collect::<Vec<_>>(), [(false, 0), (true, 0), (true, 0)]);
    }

    #[test]
    fn fallback_face_moves_on_when_the_best_face_lacks_a_character() {
        static JPAN: &[&str] = &["Jpan"];
        let mincho = CraftFont { family: "Mincho", style: "Regular", scripts: JPAN, bytes: b"" };
        let gothic = CraftFont { family: "Gothic", style: "Regular", scripts: JPAN, bytes: b"" };
        let faces = [&mincho, &gothic];
        // Only the Gothic face has the Cyrillic letter.
        let has = |face: &CraftFont, ch: char| ch.is_ascii() || face.family == "Gothic";
        assert_eq!(fallback_face(&faces, &['a', 'ф'], has).map(|f| f.family), Some("Gothic"));
        // Characters the best face has keep it.
        assert_eq!(fallback_face(&faces, &['a', 'b'], has).map(|f| f.family), Some("Mincho"));
        // No face has them all: the best face stays, and names the missing glyph.
        assert_eq!(fallback_face(&faces, &['a', 'ф'], |_, ch| ch.is_ascii()).map(|f| f.family), Some("Mincho"));
        assert!(fallback_face(&[], &['a'], has).is_none());
    }

    #[test]
    fn hebrew_and_japanese_fallback_shards_are_recognized_as_ours() {
        static HEBR: &[&str] = &["Hebr"];
        let face = CraftFont { family: "FakeHebrew", style: "Regular", scripts: HEBR, bytes: b"" };
        let glyph = |code, ch| Type3Glyph { code, ch, path: b"0 0 0 0 0 0 d1\nf\n".to_vec(), width: 0.5 };
        let mut doc = Document::new_empty();
        let mut fonts = Dict::new();
        // A replacement split across two Hebrew fonts, then one Japanese font.
        let he = add_type3_font(&mut doc, &mut fonts, &face, true, vec![glyph(1, 'א')]);
        let he1 = add_type3_font(&mut doc, &mut fonts, &face, true, vec![glyph(1, 'ב')]);
        let jp = add_type3_font(&mut doc, &mut fonts, &face, false, vec![glyph(1, 'あ')]);
        assert_eq!([he.as_str(), he1.as_str(), jp.as_str()], ["PCHe", "PCHe1", "PCJp"]);
        for name in [&he, &he1, &jp] {
            let font = fonts.get(name.as_bytes()).and_then(Object::as_dict).cloned().unwrap_or_default();
            assert!(is_type3_fallback(&font), "{name} isn't recognized as a generated fallback font");
        }
        // Someone else's Type 3 font is not ours.
        let mut other = Dict::new();
        other.set(b"Subtype".to_vec(), Object::name("Type3"));
        other.set(b"Name".to_vec(), Object::name("PCHebrewX"));
        assert!(!is_type3_fallback(&other));
    }
}
