//! A paragraph's settings (Dokuman): its alignment, where its first row and its other rows start,
//! the edge they wrap at and how far apart they are. A PDF has none, so they are read off where the
//! paragraph's rows stand ([`guess`]). That changes with the rows: a justified paragraph cut to one
//! short row reads as set to the left, and its leading is gone. So a page whose paragraphs are
//! numbered ([`super::ids`]) says each one's settings too, as they read when it got its number:
//! `/Set [alignment first rest right step]` in one of its `/PCPara` markers. From then on they are
//! data ([`TextBlock::settings`]): an edit of the text leaves them as they are, and only what
//! [`BlockStyle`](super::BlockStyle) asks for changes them ([`after_edit`]).

use pdfcraft_content::Op;
use pdfcraft_cos::Object;

use super::regions::{main_line, row_visible_left, source_leading, tab_hang};
use super::rewrite::{listing_width, neighbour_edges, right_aligned_between, to_mirrored_margin};
use super::{BlockStyle, Document, EditError, TextBlock, TextLine, is_centred, justified_edge, page_blocks, side_margins, text_lines};
use crate::added::Align;

/// How a paragraph is laid out (user space).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParagraphSettings {
    pub align: Align,
    /// Where its first row starts, and the rows a wrap begins: one place without an indent. For
    /// centred text and text set to the right, both are the left edge of the space it is set in.
    pub first: f64,
    pub rest: f64,
    /// The edge its rows wrap at.
    pub right: f64,
    /// How far apart its rows are.
    pub step: f64,
}

/// The key of a marker's settings.
const KEY: &[u8] = b"Set";

/// The alignments, by their number in the file.
const ALIGNS: [Align; 4] = [Align::Left, Align::Center, Align::Right, Align::Justify];

/// The settings marker `op` says, when it says any that make sense.
pub(crate) fn read(op: &Op) -> Option<ParagraphSettings> {
    let values = op.operands.get(1)?.as_dict()?.get(KEY)?.as_array()?;
    let [align, rest @ ..] = values.as_slice() else { return None };
    let align = *ALIGNS.get(usize::try_from(align.as_int()?).ok()?)?;
    let numbers: Vec<f64> = rest.iter().filter_map(Object::as_f64).filter(|v| v.is_finite() && v.abs() <= 1e6).collect();
    let [first, rest, right, step] = *numbers.as_slice() else { return None };
    (right > first.min(rest) && step > 0.0).then_some(ParagraphSettings { align, first, rest, right, step })
}

/// Settings farther than this from where the paragraph stands were written before it was moved.
const MOVED: f64 = 0.5;

/// `known` where paragraph `block` stands now: moved across with it, when something moved it since
/// (it is dragged, or an object it was copied with is). `None` for text no settings are kept of.
pub(crate) fn in_place(known: ParagraphSettings, block: &TextBlock, lines: &[TextLine]) -> Option<ParagraphSettings> {
    if block.invisible || block.rotation.abs() >= 0.01 || crate::bidi::rtl_base(&block.editor_text) {
        return None;
    }
    let row = block.rows.first()?;
    let Some([_, left, right]) = row_place(row, lines) else { return Some(known) };
    let by = match known.align {
        Align::Center => (left + right) / 2.0 - (known.first + known.right) / 2.0,
        Align::Right => right - known.right,
        // Spaces typed before the first letter move that letter, not the row.
        _ => {
            let start = row_visible_left(row, lines)?;
            let box_left = row.iter().filter_map(|i| lines.get(*i)).map(|l| l.rect[0]).fold(f64::INFINITY, f64::min);
            if (box_left - known.first).abs() <= MOVED { 0.0 } else { start - known.first }
        }
    };
    if by.abs() <= MOVED {
        return Some(known);
    }
    Some(ParagraphSettings { first: known.first + by, rest: known.rest + by, right: known.right + by, ..known })
}

/// The settings of paragraph `block` of `page` (0-based) as a rewrite of its text takes them to be: those the
/// page says, or as they are guessed.
/// `None` for turned and right-to-left text and for the invisible text over a scan.
pub fn paragraph_settings(doc: &Document, page: usize, block: usize) -> Result<Option<ParagraphSettings>, EditError> {
    let lines = text_lines(doc, page)?;
    let blocks = page_blocks(doc, page, &lines);
    Ok(blocks.get(block).and_then(|b| b.settings).or_else(|| guess(doc, page, &lines, &blocks, block)))
}

/// The settings of paragraph `at` of `blocks` read off where its rows stand.
/// What it carries is not looked at.
pub(crate) fn guess(doc: &Document, page: usize, lines: &[TextLine], blocks: &[TextBlock], at: usize) -> Option<ParagraphSettings> {
    let bare = TextBlock { settings: None, ..blocks.get(at)?.clone() };
    let this = Some(&bare).filter(|b| !b.invisible && b.rotation.abs() < 0.01 && !b.rows.is_empty())?;
    if crate::bidi::rtl_base(&this.editor_text) || this.editor_text.trim().is_empty() {
        return None;
    }
    let first_line = this.lines.first().and_then(|i| lines.get(*i))?;
    let found = pdfcraft_model::page(doc, page)?;
    let crop = found.crop(doc);
    let step = usual_step(this, lines).unwrap_or_else(|| source_leading(this, lines, first_line));
    let [left, _, own_right, _] = this.rect;
    let one_row = this.rows.len() == 1;
    let room = super::room::row_room(doc, page, lines, blocks, at).unwrap_or(f64::INFINITY);
    let margin = (crop[2] - side_margins(doc, &found)[1]).min(room);
    if let Some([from, to]) = right_aligned_between(doc, page, this, lines) {
        return Some(ParagraphSettings { align: Align::Right, first: from, rest: from, right: to, step });
    }
    if is_centred(this, lines, (crop[0] + crop[2]) / 2.0, this.size) {
        // Around its middle; a lone row's is as wide as the room it has to the margin.
        let half = (if one_row { margin.max(own_right) } else { own_right } - left) / 2.0;
        let middle = (left + own_right) / 2.0;
        return Some(ParagraphSettings { align: Align::Center, first: middle - half, rest: middle - half, right: middle + half, step });
    }
    let start = |row: Option<&Vec<usize>>| row.and_then(|row| row_visible_left(row, lines)).unwrap_or(left);
    let first = start(this.rows.first());
    let wrapped = this.wrapped_rows().iter().rposition(|w| *w).and_then(|row| this.rows.get(row));
    let beside = neighbour_edges(blocks, at).map(|edges| to_mirrored_margin(edges, crop)).filter(|[_, edge]| *edge <= room + 1.0);
    let rest = match (wrapped, beside) {
        (Some(row), _) => tab_hang(this, lines).map_or_else(|| start(Some(row)), |hang| left + hang),
        (None, Some([edge, _])) if one_row => edge.min(first),
        _ => start(this.rows.last()),
    };
    if let Some(edge) = justified_edge(this, lines) {
        return Some(ParagraphSettings { align: Align::Justify, first, rest, right: edge, step });
    }
    let right = if let Some(width) = listing_width(blocks, at) {
        left + width
    } else if let Some([_, edge]) = super::column(doc, &found, this.rect, this.rows.len()) {
        edge.min(room).max(own_right)
    } else if let Some([_, edge]) = beside {
        edge.max(own_right)
    } else if one_row {
        margin.max(own_right)
    } else {
        own_right
    };
    Some(ParagraphSettings { align: Align::Left, first, rest, right, step })
}

/// The baseline, left and right end of the letters of each row of `block` (user space, upright text).
pub(crate) fn row_places(block: &TextBlock, lines: &[TextLine]) -> Vec<[f64; 3]> {
    block.rows.iter().filter_map(|row| row_place(row, lines)).collect()
}

fn row_place(row: &[usize], lines: &[TextLine]) -> Option<[f64; 3]> {
    let ink = || row.iter().filter_map(|i| lines.get(*i)).flat_map(|l| &l.ink);
    let left = ink().map(|r| r[0]).reduce(f64::min)?;
    let right = ink().map(|r| r[2]).reduce(f64::max)?;
    Some([main_line(row, lines)?.baseline()[1], left, right])
}

/// [`row_places`] of paragraph `block` of `page` (0-based).
pub fn paragraph_rows(doc: &Document, page: usize, block: usize) -> Result<Vec<[f64; 3]>, EditError> {
    let lines = text_lines(doc, page)?;
    Ok(page_blocks(doc, page, &lines).get(block).map(|b| row_places(b, &lines)).unwrap_or_default())
}

/// `settings` as a marker says them: three decimals are far finer than a page is drawn.
pub(crate) fn write(settings: &ParagraphSettings) -> (Vec<u8>, Object) {
    let align = ALIGNS.iter().position(|a| *a == settings.align).unwrap_or(0);
    let mut values = vec![Object::Int(align as i64)];
    values.extend([settings.first, settings.rest, settings.right, settings.step].map(|v| Object::Real((v * 1000.0).round() / 1000.0)));
    (KEY.to_vec(), Object::Array(values))
}

/// Whether both are the same settings but for what [`write`] rounds off.
pub(crate) fn same(a: Option<ParagraphSettings>, b: Option<ParagraphSettings>) -> bool {
    let near = |a: ParagraphSettings, b: ParagraphSettings| {
        let apart = [a.first - b.first, a.rest - b.rest, a.right - b.right, a.step - b.step];
        a.align == b.align && apart.iter().all(|d| d.abs() <= 0.001)
    };
    a.zip(b).map_or(a.is_none() && b.is_none(), |(a, b)| near(a, b))
}

/// A paragraph an edit has just rewritten: what it was, and what was asked for.
pub(crate) struct Edited<'a> {
    /// Whether its new text has line ends that part it into paragraphs.
    pub parted: bool,
    /// Its number.
    pub id: u64,
    /// Its settings before the edit, and its text's size.
    pub settings: Option<ParagraphSettings>,
    pub size: f64,
    pub style: &'a BlockStyle,
    /// The runs of its page that had no number before the edit.
    pub unnumbered: std::collections::HashSet<super::ids::Run>,
}

/// The settings paragraph `at` of `blocks` has after `edited`: those it had, but for what the edit
/// asked for. `nth` counts the paragraphs the edited one is now: line ends typed in it made the
/// others, and they take its settings over. What was asked for is read off the rows the edit
/// wrote, where they show it.
pub(crate) fn after_edit(
    doc: &Document,
    page: usize,
    lines: &[TextLine],
    blocks: &[TextBlock],
    at: usize,
    edited: &Edited<'_>,
    nth: usize,
) -> Option<ParagraphSettings> {
    let style = edited.style;
    let this = blocks.get(at)?;
    let now = guess(doc, page, lines, blocks, at)?;
    // Joined onto another, flowing anew or turned, it is set as its rows are now.
    let Some(known) = edited.settings.filter(|_| style.joined_body.is_none() && style.unflow.is_none() && style.rotation.is_none()) else {
        return Some(now);
    };
    let mut set = known;
    let from_left = |align: Align| matches!(align, Align::Left | Align::Justify);
    if let Some(body) = style.next_body.filter(|_| nth > 0) {
        // Typed after a heading, a paragraph is set as the body text is.
        let left = known.first.min(known.rest);
        set =
            ParagraphSettings { align: body.align.unwrap_or(Align::Left), first: left + body.indent, rest: left, right: known.right, step: now.step };
    }
    if let Some(align) = style.align {
        if !from_left(align) {
            // Set across its whole width, it has no indent.
            set.first = set.first.min(set.rest);
            set.rest = set.first;
        } else if !from_left(set.align) {
            // From the middle or the right back to the left: its edges are the column's now.
            (set.first, set.rest, set.right) = (now.first, now.rest, now.right);
        }
        set.align = align;
    }
    let several = this.rows.len() > 1;
    if let Some(indent) = style.indent.filter(|i| *i != 0.0) {
        let by = now.first - set.first;
        if from_left(set.align) {
            (set.first, set.rest) = if several { (now.first, now.rest) } else { (set.first + by, set.rest + by) };
        } else {
            set.first = (set.first + indent).min(set.right - 1.0);
            set.rest = set.first;
        }
    }
    if style.list_item && several && from_left(set.align) && now.rest > now.first + 1.0 {
        // A list item's rows hang under the text after its marker.
        (set.first, set.rest) = (now.first, now.rest);
    }
    if let Some(width) = style.width.filter(|w| w.is_finite() && *w >= 1.0) {
        match set.align {
            Align::Center => {
                let middle = (set.first + set.right) / 2.0;
                (set.first, set.right) = (middle - width / 2.0, middle + width / 2.0);
            }
            Align::Right => set.first = set.right - width,
            _ => {
                set.first = now.first;
                set.right = set.first + width;
            }
        }
        set.rest = set.first;
    }
    let resized = style.size.is_some() || style.ranges.iter().any(|r| r.size.is_some());
    if style.line_spacing.is_some() || resized {
        set.step = match (wrap_step(this, lines), style.line_spacing) {
            (Some(step), _) => step,
            (None, Some(spacing)) => spacing.clamp(0.5, 5.0) * this.size,
            (None, None) if edited.size > 0.1 => known.step * this.size / edited.size,
            _ => now.step,
        };
    }
    in_place(set, this, lines)
}

/// How far apart the rows of `block` mostly are: the middle one of its steps, those to rows a wrap
/// began where it has some (a row with a letter of another font in it may stand a little off, and
/// lines of their own farther apart). `None` for one row.
fn usual_step(block: &TextBlock, lines: &[TextLine]) -> Option<f64> {
    let baselines: Vec<Option<f64>> = block.rows.iter().map(|r| Some(main_line(r, lines)?.origin.baseline)).collect();
    let steps = |only_wraps: bool| {
        let wrapped = block.wrapped_rows();
        let pairs = baselines.windows(2).zip(wrapped.into_iter().skip(1)).filter(|(_, wrap)| *wrap || !only_wraps);
        let mut steps: Vec<f64> =
            pairs.filter_map(|(pair, _)| Some((pair.first().copied()?? - pair.get(1).copied()??).abs())).filter(|s| *s > 0.0).collect();
        steps.sort_by(f64::total_cmp);
        steps.get(steps.len().saturating_sub(1) / 2).copied()
    };
    steps(true).or_else(|| steps(false))
}

/// How far the last row of `block` a wrap began is under the one before it.
fn wrap_step(block: &TextBlock, lines: &[TextLine]) -> Option<f64> {
    let row = block.wrapped_rows().iter().rposition(|w| *w)?;
    let baseline = |row: usize| block.rows.get(row).and_then(|r| row_place(r, lines)).map(|p| p[0]);
    Some(baseline(row.checked_sub(1)?)? - baseline(row)?).filter(|step| *step > 0.0)
}
