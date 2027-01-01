//! Text makes room for a picture (Dokuman's Reflow): the rows of text a picture covers, and
//! everything under them in their column, move down to below the picture, so no text is hidden
//! under it. Rows only move: none is rewrapped, so each keeps its glyphs, kerning and width.
//!
//! A picture over part of a paragraph splits it: its rows above the picture stay, the rest go on
//! below it. What lies further down keeps its distances, except that a large gap (the empty space
//! above a footer) gives up its extra room first, as when a paragraph grows (`text/push.rs`).
//! Page numbers and running headers and footers never move, nor text the page's own content
//! doesn't draw (added items, marks), nor invisible text (an OCR layer). The page is refused,
//! and nothing changes, when the text would leave the page or run into text that stays, when the
//! picture covers a page number or a running header or footer, when a box or a table's rule
//! runs through the rows that would part, and when text is still under a picture afterwards.
//!
//! To give the room back, the page's own content is put back as it was ([`PageLayout`],
//! [`restore_layout`]) and the room is made again around where the pictures are now
//! ([`wrap_around_added`]): the text returns exactly to where it was.
//!
//! Text can also flow around a picture (Dokuman's Wrap Text Around, [`flow_around`]): each
//! paragraph a picture reaches into is rewrapped, its rows beside the picture taking only the room
//! left there (`text_regions/flow.rs`), and what lies below it in its column moves down as far as
//! it grew (`text/push.rs`). The same refusals hold, and a paragraph the engine can't rewrite
//! refuses the page.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use pdfcraft_cos::{Document, Object};

use super::push::{GAP_ROWS, MIN_GROWTH, furniture, page_paths};
use super::{EditError, content_streams, joined, page_blocks, page_dict, text_lines, translate_shows};

/// The space left between a picture and the text moved below it, as a share of that text's row.
const GAP_SHARE: f64 = 0.5;
/// ... but at least this many points.
const MIN_GAP: f64 = 2.0;
/// Text reaching this far (points) into a picture's box counts as under it.
const NEAR: f64 = 0.5;
/// A drawing or picture covering more than this share of the page is its background: it neither
/// moves nor keeps the text from moving.
const BACKGROUND_SHARE: f64 = 0.5;

/// The page's own content (its content streams other than added items and marks) at one moment,
/// to put back with [`restore_layout`]. It holds the streams as stored, so it is cheap to keep.
#[derive(Clone)]
pub struct PageLayout {
    page: usize,
    /// Each of the page's own `/Contents` entries and the stream it held.
    own: Arc<Vec<(Object, Object)>>,
}

impl PageLayout {
    /// The page (0-based) it was taken from.
    pub fn page(&self) -> usize {
        self.page
    }
}

impl std::fmt::Debug for PageLayout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PageLayout {{ page: {}, streams: {} }}", self.page, self.own.len())
    }
}

impl PartialEq for PageLayout {
    fn eq(&self, other: &Self) -> bool {
        self.page == other.page && (Arc::ptr_eq(&self.own, &other.own) || self.own == other.own)
    }
}

/// The page's `/Contents` entries, in order.
fn contents_list(doc: &Document, page: usize) -> Result<(pdfcraft_model::Page, Vec<Object>), EditError> {
    let p = page_dict(doc, page)?;
    let list = match p.dict.get(b"Contents") {
        None => Vec::new(),
        Some(c) => match &*doc.resolve(c) {
            Object::Array(a) => a.clone(),
            _ => vec![c.clone()],
        },
    };
    Ok((p, list))
}

/// Whether a `/Contents` entry is one of the page's own streams: not an added item, a mark or a
/// wrapper PdfCraft placed (all tagged `/PCMark`).
fn own(doc: &Document, entry: &Object) -> bool {
    crate::place::is_own(doc, entry)
}

/// The page's own content as it is now, to put back later with [`restore_layout`].
pub fn page_layout(doc: &Document, page: usize) -> Result<PageLayout, EditError> {
    let (_, list) = contents_list(doc, page)?;
    let own = list.into_iter().filter(|e| own(doc, e)).map(|e| (e.clone(), (*doc.resolve(&e)).clone())).collect();
    Ok(PageLayout { page, own: Arc::new(own) })
}

/// Puts the page's own content back as it was in `base`; added items and marks stay as they are
/// now (a picture moved since stays where it was moved to). Refused when the page has another
/// number of own streams than then.
pub fn restore_layout(doc: &mut Document, page: usize, base: &PageLayout) -> Result<(), EditError> {
    if base.page != page {
        return Err(EditError::Invalid("the text's earlier layout belongs to another page".into()));
    }
    let (p, list) = contents_list(doc, page)?;
    let places: Vec<usize> = (0..list.len()).filter(|i| own(doc, &list[*i])).collect();
    if places.len() != base.own.len() {
        return Err(EditError::Invalid("the page's content changed, so its text can't be put back where it was".into()));
    }
    let mut new = list.clone();
    for (at, (entry, stream)) in places.into_iter().zip(base.own.iter()) {
        // The stream object that held it is reused while it still holds it; edits write new ones.
        let intact = entry.as_ref().is_none() || *doc.resolve(entry) == *stream;
        new[at] = if intact { entry.clone() } else { Object::Ref(doc.add(stream.clone())) };
    }
    if new != list {
        doc.update_dict(p.obj, |d| d.set(b"Contents".to_vec(), Object::Array(new)))?;
    }
    Ok(())
}

/// [`restore_layout`] of `base` (when given), then [`make_room`] around the added pictures `added`
/// (their indexes among the page's added items) where they are now. With none, the text is
/// simply put back. Without `base`, room is made on the page as it is (after a paragraph next to
/// a picture was typed into).
///
/// `leave`: text may be pushed past the page's foot (a page that says its margins allows that
/// anyway); the caller moves it on to the next page afterwards ([`make_room`]).
///
/// The text flows around the added pictures `beside` instead ([`flow_around`]), after it made
/// room below those of `added`.
pub fn wrap_around_added(
    doc: &mut Document,
    page: usize,
    base: Option<&PageLayout>,
    added: &[usize],
    beside: &[usize],
    leave: bool,
) -> Result<(), EditError> {
    if let Some(base) = base {
        restore_layout(doc, page, base)?;
    }
    if added.is_empty() && beside.is_empty() {
        return Ok(());
    }
    let below = added_picture_rects(doc, page, added)?;
    let mut work = doc.clone();
    make_room_leaving(&mut work, page, &below, leave)?;
    flow_around(&mut work, page, beside, &below, base.is_none(), leave)?;
    *doc = work;
    Ok(())
}

/// The text of `page` goes back to where it would be without the added pictures `added` (indexes
/// among the page's added items), which it flows around or makes room below now: for a page whose
/// text was typed into since, where no earlier layout can be put back (`text/unflow.rs`). Do this
/// before such a picture moves, then make room around it again with [`wrap_around_added`].
pub fn straighten_text(doc: &mut Document, page: usize, added: &[usize]) -> Result<(), EditError> {
    let pictures = added_picture_rects(doc, page, added)?;
    super::unflow::straighten(doc, page, &pictures, 0.0)
}

/// The boxes (user space) the added pictures `added` (indexes among the page's added items) are
/// drawn in.
pub(crate) fn added_picture_rects(doc: &Document, page: usize, added: &[usize]) -> Result<Vec<[f64; 4]>, EditError> {
    if added.is_empty() {
        return Ok(Vec::new());
    }
    let items: Vec<crate::Added> = crate::added_on(doc, page);
    let p = page_dict(doc, page)?;
    let streams = content_streams(doc, &p.dict)?;
    let images = crate::page_images(doc, page)?;
    let mut rects = Vec::new();
    for index in added {
        let item = items.get(*index).ok_or_else(|| EditError::Invalid(format!("page {} has no added item {}", page + 1, index + 1)))?;
        if !matches!(item.content, crate::Content::Image(_)) {
            return Err(EditError::Invalid("only a picture can have the text make room for it".into()));
        }
        let rect = images
            .iter()
            .filter(|i| streams.get(i.stream).and_then(|s| s.entry.as_ref()) == Some(item.obj))
            .filter_map(|i| i.visible_rect.or(Some(i.rect)))
            .reduce(union)
            .ok_or_else(|| EditError::Invalid("the picture is not drawn on its page".into()))?;
        rects.push(rect);
    }
    Ok(rects)
}

/// One row of a paragraph the page's own content draws.
struct Row {
    /// The paragraph (index among the page's blocks) it belongs to.
    block: usize,
    /// Indexes into the page's [`text_lines`].
    lines: Vec<usize>,
    rect: [f64; 4],
    /// It never moves: a page number, a running header or footer, or text that can't be moved
    /// (a clipping path, a font whose writing mode is unknown).
    fixed: bool,
}

/// What moves: a row (index into the rows), a picture (index into [`crate::page_images`]) or a
/// drawn path (index into `page_paths`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Item {
    Row(usize),
    Picture(usize),
    Path(usize),
}

/// Moves the text of `page` out from under each of `around` (boxes in user space): see the
/// module's notes. One change: on a refusal `doc` is as it was.
pub fn make_room(doc: &mut Document, page: usize, around: &[[f64; 4]]) -> Result<(), EditError> {
    make_room_leaving(doc, page, around, false)
}

/// [`make_room`]; with `leave`, text may be pushed past the page's foot (a page that says its
/// margins allows that anyway): it goes on to the next page afterwards (`push_to_next_page`).
fn make_room_leaving(doc: &mut Document, page: usize, around: &[[f64; 4]], leave: bool) -> Result<(), EditError> {
    let mut pictures: Vec<[f64; 4]> =
        around.iter().map(|r| normalized(*r)).filter(|r| r.iter().all(|v| v.is_finite()) && r[2] > r[0] && r[3] > r[1]).collect();
    if pictures.is_empty() {
        return Ok(());
    }
    // From the top down: text moved below one picture may then be under the next.
    pictures.sort_by(|a, b| b[3].total_cmp(&a[3]));
    let mut work = doc.clone();
    for picture in &pictures {
        room_for(&mut work, page, *picture, &pictures, leave)?;
    }
    let (_, rows) = page_rows(&work, page)?;
    if rows.iter().any(|r| pictures.iter().any(|p| overlaps(r.rect, *p, NEAR))) {
        return Err(EditError::Invalid("some text could not be moved out from under the picture".into()));
    }
    *doc = work;
    Ok(())
}

/// The page's text lines and the rows of its paragraphs, visible text drawn by its own content
/// only.
fn page_rows(doc: &Document, page: usize) -> Result<(Vec<super::TextLine>, Vec<Row>), EditError> {
    let p = page_dict(doc, page)?;
    let streams = content_streams(doc, &p.dict)?;
    let lines = text_lines(doc, page)?;
    let blocks = page_blocks(doc, page, &lines);
    let fixed = furniture(doc, page, &blocks);
    let marked = |stream: usize| streams.get(stream).is_none_or(|s| !own(doc, &s.entry));
    let mut rows = Vec::new();
    for (index, block) in blocks.iter().enumerate() {
        if block.invisible {
            continue;
        }
        for row in &block.rows {
            let members: Vec<usize> = row.iter().copied().filter(|i| lines.get(*i).is_some_and(|l| !marked(l.stream))).collect();
            let Some(rect) = members.iter().map(|i| lines[*i].rect).reduce(union) else { continue };
            let stuck = members.iter().any(|i| lines[*i].clips || lines[*i].unreadable_mode.is_some());
            rows.push(Row { block: index, lines: members, rect, fixed: stuck || fixed.contains(&index) });
        }
    }
    Ok((lines, rows))
}

/// Moves the rows under `picture`, and what lies below them in their column, down below it.
/// `pictures`: all the pictures the text makes room for (none of them moves).
fn room_for(doc: &mut Document, page: usize, picture: [f64; 4], pictures: &[[f64; 4]], leave: bool) -> Result<(), EditError> {
    let (lines, rows) = page_rows(doc, page)?;
    let hit: Vec<&Row> = rows.iter().filter(|r| overlaps(r.rect, picture, NEAR)).collect();
    let Some(first) = hit.iter().max_by(|a, b| a.rect[3].total_cmp(&b.rect[3])) else {
        return Ok(());
    };
    if hit.iter().any(|r| r.fixed) {
        return Err(EditError::Invalid(
            "the picture covers a page number, a running header or footer, or text that can't be moved, which stays where it is".into(),
        ));
    }
    let top = first.rect[3];
    let row = (first.rect[3] - first.rect[1]).max(1.0);
    let gap = (row * GAP_SHARE).max(MIN_GAP);
    // The rows move down to below the picture's bottom edge, a little apart from it.
    let floor = picture[1] - gap;
    // The column: the picture's width and the rows it covers.
    let left = hit.iter().map(|r| r.rect[0]).fold(picture[0], f64::min);
    let right = hit.iter().map(|r| r.rect[2]).fold(picture[2], f64::max);
    let in_column = |r: [f64; 4]| r[0] < right && r[2] > left;
    // Anything reaching above this line stays; what reaches no higher moves.
    let split = top + 0.01;
    let p = page_dict(doc, page)?;
    let crop = p.crop(doc);
    let page_area = (crop[2] - crop[0]) * (crop[3] - crop[1]);
    let background = |r: [f64; 4]| (r[2] - r[0]) * (r[3] - r[1]) > page_area * BACKGROUND_SHARE;
    let inside_picture =
        |r: [f64; 4]| pictures.iter().any(|p| r[0] >= p[0] - NEAR && r[1] >= p[1] - NEAR && r[2] <= p[2] + NEAR && r[3] <= p[3] + NEAR);
    let crosses = |r: [f64; 4]| in_column(r) && r[3] > split && r[1] < top - 0.01;

    let mut items: Vec<(Item, [f64; 4])> = Vec::new();
    // A paragraph with a row in the column moves whole: its short last row, which may lie to one
    // side of the column, goes with the rest (or it would be left under the next paragraph).
    let mut column_blocks = std::collections::BTreeSet::new();
    for r in rows.iter().filter(|r| !r.fixed && in_column(r.rect)) {
        column_blocks.insert(r.block);
    }
    for (i, r) in rows.iter().enumerate() {
        if !r.fixed && (in_column(r.rect) || column_blocks.contains(&r.block)) && r.rect[3] <= split {
            items.push((Item::Row(i), r.rect));
        }
    }
    // Pictures and drawings the page's own content draws: those in the column below the split
    // move with the text; one reaching across it (a box around the text, a table's rule) is
    // refused, as the text would leave it.
    let streams = content_streams(doc, &p.dict)?;
    let own_piece = |piece: usize| streams.get(piece).is_some_and(|s| own(doc, &s.entry));
    for (i, image) in crate::page_images(doc, page)?.into_iter().enumerate() {
        let Some(r) = image.visible_rect else { continue };
        if !own_piece(image.stream) || background(r) || inside_picture(r) || !in_column(r) {
            continue;
        }
        if r[3] <= split {
            items.push((Item::Picture(i), r));
        } else if crosses(r) {
            return Err(EditError::Invalid("a picture beside the text reaches across where the text would part, so the text can't make room".into()));
        }
    }
    let pieces = joined(&streams);
    let ops = super::held::ops(&pieces);
    let paths = page_paths(doc, page)?;
    for (i, path) in paths.iter().enumerate() {
        let r = path.rect;
        let in_own = path.ops.iter().all(|o| ops.get(*o).is_some_and(|op| own_piece(pieces.pieces_of(op).0)));
        if path.rule || !in_own || background(r) || inside_picture(r) || !in_column(r) {
            continue;
        }
        if r[3] <= split {
            items.push((Item::Path(i), r));
        } else if path.painted && crosses(r) {
            return Err(EditError::Invalid("a box or a table's rule runs through the text the picture covers, so the text can't make room".into()));
        }
    }

    // Across the picture, the moved rows keep the covered row's distance to the row above it.
    let lead = rows.iter().filter(|r| in_column(r.rect) && r.rect[1] >= top - 0.01).map(|r| r.rect[1] - top).fold(f64::INFINITY, f64::min);
    let lead = if lead.is_finite() { lead.clamp(0.0, row * GAP_ROWS) } else { row * GAP_SHARE };
    let shifts = shifts_below(&mut items, top, floor, row * GAP_ROWS, lead, picture);
    if shifts.is_empty() {
        return Ok(());
    }

    // Nothing may leave the page, or come closer than a row to text that stays (a page number)
    // unless it was that close already.
    let moved: BTreeMap<Item, f64> = shifts.iter().copied().collect();
    let staying: Vec<[f64; 4]> = rows.iter().enumerate().filter(|(i, _)| !moved.contains_key(&Item::Row(*i))).map(|(_, r)| r.rect).collect();
    let no_room = || EditError::Invalid("there is no room on this page to move the text out from under the picture".into());
    let clear = |r: [f64; 4]| [r[0], r[1] - row, r[2], r[3] + row];
    for (item, rect) in &items {
        let Some(shift) = moved.get(item) else { continue };
        let now = [rect[0], rect[1] - shift, rect[2], rect[3] - shift];
        if now[1] < crop[1] - 0.01 && !leave && super::page_margins(doc, page).is_none() {
            return Err(no_room());
        }
        if matches!(item, Item::Row(_)) && staying.iter().any(|s| !overlaps(clear(*rect), *s, NEAR) && overlaps(clear(now), *s, NEAR)) {
            return Err(no_room());
        }
    }

    // The rows' operators, each by its row's shift; one operator in two rows moving apart can't be.
    let mut text_moves: BTreeMap<usize, [f64; 2]> = BTreeMap::new();
    let mut path_moves: BTreeMap<usize, f64> = BTreeMap::new();
    let mut picture_moves: BTreeMap<u64, Vec<usize>> = BTreeMap::new();
    for (item, shift) in &shifts {
        match item {
            Item::Row(i) => {
                for op in rows[*i].lines.iter().flat_map(|l| lines[*l].ops.iter().chain(&lines[*l].rules)) {
                    if text_moves.insert(*op, [0.0, -shift]).is_some_and(|old| (old[1] + shift).abs() > 1e-9) {
                        return Err(EditError::Invalid("text drawn across two rows can't be moved apart".into()));
                    }
                }
            }
            Item::Path(i) => {
                path_moves.insert(*i, *shift);
            }
            Item::Picture(i) => picture_moves.entry(shift.to_bits()).or_default().push(*i),
        }
    }
    let moved = picture_moves.iter().flat_map(|(shift, indexes)| indexes.iter().map(|i| (*i, f64::from_bits(*shift)))).collect();
    let paths = page_paths(doc, page)?;
    let with_clips = super::push::move_drawings(doc, page, &paths, path_moves, &text_moves, &moved, super::boxes::Bends::default())?;
    // Moving the drawings changed no operator's index, and moving text changes no picture's.
    translate_shows(doc, page, &text_moves, with_clips)?;
    for (shift, indexes) in picture_moves {
        crate::images::translate_images(doc, page, &indexes, [0.0, -f64::from_bits(shift)])?;
    }
    Ok(())
}

/// How far down each of `items` moves (points, positive) when the first of them, whose top is at
/// `top`, moves down to `floor`. Bands (everything whose heights overlap) are laid out from the
/// top down: each moves only as far as it must to keep its distance to the band above, a
/// distance of at most `max_gap` (a wider gap gives up its extra room first), and across the
/// picture at most `lead` (the covered row's own distance to the row above it). A band with
/// something under `picture` always goes below `floor`. Items that don't move are left out.
fn shifts_below(items: &mut [(Item, [f64; 4])], top: f64, floor: f64, max_gap: f64, lead: f64, picture: [f64; 4]) -> Vec<(Item, f64)> {
    items.sort_by(|a, b| b.1[3].total_cmp(&a.1[3]));
    let mut out = Vec::new();
    // The band above as it was and as it is now: its bottom edge.
    let (mut was, mut now) = (top, top);
    let mut first = true;
    let mut i = 0;
    while i < items.len() {
        let (band_top, mut band_bottom) = (items[i].1[3], items[i].1[1]);
        let mut j = i + 1;
        while j < items.len() && items[j].1[3] > band_bottom {
            band_bottom = band_bottom.min(items[j].1[1]);
            j += 1;
        }
        let mut new_top = band_top;
        if first {
            new_top = floor;
        } else {
            let gap = was - band_top;
            let kept = if was > picture[1] && band_top <= picture[1] { gap.min(lead) } else { gap.min(max_gap) };
            new_top = new_top.min(now - kept);
        }
        // What lies under the picture goes below it.
        let under = items[i..j].iter().any(|(_, r)| r[0] < picture[2] && r[2] > picture[0]);
        if under && new_top > floor {
            new_top = floor;
        }
        let shift = band_top - new_top;
        if shift > MIN_GROWTH {
            out.extend(items[i..j].iter().map(|(t, _)| (*t, shift)));
        } else if !first && band_top <= floor {
            // Nothing further down needs to move.
            break;
        }
        first = false;
        was = band_bottom;
        now = band_bottom - shift.max(0.0);
        i = j;
    }
    out
}

/// At most this many paragraphs are rewrapped around pictures on one page.
const MAX_FLOWS: usize = 1_000;

/// The text of `page` flows around the added pictures `added` (indexes among the page's added
/// items): from the top down, each paragraph one of them reaches into (or comes within half a
/// margin of) is rewrapped around them all, and what lies below it in its column moves down as
/// far as it grew. `below`: the boxes of pictures the text made room below (see [`make_room`]),
/// which no text may be under afterwards either. `again`: the page is not as it was before any
/// picture made room on it (a paragraph near a picture was typed into), so a paragraph a rewrap
/// shortened earlier that a picture no longer stands beside (the typing pushed it down, past the
/// picture's bottom edge) is rewrapped too, and takes its column's whole width again. `leave`: as for
/// [`make_room`]. One change:
/// on a refusal `doc` is as it was.
pub fn flow_around(doc: &mut Document, page: usize, added: &[usize], below: &[[f64; 4]], again: bool, leave: bool) -> Result<(), EditError> {
    let pictures = added_picture_rects(doc, page, added)?;
    if pictures.is_empty() {
        return Ok(());
    }
    let mut work = doc.clone();
    let crop = page_dict(&work, page)?.crop(&work);
    let (lines_before, rows_before) = page_rows(&work, page)?;
    // The widths of the columns whose paragraphs were rewrapped.
    let mut columns: Vec<[f64; 2]> = Vec::new();
    let hit: Vec<&Row> = rows_before.iter().filter(|r| pictures.iter().any(|p| overlaps(r.rect, *p, NEAR))).collect();
    if hit.iter().any(|r| r.fixed) {
        return Err(EditError::Invalid(
            "the picture covers a page number, a running header or footer, or text that can't be moved, which stays where it is".into(),
        ));
    }
    refuse_drawings_under(&work, page, &pictures, &hit)?;
    if again {
        super::unflow::widen(&mut work, page, &pictures)?;
    }
    let mut seen = HashMap::new();
    for _ in 0..MAX_FLOWS {
        let p = page_dict(&work, page)?;
        let streams = content_streams(&work, &p.dict)?;
        let lines = text_lines(&work, page)?;
        let blocks = page_blocks(&work, page, &lines);
        let own_line = |i: &usize| lines.get(*i).is_some_and(|l| streams.get(l.stream).is_some_and(|s| own(&work, &s.entry)));
        let reaches = |b: &super::TextBlock| {
            let near = super::regions::flow_margin(b.size) * 0.5;
            b.rows
                .iter()
                .filter_map(|row| row.iter().filter_map(|i| lines.get(*i)).map(|l| l.rect).reduce(union))
                .any(|r| pictures.iter().any(|p| overlaps(r, [p[0] - near, p[1] - near, p[2] + near, p[3] + near], NEAR.min(near))))
        };
        let key = |b: &super::TextBlock| -> String { b.text.chars().filter(|c| !c.is_whitespace()).collect() };
        let next = blocks
            .iter()
            .enumerate()
            .filter(|(_, b)| !b.invisible && !b.lines.is_empty() && b.lines.iter().all(own_line))
            .filter(|(_, b)| reaches(b))
            .max_by(|a, b| a.1.rect[3].total_cmp(&b.1.rect[3]));
        let Some((index, block)) = next else {
            let mut flowed = doc.clone();
            finish_flow(&mut flowed, work, page, crop, &rows_before, &pictures, below, leave)?;
            let (lines, mut rows) = page_rows(&flowed, page)?;
            // (A page number text went on under is no longer known as one.)
            let fixed = |r: &Row| rows_before.iter().any(|f| f.fixed && r.rect.iter().zip(&f.rect).all(|(a, b)| (a - b).abs() < 0.5));
            for r in &mut rows {
                r.fixed |= fixed(r);
            }
            words_stay(&moving_lines(&lines_before, &rows_before), &moving_lines(&lines, &rows), &columns)?;
            *doc = flowed;
            return Ok(());
        };
        if furniture(&work, page, &blocks).contains(&index) {
            return Err(EditError::Invalid("the picture covers a page number or a running header or footer, which stays where it is".into()));
        }
        // A paragraph rewrapped once doesn't reach under a picture any more: one that still does
        // can't flow around it. (Several may have the same words: each has its turn.)
        let same = blocks.iter().filter(|b| key(b) == key(block)).count();
        let turns = seen.entry(key(block)).or_insert(0usize);
        *turns += 1;
        if *turns > same {
            return Err(EditError::Invalid("some text could not flow around the picture".into()));
        }
        refuse_blanks_in(&work, page, &lines, block)?;
        columns.push([block.rect[0], block.rect[2]]);
        let style = super::BlockStyle { flow_around: added.to_vec(), push_below: true, ..Default::default() };
        super::rewrite_block(&mut work, page, index, None, &style)?;
    }
    Err(EditError::Invalid("too much text on this page flows around the picture".into()))
}

/// A box or a table's rule (a drawn path of the page's own) running under a picture, through the
/// text it covers (`hit`), is refused: its text would leave it.
fn refuse_drawings_under(doc: &Document, page: usize, pictures: &[[f64; 4]], hit: &[&Row]) -> Result<(), EditError> {
    let Some(text) = hit.iter().map(|r| r.rect).reduce(union) else { return Ok(()) };
    let p = page_dict(doc, page)?;
    let crop = p.crop(doc);
    let page_area = (crop[2] - crop[0]) * (crop[3] - crop[1]);
    let streams = content_streams(doc, &p.dict)?;
    let pieces = joined(&streams);
    let ops = super::held::ops(&pieces);
    let own_piece = |piece: usize| streams.get(piece).is_some_and(|s| own(doc, &s.entry));
    for path in page_paths(doc, page)? {
        let r = path.rect;
        let background = (r[2] - r[0]) * (r[3] - r[1]) > page_area * BACKGROUND_SHARE;
        let inside = pictures.iter().any(|p| r[0] >= p[0] - NEAR && r[1] >= p[1] - NEAR && r[2] <= p[2] + NEAR && r[3] <= p[3] + NEAR);
        let in_own = path.ops.iter().all(|o| ops.get(*o).is_some_and(|op| own_piece(pieces.pieces_of(op).0)));
        let touches = |a: [f64; 4], b: [f64; 4]| a[0] <= b[2] && b[0] <= a[2] && a[1] <= b[3] && b[1] <= a[3];
        if path.painted && !path.rule && in_own && !background && !inside && pictures.iter().any(|p| touches(r, *p)) && touches(r, text) {
            return Err(EditError::Invalid(
                "a box or a table's rule runs through the text the picture covers, so the text can't flow around it".into(),
            ));
        }
    }
    Ok(())
}

/// A blank to fill in (a drawn line on a row's baseline, between two pieces of the row or at its
/// end) stays where it is while the row's words go to other places, so a paragraph with one can't
/// flow: "Its capital ____ Madrid" would lose its blank, and the pieces the blanks cut the rows
/// into, each read as a paragraph, would come apart.
fn refuse_blanks_in(doc: &Document, page: usize, lines: &[super::TextLine], block: &super::TextBlock) -> Result<(), EditError> {
    /// A blank is at least this long and at most this thick, in ems.
    const LONG: f64 = 1.0;
    const THICK: f64 = 0.25;
    let paths = page_paths(doc, page)?;
    for row in &block.rows {
        let words = || row.iter().filter_map(|i| lines.get(*i)).flat_map(|l| l.ink.iter().copied());
        let (Some(rect), Some(base)) = (words().reduce(union), row.first().and_then(|i| lines.get(*i))) else { continue };
        let em = base.size.max(1.0);
        let baseline = base.frame_origin().1;
        let blank = |r: [f64; 4]| {
            r[2] - r[0] >= em * LONG
                && r[3] - r[1] <= em * THICK
                && (r[1] + r[3] - 2.0 * baseline).abs() * 0.5 <= em * 0.4
                // Beside the row's words, close to them, and under none.
                && (r[0] - rect[2] < em * 1.5 && r[2] > rect[2] || rect[0] - r[2] < em * 1.5 && r[0] < rect[0] || r[0] > rect[0] && r[2] < rect[2])
                && !words().any(|w| w[0].max(r[0]) + em * 0.25 < w[2].min(r[2]))
        };
        if base.upright() && paths.iter().any(|p| p.painted && !p.rule && blank(p.rect)) {
            return Err(EditError::Invalid("the text beside the picture has blanks to fill in, so it can't flow around it".into()));
        }
    }
    Ok(())
}

/// The lines of the rows that may move: all but page numbers and running headers and footers.
fn moving_lines<'a>(lines: &'a [super::TextLine], rows: &[Row]) -> Vec<&'a super::TextLine> {
    rows.iter().filter(|r| !r.fixed).flat_map(|r| &r.lines).filter_map(|i| lines.get(*i)).collect()
}

/// The check that rewrapping paragraphs around a picture only moved words: the page shows the
/// letters it showed, and in each of `columns` (their left and right edges) they read in the same
/// order from the top down, each in the font, weight and size it had. (A hyphen counts for
/// nothing: a word a row's end split is whole again in the middle of a row.)
fn words_stay(before: &[&super::TextLine], after: &[&super::TextLine], columns: &[[f64; 2]]) -> Result<(), EditError> {
    let counts = |c: &char| !c.is_whitespace() && !matches!(c, '-' | '\u{ad}' | '\u{2010}' | '\u{2011}');
    let letters = |lines: &[&super::TextLine]| {
        let mut all: Vec<char> = lines.iter().flat_map(|l| l.text.chars()).filter(counts).collect();
        all.sort_unstable();
        all
    };
    if letters(before) != letters(after) {
        return Err(EditError::Invalid("some words would be lost, so the text can't flow around the picture".into()));
    }
    // Columns that share a part of their width are read as one.
    let mut spans: Vec<[f64; 2]> = Vec::new();
    let mut sorted = columns.to_vec();
    sorted.sort_by(|a, b| a[0].total_cmp(&b[0]));
    for c in sorted {
        match spans.last_mut() {
            Some(last) if c[0] < last[1] => last[1] = last[1].max(c[1]),
            _ => spans.push(c),
        }
    }
    for span in spans {
        let (was, is) = (read_down(before, span), read_down(after, span));
        // Text read from right to left isn't in the order of its places.
        if was.iter().any(|l| l.text.chars().any(crate::bidi::is_rtl)) {
            continue;
        }
        let spell = |lines: &[&super::TextLine]| -> Vec<(char, usize)> {
            lines.iter().enumerate().flat_map(|(i, l)| l.text.chars().filter(counts).map(move |c| (c, i))).collect()
        };
        let (old, new) = (spell(&was), spell(&is));
        if !old.iter().map(|(c, _)| c).eq(new.iter().map(|(c, _)| c)) {
            return Err(EditError::Invalid("the words would come out of their order, so the text can't flow around the picture".into()));
        }
        let changed = |a: &super::TextLine, b: &super::TextLine| {
            (!a.base_font.is_empty()
                && !b.base_font.is_empty()
                && !super::same_font(a, b.font.as_bytes(), &b.base_font, b.face.as_deref(), &b.letters))
                || a.bold != b.bold
                || a.italic != b.italic
                || (a.size - b.size).abs() > a.size.abs() * 0.02
        };
        if old.iter().zip(&new).any(|((_, a), (_, b))| changed(was[*a], is[*b])) {
            return Err(EditError::Invalid("some words would change their font, so the text can't flow around the picture".into()));
        }
    }
    Ok(())
}

/// The lines whose middle lies between `span`'s edges, row by row from the top, each row from the left.
fn read_down<'a>(lines: &[&'a super::TextLine], span: [f64; 2]) -> Vec<&'a super::TextLine> {
    let mut inside: Vec<&super::TextLine> = lines
        .iter()
        .copied()
        .filter(|l| !l.text.trim().is_empty())
        .filter(|l| {
            let middle = (l.rect[0] + l.rect[2]) * 0.5;
            middle >= span[0] - 0.5 && middle <= span[1] + 0.5
        })
        .collect();
    inside.sort_by(|a, b| (b.rect[1] + b.rect[3]).total_cmp(&(a.rect[1] + a.rect[3])));
    let mut out: Vec<&super::TextLine> = Vec::with_capacity(inside.len());
    let mut rest = inside.as_slice();
    while let Some(first) = rest.first() {
        // A row: what stands level with its first line (a raised number is of the row too).
        let level = rest.iter().take_while(|l| (l.rect[1] + l.rect[3]) * 0.5 > first.rect[1] + (first.rect[3] - first.rect[1]) * 0.25).count().max(1);
        let (row, below) = rest.split_at(level);
        let mut row = row.to_vec();
        row.sort_by(|a, b| a.rect[0].total_cmp(&b.rect[0]));
        out.extend(row);
        rest = below;
    }
    out
}

/// The checks after the text flowed around `pictures` in `work`: none of it is under one of them
/// or `below`, none left the page, and none came onto a page number or a running header or footer
/// (`before`: the page's rows before). Then `work` is the page.
#[allow(clippy::too_many_arguments)]
fn finish_flow(
    doc: &mut Document,
    work: Document,
    page: usize,
    crop: [f64; 4],
    before: &[Row],
    pictures: &[[f64; 4]],
    below: &[[f64; 4]],
    leave: bool,
) -> Result<(), EditError> {
    let (_, after) = page_rows(&work, page)?;
    if after.iter().any(|r| pictures.iter().chain(below).any(|p| overlaps(r.rect, *p, NEAR))) {
        return Err(EditError::Invalid("some text could not flow around the picture".into()));
    }
    let no_room = || EditError::Invalid("there is no room on this page for the text to flow around the picture".into());
    // On a page that says its margins what goes past them moves on to the next page afterwards
    // (`push_to_next_page`), so it may leave the page here.
    let off = |rows: &[Row]| rows.iter().filter(|r| r.rect[1] < crop[1] - 0.5).count();
    if !leave && super::page_margins(&work, page).is_none() && off(&after) > off(before) {
        return Err(no_room());
    }
    // Text that came down over the page number (or a running footer), or went on under it. With
    // text under it the number is no longer known as one (`furniture`), so this asks where it was.
    let stays = |r: &Row, f: &Row| r.rect.iter().zip(&f.rect).all(|(a, b)| (a - b).abs() < 0.5);
    let reached = |rows: &[Row], f: &Row| rows.iter().any(|r| !stays(r, f) && !r.fixed && r.rect[1] < f.rect[3] - NEAR);
    let middle = (crop[1] + crop[3]) * 0.5;
    if !leave
        && super::page_margins(&work, page).is_none()
        && before.iter().any(|f| f.fixed && f.rect[3] < middle && !reached(before, f) && reached(&after, f))
    {
        return Err(no_room());
    }
    // A row of text within half a row of a page number or a running header or footer.
    let crowded = |rows: &[Row]| -> Vec<[f64; 4]> {
        rows.iter()
            .filter(|f| f.fixed)
            .filter(|f| {
                let half = (f.rect[3] - f.rect[1]).max(1.0) * 0.5;
                let clear = [f.rect[0] - half, f.rect[1] - half, f.rect[2] + half, f.rect[3] + half];
                rows.iter().any(|r| !r.fixed && overlaps(r.rect, clear, NEAR))
            })
            .map(|f| f.rect)
            .collect()
    };
    let was = crowded(before);
    if crowded(&after).iter().any(|f| !was.iter().any(|w| w.iter().zip(f).all(|(a, b)| (a - b).abs() < 0.5))) {
        return Err(no_room());
    }
    *doc = work;
    Ok(())
}

fn normalized(r: [f64; 4]) -> [f64; 4] {
    [r[0].min(r[2]), r[1].min(r[3]), r[0].max(r[2]), r[1].max(r[3])]
}

fn union(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

/// Whether `a` and `b` share more than `by` points each way.
fn overlaps(a: [f64; 4], b: [f64; 4], by: f64) -> bool {
    a[0].max(b[0]) + by < a[2].min(b[2]) && a[1].max(b[1]) + by < a[3].min(b[3])
}
