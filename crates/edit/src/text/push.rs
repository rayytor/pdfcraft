//! Text below moves down (Dokuman): when a rewritten paragraph needs more height than it had,
//! what is drawn under it in its column moves down to make room, so the new lines don't touch or
//! cover it. Paragraphs, pictures (and grouped artwork) and drawn lines and boxes (a table's
//! rules) move; things beside the paragraph's column, above it or reaching up past its bottom stay.
//!
//! Things below are taken in bands from the top down (a band is everything whose heights overlap,
//! so a table with its vertical rules is one band). Each band keeps its distance to the band
//! above it, except that a gap larger than [`GAP_ROWS`] of the paragraph's rows (the empty space
//! above a footer, say) gives up its extra room first: a footer moves only once that is used up.
//! The paragraph growing past the page's bottom edge is not handled here: what reaches it is cut off
//! until it moves to the next page ([`super::pull`]).
//!
//! Text below moves back up: a paragraph that loses rows, or all of its text, gives its room to
//! what lies under it, which moves up by as much (see [`Move`]). What a box around the paragraph
//! holds moves; the box itself and what lies under the box stay, and so does everything after a
//! gap wider than [`GAP_ROWS`] rows.
//!
//! A box around a paragraph that grows (a panel, a frame, a table's cell) grows with it: its lower
//! edge moves as a thing under the paragraph does, and what lies under the box moves after it
//! ([`super::boxes`], which says which boxes). It does not shrink when the paragraph does.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use pdfcraft_content::{Matrix, Op};
use pdfcraft_cos::{Document, Object};

use crate::MarkKind;

use super::boxes::{Bends, Candidates, Edited, Other, Page};
use super::fallback::drop_unused_fallback_fonts;

use super::{
    BlockKey, BlockStyle, EditError, LineEdit, Read, TextSession, content_streams, joined, page_dict, rewrite_block_unchecked, rewritten_contents,
    splice, text_blocks,
};

/// A gap wider than this many of the paragraph's rows gives up its extra room before what lies
/// below it moves.
pub(super) const GAP_ROWS: f64 = 2.0;
/// Growth smaller than this (points) moves nothing.
pub(super) const MIN_GROWTH: f64 = 0.1;
/// A paragraph whose lowest row moved up by more than this part of a row lost a row.
const MIN_ROWS_LOST: f64 = 0.5;
/// Things in the paragraph's row no farther from it (or from each other) than this many rows are
/// drawn with it: a list item's number and the line after it.
const ROW_REACH: f64 = 1.5;
/// Things in an emptied paragraph's row no farther from it than this many rows keep the row open:
/// a list item's number, with the line between it and the sentence already deleted.
const ROW_KEPT_REACH: f64 = 4.0;
/// A row whose baseline is lower than another's by more than this part of a row's size is under it.
const ROW_UNDER: f64 = 0.5;
/// At most this many drawn paths are looked at on one page.
pub(super) const MAX_PATHS: usize = 20_000;

/// [`rewrite_block`] with [`BlockStyle::push_below`]: rewrites paragraph `block` and moves what
/// lies under it down by as much as it grew. One edit: on a refusal nothing changes.
pub(crate) fn rewrite_pushing(doc: &mut Document, page: usize, block: usize, text: Option<&str>, style: &BlockStyle) -> Result<LineEdit, EditError> {
    let plain = BlockStyle { push_below: false, ..style.clone() };
    let blocks = text_blocks(doc, page)?;
    let source = blocks.get(block).cloned().ok_or_else(|| EditError::Invalid(format!("page {} has no paragraph {}", page + 1, block + 1)))?;
    let upright = source.rotation.abs() < 0.01;
    if let Some(edit) = typed_above(doc, page, &blocks, block, text, style)? {
        return Ok(edit);
    }
    // Flowing around a picture, the paragraph is laid out from its text with its wraps rejoined,
    // as the rewrite lays it out.
    let draft = text.unwrap_or(if style.flow_around.is_empty() && style.unflow.is_none() { &source.editor_text } else { &source.reflow_text });
    // Grown by rows, not by a font that reaches lower (a word set in a bold stand-in with a
    // deeper descent pushed the text below down by three points): the lowest baseline's move.
    let (grown, drafted, lies) = if upright {
        let (layout, drafted) = TextSession::open(doc, page, block)?.layout_kept(draft, &plain)?;
        let extra_after = style.space_after.filter(|v| v.is_finite() && *v > 0.0).unwrap_or(0.0);
        let grown = match layout.baselines {
            Some((source_lowest, draft_lowest)) => source_lowest - draft_lowest + extra_after,
            None => layout.draft_rect.map_or(0.0, |r| source.rect[1] - r[1]) + extra_after,
        };
        (grown, drafted, layout.draft_rect)
    } else {
        (0.0, None, None)
    };
    let rows = source.rows.len().max(1) as f64;
    let mut row = (source.rect[3] - source.rect[1]) / rows;
    if !style.flow_around.is_empty() || style.unflow.is_some() {
        // Two rows may be on one line, a picture between them, or lines without a row beside it:
        // as high as its highest run instead.
        let lines = super::text_lines(doc, page)?;
        let heights = source.lines.iter().filter_map(|i| lines.get(*i)).map(|l| l.rect[3] - l.rect[1]);
        row = heights.fold(0.0, f64::max);
    }
    // The room made for empty rows at its end is the paragraph's own, not a gap below it to give up.
    let mut rect = source.rect;
    // After a heading the room made for the rows is as high as the page has the heading from its
    // body text (the first row typed there stands where that text did). The empty rows the text
    // already shows keep the room they have.
    let made = style.next_body.filter(|n| n.pitch > 0.0).map_or(row, |n| n.pitch);
    // Each empty row it already ends with took one step of its rows (the distance from baseline
    // to baseline, as they were made below), not its box's height shared out among its rows
    // (13 points against 14 in the Berkshire letter): counted so, the gap under the paragraph
    // grew by a point with each Enter, past two rows after ten of them, and from then on each
    // Enter gave up that "wide gap" and moved what lies below by less than its row. The empty
    // rows ran into the text under them: a word typed on the last one was printed over it, and
    // the page flow took the paragraph and that text for one band and moved them on together,
    // far under the top of the next page, where nothing shows them.
    let end_step = super::editor::source_row_step(&super::text_lines(doc, page)?, &source).filter(|s| s.is_finite() && *s > 0.0).unwrap_or(row);
    rect[1] -= style.rows_unseen(&source) as f64 * made + super::editor::end_rows(&source.editor_text) * end_step;
    // A centred title belongs to the whole width between the page's margins, not to the narrow
    // box its words fill: all that lies under it, to the left and right of that box too, moves
    // with it (a short row at the left margin was left behind, under the next row).
    if upright {
        let p = page_dict(doc, page)?;
        let crop = p.crop(doc);
        let lines = super::text_lines(doc, page)?;
        if super::is_centred(&source, &lines, (crop[0] + crop[2]) / 2.0, source.size) {
            let [left, right] = super::side_margins(doc, &p);
            rect[0] = rect[0].min(crop[0] + left);
            rect[2] = rect[2].max(crop[2] - right);
        }
    }
    // An indent moves the paragraph across: what lies under the place it goes to makes room too.
    if let Some(lies) = lies.filter(|_| style.indent.is_some_and(|by| by != 0.0)) {
        rect[0] = rect[0].min(lies[0]);
        rect[2] = rect[2].max(lies[2]);
    }
    // The baseline of its lowest row, an empty one it ends with too.
    let baseline =
        row_baselines(&super::text_lines(doc, page)?, &source).map(|[_, last]| last - super::editor::end_rows(&source.editor_text) * end_step);
    let shape = Shape { rect, row: row.max(1.0), baseline, text: Some(source.rect) };
    // Only empty rows at its end typed or taken away: the paragraph stays as it is (rewritten,
    // rows its source spaced unevenly would come out evenly spaced), and what lies under it moves
    // by those rows.
    let same = BlockStyle {
        push_below: false,
        paragraphs: false,
        rows_made: 0,
        lead_made: 0,
        list_item: false,
        blank_hang: None,
        blank_gap: None,
        ..style.clone()
    } == BlockStyle::default();
    // Its text as typed has its rows' wraps rejoined (Dokuman), or keeps them.
    let unchanged = |t: &str| t.trim_end() == source.editor_text.trim_end() || t.trim_end() == source.reflow_text.trim_end();
    let breaks_only = |t: &str| t[t.trim_end().len()..].chars().all(|c| c == '\n');
    let hang_differs = |t: &str| style.blank_hang.is_some_and(|hang| (hang && super::editor::end_rows(t) > 0.5) != source.blank_hang);
    let gap_differs = style.blank_gap.is_some_and(|gap| (gap - source.blank_gap).abs() > 1e-6);
    let ends_differ = |t: &str| {
        super::editor::end_rows(t) != super::editor::end_rows(&source.editor_text) || style.rows_unseen(&source) > 0 || hang_differs(t) || gap_differs
    };
    if let Some(t) = text.filter(|t| upright && same && unchanged(t))
        && breaks_only(t)
        && breaks_only(&source.editor_text)
        && ends_differ(t)
    {
        let rows = super::editor::end_rows(t) - super::editor::end_rows(&source.editor_text) - style.rows_unseen(&source) as f64;
        let step = super::editor::source_row_step(&super::text_lines(doc, page)?, &source).unwrap_or(shape.row);
        if rows.abs() > 0.5 {
            // The last empty row took the room it says it has (`blank_gap`), more than a row's step
            // when it was an item's: that goes when the row is taken away.
            let change = if rows > 0.0 { Move::Down(rows * step) } else { Move::Up(-rows * step + (source.blank_gap - step).max(0.0)) };
            move_below(doc, page, &blocks, Some(block), &shape, change)?;
        }
        // The rows are the paragraph's own from now on: the page says so when it is read again.
        let now = text_blocks(doc, page)?;
        if let Some(moved) = BlockKey::of(&source).find(&now, block) {
            super::rewrite::set_blank_rows(doc, page, &now[moved], super::editor::end_rows(t) as usize, style.blank_hang, style.blank_gap)?;
        }
        return Ok(LineEdit::default());
    }
    // A size made smaller gives up the room it made by a little (as a size made larger takes it),
    // however small the step: a text that grows a row at a time gives it up by rows.
    let resizing = style.size.is_some() || style.ranges.iter().any(|r| r.size.is_some());
    let lost_least = if resizing { MIN_GROWTH } else { shape.row * MIN_ROWS_LOST };
    // Emptied, the paragraph gives up all of its room; shorter by a row or more, those rows.
    let emptied = upright && draft.trim().is_empty() && !source.editor_text.trim().is_empty();
    let rise = if emptied {
        Some(Move::Closed)
    } else if upright && grown.is_finite() && grown < -lost_least {
        Some(Move::Up(-grown))
    } else {
        None
    };
    if let Some(rise) = rise.filter(|_| style.flow_around.is_empty()) {
        let emptied = EmptiedRows::load(doc, page)?;
        // The paragraph is rewritten first: what moves up would lie on its old rows, and the page
        // could not be told apart into paragraphs.
        let mut work;
        let edit = match drafted {
            Some((written, edit)) if text.is_some() => {
                work = written;
                drop_unused_fallback_fonts(&mut work, page);
                edit
            }
            _ => {
                work = doc.clone();
                rewrite_block_unchecked(&mut work, page, block, text, &plain)?
            }
        };
        if rise == Move::Closed {
            emptied.settle(&mut work, page, Some(shape))?;
        } else {
            let now = text_blocks(&work, page)?;
            move_below(&mut work, page, &now, None, &shape, rise)?;
        }
        *doc = work;
        return Ok(edit);
    }
    let typed = text.is_some() && !style.flow_around.is_empty();
    // Typed shorter, a paragraph of a text that flows around pictures gives up its rows as any
    // other does. What went on below or beside a picture then comes back up as far as it may.
    if let Some(rise) = rise.filter(|_| typed) {
        let emptied = EmptiedRows::load(doc, page)?;
        let mut work = doc.clone();
        let edit = rewrite_block_unchecked(&mut work, page, block, text, &plain)?;
        if rise == Move::Closed {
            emptied.settle(&mut work, page, Some(shape))?;
        } else {
            let now = text_blocks(&work, page)?;
            move_below(&mut work, page, &now, None, &shape, rise)?;
        }
        let pictures = super::wrap::added_picture_rects(&work, page, &style.flow_around)?;
        let lost = if let Move::Up(lost) = rise { lost } else { shape.rect[3] - shape.rect[1] };
        super::unflow::straighten(&mut work, page, &pictures, lost + shape.row)?;
        super::wrap::flow_around(&mut work, page, &style.flow_around, &[], false, false)?;
        *doc = work;
        return Ok(edit);
    }
    if !(grown.is_finite() && grown > MIN_GROWTH) {
        // Nothing below moves: the layout already wrote this draft into a copy of `doc`, as the
        // rewrite would (the same rewrite of the same document), so it is kept rather than
        // written a second time.
        if text.is_some()
            && let Some((mut written, edit)) = drafted
        {
            drop_unused_fallback_fonts(&mut written, page);
            *doc = written;
            return Ok(edit);
        }
        return rewrite_block_unchecked(doc, page, block, text, &plain);
    }
    let mut work = doc.clone();
    move_below(&mut work, page, &blocks, Some(block), &shape, Move::Down(grown))?;
    // Moving paragraphs regroups the page, so the edited one is found again by its text and box.
    let now = text_blocks(&work, page)?;
    let index = super::ids::find(&now, source.id)
        .or_else(|| BlockKey::of(&source).find(&now, block))
        .ok_or_else(|| EditError::Invalid("the paragraph changed while the text below it moved".into()))?;
    // What went on below a picture keeps its distance when this paragraph grows past the picture.
    let pictures = if typed { super::wrap::added_picture_rects(&work, page, &style.flow_around)? } else { Vec::new() };
    let parted = super::unflow::parted(&work, page, &pictures, 0.0)?;
    let edit = rewrite_block_unchecked(&mut work, page, index, text, &plain)?;
    super::unflow::close(&mut work, page, &parted, &pictures)?;
    *doc = work;
    Ok(edit)
}

/// Line ends typed before the first letter of paragraph `block` (Enter with the caret at its
/// start, Dokuman) are empty paragraphs above it, as in a word processor: they are empty rows the
/// paragraph above it ends with (`/PCBlank`, as Enter at the end of that paragraph makes them),
/// and the page reads them back so. [`BlockStyle::lead_made`] of them were sent before and have
/// their rows already: only the ones past them are new, and what lies under the paragraph above,
/// this one too, moves down by those rows (fewer line ends take rows away and move it up). The
/// rest of the text is written into this paragraph as usual. Gives the edit, or `None` when the
/// text does not start with line ends typed in paragraphs, or no paragraph stands right above
/// this one in its column: then the text is written as before.
///
/// Written as room above the paragraph's own first row, the line ends were read back as nothing:
/// the next Enter made all of them again, so ten Enters moved what lay below fifty rows down,
/// under the page's foot, further than the page's text that moves on to the next page reaches,
/// and it was gone from the saved file.
fn typed_above(
    doc: &mut Document,
    page: usize,
    blocks: &[super::TextBlock],
    block: usize,
    text: Option<&str>,
    style: &BlockStyle,
) -> Result<Option<LineEdit>, EditError> {
    let Some(text) = text.filter(|_| style.paragraphs || style.lead_made > 0) else {
        return Ok(None);
    };
    let rest = text.trim_start_matches('\n');
    let typed = text.len() - rest.len();
    let Some(source) = blocks.get(block).filter(|b| b.rotation.abs() < 0.01) else {
        return Ok(None);
    };
    if (typed == 0 && style.lead_made == 0) || rest.trim().is_empty() {
        return Ok(None);
    }
    let lines = super::text_lines(doc, page)?;
    let Some(above) = paragraph_above(doc, page, blocks, &lines, block) else {
        return Ok(None);
    };
    let mut work = doc.clone();
    // The rest of the text, its looks' places moved back by the line ends taken from its start.
    let ranges: Vec<super::RangeStyle> = style
        .ranges
        .iter()
        .filter(|r| r.range.end > typed)
        .map(|r| super::RangeStyle { range: r.range.start.saturating_sub(typed)..r.range.end - typed, ..r.clone() })
        .collect();
    let rest_style = BlockStyle { ranges, lead_made: 0, ..style.clone() };
    // (The gap measured for the line ends is no change of the rest either.)
    let plain = BlockStyle {
        push_below: false,
        paragraphs: false,
        rows_made: 0,
        list_item: false,
        blank_hang: None,
        blank_gap: None,
        typed_gap: None,
        ..rest_style.clone()
    };
    let unchanged = (rest == source.reflow_text || rest == source.editor_text) && plain == BlockStyle::default();
    let edit = if unchanged { LineEdit::default() } else { rewrite_pushing(&mut work, page, block, Some(rest), &rest_style)? };
    // The paragraph above is where it was: only what lies under it moved.
    let now = text_blocks(&work, page)?;
    let at = super::ids::find(&now, blocks[above].id)
        .or_else(|| BlockKey::of(&blocks[above]).find(&now, above))
        .ok_or_else(|| EditError::Invalid("the paragraph above changed while the text was written".into()))?;
    let upper = now[at].clone();
    let ends = super::editor::end_rows(&upper.editor_text) as usize;
    let rows = (ends + typed).saturating_sub(style.lead_made);
    if rows != ends {
        let lines = super::text_lines(&work, page)?;
        let row = (upper.rect[3] - upper.rect[1]) / upper.rows.len().max(1) as f64;
        let step = super::editor::source_row_step(&lines, &upper).unwrap_or(row);
        let mut rect = upper.rect;
        rect[1] -= ends as f64 * step;
        let baseline = row_baselines(&lines, &upper).map(|[_, last]| last - ends as f64 * step);
        let change = if rows > ends { Move::Down((rows - ends) as f64 * step) } else { Move::Up((ends - rows) as f64 * step) };
        move_below(&mut work, page, &now, Some(at), &Shape { rect, row: row.max(1.0), baseline, text: Some(upper.rect) }, change)?;
        let now = text_blocks(&work, page)?;
        let moved = super::ids::find(&now, upper.id)
            .or_else(|| BlockKey::of(&upper).find(&now, at))
            .ok_or_else(|| EditError::Invalid("the paragraph above changed while the text below it moved".into()))?;
        super::rewrite::set_blank_rows(&mut work, page, &now[moved], rows, None, None)?;
    }
    *doc = work;
    Ok(Some(edit))
}

/// The paragraph right above paragraph `block` in its column, which empty rows typed at the start
/// of `block` belong to: the nearest one above the paragraph's top, not a page number or running
/// header, with no picture or drawing between the two (the paragraph pushed under the page number
/// keeps its rows with the one it was typed under). `None` for the first paragraph of a column.
fn paragraph_above(doc: &Document, page: usize, blocks: &[super::TextBlock], lines: &[super::TextLine], block: usize) -> Option<usize> {
    let s = blocks.get(block)?;
    let row = (s.rect[3] - s.rect[1]) / s.rows.len().max(1) as f64;
    let fixed = furniture_where(doc, page, blocks, true);
    let (at, b) = blocks
        .iter()
        .enumerate()
        .filter(|(i, b)| {
            *i != block
                && !fixed.contains(i)
                && b.rotation.abs() < 0.01
                && !b.editor_text.trim().is_empty()
                && b.rect[0] < s.rect[2]
                && b.rect[2] > s.rect[0]
                && (b.rect[1] >= s.rect[3] - row * 0.25 || rows_under(lines, b, s))
        })
        .min_by(|a, b| a.1.rect[1].total_cmp(&b.1.rect[1]))?;
    let step = super::editor::source_row_step(lines, b).unwrap_or(row);
    let bottom = b.rect[1] - super::editor::end_rows(&b.editor_text) * step;
    let between = drawn_boxes(doc, page).into_iter().any(|r| r[0] < s.rect[2] && r[2] > s.rect[0] && r[3] <= bottom + 0.5 && r[1] >= s.rect[3] - 0.5);
    (!between).then_some(at)
}

/// The edited paragraph as it was before the edit: its box and the height of one of its rows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Shape {
    pub(super) rect: [f64; 4],
    pub(super) row: f64,
    /// The baseline of its lowest row, where it is known ([`rows_under`]).
    pub(super) baseline: Option<f64>,
    /// The box of its text alone: `rect` may be wider, or take in the empty rows under it. `None`
    /// where the boxes around it are to stay as they are.
    pub(super) text: Option<[f64; 4]>,
}

/// The baselines of the first and the last row of `block` (user space, upright text).
fn row_baselines(lines: &[super::TextLine], block: &super::TextBlock) -> Option<[f64; 2]> {
    let of = |row: Option<&Vec<usize>>| super::regions::main_line(row?, lines).map(|l| l.baseline()[1]);
    Some([of(block.rows.first())?, of(block.rows.last())?]).filter(|b| b.iter().all(|v| v.is_finite()))
}

/// Whether the rows of paragraph `lower` all stand under those of `upper`, by their baselines: the
/// boxes of rows set close together overlap by more than a neighbour's descenders do where a row
/// opens with a larger sign (a list of 9 point items, each with a bullet of 12).
fn rows_under(lines: &[super::TextLine], upper: &super::TextBlock, lower: &super::TextBlock) -> bool {
    let (Some([_, last]), Some([first, _])) = (row_baselines(lines, upper), row_baselines(lines, lower)) else { return false };
    last - first > lower.size.min(upper.size) * ROW_UNDER
}

/// How what lies under an edited paragraph moves.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Move {
    /// Down by this many points: the paragraph grew.
    Down(f64),
    /// Up by this many points: the paragraph lost rows.
    Up(f64),
    /// Up into the paragraph's place: it lost all of its text. Nothing moves while something
    /// else is drawn in its row (a list item's number, the line of a blank to fill in).
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Thing {
    /// A paragraph, by its index in the page's paragraphs as read before anything moved.
    Paragraph(usize),
    /// A picture or grouped artwork, by its index in [`crate::page_images`].
    Picture(usize),
    /// A drawn path, by its index in [`page_paths`].
    Path(usize),
    /// The lower edge of a path that is bent ([`super::boxes`]), by the path's index.
    Low(usize),
}

/// Moves what lies under a paragraph (`shape`, as it was before its edit) down or up, as `change`
/// says. `blocks` are the page's paragraphs as `doc` has them; `skip` is the edited one among
/// them, when it still lies where `shape` says.
///
/// Gives how far up things moved (0 when nothing lies under it), or `None` for a [`Move::Closed`]
/// that moved nothing because something is still drawn in the paragraph's row.
pub(super) fn move_below(
    doc: &mut Document,
    page: usize,
    blocks: &[super::TextBlock],
    skip: Option<usize>,
    shape: &Shape,
    change: Move,
) -> Result<Option<f64>, EditError> {
    let [left, bottom, right, top] = shape.rect;
    let row = shape.row;
    // In a table's cell the paragraph does not have its room to itself: the row is as high as its
    // fullest cell. Emptied or shorter, it lets what lies under it up only as far as the other
    // cells of its row do (the line under the emptied cell went up alone, and the row came apart).
    // How much lower the paragraph itself reaches: the clips it stands in make room for that,
    // however little of it what lies under it has to go down.
    let own_grown = if let Move::Down(grown) = change { grown } else { 0.0 };
    let change = match change {
        // Higher, it pushes what lies under it down only as far as it comes to reach under the text
        // of the other cells of its row.
        Move::Down(grown) => {
            let others = blocks.iter().enumerate().filter(|(i, _)| Some(*i) != skip).map(|(_, b)| b.rect);
            match super::cells::row_fall(&super::cells::table_cells(doc, page)?, shape.rect, grown, others) {
                None => change,
                // Nothing under it moves for less than half a point; its clips still make room.
                Some(fall) => Move::Down(if fall < 0.5 { 0.0 } else { fall }),
            }
        }
        Move::Up(_) | Move::Closed => {
            let lost = if let Move::Up(lost) = change { lost } else { top - bottom };
            let others = blocks.iter().enumerate().filter(|(i, _)| Some(*i) != skip).map(|(_, b)| b.rect);
            match super::cells::row_rise(&super::cells::table_cells(doc, page)?, shape.rect, row, lost, others) {
                None => change,
                Some(rise) if rise < 0.5 => return Ok(Some(0.0)),
                Some(rise) => Move::Up(rise),
            }
        }
    };
    // A neighbour's box may reach a little into the paragraph's (descenders, tight leading).
    let under = |r: [f64; 4]| r[3] <= bottom + row * 0.25;
    // Nor does the box of the paragraph right under it in a tight list say that it is under: its
    // first row does. Left where it was, it was written over by the row typed above it.
    let mut close: BTreeSet<usize> = BTreeSet::new();
    // How far under the paragraph's lowest row the first of those starts, by their baselines.
    let mut step_to_close: Option<f64> = None;
    let reaches_up = |b: &super::TextBlock| !under(b.rect) && b.rect[1] < bottom && b.rotation.abs() < 0.01;
    if let Some(baseline) = shape.baseline
        && blocks.iter().enumerate().any(|(i, b)| Some(i) != skip && reaches_up(b))
    {
        let lines = super::text_lines(doc, page)?;
        for (i, b) in blocks.iter().enumerate().filter(|(i, b)| Some(*i) != skip && reaches_up(b)) {
            let step = row_baselines(&lines, b).map(|[first, _]| baseline - first).filter(|step| *step > b.size * ROW_UNDER);
            if let Some(step) = step {
                close.insert(i);
                step_to_close = Some(step_to_close.map_or(step, |least: f64| least.min(step)));
            }
        }
    }
    let is_close = |t: &Thing| matches!(t, Thing::Paragraph(i) if close.contains(i));

    // Page numbers and running footers under the paragraph stay, and so does what reaches no
    // higher than the top of one, and a drawing within a row of one (a page number's ornament).
    // Text that overflowed the page and lies under the page number does not make it the page's
    // text: moved with the text above it, the page number ended in the middle of the next page.
    let fixed = furniture_where(doc, page, blocks, true);
    let floor = fixed.iter().map(|i| blocks[*i].rect[3]).filter(|t| *t <= bottom).fold(f64::NEG_INFINITY, f64::max);
    // An ornament is small: a panel that reaches down to the page number (a worked example's box
    // at the foot of a lesson book's page) moves with the text in it.
    let beside = |r: [f64; 4]| {
        r[3] - r[1] <= row * 3.0
            && fixed.iter().any(|i| {
                let f = blocks[*i].rect;
                r[0] < f[2] + row && f[0] - row < r[2] && r[1] < f[3] + row && f[1] - row < r[3]
            })
    };
    let under = |r: [f64; 4]| under(r) && r[3] > floor + 1.0;
    // Everything on the page that can move, with whether it shows (a clip path does not).
    let mut all: Vec<(Thing, [f64; 4], bool)> = Vec::new();
    for (i, b) in blocks.iter().enumerate() {
        if Some(i) != skip && !fixed.contains(&i) {
            all.push((Thing::Paragraph(i), b.rect, true));
        }
    }
    let added: BTreeSet<_> = crate::added_on(doc, page).into_iter().map(|a| a.obj).collect();
    for (i, image) in crate::images::selectable_images(doc, page, &added)? {
        if let Some(r) = image.visible_rect.filter(|r| !beside(*r)) {
            all.push((Thing::Picture(i), r, true));
        }
    }
    let paths = page_paths(doc, page)?;
    // Drawings of added items and marks stay, as their pictures do: an added picture's crop is a
    // clip path, and moving it alone cut the picture.
    let streams = content_streams(doc, &page_dict(doc, page)?.dict)?;
    let pieces = joined(&streams);
    let ops = super::held::ops(&pieces);
    let own = |op: &usize| ops.get(*op).and_then(|o| streams.get(pieces.pieces_of(o).0)).is_some_and(|s| crate::place::is_own(doc, &s.entry));
    for (i, p) in paths.iter().enumerate() {
        if !p.rule && !beside(p.rect) && p.ops.iter().all(own) {
            all.push((Thing::Path(i), p.rect, p.painted));
        }
    }
    // A browser draws the ground of a table's cell as a fill as large as the page, in a clip of the cell's
    // size. Such a fill is no box that holds the paragraph and reaches lower: where it is as the page came,
    // it ends at the page's foot and holds nothing back, but one that an overflow moved on to this page ends
    // anywhere, and held back the text under that when rows above it were deleted.
    let crop = page_dict(doc, page)?.crop(doc);
    let ground = |t: &Thing, r: &[f64; 4]| {
        let share = super::pull::BACKDROP;
        matches!(t, Thing::Path(_)) && r[2] - r[0] >= (crop[2] - crop[0]) * share && r[3] - r[1] >= (crop[3] - crop[1]) * share
    };
    // What is drawn in the paragraph's row beside it belongs to it: under a numbered item, the
    // numbers of the items below move with their items.
    if change == Move::Closed && row_mates(&all, shape, false).is_some() {
        return Ok(None);
    }
    let (wide_left, wide_right) = row_mates(&all, shape, true).map_or((left, right), |[l, r]| (left.min(l), right.max(r)));

    // The boxes around the paragraph, whose lower edges move too.
    let cut = bottom + row * 0.25;
    let ctms = transformations(&ops);
    let fixed_boxes: Vec<[f64; 4]> = fixed.iter().map(|i| blocks[*i].rect).collect();
    let mut boxes = shape.text.filter(|_| matches!(change, Move::Down(_))).map(|text| {
        let drawn = Page { ops: &ops, ctms: &ctms, paths: &paths, crop, own: &own };
        Candidates::find(&drawn, text, row, cut, &fixed_boxes)
    });
    // Shorter, the lines beside it drawn one by one end where the rule under it goes.
    let uprights = match (shape.text, change) {
        (Some(text), Move::Up(_)) => {
            let drawn = Page { ops: &ops, ctms: &ctms, paths: &paths, crop, own: &own };
            super::boxes::uprights(&drawn, text, row, cut, &fixed_boxes)
        }
        _ => Vec::new(),
    };
    for u in &uprights {
        // A line is no box that holds the text beside it, however wide the fill is that its clip shows.
        all.iter_mut().filter(|(t, ..)| *t == Thing::Path(u.path)).for_each(|(_, r, _)| *r = u.rect);
    }
    let drawings = || all.iter().filter(|(t, _, shown)| *shown && !matches!(t, Thing::Paragraph(_))).map(|(t, r, _)| Other { thing: *t, rect: *r });
    if let Some(boxes) = &mut boxes {
        boxes.leave_figures(&drawings().collect::<Vec<_>>());
    }
    let plan = |boxes: Option<&Candidates>| {
        let lows: BTreeMap<usize, [f64; 4]> = boxes.map(|b| b.lows().collect()).unwrap_or_default();
        // A title centred on the page that stands in a box belongs to the box's width.
        let (mut left, mut right) = (wide_left, wide_right);
        if let (Some(cell), Some(text)) = (boxes.filter(|_| !lows.is_empty()).and_then(|b| b.cell), shape.text) {
            left = left.max(cell[0]).min(text[0]);
            right = right.min(cell[2]).max(text[2]);
        }
        let mut found: Vec<(Thing, [f64; 4])> = all.iter().filter(|(t, r, _)| under(*r) || is_close(t)).map(|(t, r, _)| (*t, *r)).collect();
        found.extend(lows.iter().map(|(i, r)| (Thing::Low(*i), *r)));
        // Text that an earlier step pushed under the top of the page number (it overflows the page
        // and waits to move on to the next) stays only while it is not right under the paragraph or
        // what moves with it, a gap of at most two rows away: else it moves too. Kept where it was,
        // what came down after it, one Enter at a time, was printed over it on the next page.
        if matches!(change, Move::Down(_)) {
            loop {
                let hit = all.iter().find(|(t, r, _)| {
                    let hangs_under =
                        |f: &[f64; 4]| f[0] < r[2] - 1.0 && r[0] < f[2] - 1.0 && f[1] - r[3] < row * GAP_ROWS && r[1] < f[3] - row * 0.25;
                    matches!(t, Thing::Paragraph(_))
                        && r[3] <= bottom + row * 0.25
                        && !found.iter().any(|(o, _)| o == t)
                        && (hangs_under(&shape.rect) || found.iter().any(|(_, f)| hangs_under(f)))
                });
                match hit {
                    Some((t, r, _)) => found.push((*t, *r)),
                    None => break,
                }
            }
        }
        if !matches!(change, Move::Down(_)) {
            // A box that holds the paragraph and reaches lower (a card behind the text) stays as it
            // is, so what lies under that box stays too: moved up, it would run into the box.
            let held = all
                .iter()
                .filter(|(t, r, shown)| {
                    *shown && !ground(t, r) && !under(*r) && !is_close(t) && r[0] < right && r[2] > left && r[1] < bottom - row * 0.25
                })
                .map(|(_, r, _)| r[1])
                .fold(f64::NEG_INFINITY, f64::max);
            // What reaches up into the box by half a row or more is in it, though it ends a little
            // below the box's edge (a paragraph of the card that grew a row): it moves with the rest.
            found.retain(|(_, r)| r[1] >= held - 1.0 || r[3] >= held + row * 0.5);
        }
        // Words drawn in a picture or panel beside the paragraph that stays (the letters "a" and "b" of
        // a figure) stay with it.
        let staying: Vec<[f64; 4]> = all
            .iter()
            .filter(|(t, r, shown)| {
                *shown && !matches!(t, Thing::Paragraph(_)) && !found.iter().any(|(o, _)| o == t) && (r[0] >= shape.rect[2] || r[2] <= shape.rect[0])
            })
            .map(|(_, r, _)| *r)
            .collect();
        found.retain(|(t, r)| {
            let within = |p: &[f64; 4]| r[0] >= p[0] && r[2] <= p[2] && r[1] >= p[1] && r[3] <= p[3];
            !matches!(t, Thing::Paragraph(_)) || !staying.iter().any(within)
        });
        let mut things = in_column(found, left, right, row * GAP_ROWS, !lows.is_empty());
        let shifts = match change {
            Move::Down(grown) => band_shifts(&mut things, bottom, grown, row * GAP_ROWS),
            Move::Up(lost) => band_rises(&mut things, bottom, Some(lost), top - bottom, row * GAP_ROWS),
            Move::Closed => {
                // The paragraph right under it in a tight list comes to stand on its first row.
                let first_close = things.iter().max_by(|a, b| a.1[3].total_cmp(&b.1[3])).is_some_and(|(t, _)| is_close(t));
                let lost = step_to_close.filter(|_| first_close).map(|step| (top - bottom - row).max(0.0) + step);
                band_rises(&mut things, bottom, lost, top - bottom, row * GAP_ROWS)
            }
        };

        // What moves up must not land on something that stays: a text as wide as the page under a row
        // of items side by side, of which the paragraph was one, would cover the other items. Then
        // nothing moves (an emptied paragraph's row stays open until the rest of it is deleted).
        if !matches!(change, Move::Down(_)) {
            // In a tight list the boxes of rows one above the other overlap by up to half of them.
            let tight = things.iter().any(|(t, _)| is_close(t));
            let slack = |a: [f64; 4], b: [f64; 4]| if tight { (a[3] - a[1]).min(b[3] - b[1]) * 0.5 } else { row * 0.25 };
            let hits = |a: [f64; 4], b: [f64; 4]| {
                let slack = slack(a, b);
                a[0] < b[2] - 1.0 && b[0] < a[2] - 1.0 && a[1] < b[3] - slack && b[1] < a[3] - slack
            };
            let moving: BTreeSet<Thing> = shifts.iter().map(|(t, _)| *t).collect();
            let blocked = shifts.iter().any(|(t, s)| {
                let Some((_, r)) = things.iter().find(|(o, _)| o == t) else {
                    return false;
                };
                let risen = [r[0], r[1] - s, r[2], r[3] - s];
                let line = |o: &Thing| uprights.iter().any(|u| *o == Thing::Path(u.path));
                all.iter().any(|(o, at, shown)| *shown && !ground(o, at) && !moving.contains(o) && !line(o) && hits(risen, *at) && !hits(*r, *at))
            });
            if blocked {
                return None;
            }
        }
        Some(shifts)
    };
    let mut planned = None;
    while let Some(around) = boxes.as_mut().filter(|b| !b.is_empty()) {
        let Some(shifts) = plan(Some(around)) else {
            around.drop_all();
            break;
        };
        let of = |low: bool| -> BTreeMap<usize, f64> {
            let index = |t: &Thing| match t {
                Thing::Low(i) if low => Some(*i),
                Thing::Path(i) if !low => Some(*i),
                _ => None,
            };
            shifts.iter().filter_map(|(t, s)| index(t).map(|i| (i, *s))).collect()
        };
        let (lows, moving) = (of(true), of(false));
        // What turned out to belong to no box that moves is left out, and the rest told anew.
        if around.keep_attached(&paths, &moving, &lows) {
            continue;
        }
        let moves = |o: &Other| shifts.iter().any(|(t, _)| *t == o.thing);
        let still: Vec<Other> = drawings().filter(|o| !moves(o)).collect();
        if around.fits(crop, &lows, &still, &fixed_boxes) {
            planned = Some((shifts, lows));
        } else {
            around.drop_all();
        }
        break;
    }
    let (shifts, lows) = match planned {
        Some(planned) => planned,
        None => match plan(None) {
            Some(shifts) => (shifts, BTreeMap::new()),
            None => return Ok(if change == Move::Closed { None } else { Some(0.0) }),
        },
    };
    // The clips the paragraph stands in make room for its new rows too.
    let text = match (shape.text, change) {
        (Some(text), Move::Down(_)) => match skip {
            Some(i) => {
                Some(Edited { rect: text, ops: super::rewrite::paragraph_ops(doc, page, &[i], false)?, down: text[1] - bottom + own_grown, row })
            }
            None => None,
        },
        _ => None,
    };
    let lows = match change {
        Move::Up(lost) => {
            let rule = |t: &Thing| if let Thing::Path(i) = t { paths.get(*i).filter(|p| p.painted).map(|p| p.rect) } else { None };
            let moving: Vec<([f64; 4], f64)> = shifts.iter().filter_map(|(t, s)| Some((rule(t)?, *s))).collect();
            super::boxes::follow_up(&uprights, &moving, lost)
        }
        _ => lows,
    };
    let bends = Bends { cut, paths: lows, text };

    // Drawn paths first: their operator indexes are from the page as it is now.
    let moves: BTreeMap<usize, f64> = shifts.iter().filter_map(|(t, s)| if let Thing::Path(i) = t { Some((*i, *s)) } else { None }).collect();
    let mut texts: BTreeMap<usize, [f64; 2]> = BTreeMap::new();
    for (t, s) in &shifts {
        if let Thing::Paragraph(i) = t {
            texts.extend(super::rewrite::paragraph_ops(doc, page, &[*i], true)?.into_iter().map(|op| (op, [0.0, -s])));
        }
    }
    let moved: BTreeMap<usize, f64> = shifts.iter().filter_map(|(t, s)| if let Thing::Picture(i) = t { Some((*i, *s)) } else { None }).collect();
    let with_clips = move_drawings(doc, page, &paths, moves, &texts, &moved, bends)?;
    // The paragraphs by the operators read before anything moved (moving the drawings changed no
    // operator's index): looked up again, texts a moved panel no longer lies behind, or half of
    // them moved, would group otherwise and not be found.
    super::rewrite::translate_shows(doc, page, &texts, with_clips)?;
    let mut pictures: BTreeMap<u64, Vec<usize>> = BTreeMap::new();
    for (t, s) in &shifts {
        if let Thing::Picture(i) = t {
            pictures.entry(s.to_bits()).or_default().push(*i);
        }
    }
    for (shift, indexes) in pictures {
        crate::images::translate_images(doc, page, &indexes, [0.0, -f64::from_bits(shift)])?;
    }
    Ok(Some(shifts.first().map_or(0.0, |(_, s)| -s)))
}

/// The page's furniture, by index in `blocks`: one-row paragraphs at the foot or head of the page
/// that a page one or two away draws in the same place, with the same text or, both being page
/// numbers, another number ("12" and "13", or "Page 12" and "Page 13").
/// Running headers and footers sit where they do on every page; body text does not repeat.
pub(super) fn furniture(doc: &Document, page: usize, blocks: &[super::TextBlock]) -> BTreeSet<usize> {
    furniture_where(doc, page, blocks, false)
}

/// [`furniture`]; with `overflowed`, text below a paragraph that repeats on no other page does
/// not keep the paragraph from being at the foot of the page: text that overflowed the page lies
/// under the page number until it is moved on.
pub(super) fn furniture_where(doc: &Document, page: usize, blocks: &[super::TextBlock], overflowed: bool) -> BTreeSet<usize> {
    const NEAR: f64 = 2.0;
    let number = |t: &str| {
        let t = t.trim();
        !t.is_empty() && t.len() <= 6 && (t.chars().all(|c| c.is_ascii_digit()) || t.chars().all(|c| "ivxlcIVXLC".contains(c)))
    };
    // "Page 2" on this page and "Page 3" on the next: the same short words around one number,
    // which counts up with the pages. A number that does not is the page's own text: a list
    // typed over two pages has "Line 49" where the page before has "Line 2". Another number may
    // stand by it if it is the same on both ("2 / 10" and "3 / 10"): how many pages there are.
    let numbered = |theirs: &str, their_page: usize, mine: &str| {
        let words = |t: &str| t.trim().chars().map(|c| if c.is_ascii_digit() { '0' } else { c }).collect::<String>();
        let numbers = |t: &str| t.split(|c: char| !c.is_ascii_digit()).filter(|run| !run.is_empty()).map(|run| run.parse::<i64>().ok()).collect();
        let counts_up = |theirs: Option<Vec<i64>>, mine: Option<Vec<i64>>| {
            let (Some(theirs), Some(mine)) = (theirs, mine) else { return false };
            let mut steps = theirs.iter().zip(&mine).map(|(t, m)| t.saturating_sub(*m)).filter(|step| *step != 0);
            theirs.len() == mine.len() && steps.next() == Some(their_page as i64 - page as i64) && steps.next().is_none()
        };
        let squeezed = |t: &str| {
            let mut out = String::new();
            for c in words(t).chars() {
                if !(c == '0' && out.ends_with('0')) {
                    out.push(c);
                }
            }
            out
        };
        mine.trim().chars().count() <= 40 && squeezed(theirs) == squeezed(mine) && counts_up(numbers(theirs), numbers(mine))
    };
    let others: Vec<(usize, std::rc::Rc<Vec<super::TextLine>>)> = [page.checked_sub(2), page.checked_sub(1), Some(page + 1), Some(page + 2)]
        .into_iter()
        .flatten()
        .filter_map(|p| Some((p, super::neighbour_lines(doc, p).ok()?)))
        .collect();
    // One-row paragraphs that a page around draws in the same place.
    let repeats: Vec<bool> = blocks
        .iter()
        .map(|b| {
            let text = b.editor_text.trim();
            let same = |their_page: usize, l: &super::TextLine| {
                let r = l.rect;
                (r[1] - b.rect[1]).abs() < NEAR
                    && (r[3] - b.rect[3]).abs() < NEAR
                    && r[0] < b.rect[2] + NEAR
                    && b.rect[0] < r[2] + NEAR
                    && (l.text.trim() == text || (number(&l.text) && number(text)) || numbered(&l.text, their_page, text))
            };
            b.rows.len() == 1 && others.iter().any(|(p, lines)| lines.iter().any(|l| same(*p, l)) || (overflowed && drawn_in_pieces(lines, b, NEAR)))
        })
        .collect();
    // A header or footer put on the page as such is one, whether or not a page around has it.
    let put = header_footer_blocks(doc, page, blocks);
    let mut out = put.clone();
    for (i, b) in blocks.iter().enumerate() {
        if !repeats[i] {
            continue;
        }
        // At the foot or the head of the page: no other text wholly below it, or none above.
        // A footer put under the page's own number leaves that the lowest of the page's text.
        let counts = |j: usize| !put.contains(&j) && (!overflowed || repeats[j]);
        let below = blocks.iter().enumerate().any(|(j, o)| o.rect[3] <= b.rect[1] && counts(j));
        let above = blocks.iter().enumerate().any(|(j, o)| o.rect[1] >= b.rect[3] && !put.contains(&j));
        if !below || !above {
            out.insert(i);
        }
    }
    // A page number may stand in an ornament with letters of its own (a compass rose, its N under
    // the number and its S over it): what repeats right beside or over what is furniture already
    // is too. The number had another letter under it, moved away with the text above it, and the
    // letters it left, two of them now one paragraph, gave every paragraph after them another
    // place in the list: the window went on typing in the wrong one (book `1903e365`, page 33).
    let near = |a: &super::TextBlock, b: &super::TextBlock| {
        let apart = |i: usize| (a.rect[i] - b.rect[i + 2]).max(b.rect[i] - a.rect[i + 2]);
        apart(0).max(apart(1)) <= a.size.max(b.size)
    };
    while let Some(i) = (0..blocks.len()).find(|i| repeats[*i] && !out.contains(i) && out.iter().any(|j| near(&blocks[*i], &blocks[*j]))) {
        out.insert(i);
    }
    out
}

/// Whether `lines` of another page show the one-row paragraph `b` in the same place, in several pieces
/// (a name in small capitals, its first letter in another size).
fn drawn_in_pieces(lines: &[super::TextLine], b: &super::TextBlock, near: f64) -> bool {
    let r = b.rect;
    let mut pieces: Vec<&super::TextLine> = lines
        .iter()
        .filter(|l| l.rect[1] >= r[1] - near && l.rect[3] <= r[3] + near && l.rect[0] >= r[0] - near && l.rect[2] <= r[2] + near)
        .collect();
    pieces.sort_by(|a, b| a.rect[0].total_cmp(&b.rect[0]));
    let bare = |t: &mut dyn Iterator<Item = char>| t.filter(|c| !c.is_whitespace()).collect::<String>();
    let low = pieces.iter().map(|l| l.rect[1]).fold(f64::INFINITY, f64::min);
    let high = pieces.iter().map(|l| l.rect[3]).fold(f64::NEG_INFINITY, f64::max);
    pieces.len() > 1
        && (low - r[1]).abs() < near
        && (high - r[3]).abs() < near
        && bare(&mut pieces.iter().flat_map(|l| l.text.chars())) == bare(&mut b.editor_text.chars())
}

/// The paragraphs in `blocks` that a header, footer or Bates number put on `page` draws
/// ([`MarkKind`]), by index.
fn header_footer_blocks(doc: &Document, page: usize, blocks: &[super::TextBlock]) -> BTreeSet<usize> {
    let marks: Vec<bool> = match page_dict(doc, page).and_then(|p| content_streams(doc, &p.dict)) {
        Ok(streams) => streams
            .iter()
            .map(|s| {
                crate::place::stream_tag(doc, &s.entry).is_some_and(|tag| [MarkKind::HeaderFooter, MarkKind::Bates].iter().any(|k| k.tag() == tag))
            })
            .collect(),
        Err(_) => return BTreeSet::new(),
    };
    if !marks.contains(&true) {
        return BTreeSet::new();
    }
    let Ok(lines) = super::text_lines(doc, page) else { return BTreeSet::new() };
    let marked = |b: &super::TextBlock| {
        !b.lines.is_empty()
            && b.lines.iter().all(|i| lines.get(*i).is_some_and(|l| marks.get(l.stream) == Some(&true) && b.editor_text.contains(&l.text)))
    };
    blocks.iter().enumerate().filter(|(_, b)| marked(b)).map(|(i, _)| i).collect()
}

/// The paragraphs of `page` that are its furniture (a page number, a running header or footer),
/// by index in [`text_blocks`]: what an edit of the page's text leaves where it is, and what a
/// selection of text running through the page passes over.
pub fn page_furniture(doc: &Document, page: usize) -> Result<Vec<usize>, EditError> {
    let blocks = text_blocks(doc, page)?;
    Ok(furniture(doc, page, &blocks).into_iter().collect())
}

/// The left and right ends of what is drawn in the paragraph's row with it: things of `all` no
/// taller than a row and a half whose middle lies at the paragraph's height, no farther from it or
/// from one another than [`ROW_KEPT_REACH`] rows. With `beside_only`, only things wholly left or
/// right of the paragraph count (not a rule under its words), and no farther than [`ROW_REACH`]. `None` when there is nothing.
fn row_mates(all: &[(Thing, [f64; 4], bool)], shape: &Shape, beside_only: bool) -> Option<[f64; 2]> {
    let [left, bottom, right, top] = shape.rect;
    let reach = shape.row * if beside_only { ROW_REACH } else { ROW_KEPT_REACH };
    let mut rest: Vec<[f64; 4]> = all
        .iter()
        .filter(|(_, r, shown)| {
            let middle = (r[1] + r[3]) / 2.0;
            *shown && middle > bottom && middle < top && r[3] - r[1] <= shape.row * 1.5 && (!beside_only || r[2] <= left + 1.0 || r[0] >= right - 1.0)
        })
        .map(|(_, r, _)| *r)
        .collect();
    let (mut from, mut to) = (left, right);
    let mut any = false;
    while let Some(at) = rest.iter().position(|r| r[0] <= to + reach && r[2] >= from - reach) {
        let r = rest.swap_remove(at);
        (from, to) = (from.min(r[0]), to.max(r[2]));
        any = true;
    }
    any.then_some([from, to])
}

/// How far each of `things` moves (points, negative: up) when the paragraph above them, which
/// ended at `bottom`, gives up `lost` points of its height, or with `None` all `height` of it and
/// the gap under it. Bands are taken top down and keep their distances; the first gap wider than
/// `max_gap` ends it: what lies under that gap stays.
fn band_rises(things: &mut [(Thing, [f64; 4])], bottom: f64, lost: Option<f64>, height: f64, max_gap: f64) -> Vec<(Thing, f64)> {
    things.sort_by(|a, b| b.1[3].total_cmp(&a.1[3]));
    let Some(first) = things.first() else {
        return Vec::new();
    };
    let rise = lost.unwrap_or(height + (bottom - first.1[3]).max(0.0));
    let mut out = Vec::new();
    let mut above = bottom;
    let mut i = 0;
    while i < things.len() {
        let (band_top, mut band_bottom) = (things[i].1[3], things[i].1[1]);
        let mut j = i + 1;
        while j < things.len() && things[j].1[3] > band_bottom {
            band_bottom = band_bottom.min(things[j].1[1]);
            j += 1;
        }
        if above - band_top > max_gap {
            break;
        }
        out.extend(things[i..j].iter().map(|(t, _)| (*t, -rise)));
        above = band_bottom;
        i = j;
    }
    out
}

/// Of `found` (things under the paragraph), those in its column: under its width, and what
/// touches those at the same height, however far that reaches (a table's border and the rest of a
/// row the paragraph is narrower than). Things beside the column that touch nothing in it stay.
/// With `in_box` (a box around the paragraph grows), so does what stands between two rules that
/// move: a number in the middle of a high row of a table, far from the rules over and under it.
fn in_column(found: Vec<(Thing, [f64; 4])>, left: f64, right: f64, reach: f64, in_box: bool) -> Vec<(Thing, [f64; 4])> {
    // Boxes this close (points) touch: a table's rules meet edge to edge.
    const TOUCH: f64 = 1.0;
    // How wide the label of an entry in a list can be, in rows.
    const LABEL_ROWS: f64 = 6.0;
    // A small mark level with a thing that moves, less than a row from it, is that thing's
    // number or bullet: it moves with it. A lesson book's numbers stand a little apart from the
    // blank to fill in after them, and stayed behind while their items moved up.
    let row = reach / GAP_ROWS;
    let mark_beside = |a: [f64; 4], b: [f64; 4]| {
        let gap = (b[0] - a[2]).max(a[0] - b[2]);
        b[2] - b[0] <= row * 2.0 && b[3] - b[1] <= row * 1.5 && a[1] < b[3] && b[1] < a[3] && gap < row
    };
    // Nor is the label of an entry left behind when its text moves ("[RFC7540]" in the margin of a list of
    // references): narrow, right before it, and the first rows of both start at one height.
    let label_of = |a: [f64; 4], b: [f64; 4]| {
        let gap = a[0] - b[2];
        gap > -TOUCH && gap < row && b[2] - b[0] <= row * LABEL_ROWS && (a[3] - b[3]).abs() < row * 0.25
    };
    // What lies right under a thing that moves, no farther than `reach` below it, moves with it: a
    // narrow paragraph grown above a row that spans the page's width also carries what stands
    // under that row's right part.
    let touch = |a: [f64; 4], b: [f64; 4]| {
        let under = |upper: [f64; 4], lower: [f64; 4]| {
            lower[0] < upper[2] && lower[2] > upper[0] && lower[3] <= upper[1] + TOUCH && upper[1] - lower[3] <= reach
        };
        (a[0] <= b[2] + TOUCH && b[0] <= a[2] + TOUCH && a[1] <= b[3] + TOUCH && b[1] <= a[3] + TOUCH)
            || under(a, b)
            || mark_beside(a, b)
            || label_of(a, b)
    };
    let mut taken: Vec<bool> = found.iter().map(|(_, r)| r[0] < right && r[2] > left).collect();
    let mut queue: Vec<usize> = (0..found.len()).filter(|i| taken[*i]).collect();
    let flat = |(t, r): &(Thing, [f64; 4])| matches!(t, Thing::Path(_) | Thing::Low(_)) && r[3] - r[1] <= super::boxes::THIN;
    loop {
        while let Some(i) = queue.pop() {
            for j in 0..found.len() {
                if !taken[j] && touch(found[i].1, found[j].1) {
                    taken[j] = true;
                    queue.push(j);
                }
            }
        }
        if !in_box {
            break;
        }
        let rules: Vec<[f64; 4]> = found.iter().zip(&taken).filter(|(f, taken)| **taken && flat(f)).map(|(f, _)| f.1).collect();
        for (j, (_, r)) in found.iter().enumerate().filter(|(j, _)| !taken[*j]) {
            let middle = (r[0] + r[2]) / 2.0;
            let over_it = |rule: &&[f64; 4]| rule[0] <= middle && middle <= rule[2];
            let mut level = rules.iter().filter(over_it);
            if level.clone().any(|rule| rule[1] >= r[3] - TOUCH) && level.any(|rule| rule[3] <= r[1] + TOUCH) {
                queue.push(j);
            }
        }
        if queue.is_empty() {
            break;
        }
        queue.iter().for_each(|j| taken[*j] = true);
    }
    found.into_iter().zip(taken).filter_map(|(t, keep)| keep.then_some(t)).collect()
}

/// How far down each of `things` moves (points, positive) when what lies above them, ending at
/// `bottom`, grows `grown` points lower. Bands are taken top down; a gap wider than `max_gap`
/// shrinks to it before the band below it moves. Things that don't move are left out.
fn band_shifts(things: &mut [(Thing, [f64; 4])], bottom: f64, grown: f64, max_gap: f64) -> Vec<(Thing, f64)> {
    things.sort_by(|a, b| b.1[3].total_cmp(&a.1[3]));
    let mut out = Vec::new();
    let (mut above, mut shift) = (bottom, grown);
    let mut i = 0;
    while i < things.len() && shift > MIN_GROWTH {
        // One band: everything whose height overlaps the band's so far.
        let (band_top, mut band_bottom) = (things[i].1[3], things[i].1[1]);
        let mut j = i + 1;
        while j < things.len() && things[j].1[3] > band_bottom {
            band_bottom = band_bottom.min(things[j].1[1]);
            j += 1;
        }
        let gap = above - band_top;
        if gap > max_gap {
            shift = (shift - (gap - max_gap)).max(0.0);
        }
        if shift > MIN_GROWTH {
            out.extend(things[i..j].iter().map(|(t, _)| (*t, shift)));
        }
        above = band_bottom;
        i = j;
    }
    out
}

/// A drawn path: the operators that build it, and its box in user space.
#[derive(Clone)]
pub(super) struct PagePath {
    pub(super) ops: Vec<usize>,
    pub(super) rect: [f64; 4],
    /// Whether it is painted (stroked or filled), not only a clip.
    pub(super) painted: bool,
    /// The operator that paints it or ends it.
    pub(super) paint: usize,
    /// Whether it is also a clipping path.
    pub(super) clips: bool,
    /// Whether it is an underline or strikethrough line of a text ([`super::decor`]): it goes where
    /// the text goes, and is never moved or copied by itself.
    pub(super) rule: bool,
}

/// The boxes of what `page` draws besides text, in user space: its pictures and grouped artwork,
/// and the shapes its own content paints. Text flowing around one ends its rows early beside it
/// (see `row_limits`). A page whose content can't be read whole gives what could be read.
pub(crate) fn drawn_boxes(doc: &Document, page: usize) -> Vec<[f64; 4]> {
    let mut boxes: Vec<[f64; 4]> = crate::page_images(doc, page).unwrap_or_default().into_iter().filter_map(|i| i.visible_rect).collect();
    boxes.extend(page_paths(doc, page).unwrap_or_default().into_iter().filter(|p| p.painted && !p.rule).map(|p| p.rect));
    boxes
}

/// The paths a page's own content draws or clips with (not those inside forms), each with the
/// operators that build it, as indexes among the page's streams parsed joined.
pub(super) fn page_paths(doc: &Document, page: usize) -> Result<Vec<PagePath>, EditError> {
    super::held::page_value(doc, page, &PATHS, || read_paths(doc, page))
}

thread_local! {
    static PATHS: super::held::Store<Vec<PagePath>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn read_paths(doc: &Document, page: usize) -> Result<Vec<PagePath>, EditError> {
    let p = page_dict(doc, page)?;
    let streams = content_streams(doc, &p.dict)?;
    if streams.iter().any(|s| s.read != Read::Whole) {
        return Err(EditError::Invalid("the page's content could not be completely read, so the text below the edit can't be moved".into()));
    }
    let ops = super::held::ops(&joined(&streams));
    let mut out = Vec::new();
    let mut ctm = Matrix::IDENTITY;
    let mut saved = Vec::new();
    let mut building: Vec<usize> = Vec::new();
    let mut clips = false;
    let mut rect = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    let add = |rect: &mut [f64; 4], (x, y): (f64, f64)| {
        *rect = [rect[0].min(x), rect[1].min(y), rect[2].max(x), rect[3].max(y)];
    };
    for (index, op) in ops.iter().enumerate() {
        match op.op.as_slice() {
            b"q" => saved.push(ctm),
            b"Q" => ctm = saved.pop().unwrap_or(ctm),
            b"cm" => {
                if let Some(m) = Matrix::from_operands(&op.operands) {
                    ctm = m.then(&ctm);
                }
            }
            b"m" | b"l" | b"c" | b"v" | b"y" | b"re" | b"h" => {
                let nums: Vec<f64> = op.operands.iter().filter_map(Object::as_f64).collect();
                if op.is("re") && nums.len() == 4 {
                    let [x, y, w, h] = [nums[0], nums[1], nums[2], nums[3]];
                    for (px, py) in [(x, y), (x + w, y), (x + w, y + h), (x, y + h)] {
                        add(&mut rect, ctm.apply(px, py));
                    }
                } else {
                    for [x, y] in nums.as_chunks::<2>().0 {
                        add(&mut rect, ctm.apply(*x, *y));
                    }
                }
                building.push(index);
            }
            b"W" | b"W*" => clips = true,
            b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"n" => {
                if !building.is_empty() && rect.iter().all(|v| v.is_finite()) && out.len() < MAX_PATHS {
                    out.push(PagePath { ops: std::mem::take(&mut building), rect, painted: !op.is("n"), paint: index, clips, rule: false });
                }
                building.clear();
                clips = false;
                rect = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
            }
            _ => {}
        }
    }
    if super::decor::strokes_lines(&ops) {
        let rules: BTreeSet<usize> = super::text_lines(doc, page).unwrap_or_default().iter().flat_map(|l| l.rules.iter().copied()).collect();
        out.iter_mut().for_each(|p| p.rule = rules.contains(&p.paint));
    }
    Ok(out)
}

/// The transformation in force at each of `ops` (a page's, from its start).
pub(super) fn transformations(ops: &[Op]) -> Vec<Matrix> {
    let mut ctms = Vec::with_capacity(ops.len());
    let (mut ctm, mut saved) = (Matrix::IDENTITY, Vec::new());
    for op in ops {
        ctms.push(ctm);
        match op.op.as_slice() {
            b"q" => saved.push(ctm),
            b"Q" => ctm = saved.pop().unwrap_or(ctm),
            b"cm" => {
                if let Some(m) = Matrix::from_operands(&op.operands) {
                    ctm = m.then(&ctm);
                }
            }
            _ => {}
        }
    }
    ctms
}

/// Moves the drawings `moves` of `page` (index into `paths` → points down), ahead of the text
/// `texts` (its operators, with how far each goes) and the `pictures` (index → points down) that
/// move with them, `bends` the boxes around the edited paragraph, and makes the page's clips follow
/// what they show ([`super::clips`]). No operator's index changes. Gives whether the text is to take the clips of its own along
/// ([`super::rewrite::translate_shows`]), which they then were not moved for.
pub(super) fn move_drawings(
    doc: &mut Document,
    page: usize,
    paths: &[PagePath],
    mut moves: BTreeMap<usize, f64>,
    texts: &BTreeMap<usize, [f64; 2]>,
    pictures: &BTreeMap<usize, f64>,
    mut bends: Bends,
) -> Result<bool, EditError> {
    let clips = super::clips::follow(doc, page, paths, &mut moves, texts, pictures, &mut bends)?;
    translate_paths(doc, page, paths, &moves, clips.as_ref().unwrap_or(&BTreeMap::new()), &bends)?;
    Ok(clips.is_none())
}

/// Moves paths `moves` (index into `paths` → points down) by rewriting their coordinates, in the
/// space each was drawn in, so a stroke's width and a clip stay as they were. `boxes` are
/// rectangles to draw anew: a `re` operator, and its box in user space. `bends` are the paths of
/// which only the lower part moves.
fn translate_paths(
    doc: &mut Document,
    page: usize,
    paths: &[PagePath],
    moves: &BTreeMap<usize, f64>,
    boxes: &BTreeMap<usize, [f64; 4]>,
    bends: &Bends,
) -> Result<(), EditError> {
    if moves.is_empty() && boxes.is_empty() && bends.paths.is_empty() {
        return Ok(());
    }
    let p = page_dict(doc, page)?;
    let streams = content_streams(doc, &p.dict)?;
    let pieces = joined(&streams);
    let ops = super::held::ops(&pieces);
    // The current transformation at each operator, to turn a move down the page into its own space.
    let ctms = transformations(&ops);
    let mut patches: HashMap<usize, Vec<Op>> = HashMap::new();
    for (path, down) in moves {
        let path = paths.get(*path).ok_or_else(|| EditError::Invalid("a drawn line below the edit no longer exists".into()))?;
        for index in &path.ops {
            let op = ops.get(*index).ok_or_else(|| EditError::Invalid("a drawn line below the edit no longer exists".into()))?;
            let inverse = ctms[*index].invert().ok_or_else(|| EditError::Invalid("a drawn line below the edit has no area".into()))?;
            // Only the vertical part of the inverse matters: the move is straight down.
            let [_, _, c, d, _, _] = inverse.0;
            let (dx, dy) = (c * -down, d * -down);
            let name = std::str::from_utf8(&op.op).map_err(|_| EditError::Invalid("a drawn line has an unreadable operator".into()))?;
            let mut nums: Vec<f64> = Vec::new();
            for o in &op.operands {
                nums.push(o.as_f64().ok_or_else(|| EditError::Invalid("a drawn line has an unreadable coordinate".into()))?);
            }
            let moved: Vec<f64> = if op.is("re") {
                nums.iter()
                    .enumerate()
                    .map(|(k, v)| match k {
                        0 => v + dx,
                        1 => v + dy,
                        _ => *v,
                    })
                    .collect()
            } else {
                nums.iter().enumerate().map(|(k, v)| if k % 2 == 0 { v + dx } else { v + dy }).collect()
            };
            if !moved.iter().all(|v| v.is_finite()) {
                return Err(EditError::Invalid("the move of a drawn line is too large".into()));
            }
            patches.insert(*index, vec![Op::new(name, moved.into_iter().map(Object::Real).collect())]);
        }
    }
    for (path, down) in &bends.paths {
        for index in paths.get(*path).map_or(&[][..], |p| &p.ops) {
            let found = ops.get(*index).zip(ctms.get(*index));
            let bent = found.and_then(|(op, ctm)| Some((std::str::from_utf8(&op.op).ok()?, super::boxes::bent_operands(op, ctm, bends.cut, *down)?)));
            let (name, operands) = bent.ok_or_else(|| EditError::Invalid("a box around the edit has no area".into()))?;
            patches.insert(*index, vec![Op::new(name, operands)]);
        }
    }
    for (index, rect) in boxes {
        let operands = ctms.get(*index).and_then(|ctm| super::clips::box_operands(*rect, ctm));
        let operands = operands.ok_or_else(|| EditError::Invalid("a clip below the edit has no area".into()))?;
        patches.insert(*index, vec![Op::new("re", operands)]);
    }
    let data = splice(&pieces, &ops, |i| patches.remove(&i).map_or((Vec::new(), true), |v| (v, false)));
    let contents = rewritten_contents(doc, &streams, data)?;
    doc.update_dict(p.obj, |d| d.set(b"Contents".to_vec(), contents))?;
    Ok(())
}

/// The page-dictionary key under which the rows emptied on a page are kept (see [`EmptiedRows`]).
const EMPTIED_KEY: &[u8] = b"PdfCraftEmptied";

/// The places of paragraphs that lost all their text while something else was still drawn in
/// their row (a list item's sentence, deleted before its number and the line of its blank). They
/// are kept in the page's dictionary, with a mark of the page's content as it was then, so that
/// the row closes once the last thing in it is deleted too: by emptying another paragraph of the
/// row or deleting a drawing ([`delete_drawing`]). Any other change to the page's content between
/// two deletions forgets them: nothing tells where those places are afterwards.
struct EmptiedRows(Vec<Shape>);

impl EmptiedRows {
    fn mark(doc: &Document, page: usize) -> Result<i64, EditError> {
        use std::hash::{Hash, Hasher};
        let streams = content_streams(doc, &page_dict(doc, page)?.dict)?;
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        joined(&streams).data().hash(&mut hasher);
        Ok(hasher.finish() as i64)
    }

    /// The places kept on `page`, if its content is still as it was when they were written.
    /// Call before the deletion; [`settle`](Self::settle) after it.
    fn load(doc: &Document, page: usize) -> Result<Self, EditError> {
        let kept = match page_dict(doc, page)?.dict.get(EMPTIED_KEY) {
            Some(Object::Array(a)) => a.clone(),
            _ => return Ok(Self(Vec::new())),
        };
        let numbers: Vec<f64> = kept.iter().skip(1).filter_map(Object::as_f64).collect();
        if kept.first() != Some(&Object::Int(Self::mark(doc, page)?)) || numbers.len() + 1 != kept.len() || !numbers.iter().all(|v| v.is_finite()) {
            return Ok(Self(Vec::new()));
        }
        Ok(Self(
            numbers
                .as_chunks::<5>()
                .0
                .iter()
                .map(|[a, b, c, d, row]| Shape { rect: [*a, *b, *c, *d], row: row.max(1.0), baseline: None, text: None })
                .collect(),
        ))
    }

    /// After a deletion on `page` (`new`: the place of a paragraph it emptied): every row that has
    /// nothing drawn in it any more closes, what lies under it moving up into its place; the
    /// others are written back for the next deletion.
    fn settle(mut self, doc: &mut Document, page: usize, new: Option<Shape>) -> Result<(), EditError> {
        self.0.extend(new);
        // Places at one height are one row: a sentence and its number.
        self.0.sort_by(|a, b| b.rect[3].total_cmp(&a.rect[3]));
        let mut rows: Vec<Shape> = Vec::new();
        for s in self.0 {
            match rows.last_mut() {
                Some(r) if (s.rect[1] + s.rect[3]) / 2.0 > r.rect[1] => {
                    r.rect = [r.rect[0].min(s.rect[0]), r.rect[1].min(s.rect[1]), r.rect[2].max(s.rect[2]), r.rect[3].max(s.rect[3])];
                    r.row = r.row.max(s.row);
                    r.baseline = r.baseline.zip(s.baseline).map(|(a, b)| a.min(b));
                }
                _ => rows.push(s),
            }
        }
        let mut kept: Vec<Shape> = Vec::new();
        let mut risen = 0.0;
        for mut row in rows {
            // Rows above this one that closed took it up with them.
            row.rect[1] += risen;
            row.rect[3] += risen;
            row.baseline = row.baseline.map(|b| b + risen);
            let blocks = text_blocks(doc, page)?;
            match move_below(doc, page, &blocks, None, &row, Move::Closed)? {
                Some(rise) => risen += rise,
                None => kept.push(row),
            }
        }
        let obj = page_dict(doc, page)?.obj;
        if kept.is_empty() {
            if page_dict(doc, page)?.dict.get(EMPTIED_KEY).is_some() {
                doc.update_dict(obj, |d| {
                    d.remove(EMPTIED_KEY);
                })?;
            }
            return Ok(());
        }
        let mut out = vec![Object::Int(Self::mark(doc, page)?)];
        out.extend(kept.iter().flat_map(|s| s.rect.into_iter().chain([s.row])).map(Object::Real));
        doc.update_dict(obj, |d| d.set(EMPTIED_KEY.to_vec(), Object::Array(out)))?;
        Ok(())
    }
}

/// A shape `page`'s own content paints: a line, a box, a curve.
#[derive(Clone, Debug, PartialEq)]
pub struct PageDrawing {
    /// Its box in user space. A straight line's box has no height or no width.
    pub rect: [f64; 4],
}

/// The painted paths of `page`'s own content (not those of added items and marks, nor of forms),
/// each as its index in [`page_paths`].
fn own_drawings(doc: &Document, page: usize, paths: &[PagePath]) -> Result<Vec<usize>, EditError> {
    let streams = content_streams(doc, &page_dict(doc, page)?.dict)?;
    let pieces = joined(&streams);
    let ops = super::held::ops(&pieces);
    let own = |op: &usize| ops.get(*op).and_then(|o| streams.get(pieces.pieces_of(o).0)).is_some_and(|s| crate::place::is_own(doc, &s.entry));
    Ok(paths.iter().enumerate().filter(|(_, p)| p.painted && p.ops.iter().all(own) && own(&p.paint)).map(|(i, _)| i).collect())
}

/// The shapes `page` draws besides text and pictures, in drawing order: what [`delete_drawing`]
/// can delete.
pub fn page_drawings(doc: &Document, page: usize) -> Result<Vec<PageDrawing>, EditError> {
    let paths = page_paths(doc, page)?;
    Ok(own_drawings(doc, page, &paths)?.into_iter().map(|i| PageDrawing { rect: paths[i].rect }).collect())
}

/// The boxes of everything the page's content paints as a path, pasted and added content included.
#[cfg(test)]
pub(crate) fn painted_paths(doc: &Document, page: usize) -> Vec<[f64; 4]> {
    page_paths(doc, page).unwrap().into_iter().filter(|p| p.painted).map(|p| p.rect).collect()
}

/// Takes the painted paths `which` (indexes into `paths`, the page's paths as it is now) off
/// `page` in one pass. A path that also clips stops being painted and goes on clipping.
pub(super) fn delete_paths(doc: &mut Document, page: usize, paths: &[PagePath], which: &[usize]) -> Result<(), EditError> {
    if which.is_empty() {
        return Ok(());
    }
    let mut paints: HashMap<usize, bool> = HashMap::new();
    let mut builds: BTreeSet<usize> = BTreeSet::new();
    for i in which {
        let path = paths.get(*i).ok_or_else(|| EditError::Invalid("a drawn shape of the next page no longer exists".into()))?;
        paints.insert(path.paint, path.clips);
        if !path.clips {
            builds.extend(path.ops.iter().copied());
        }
    }
    let p = page_dict(doc, page)?;
    let streams = content_streams(doc, &p.dict)?;
    let pieces = joined(&streams);
    let ops = super::held::ops(&pieces);
    let data = splice(&pieces, &ops, |i| match paints.get(&i) {
        Some(true) => (vec![Op::new("n", Vec::new())], false),
        Some(false) => (Vec::new(), false),
        None => (Vec::new(), !builds.contains(&i)),
    });
    let contents = rewritten_contents(doc, &streams, data)?;
    doc.update_dict(p.obj, |d| d.set(b"Contents".to_vec(), contents))?;
    Ok(())
}

/// Deletes drawing `index` (from [`page_drawings`]) of `page`. A shape that also clips what is
/// drawn after it stops being painted and goes on clipping. If it was the last thing in a row
/// whose text was deleted before, what lies under the row moves up into its place.
pub fn delete_drawing(doc: &mut Document, page: usize, index: usize) -> Result<(), EditError> {
    let mut work = doc.clone();
    let emptied = EmptiedRows::load(&work, page)?;
    let paths = page_paths(&work, page)?;
    let path = own_drawings(&work, page, &paths)?
        .get(index)
        .map(|i| &paths[*i])
        .ok_or_else(|| EditError::Invalid(format!("page {} has no drawing {}", page + 1, index + 1)))?;
    let p = page_dict(&work, page)?;
    let streams = content_streams(&work, &p.dict)?;
    let pieces = joined(&streams);
    let ops = super::held::ops(&pieces);
    let data = splice(&pieces, &ops, |i| {
        if i == path.paint {
            (if path.clips { vec![Op::new("n", Vec::new())] } else { Vec::new() }, false)
        } else {
            (Vec::new(), path.clips || !path.ops.contains(&i))
        }
    });
    let contents = rewritten_contents(&mut work, &streams, data)?;
    work.update_dict(p.obj, |d| d.set(b"Contents".to_vec(), contents))?;
    emptied.settle(&mut work, page, None)?;
    *doc = work;
    Ok(())
}
