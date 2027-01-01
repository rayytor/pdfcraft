//! Content comes back from the next page (Dokuman): when a page ends higher than it may (text was
//! deleted and what lay under it moved up), the first things of the next page move over into the
//! room, and the rest of that page moves up by as much, as a word processor's pages do.
//!
//! Things are taken in bands from the top of the next page down (a band is everything whose
//! heights overlap: a list item with its number and box, a picture with the labels on it, a table
//! with its rules). Whole bands move, as many as fit. When the band after them is one paragraph
//! alone, its first rows move too, as many as fit, and the paragraph goes on at the top of the
//! next page; neither part is left with a single row. The rows keep their places within each
//! part, to the letter.
//! Paragraphs, pictures and the shapes the page's own content paints move. Page numbers, running
//! headers and what is drawn beside them stay, and so does a background as large as the page.
//!
//! The room ends where the text of the pages around ends: the lowest thing on this page and the
//! two pages before and after it (of the same size), but never on this page's footer. So a page
//! that is as full as its neighbours takes nothing, and only room that a deletion made is filled.
//! A band lands under the page's last thing, as far from it as it was from the band after it. Pages whose text starts at another
//! distance from the left edge (a book's left and right pages) are lined up by their widest
//! paragraphs.
//!
//! What overflows a page moves to the next the same way ([`push_onward`]). On pages whose paragraphs
//! are numbered ([`super::ids`]) everything that moves keeps its number and settings, and the two
//! parts of a paragraph split between pages share one, so they are one paragraph again when they
//! meet. The page notes how low its text went and how far what moved on stood under the rest
//! ([`super::margins`]), and takes it back to there. A page of another size gets the text in
//! its own frame. A move is checked before it is kept ([`safely`]): one that would lose text or draw
//! it over other text is not made, and [`Onward::Stays`] says why.

use std::collections::{BTreeMap, BTreeSet};

use pdfcraft_cos::Document;

use super::margins::{CameFrom, Opened, came_from, keep_came_from, keep_opened_with, opened_with};
use super::push::{PagePath, furniture_where, move_drawings, page_paths};
use super::{BlockKey, EditError, TextBlock, content_streams, joined, page_dict, text_blocks, text_lines};
use crate::images::{ImageChange, change_image, translate_images};
use crate::objects::{ObjectKind, ObjectTarget, copy_objects_with_paths, paste_objects};

/// A band lands no nearer than this to the thing above it, and no farther (points).
const GAP: [f64; 2] = [4.0, 24.0];
/// [`GAP`] for `page`: on one that says its margins (a document written in Dokuman) each line
/// typed may be a paragraph, with no more space between two than between rows, and it stays so.
fn gap_range(doc: &Document, page: usize) -> [f64; 2] {
    if super::page_margins(doc, page).is_some() { [0.0, GAP[1]] } else { GAP }
}

/// The gap when the next page has one band only.
const DEFAULT_GAP: f64 = 12.0;
/// The room ends this far above the page's footer at the least (points).
const FOOT_GAP: f64 = 2.0;
/// What is drawn no farther than this under the footer's text belongs to the footer (points).
const FOOT_ZONE: f64 = 6.0;
/// How many pages before and after tell how low text goes.
const AROUND: usize = 2;
/// Columns of text begin at least this much of the page's width apart.
const COLUMN: f64 = 0.2;
/// A paragraph split over two pages has at least this many rows on each.
const MIN_ROWS: usize = 2;
/// A page that ends this much of its height above the pages around it ends short: the last page
/// of a chapter.
const SHORT: f64 = 0.2;
/// Text that goes to a page of another size stays this far from its sides at the least (points).
const SIDE: f64 = 12.0;
/// Pages whose boxes differ by more than this (points) are not of one layout.
const SAME_SIZE: f64 = 1.0;
/// Left and right pages are lined up when their text starts no farther apart than this.
const MAX_MIRROR: f64 = 72.0;
/// A thing this much of the page's width and height is a background.
const BACKGROUND: f64 = 0.9;
/// A drawn box this much of the page's width and height lies behind the page's text area or frames it
/// (a white sheet under the text, as browsers print one): the text flows within it, and it stays.
pub(super) const BACKDROP: f64 = 0.6;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Thing {
    Paragraph(usize),
    Picture(usize),
    Path(usize),
}

/// What a page draws between its header and footer.
struct Body {
    blocks: Vec<TextBlock>,
    paths: Vec<PagePath>,
    /// Things that show, with their boxes (user space).
    things: Vec<(Thing, [f64; 4])>,
    /// Clipping paths that paint nothing, by index in `paths`.
    clips: Vec<usize>,
    /// The top of the footer (the highest furniture in the page's lower half), if it has one.
    foot: Option<f64>,
    /// Where its widest paragraphs start on the left.
    left: Option<f64>,
    media: [f64; 4],
    /// For each of `things`, how low it draws something: its box's lower edge, but for a paragraph
    /// that ends with empty rows typed after it ([`TextBlock::editor_text`] ends with line ends)
    /// the lower edge of its last row with letters. Its box in `things` takes in those rows.
    drawn: Vec<f64>,
}

impl Body {
    /// Whether the page sets text in columns side by side: two paragraphs of several rows that
    /// stand level with each other, one to the right of the other. Its bands (a row across the
    /// page) are no bands of one flow of text then, and moving them between pages loses text.
    fn in_columns(&self) -> bool {
        let tall = self.tall();
        tall.iter().enumerate().any(|(i, a)| {
            tall[i + 1..].iter().any(|b| {
                let level = a[3].min(b[3]) - a[1].max(b[1]);
                level > 0.5 * (a[3] - a[1]).min(b[3] - b[1])
                    && (a[2] <= b[0] + 1.0 || b[2] <= a[0] + 1.0)
                    && self.columns_apart(a[0], b[0])
                    && !self.in_one_table(a, b)
            })
        })
    }

    /// The boxes of the paragraphs of several rows, which may be columns of text or part of them.
    fn tall(&self) -> Vec<[f64; 4]> {
        let paragraphs = self.things.iter().filter(|(t, _)| matches!(t, Thing::Paragraph(_))).map(|(_, r)| *r);
        paragraphs.filter(|r| r[3] - r[1] > 40.0).collect()
    }

    /// Whether what begins at `a` and `b` may be two columns: the numbers before a list's items are
    /// closer to them than that.
    fn columns_apart(&self, a: f64, b: f64) -> bool {
        (a - b).abs() >= (self.media[2] - self.media[0]) * COLUMN
    }

    /// Whether `a` and `b`, side by side, are cells of one table: something low is drawn across the
    /// space between them, a rule or the ground of a row.
    fn in_one_table(&self, a: &[f64; 4], b: &[f64; 4]) -> bool {
        let (left, right) = if a[0] <= b[0] { (a, b) } else { (b, a) };
        let (top, bottom) = (a[3].max(b[3]) + 2.0, a[1].min(b[1]) - 2.0);
        self.things
            .iter()
            .filter(|(t, _)| matches!(t, Thing::Path(_)))
            .any(|(_, r)| r[0] < left[2] - 1.0 && r[2] > right[0] + 1.0 && r[3] - r[1] < 40.0 && r[3] <= top && r[1] >= bottom)
    }

    fn lowest(&self) -> Option<f64> {
        self.things.iter().map(|(_, r)| r[1]).reduce(f64::min)
    }

    /// The columns of a page that sets text side by side, from left to right: the strips of its
    /// width that the tall, narrow paragraphs stand in, each with the things (indexes into
    /// `things`) whose middle lies in it. Things as wide as most of the page (a title over both
    /// columns) belong to none. Fewer than two strips: no columns.
    fn columns(&self) -> Vec<Column> {
        let width = self.media[2] - self.media[0];
        let narrow = |r: &[f64; 4]| r[2] - r[0] < width * 0.7;
        let mut tall: Vec<[f64; 2]> = self.tall().into_iter().filter(|r| narrow(r)).map(|r| [r[0], r[2]]).collect();
        tall.sort_by(|a, b| a[0].total_cmp(&b[0]));
        let mut strips: Vec<[f64; 2]> = Vec::new();
        for s in tall {
            match strips.last_mut() {
                Some(last) if s[0] < last[1] - 1.0 || !self.columns_apart(last[0], s[0]) => last[1] = last[1].max(s[1]),
                _ => strips.push(s),
            }
        }
        if strips.len() < 2 {
            return Vec::new();
        }
        strips
            .into_iter()
            .map(|x| Column {
                x,
                members: (0..self.things.len())
                    .filter(|i| {
                        let r = self.things[*i].1;
                        let centre = (r[0] + r[2]) / 2.0;
                        narrow(&r) && centre >= x[0] - 1.0 && centre <= x[1] + 1.0
                    })
                    .collect(),
            })
            .collect()
    }
}

/// A column of a page's text: the strip of the page it stands in, and its things.
struct Column {
    x: [f64; 2],
    /// Indexes into [`Body::things`].
    members: Vec<usize>,
}

/// Whether `page` is a form to fill in: it has form fields (widget annotations). Its text stands
/// in fixed boxes over the fields, and nothing flows onto it or off it: a line end typed in a
/// box list of a tax form moved the page's footer to the top of the next page, the next page's
/// own boxes moved down under its fields, and the footer never came back.
fn is_form(doc: &Document, page: usize) -> bool {
    let Ok(p) = page_dict(doc, page) else { return false };
    let Some(annots) = p.dict.get(b"Annots").map(|a| doc.resolve(a)) else { return false };
    let Some(annots) = annots.as_array() else { return false };
    annots.iter().any(|a| doc.resolve(a).as_dict().is_some_and(|d| d.name(b"Subtype") == Some(b"Widget")))
}

/// The page's box, or `None` when its rows don't run across it: it is turned (`/Rotate`) and its
/// text turned with it. Text that is drawn upright on a turned page flows in the page's own
/// directions, as it does on any other.
fn upright_box(doc: &Document, page: usize) -> Result<Option<[f64; 4]>, EditError> {
    let p = page_dict(doc, page)?;
    let turned = p.dict.get(b"Rotate").map(|r| doc.resolve(r)).and_then(|r| r.as_f64()).is_some_and(|r| r.rem_euclid(360.0).abs() > 0.01);
    let turned = turned && {
        let blocks = text_blocks(doc, page)?;
        let letters = |upright: bool| -> usize {
            blocks.iter().filter(|b| (b.rotation.abs() < 0.01) == upright).map(|b| b.text.chars().filter(|c| !c.is_whitespace()).count()).sum()
        };
        letters(false) >= letters(true)
    };
    let read = |key: &[u8]| {
        let array = p.dict.get(key).map(|b| doc.resolve(b))?;
        let nums: Vec<f64> = array.as_array()?.iter().filter_map(|v| doc.resolve(v).as_f64()).collect();
        (nums.len() == 4).then(|| [nums[0].min(nums[2]), nums[1].min(nums[3]), nums[0].max(nums[2]), nums[1].max(nums[3])])
    };
    Ok(if turned { None } else { read(b"CropBox").or_else(|| read(b"MediaBox")) })
}

/// Whether anything is drawn in the clip that `ops` sets at `clip`.
fn shows_something(ops: &[pdfcraft_content::Op], clip: usize) -> bool {
    let mut depth = 0usize;
    for op in ops.iter().skip(clip + 1) {
        match op.op.as_slice() {
            b"q" => depth += 1,
            b"Q" if depth == 0 => return false,
            b"Q" => depth -= 1,
            b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"sh" | b"Do" | b"BI" | b"EI" | b"Tj" | b"TJ" | b"'" | b"\"" => {
                return true;
            }
            _ => {}
        }
    }
    false
}

/// Gives those of `paths` that are `large` fills in a smaller clip the box that shows of them: browsers
/// draw the ground of a box, and a rule, as a fill as large as the page in a clip of its size. Gives the
/// paths nothing shows of: a table cut off where the page's text ends goes on under it, out of the clip.
fn clipped_fills(ops: &[pdfcraft_content::Op], paths: &mut [PagePath], large: impl Fn([f64; 4]) -> bool) -> BTreeSet<usize> {
    let mut hidden = BTreeSet::new();
    let mut at = paths.iter_mut().enumerate().peekable();
    let (mut clip, mut saved) = ([f64::NEG_INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::INFINITY], Vec::new());
    for (i, op) in ops.iter().enumerate() {
        match op.op.as_slice() {
            b"q" => saved.push(clip),
            b"Q" => clip = saved.pop().unwrap_or(clip),
            _ => {}
        }
        let Some((place, path)) = at.next_if(|(_, p)| p.paint == i) else { continue };
        let r = path.rect;
        let shown = [r[0].max(clip[0]), r[1].max(clip[1]), r[2].min(clip[2]), r[3].min(clip[3])];
        if path.clips {
            clip = shown;
        }
        // A stroked rule may lie a little way out and show by half its width.
        let edge = if matches!(op.op.as_slice(), b"f" | b"F" | b"f*") { 0.0 } else { 1.0 };
        if path.painted && (shown[2] < shown[0] - edge || shown[3] < shown[1] - edge) {
            hidden.insert(place);
        }
        if path.painted && !path.clips && large(r) && !large(shown) && shown[2] > shown[0] && shown[3] > shown[1] {
            path.rect = shown;
        }
    }
    hidden
}

fn body(doc: &Document, page: usize, media: [f64; 4]) -> Result<Body, EditError> {
    let blocks = text_blocks(doc, page)?;
    let height = media[3] - media[1];
    let fixed = furniture_where(doc, page, &blocks, true);
    let middle = (media[1] + media[3]) / 2.0;
    let (mut head, mut head_end, mut foot, mut foot_end) = (None::<f64>, None::<f64>, None::<f64>, None::<f64>);
    for i in &fixed {
        let r = blocks[*i].rect;
        if (r[1] + r[3]) / 2.0 >= middle {
            head = Some(head.map_or(r[1], |h| h.min(r[1])));
            head_end = Some(head_end.map_or(r[3], |h| h.max(r[3])));
        } else {
            foot = Some(foot.map_or(r[3], |f| f.max(r[3])));
            foot_end = Some(foot_end.map_or(r[1], |f| f.min(r[1])));
        }
    }
    let width = media[2] - media[0];
    let added: BTreeSet<_> = crate::added_on(doc, page).into_iter().map(|a| a.obj).collect();
    let images = crate::images::selectable_images(doc, page, &added)?;
    let mut paths = page_paths(doc, page)?;
    let large = |r: [f64; 4]| r[2] - r[0] >= width * BACKDROP && r[3] - r[1] >= height * BACKDROP;
    // The empty rows a paragraph ends with (Enter pressed at its end) are rows of the page's
    // text, as a word processor's empty paragraphs are: they take room, and what is typed under
    // them stands lower by as much. A paragraph's box takes them in: without them a page whose
    // last paragraph had 200 empty rows typed after it never overflowed, and what was typed
    // under them was left far under the page's foot, where nothing shows it.
    let mut lines = None;
    let mut rects = Vec::with_capacity(blocks.len());
    for b in &blocks {
        let mut rect = b.rect;
        let blank = super::editor::end_rows(&b.editor_text);
        if blank > 0.5 && b.rotation.abs() < 0.01 {
            if lines.is_none() {
                lines = Some(text_lines(doc, page)?);
            }
            let step = lines.as_deref().and_then(|l| super::editor::source_row_step(l, b)).unwrap_or(b.size * 1.2);
            if step.is_finite() && step > 0.0 {
                rect[1] -= blank * step;
            }
        }
        rects.push(rect);
    }
    // The page's own shapes, and those an earlier pull put here; not those of added items and marks.
    let streams = content_streams(doc, &page_dict(doc, page)?.dict)?;
    let pieces = joined(&streams);
    let ops = super::held::ops(&pieces);
    let hidden = clipped_fills(&ops, &mut paths, large);
    let own = |op: &usize| ops.get(*op).and_then(|o| streams.get(pieces.pieces_of(o).0)).is_some_and(|s| crate::place::is_own(doc, &s.entry));
    // How far under the page's lower edge its body goes: what lies less than a page's height
    // under it, and what lies less than that under such things in turn. A paste of more than a
    // page pushes what was under it further down than one page's height, in one piece, and
    // that is still the page's text to move on; something drawn alone far off the page is not.
    // On a page that keeps margins all of it is: the page was written here, and line ends typed
    // before its first letter put that letter any number of page heights down.
    let floor = if super::page_margins(doc, page).is_some() {
        f64::NEG_INFINITY
    } else {
        let mut tops: Vec<[f64; 4]> = rects.iter().enumerate().filter(|(i, _)| !fixed.contains(i)).map(|(_, r)| *r).collect();
        tops.extend(images.iter().filter_map(|(_, image)| image.visible_rect));
        tops.extend(paths.iter().filter(|p| p.painted && !p.rule).map(|p| p.rect));
        tops.retain(|r| r[1] < media[3] && r.iter().all(|v| v.is_finite()));
        tops.sort_by(|a, b| b[3].total_cmp(&a[3]));
        let mut low = media[1];
        for r in tops {
            if r[3] > low - height {
                low = low.min(r[1]);
            } else {
                break;
            }
        }
        low - height
    };
    // In the body: its middle under the header, on the page (or pushed under its lower edge by an
    // overflow), and no background. What is drawn beside the footer belongs to the footer; text
    // that is not the footer itself is body text wherever an overflow pushed it.
    let placed = |r: [f64; 4]| {
        let centre = (r[1] + r[3]) / 2.0;
        let background = r[2] - r[0] >= width * BACKGROUND && r[3] - r[1] >= height * BACKGROUND;
        head.is_none_or(|h| centre < h) && r[3] > floor && r[1] < media[3] && !background
    };
    // The rule over a page number (or under a running header) is no further from it than the number
    // is high. Taken for body text it was the lowest thing on every page of a paper: a page that
    // got one row moved its rule on to the next page, whose own rule overflowed in turn, and one
    // Backspace ran through 74 pages.
    let by_footer = |r: [f64; 4]| {
        let centre = (r[1] + r[3]) / 2.0;
        foot.zip(foot_end).is_some_and(|(top, end)| centre <= top + (top - end) && centre >= end - FOOT_ZONE)
    };
    let by_header = |r: [f64; 4]| {
        let centre = (r[1] + r[3]) / 2.0;
        head.zip(head_end).is_some_and(|(bottom, end)| centre >= bottom - (end - bottom))
    };
    // What is drawn beside the footer or the header belongs to it when a page around draws the like at that
    // height (a rule or an ornament by the page number); a shape an overflow pushed down there
    // does not repeat. The pages around are read only when something lies there.
    let around = std::cell::OnceCell::new();
    let repeats = |r: [f64; 4]| {
        let others: &Vec<[f64; 4]> = around.get_or_init(|| {
            let mut out = Vec::new();
            for p in [page.checked_sub(2), page.checked_sub(1), Some(page + 1), Some(page + 2)].into_iter().flatten() {
                let read = || {
                    let added: BTreeSet<_> = crate::added_on(doc, p).into_iter().map(|a| a.obj).collect();
                    let images = crate::images::selectable_images(doc, p, &added).unwrap_or_default();
                    // Not what lies out of sight under that page's text, nor the clip of what moved away.
                    let mut paths = page_paths(doc, p).unwrap_or_default();
                    let ops =
                        page_dict(doc, p).and_then(|p| content_streams(doc, &p.dict)).map(|s| super::held::ops(&joined(&s))).unwrap_or_default();
                    let hidden = clipped_fills(&ops, &mut paths, large);
                    let shapes = paths
                        .iter()
                        .enumerate()
                        .filter(|(i, path)| !hidden.contains(i) && (path.painted || shows_something(&ops, path.paint)))
                        .map(|(_, path)| path.rect);
                    shapes.chain(images.into_iter().filter_map(|(_, image)| image.visible_rect)).collect()
                };
                out.extend(super::held::page_value(doc, p, &SHAPES, || Ok(read())).unwrap_or_default());
            }
            out
        });
        // The same size at the same height; left and right pages mirror each other.
        others.iter().any(|o| (o[1] - r[1]).abs() < 2.0 && (o[3] - r[3]).abs() < 2.0 && ((o[2] - o[0]) - (r[2] - r[0])).abs() < 2.0)
    };
    let in_body = |r: [f64; 4]| placed(r) && !((by_footer(r) || by_header(r)) && repeats(r));
    let mut things = Vec::new();
    let mut drawn = Vec::new();
    for (i, b) in blocks.iter().enumerate() {
        if !fixed.contains(&i) && placed(b.rect) {
            things.push((Thing::Paragraph(i), rects[i]));
            drawn.push(b.rect[1]);
        }
    }
    for (i, image) in images {
        if let Some(r) = image.visible_rect.filter(|r| in_body(*r)) {
            things.push((Thing::Picture(i), r));
            drawn.push(r[1]);
        }
    }
    let mut clips = Vec::new();
    for (i, p) in paths.iter().enumerate() {
        // An underline goes with its text.
        if p.rule || hidden.contains(&i) || !p.ops.iter().all(own) || !own(&p.paint) {
            continue;
        }
        if !p.painted {
            // The clip a rule by the footer is drawn in stays with it, also when text that overflows
            // goes on under it.
            if !((by_footer(p.rect) || by_header(p.rect)) && repeats(p.rect)) {
                clips.push(i);
            }
        } else if in_body(p.rect) && !large(p.rect) {
            things.push((Thing::Path(i), p.rect));
            drawn.push(p.rect[1]);
        }
    }
    let wide = |b: &&TextBlock| b.rect[2] - b.rect[0] >= width * 0.4;
    let left = things
        .iter()
        .filter_map(|(t, _)| if let Thing::Paragraph(i) = t { blocks.get(*i) } else { None })
        .filter(wide)
        .map(|b| b.rect[0])
        .reduce(f64::min);
    Ok(Body { blocks, paths, things, clips, foot, left, media, drawn })
}

/// The things in bands from the top down: each band's things (indexes into `things`), its top
/// and its bottom.
fn bands(things: &[(Thing, [f64; 4])]) -> Vec<(Vec<usize>, f64, f64)> {
    let mut order: Vec<usize> = (0..things.len()).collect();
    order.sort_by(|a, b| things[*b].1[3].total_cmp(&things[*a].1[3]));
    let mut out: Vec<(Vec<usize>, f64, f64)> = Vec::new();
    for i in order {
        let r = things[i].1;
        match out.last_mut() {
            Some((members, _, bottom)) if r[3] > *bottom => {
                members.push(i);
                *bottom = bottom.min(r[1]);
            }
            _ => out.push((vec![i], r[3], r[1])),
        }
    }
    out
}

/// Moves `things` of `page` by `offset`: paths first (their operators are indexed as the page is
/// now), then the paragraphs by their operators as read before (moving a path changes no operator's
/// index, but texts a moved panel no longer lies behind would group otherwise), then pictures.
fn translate(doc: &mut Document, page: usize, body: &Body, things: &[Thing], clips: &[usize], offset: [f64; 2]) -> Result<(), EditError> {
    let paragraphs: Vec<usize> = things.iter().filter_map(|t| if let Thing::Paragraph(i) = t { Some(*i) } else { None }).collect();
    let moves: BTreeMap<usize, f64> = things
        .iter()
        .filter_map(|t| if let Thing::Path(i) = t { Some(*i) } else { None })
        .chain(clips.iter().copied())
        .map(|i| (i, -offset[1]))
        .collect();
    let texts = super::rewrite::paragraph_ops(doc, page, &paragraphs, true)?.into_iter().map(|op| (op, offset)).collect();
    let pictures: Vec<usize> = things.iter().filter_map(|t| if let Thing::Picture(i) = t { Some(*i) } else { None }).collect();
    let with_clips =
        move_drawings(doc, page, &body.paths, moves, &texts, &pictures.iter().map(|i| (*i, -offset[1])).collect(), super::boxes::Bends::default())?;
    super::rewrite::translate_shows(doc, page, &texts, with_clips)?;
    if !pictures.is_empty() {
        translate_images(doc, page, &pictures, offset)?;
    }
    Ok(())
}

/// Takes `things` off `page`.
fn remove(doc: &mut Document, page: usize, body: &Body, things: &[Thing]) -> Result<(), EditError> {
    // The paragraphs' text by its place among the page's text operators, read before anything goes:
    // without the panel behind them, or with some of the cells of a table gone, the texts left
    // group otherwise, and a paragraph looked up then was not found and stayed behind.
    let paragraphs: Vec<usize> = things.iter().filter_map(|t| if let Thing::Paragraph(i) = t { Some(*i) } else { None }).collect();
    let texts = super::rewrite::shown_places(doc, page, &paragraphs)?;
    let paths: Vec<usize> = things.iter().filter_map(|t| if let Thing::Path(i) = t { Some(*i) } else { None }).collect();
    super::push::delete_paths(doc, page, &body.paths, &paths)?;
    // A deleted picture renumbers those after it: from the last to the first.
    let mut pictures: Vec<usize> = things.iter().filter_map(|t| if let Thing::Picture(i) = t { Some(*i) } else { None }).collect();
    pictures.sort_unstable_by(|a, b| b.cmp(a));
    for i in pictures {
        change_image(doc, page, i, &ImageChange::Delete)?;
    }
    super::rewrite::delete_shown(doc, page, &texts)
}

/// A row of a paragraph: its top and bottom, the operators that show it, and their boxes.
struct Row {
    top: f64,
    bottom: f64,
    shows: Vec<(usize, [f64; 4])>,
}

/// The rows of the paragraph a band is, from the top down, when the band is one upright paragraph
/// of rows one under the other that can be split between two pages, at least `first` rows on the first.
fn rows_to_split(doc: &Document, page: usize, body: &Body, band: &[usize], first: usize) -> Result<Option<Vec<Row>>, EditError> {
    let [only] = band else { return Ok(None) };
    let Thing::Paragraph(index) = body.things[*only].0 else {
        return Ok(None);
    };
    let block = &body.blocks[index];
    if block.rows.len() < first + MIN_ROWS || block.rotation.abs() > 0.01 || block.invisible {
        return Ok(None);
    }
    let lines = text_lines(doc, page)?;
    let mut rows = Vec::new();
    for row in &block.rows {
        let mut out = Row { top: f64::NEG_INFINITY, bottom: f64::INFINITY, shows: Vec::new() };
        for l in row.iter().filter_map(|i| lines.get(*i)) {
            out.top = out.top.max(l.rect[3]);
            out.bottom = out.bottom.min(l.rect[1]);
            for op in l.ops.iter().chain(&l.rules) {
                // One underline may run along several runs of the row.
                if !out.shows.iter().any(|(o, _)| o == op) {
                    out.shows.push((*op, l.rect));
                }
            }
        }
        if out.shows.is_empty() {
            return Ok(None);
        }
        rows.push(out);
    }
    // One under the other, and no operator shows two rows.
    let stacked = rows.windows(2).all(|w| w[1].top < w[0].top && w[1].bottom < w[0].bottom);
    let mut seen = BTreeSet::new();
    let apart = rows.iter().flat_map(|r| r.shows.iter()).all(|(op, _)| seen.insert(*op));
    Ok((stacked && apart).then_some(rows))
}

/// The part of a paragraph that went on to the next page carries the number of the part before it
/// ([`super::ids`]): this tells when the last paragraph of `here` (page `page`) goes on with the first
/// of `there`, and how the two stand as one.
struct Continued {
    id: u64,
    /// The last baseline of the part on the first page, and how far under it the next row stands.
    last: f64,
    step: f64,
    /// The first baseline of the part on the second page.
    first: f64,
}

/// [`Continued`] when the band `above` of `here` holds the last paragraph with a number that the band
/// `below` of `there` goes on with. Both are bands of their page's things.
fn continued(
    doc: &Document,
    (page, here, above): (usize, &Body, &[usize]),
    (next, there, below): (usize, &Body, &[usize]),
) -> Result<Option<Continued>, EditError> {
    let paragraphs = |body: &Body, band: &[usize]| -> Vec<usize> {
        let of = |i: &usize| if let Some((Thing::Paragraph(p), _)) = body.things.get(*i) { Some(*p) } else { None };
        band.iter().filter_map(of).filter(|p| body.blocks[*p].id.is_some() && body.blocks[*p].rotation.abs() < 0.01).collect()
    };
    let (ours, theirs) = (paragraphs(here, above), paragraphs(there, below));
    let Some((a, b)) = ours.iter().find_map(|a| theirs.iter().find(|b| here.blocks[*a].id == there.blocks[**b].id).map(|b| (*a, *b))) else {
        return Ok(None);
    };
    let (our_lines, their_lines) = (text_lines(doc, page)?, text_lines(doc, next)?);
    let (head, tail) = (&here.blocks[a], &there.blocks[b]);
    let last = super::settings::row_places(head, &our_lines).last().map(|r| r[0]);
    let first = super::settings::row_places(tail, &their_lines).first().map(|r| r[0]);
    let step = head
        .settings
        .or(tail.settings)
        .map(|s| s.step)
        .or_else(|| super::editor::source_row_step(&our_lines, if head.rows.len() > 1 { head } else { tail }))
        .filter(|s| s.is_finite() && *s > 0.0);
    Ok(head.id.zip(last).zip(step.zip(first)).map(|((id, last), (step, first))| Continued { id, last, step, first }))
}

/// The number of the highest paragraph in `band` of `body`.
fn first_number(body: &Body, band: &[usize]) -> Option<u64> {
    let paragraphs =
        band.iter().filter_map(|i| body.things.get(*i)).filter_map(|(t, r)| if let Thing::Paragraph(p) = t { Some((*p, r[3])) } else { None });
    paragraphs.max_by(|a, b| a.1.total_cmp(&b.1)).and_then(|(p, _)| body.blocks.get(p)?.id)
}

/// The numbers the paragraphs `moved` of `from` may not keep on the page `to`: another paragraph there has
/// them, and is not the one they go on with (`goes_on`).
fn taken_numbers(from: &Body, moved: &[Thing], to: &Body, goes_on: Option<&Continued>) -> BTreeSet<u64> {
    let there: BTreeSet<u64> = to.blocks.iter().filter_map(|b| b.id).collect();
    moved
        .iter()
        .filter_map(|t| if let Thing::Paragraph(i) = t { from.blocks[*i].id } else { None })
        .filter(|id| there.contains(id) && goes_on.is_none_or(|c| c.id != *id))
        .collect()
}

thread_local! {
    /// The boxes of the shapes and pictures of the pages around: text that flows over several pages
    /// asks for them at every step.
    static SHAPES: super::held::Store<Vec<[f64; 4]>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// What became of text that is to move between a page and the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Onward {
    /// It moved.
    Moved,
    /// Nothing has to, or nothing fits.
    Nothing,
    /// Text has to move and can't: why, in words that go on from "because".
    Stays(&'static str),
}

/// Moves content between `page` and the pages after it with `step`, all or nothing. Where the
/// paragraphs of `page` have numbers ([`super::ids`]) the next page's get theirs first, so that what
/// moves in between them leaves them as they are; what moves keeps its numbers and settings, and
/// whatever has none afterwards gets one. A move that loses text, or draws some over other text or
/// off the page's sides or its top, is not made. `step` gives the last page it changed too.
fn safely(doc: &mut Document, page: usize, step: impl FnOnce(&mut Document) -> Result<(Onward, usize), EditError>) -> Result<Onward, EditError> {
    let numbered = [page, page + 1].iter().any(|p| super::ids::any_numbered(doc, *p));
    let mut work = doc.clone();
    let number = |work: &mut Document, last: usize| {
        for p in page..=last {
            // A page that can't be written stays without.
            let mut labelled = work.clone();
            if numbered && super::ids::label_page(&mut labelled, p, None).is_ok() {
                *work = labelled;
            }
        }
    };
    number(&mut work, page + 1);
    let (onward, last) = step(&mut work)?;
    if onward != Onward::Moved {
        return Ok(onward);
    }
    if spoils(doc, &work, page..last + 1)? {
        return Ok(Onward::Stays("it would lie over other text there"));
    }
    if off_the_foot(&work, last)? > off_the_foot(doc, last)? && !goes_on_from(&work, last)? {
        return Ok(Onward::Stays("the next page has no room for it, and its own text can't go on"));
    }
    number(&mut work, last);
    *doc = work;
    Ok(Onward::Moved)
}

/// How many rows of text of `page` lie under its lower edge.
fn off_the_foot(doc: &Document, page: usize) -> Result<usize, EditError> {
    let Some(p) = pdfcraft_model::page(doc, page) else { return Ok(0) };
    let foot = p.crop(doc)[1];
    let drawn = |l: &super::TextLine| l.text.chars().any(|c| !c.is_whitespace());
    Ok(text_lines(doc, page)?.iter().filter(|l| drawn(l) && (l.rect[1] + l.rect[3]) / 2.0 < foot).count())
}

/// Whether what overflows `page` can move on: to the page after it, or to one put after the last.
fn goes_on_from(doc: &Document, page: usize) -> Result<bool, EditError> {
    if page + 1 == pdfcraft_model::pages(doc).len() {
        return page_overflows_from(doc, page, None);
    }
    Ok(push(&mut doc.clone(), page, None)?.0 == Onward::Moved)
}

/// Whether text of `pages` is gone in `after`, is there twice, or lies over other text or off the
/// sides or the top of its page where none did in `before`. Text over or under a page's foot tells nothing: it
/// overflowed, and moves on next.
fn spoils(before: &Document, after: &Document, pages: std::ops::Range<usize>) -> Result<bool, EditError> {
    let mut letters: BTreeMap<char, i64> = BTreeMap::new();
    let mut wrong = 0i64;
    for (doc, sign) in [(before, -1), (after, 1)] {
        for page in pages.clone() {
            let Some(p) = pdfcraft_model::page(doc, page) else { continue };
            let crop = p.crop(doc);
            let blocks = text_blocks(doc, page)?;
            let middle = (crop[1] + crop[3]) / 2.0;
            let foot = furniture_where(doc, page, &blocks, true)
                .into_iter()
                .filter_map(|i| blocks.get(i))
                .filter(|b| b.rect[3] < middle)
                .map(|b| b.rect[3])
                .fold(crop[1], f64::max);
            let mut rows = Vec::new();
            for line in text_lines(doc, page)? {
                let shown = line.text.chars().filter(|c| !c.is_whitespace() && !c.is_control());
                let mut any = false;
                shown.for_each(|c| {
                    *letters.entry(c).or_default() += sign;
                    any = true;
                });
                let r = line.rect;
                if any && r[1] > foot - 1.0 {
                    let centre = (r[0] + r[2]) / 2.0;
                    // Over its upper edge too: nothing goes up there to move on.
                    let above = (r[1] + r[3]) / 2.0 > crop[3];
                    wrong += if centre < crop[0] || centre > crop[2] || above { sign } else { 0 };
                    rows.push(line.ink.into_iter().map(core).collect::<Vec<_>>());
                }
            }
            let boxes: Vec<[f64; 4]> = rows
                .iter()
                .map(|ink| {
                    ink.iter().fold([f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY], |a, b| {
                        [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
                    })
                })
                .collect();
            for (i, a) in boxes.iter().enumerate() {
                let over =
                    (i + 1..boxes.len()).filter(|j| lie_over(a, &boxes[*j]) && rows[i].iter().any(|x| rows[*j].iter().any(|y| lie_over(x, y))));
                wrong += sign * over.count() as i64;
            }
        }
    }
    Ok(wrong > 0 || letters.values().any(|n| *n != 0))
}

/// The middle half of the height of letters' box `r`: rows set close together touch.
fn core(r: [f64; 4]) -> [f64; 4] {
    let quarter = (r[3] - r[1]) / 4.0;
    [r[0], r[1] + quarter, r[2], r[3] - quarter]
}

fn lie_over(a: &[f64; 4], b: &[f64; 4]) -> bool {
    a[2].min(b[2]) - a[0].max(b[0]) > 1.0 && a[3].min(b[3]) - a[1].max(b[1]) > 1.0
}

/// How far what moves from a page to another goes across: the two pages' widest paragraphs start
/// at one place. Pages of one size a little apart (a book's left and right pages) are lined up;
/// farther apart they are set differently, and things keep their place.
fn across(from: &Body, to: &Body) -> f64 {
    if same_size(from.media, to.media) {
        return match (from.left, to.left) {
            (Some(a), Some(b)) if (a - b).abs() <= MAX_MIRROR => b - a,
            _ => 0.0,
        };
    }
    // A page of another size may have no wide paragraph to go by: its text starts at the leftmost.
    let edge = |body: &Body| {
        let paragraphs = body.things.iter().filter(|(t, _)| matches!(t, Thing::Paragraph(_)));
        body.left.or_else(|| paragraphs.map(|(_, r)| r[0]).reduce(f64::min))
    };
    match (edge(from), edge(to)) {
        (Some(a), Some(b)) => b - a,
        _ => to.media[0] - from.media[0],
    }
}

/// Whether `things` of `from`, moved by `dx`, lie between the sides of the page `to`. Pages of one size
/// are not asked.
fn fits_across(from: &Body, things: &[Thing], to: &Body, dx: f64) -> bool {
    same_size(from.media, to.media)
        || from.things.iter().filter(|(t, _)| things.contains(t)).all(|(_, r)| r[0] + dx >= to.media[0] + SIDE && r[2] + dx <= to.media[2] - SIDE)
}

fn same_size(a: [f64; 4], b: [f64; 4]) -> bool {
    (a[2] - a[0] - (b[2] - b[0])).abs() <= SAME_SIZE && (a[3] - a[1] - (b[3] - b[1])).abs() <= SAME_SIZE
}

/// How low the pages around `page` go (`AROUND` each way, of its size, without `skip`), from
/// each page's own lower edge.
fn lowest_around(doc: &Document, page: usize, media: [f64; 4], skip: &[usize]) -> Result<Option<f64>, EditError> {
    Ok(ends_around(doc, page, media, skip)?.into_iter().map(|(_, low)| low).reduce(f64::min))
}

/// The pages [`lowest_around`] looks at, each with how low it goes.
fn ends_around(doc: &Document, page: usize, media: [f64; 4], skip: &[usize]) -> Result<Vec<(usize, f64)>, EditError> {
    let mut ends = Vec::new();
    for p in (page.saturating_sub(AROUND)..=page + AROUND).filter(|p| !skip.contains(p)) {
        let Ok(Some(m)) = upright_box(doc, p) else { continue };
        if same_size(media, m)
            && let Some(y) = body(doc, p, m)?.lowest()
        {
            ends.push((p, y - m[1]));
        }
    }
    Ok(ends)
}

/// Whether text that moved on from `page` is still on the pages after it: until this says no, a pull
/// to `page` ([`pull_from_next_page_until`]) may bring more of it back, also after one to the page after it did.
pub fn text_is_away(doc: &Document, page: usize) -> bool {
    opened_with(doc, page).is_some()
}

/// Whether `page` ends well above the pages around it, as the last page of a chapter does (or
/// has nothing on it). What comes after such a page starts on a page of its own: when the page
/// gives its first things to the page before it, it is not filled up again from the page after.
///
/// A page that text moved on from does not end on purpose: the rest of it is on the pages after it.
pub fn page_ends_short(doc: &Document, page: usize) -> Result<bool, EditError> {
    if text_is_away(doc, page) {
        return Ok(false);
    }
    let Some(media) = upright_box(doc, page)? else {
        return Ok(true);
    };
    let Some(end) = body(doc, page, media)?.lowest() else {
        return Ok(true);
    };
    let around = lowest_around(doc, page, media, &[page])?;
    Ok(around.is_some_and(|low| end - media[1] - low > (media[3] - media[1]) * SHORT))
}

/// Fills the room at the foot of `page` with the first things of the page after it, and moves
/// the rest of that page up. Gives whether anything moved; `false` changes nothing: no room for
/// the next page's first band, no next page, or pages of another size or turned.
pub fn pull_from_next_page(doc: &mut Document, page: usize) -> Result<bool, EditError> {
    pull_back(doc, page, None)
}

/// [`pull_from_next_page`] that stops at the paragraph that opens with `until` (what
/// [`first_band_start`] gave for the next page before text was pushed on to it): only what lies
/// above it on the next page comes back, never it or what follows it. When no paragraph opens
/// with `until` on the next page, as much as fits comes back.
pub fn pull_from_next_page_until(doc: &mut Document, page: usize, until: &str) -> Result<bool, EditError> {
    pull_back(doc, page, Some(until))
}

fn pull_back(doc: &mut Document, page: usize, until: Option<&str>) -> Result<bool, EditError> {
    let pulled = safely(doc, page, |doc| Ok((if pull(doc, page, None, until)? { Onward::Moved } else { Onward::Nothing }, page + 1)))?;
    Ok(pulled == Onward::Moved)
}

/// The start of the first paragraph of `page` that is not a header or a footer (its first 40
/// letters), what a push to this page moves other text above ([`pull_from_next_page_until`]).
pub fn first_band_start(doc: &Document, page: usize) -> Result<Option<String>, EditError> {
    let Some(media) = upright_box(doc, page)? else {
        return Ok(None);
    };
    let here = body(doc, page, media)?;
    let rows = bands(&here.things);
    let Some((members, ..)) = rows.first() else {
        return Ok(None);
    };
    let opening = opening_paragraph(&here, members).and_then(|p| here.blocks.get(p));
    Ok(opening.map(|b| b.editor_text.trim_start().chars().take(UNTIL_LEN).collect()))
}

/// How many letters [`first_band_start`] gives.
const UNTIL_LEN: usize = 40;

/// Default bottom margin (points) when no neighbouring page with content establishes a floor
/// (for instance, a single-page document created from scratch).
const DEFAULT_BOTTOM_MARGIN: f64 = 36.0;

/// How low the content of `page` may go: to the page's own bottom margin when it says one
/// ([`super::page_margins`]), else as low as the pages around it go, and never onto its footer.
///
/// A page around tells only when it is full: the document's last page ends where the text does,
/// and so does one that ends far up. Taken for full, a last page with three lines on it made
/// everything under the third line of the page before overflow. Without a page that tells, the
/// content may go down to the default bottom margin, or as low as a page around goes.
fn floor(doc: &Document, page: usize, here: &Body) -> Result<f64, EditError> {
    floor_from(doc, page, here, None)
}

/// [`floor`] of a page whose content went as low as `lowest` (above its lower edge) before the
/// change that may have made it overflow: where it says no margin, it may still go that low,
/// though the pages around it end higher (it was the fullest of them). So may one that text was
/// pushed on from before ([`super::margins::page_foot`]).
fn floor_from(doc: &Document, page: usize, here: &Body, lowest: Option<f64>) -> Result<f64, EditError> {
    let own = lowest.into_iter().chain(super::margins::page_foot(doc, page)).filter(|l| l.is_finite() && *l >= 0.0).reduce(f64::min);
    let low = match super::page_margins(doc, page) {
        Some([_, _, bottom, _]) => bottom,
        None => own.into_iter().fold(floor_around(doc, page, here)?, f64::min),
    };
    Ok((here.media[1] + low).max(here.foot.map_or(f64::NEG_INFINITY, |f| f + FOOT_GAP)))
}

/// How low (above its lower edge) the pages around `page` let its content go.
fn floor_around(doc: &Document, page: usize, here: &Body) -> Result<f64, EditError> {
    let height = (here.media[3] - here.media[1]).max(0.0);
    let last = pdfcraft_model::pages(doc).len().saturating_sub(1);
    let ends = ends_around(doc, page, here.media, &[page])?;
    let lowest = ends.iter().map(|(_, low)| *low).reduce(f64::min);
    let told = ends.iter().any(|(p, low)| *p != last && *low <= height * SHORT);
    let default = DEFAULT_BOTTOM_MARGIN.min(height * 0.1);
    Ok(match lowest {
        Some(low) if told => low,
        Some(low) => low.min(default),
        None => default,
    })
}

/// The first band of `rows` that ends under `limit`: it and those after it overflow.
fn overflow(rows: &[(Vec<usize>, f64, f64)], limit: f64) -> Option<usize> {
    rows.iter().position(|(_, _, bottom)| *bottom < limit - 0.5)
}

/// [`overflow`] of the bands of `here`'s things, by what they draw: empty rows a paragraph ends
/// with that go under `limit` don't make it overflow (what follows them does, and they make room
/// for it on the next page as they would on this one, [`trim_blank_rows`]). Enter pressed again
/// and again at the end of a page's last paragraph moves nothing on and adds no page.
fn overflow_drawn(here: &Body, rows: &[Band], limit: f64) -> Option<usize> {
    rows.iter().position(|(members, ..)| members.iter().filter_map(|i| here.drawn.get(*i)).any(|bottom| *bottom < limit - 0.5))
}

/// Takes away the empty rows the paragraphs of `bands` end with that go under `limit`, on `page`
/// of `doc` (read as `here` was): what followed them moved on to the next page, and those rows,
/// which draw nothing, are where this page ends now.
fn trim_blank_rows(doc: &mut Document, page: usize, here: &Body, bands: &[Band], limit: f64) -> Result<(), EditError> {
    let mut trims = Vec::new();
    for i in bands.iter().flat_map(|(members, ..)| members.iter().copied()) {
        let (Some((Thing::Paragraph(p), rect)), Some(drawn)) = (here.things.get(i), here.drawn.get(i)) else {
            continue;
        };
        let Some(block) = here.blocks.get(*p) else { continue };
        let blank = super::editor::end_rows(&block.editor_text);
        if blank < 0.5 || rect[1] >= limit - 0.5 {
            continue;
        }
        let step = (drawn - rect[1]) / blank;
        if !(step.is_finite() && step > 0.0) {
            continue;
        }
        let keep = ((drawn - limit + 0.5) / step).floor().clamp(0.0, blank) as usize;
        trims.push((*p, keep));
    }
    for (p, keep) in trims {
        let now = text_blocks(doc, page)?;
        if let Some(found) = BlockKey::of(&here.blocks[p]).find(&now, p) {
            super::rewrite::set_blank_rows(doc, page, &now[found], keep, None, None)?;
        }
    }
    Ok(())
}

/// How many leading rows of band 0 stay above `limit` when band 0 itself overflows and is a single
/// splittable paragraph (leaving at least [`MIN_ROWS`] rows on each side).
fn split_first_band(doc: &Document, page: usize, here: &Body, band: &[usize], limit: f64) -> Result<Option<(Vec<Row>, usize)>, EditError> {
    let Some(para) = rows_to_split(doc, page, here, band, MIN_ROWS)? else {
        return Ok(None);
    };
    let fit = para.iter().take_while(|r| r.bottom >= limit - 0.5).count().min(para.len().saturating_sub(MIN_ROWS));
    Ok((fit >= MIN_ROWS).then_some((para, fit)))
}

/// Whether the first band of `page`, which goes under `limit` and can't be split there, moves on to
/// the next page whole: on a page that keeps margins, when it starts so far under the top margin
/// that it has more room there. Line ends typed before the first letter of a new document put that
/// letter there, under the foot of the page, where nothing shows it.
fn first_band_moves(doc: &Document, page: usize, here: &Body, band: &[usize], limit: f64) -> bool {
    let Some([top, ..]) = super::page_margins(doc, page) else {
        return false;
    };
    let highest = band.iter().filter_map(|i| here.things.get(*i)).map(|(_, r)| r[3]).fold(f64::NEG_INFINITY, f64::max);
    let lowest = band.iter().filter_map(|i| here.drawn.get(*i)).copied().fold(f64::INFINITY, f64::min);
    let start = here.media[3] - top;
    highest < start - DEFAULT_GAP && start - (highest - lowest) >= limit - 0.5
}

/// Whether the content of `page` goes lower than the pages around it do (or below the default
/// bottom margin on a standalone page).
pub fn page_overflows(doc: &Document, page: usize) -> Result<bool, EditError> {
    page_overflows_from(doc, page, None)
}

/// [`page_overflows`] for a page whose content went as low as `lowest` ([`page_lowest`]'s
/// answer) before text was typed on it: what is no lower than that does not overflow. A one-page
/// document whose content went under the default bottom margin overflowed before anything was
/// typed, and one letter typed on it moved that content to a new page.
pub fn page_overflows_from(doc: &Document, page: usize, lowest: Option<f64>) -> Result<bool, EditError> {
    let Some(media) = upright_box(doc, page)? else {
        return Ok(false);
    };
    if is_form(doc, page) {
        return Ok(false);
    }
    let here = body(doc, page, media)?;
    if here.in_columns() {
        let limit = floor_from(doc, page, &here, lowest)?;
        return Ok(first_overflowing_column(&here, limit).is_some());
    }
    let limit = floor_from(doc, page, &here, lowest)?;
    let rows = bands(&here.things);
    match overflow_drawn(&here, &rows, limit) {
        Some(first) if first > 0 => Ok(true),
        Some(0) => Ok(split_first_band(doc, page, &here, &rows[0].0, limit)?.is_some() || first_band_moves(doc, page, &here, &rows[0].0, limit)),
        _ => Ok(false),
    }
}

/// Where what overflows onto page `next` (its content is `there`) lands: where that page's content
/// begins; on a page with nothing on it as high as the page before begins, `from` above its lower
/// edge. A page before that begins lower than its top margin, under a picture for instance, says
/// nothing about the next one: that begins at the margin, when the page says one.
fn landing(doc: &Document, next: usize, there: &Body, from: f64) -> f64 {
    if let Some(top) = there.things.iter().map(|(_, r)| r[3]).reduce(f64::max) {
        return top;
    }
    let from = there.media[1] + from;
    match super::page_margins(doc, next) {
        Some([top, ..]) if (there.media[3] - top - from).abs() > DEFAULT_GAP => there.media[3] - top,
        _ => from,
    }
}

/// Moves what overflows `page` (the bands that end lower than the pages around it go) to the top
/// of the page after it, whose content moves down by as much; then the rows of it that still
/// fit come back, so a paragraph is split where the page ends. Gives whether anything moved;
/// `false` changes nothing: nothing overflows, the whole page is one unsplittable band, no next
/// page, or pages of another size or turned. The next page may overflow in turn afterwards.
pub fn push_to_next_page(doc: &mut Document, page: usize) -> Result<bool, EditError> {
    push_to_next_page_from(doc, page, None)
}

/// How low the content of `page` goes, its header and footer aside: in points above the page's
/// lower edge. `None` for a page with nothing on it, or one that is turned.
pub fn page_lowest(doc: &Document, page: usize) -> Result<Option<f64>, EditError> {
    let Some(media) = upright_box(doc, page)? else {
        return Ok(None);
    };
    Ok(body(doc, page, media)?.lowest().map(|y| y - media[1]))
}

/// [`push_to_next_page`] for a page whose content went as low as `lowest` ([`page_lowest`]'s
/// answer) before text was typed on it: what is no lower than that does not overflow, though the
/// pages around end higher. Typing on the fullest page of a document moved its last row on,
/// which had not moved at all.
pub fn push_to_next_page_from(doc: &mut Document, page: usize, lowest: Option<f64>) -> Result<bool, EditError> {
    Ok(push_onward(doc, page, lowest)? == Onward::Moved)
}

/// [`push_to_next_page_from`] that says why text that overflows `page` doesn't move on.
pub fn push_onward(doc: &mut Document, page: usize, lowest: Option<f64>) -> Result<Onward, EditError> {
    safely(doc, page, |doc| {
        let done = push(doc, page, lowest)?;
        if let Some(lowest) = lowest.filter(|_| done.0 == Onward::Moved && super::ids::any_numbered(doc, page)) {
            super::margins::keep_page_foot(doc, page, lowest)?;
        }
        Ok(done)
    })
}

fn push(doc: &mut Document, page: usize, lowest: Option<f64>) -> Result<(Onward, usize), EditError> {
    let next = page + 1;
    let stays = |why: &'static str| Ok((Onward::Stays(why), page));
    let Some(media) = upright_box(doc, page)? else {
        return stays("the text of this page is turned");
    };
    let Ok(Some(next_media)) = upright_box(doc, next) else {
        return stays("the next page is turned, or there is none");
    };
    if is_form(doc, page) {
        return stays("this page is a form, and its fields would stay behind");
    }
    if is_form(doc, next) {
        return stays("the next page is a form, and its fields would not move with its text");
    }
    let here = body(doc, page, media)?;
    if here.in_columns() {
        return Ok(match flow_columns(doc, page)? {
            Some(last) => (Onward::Moved, last),
            None => (Onward::Stays("the columns of this page have nowhere to go on"), page),
        });
    }
    let limit = floor_from(doc, page, &here, lowest)?;
    let rows = bands(&here.things);
    let Some(first) = overflow_drawn(&here, &rows, limit) else {
        return Ok((Onward::Nothing, page));
    };
    let split = if first == 0 { split_first_band(doc, page, &here, &rows[0].0, limit)? } else { None };
    if first == 0 && split.is_none() && !first_band_moves(doc, page, &here, &rows[0].0, limit) {
        return stays("everything on this page stands side by side and can't be parted");
    }
    if let Some((para, fit)) = split {
        let there = body(doc, next, next_media)?;
        let tail_top = para[fit].top;
        let tail_bottom = rows.get(1..).and_then(|rest| rest.last()).map_or(para[para.len() - 1].bottom, |r| r.2);
        let land = landing(doc, next, &there, rows[0].1 - media[1]);
        let dx = across(&here, &there);
        let rest_moved: Vec<Thing> = rows[1..].iter().flat_map(|(members, ..)| members.iter().map(|i| here.things[*i].0)).collect();
        let targets: Vec<ObjectTarget> = rest_moved
            .iter()
            .filter_map(|t| match t {
                Thing::Paragraph(i) => Some(ObjectTarget { kind: ObjectKind::Text, index: *i }),
                Thing::Picture(i) => Some(ObjectTarget { kind: ObjectKind::Image, index: *i }),
                Thing::Path(_) => None,
            })
            .collect();
        let mut tail_shapes: Vec<(usize, [f64; 4])> = para[fit..].iter().flat_map(|r| r.shows.iter().copied()).collect();
        tail_shapes
            .extend(rest_moved.iter().filter_map(|t| if let Thing::Path(i) = t { Some((here.paths[*i].paint, here.paths[*i].rect)) } else { None }));
        let head_shapes: Vec<(usize, [f64; 4])> = para[..fit].iter().flat_map(|r| r.shows.iter().copied()).collect();
        let mut removed = vec![here.things[rows[0].0[0]].0];
        removed.extend(rest_moved);
        if !fits_across(&here, &removed, &there, dx) {
            return stays("the next page is too narrow for it");
        }
        let mut work = doc.clone();
        let goes_on = match bands(&there.things).first() {
            Some((below, ..)) => continued(doc, (page, &here, &rows[rows.len() - 1].0), (next, &there, below))?,
            None => None,
        };
        let down = goes_on.as_ref().map_or(tail_top - tail_bottom + DEFAULT_GAP, |c| c.first - (c.last + land - tail_top - c.step));
        let renumbered = taken_numbers(&here, &removed, &there, goes_on.as_ref());
        let head_copied = copy_objects_with_paths(&work, page, &[], &head_shapes, &BTreeSet::new())?;
        let tail_copied = copy_objects_with_paths(&work, page, &targets, &tail_shapes, &renumbered)?;
        if let Some(lowest) = there.lowest() {
            let things: Vec<Thing> = there.things.iter().map(|(t, _)| *t).collect();
            let clips: Vec<usize> =
                there.clips.iter().copied().filter(|i| there.paths[*i].rect[3] <= land + 0.5 && there.paths[*i].rect[1] >= lowest - 0.5).collect();
            translate(&mut work, next, &there, &things, &clips, [0.0, -down])?;
        }
        paste_objects(&mut work, next, &tail_copied, [dx, land - tail_top])?;
        remove(&mut work, page, &here, &removed)?;
        paste_objects(&mut work, page, &head_copied, [0.0, 0.0])?;
        remember(&mut work, page, &there, first_number(&here, &rows[0].0), CameFrom { gap: DEFAULT_GAP, across: dx })?;
        *doc = work;
        return Ok((Onward::Moved, next));
    }
    let there = body(doc, next, next_media)?;
    let (top, bottom) = (rows[first].1, rows[rows.len() - 1].2);
    let [least, most] = gap_range(doc, page);
    let gap = first.checked_sub(1).map_or(DEFAULT_GAP, |above| (rows[above].2 - top).max(0.0));
    let land = landing(doc, next, &there, rows[0].1 - media[1]);
    let moved: Vec<Thing> = rows[first..].iter().flat_map(|(members, ..)| members.iter().map(|i| here.things[*i].0)).collect();
    let targets: Vec<ObjectTarget> = moved
        .iter()
        .filter_map(|t| match t {
            Thing::Paragraph(i) => Some(ObjectTarget { kind: ObjectKind::Text, index: *i }),
            Thing::Picture(i) => Some(ObjectTarget { kind: ObjectKind::Image, index: *i }),
            Thing::Path(_) => None,
        })
        .collect();
    let shapes: Vec<(usize, [f64; 4])> =
        moved.iter().filter_map(|t| if let Thing::Path(i) = t { Some((here.paths[*i].paint, here.paths[*i].rect)) } else { None }).collect();
    let dx = across(&here, &there);
    if !fits_across(&here, &moved, &there, dx) {
        return stays("the next page is too narrow for it");
    }
    let goes_on = match bands(&there.things).first() {
        Some((below, ..)) => continued(doc, (page, &here, &rows[rows.len() - 1].0), (next, &there, below))?,
        None => None,
    };
    let down = goes_on.as_ref().map_or(top - bottom + gap.clamp(least, most), |c| c.first - (c.last + land - top - c.step));
    let mut work = doc.clone();
    let copied = copy_objects_with_paths(&work, page, &targets, &shapes, &taken_numbers(&here, &moved, &there, goes_on.as_ref()))?;
    if let Some(lowest) = there.lowest() {
        let things: Vec<Thing> = there.things.iter().map(|(t, _)| *t).collect();
        let clips: Vec<usize> =
            there.clips.iter().copied().filter(|i| there.paths[*i].rect[3] <= land + 0.5 && there.paths[*i].rect[1] >= lowest - 0.5).collect();
        translate(&mut work, next, &there, &things, &clips, [0.0, -down])?;
    }
    paste_objects(&mut work, next, &copied, [dx, land - top])?;
    remove(&mut work, page, &here, &moved)?;
    trim_blank_rows(&mut work, page, &here, &rows[..first], limit)?;
    // The rows of the first band that fit above the limit come back. With nothing above it none do.
    if first > 0 {
        pull(&mut work, page, Some((limit - media[1], CameFrom { gap, across: dx })), None)?;
    }
    remember(&mut work, page, &there, first_number(&here, &rows[first].0).filter(|_| first > 0), CameFrom { gap, across: dx })?;
    *doc = work;
    Ok((Onward::Moved, next))
}

/// Keeps with `page` what it takes to bring back what moved on from it as it was: where its first
/// paragraph (number `first`) stood, and which paragraph the next page (read as `there` before the move)
/// began with.
fn remember(doc: &mut Document, page: usize, there: &Body, first: Option<u64>, from: CameFrom) -> Result<(), EditError> {
    if let Some(id) = first {
        keep_came_from(doc, page, id, from)?;
    }
    // As long as that one is on the next page, what moves on later goes above it too.
    if opened_with(doc, page).is_some_and(|o| there.blocks.iter().any(|b| b.id == Some(o.id))) {
        return Ok(());
    }
    let opening = bands(&there.things).first().and_then(|(members, ..)| opening_paragraph(there, members)).and_then(|p| there.blocks.get(p));
    match opening.and_then(|b| Some(Opened { id: b.id?, top: b.rect[3] - there.media[1] })) {
        Some(opened) => keep_opened_with(doc, page, Some(opened)),
        None => Ok(()),
    }
}

/// How far up the content of a page (read as `body`) must go for the paragraph `opened` to be as high as it
/// was before text moved on to that page.
fn rise_to(body: &Body, opened: Opened) -> Option<f64> {
    body.blocks.iter().find(|b| b.id == Some(opened.id)).map(|b| opened.top - (b.rect[3] - body.media[1]))
}

/// The things of `body`, a shape that came with what moved on to the page only as far down as where the paragraph
/// `opened`, which was there before, begins. The ground of a box keeps the size text typed in it gave it, also when
/// that text is gone: what followed it then stands on its foot, and is not of the box for that.
fn above_opened(body: &Body, opened: Option<Opened>) -> Vec<(Thing, [f64; 4])> {
    let mut things = body.things.clone();
    let of = |t: &Thing| if let Thing::Paragraph(p) = t { body.blocks.get(*p)?.id } else { None };
    let Some(top) = opened.and_then(|o| things.iter().find(|(t, _)| of(t) == Some(o.id)).map(|(_, r)| r[3])) else { return things };
    let holds_others = |r: &[f64; 4]| body.things.iter().any(|(t, p)| matches!(t, Thing::Paragraph(_)) && p[1] >= top && p[3] <= r[3] + 1.0);
    for (_, r) in things.iter_mut().filter(|(t, r)| matches!(t, Thing::Path(_)) && r[3] > top && r[1] < top && holds_others(r)) {
        r[1] = top;
    }
    things
}

/// Whether the first band of `body` has the paragraph numbered `id` in it.
fn opens_with(body: &Body, id: u64) -> bool {
    let of = |i: &usize| if let Some((Thing::Paragraph(p), _)) = body.things.get(*i) { body.blocks.get(*p)?.id } else { None };
    bands(&body.things).first().is_some_and(|(members, ..)| members.iter().any(|i| of(i) == Some(id)))
}

/// Moves all between the header and the footer of `page` up by `rise`.
fn raise(doc: &mut Document, page: usize, body: &Body, rise: f64) -> Result<(), EditError> {
    let Some(lowest) = body.lowest() else { return Ok(()) };
    let top = body.things.iter().map(|(_, r)| r[3]).fold(f64::NEG_INFINITY, f64::max);
    let things: Vec<Thing> = body.things.iter().map(|(t, _)| *t).collect();
    // The clips that lie among it go along.
    let among = |i: &usize| body.paths.get(*i).is_some_and(|p| p.rect[3] <= top + 0.5 && p.rect[1] >= lowest - 0.5);
    let clips: Vec<usize> = body.clips.iter().copied().filter(among).collect();
    translate(doc, page, body, &things, &clips, [0.0, rise])
}

/// The paragraph of `band` (the first of `body`) that says what the page begins with.
fn opening_paragraph(body: &Body, band: &[usize]) -> Option<usize> {
    band.iter().find_map(|i| if let Thing::Paragraph(p) = body.things.get(*i)?.0 { Some(p) } else { None })
}

/// [`pull_from_next_page`]; with `fixed`, the room ends that high above the page's lower edge
/// instead of where the pages around end, and the first band lands where it says (what an
/// overflow just moved away comes back to where it was).
fn pull(doc: &mut Document, page: usize, fixed: Option<(f64, CameFrom)>, until: Option<&str>) -> Result<bool, EditError> {
    let next = page + 1;
    let (Some(media), Ok(Some(next_media))) = (upright_box(doc, page)?, upright_box(doc, next)) else {
        return Ok(false);
    };
    if is_form(doc, page) || is_form(doc, next) {
        return Ok(false);
    }
    let here = body(doc, page, media)?;
    let there = body(doc, next, next_media)?;
    // What moved on from here is known, and is above what was there before, on a page of columns too.
    let known = until.is_some() && opened_with(doc, page).is_some();
    if (here.in_columns() || there.in_columns()) && !known {
        return Ok(false);
    }
    // What moved on may open as the page did (the head of a table that goes on over pages).
    let opened = opened_with(doc, page).filter(|_| until.is_some());
    let rows = bands(&above_opened(&there, opened));
    let Some((_, first_top, first_bottom)) = rows.first().cloned() else {
        return Ok(false);
    };
    // The bands above the paragraph the pull stops at, when there is one on the next page.
    let allowed = until.and_then(|until| {
        let until: String = until.chars().take(UNTIL_LEN).collect();
        let band_of = |which: &dyn Fn(&TextBlock) -> bool| {
            rows.iter().position(|(members, ..)| {
                members.iter().any(|i| match there.things.get(*i).map(|t| t.0) {
                    Some(Thing::Paragraph(p)) => there.blocks.get(p).is_some_and(which),
                    _ => false,
                })
            })
        };
        // Its number says which it is, and when it is not there it moved on in turn: all there is came from here.
        match opened {
            Some(opened) => band_of(&|b| b.id == Some(opened.id)),
            None => band_of(&|b| b.editor_text.trim_start().starts_with(&until)),
        }
    });
    if allowed == Some(0) {
        // All that had moved on is gone (it was deleted there): what was under it goes up to where it was.
        let Some((opened, rise)) = opened.and_then(|o| Some((o, rise_to(&there, o)?))) else { return Ok(false) };
        if rise.abs() < 0.01 || first_number(&there, &rows[0].0) != Some(opened.id) {
            return Ok(false);
        }
        let mut work = doc.clone();
        raise(&mut work, next, &there, rise)?;
        keep_opened_with(&mut work, page, None)?;
        *doc = work;
        return Ok(true);
    }
    let [least, most] = gap_range(doc, page);
    let goes_on = match bands(&here.things).last().filter(|_| fixed.is_none()) {
        Some((above, ..)) => continued(doc, (page, &here, above), (next, &there, &rows[0].0))?,
        None => None,
    };
    // A paragraph that goes on needs no two rows on each page: the ones that come back join theirs.
    let first_part = if goes_on.is_some() { 1 } else { MIN_ROWS };
    // What moved on from this page comes back as far under the thing above it as it was.
    let first = first_number(&there, &rows[0].0);
    let from = first.and_then(|id| came_from(doc, page, id));
    // What went on from the next page in its turn stood there under the same thing as here before.
    let on_from_next = || first.and_then(|id| came_from(doc, next, id));
    let kept_gap = from.or_else(on_from_next).map(|from| from.gap).filter(|_| !here.things.is_empty());
    let gap = match (fixed, &goes_on) {
        (Some((_, from)), _) => from.gap,
        (None, Some(c)) => here.lowest().map_or(DEFAULT_GAP, |end| end - first_top - (c.last - c.step - c.first)),
        (None, None) if kept_gap.is_some() => kept_gap.unwrap_or(DEFAULT_GAP),
        (None, None) => match rows.get(1) {
            Some((_, top, _)) => first_bottom - top,
            // One band alone there: as far apart as the last two here, on a page with margins.
            None => match bands(&here.things).as_slice() {
                [.., (_, _, bottom), (_, top, _)] if super::page_margins(doc, page).is_some() => bottom - top,
                _ => DEFAULT_GAP,
            },
        }
        .clamp(least, most),
    };
    // With nothing left on the page, the first band lands as high as it was on its own.
    let end = here.lowest().unwrap_or(first_top - next_media[1] + media[1] + gap);
    // The first band does not fit even in all the room there can be: no need to read more pages.
    let floor = here.foot.map_or(media[1], |f| f + FOOT_GAP);
    if first_top - first_bottom + gap > end - floor + 0.5 {
        let first_rows = rows_to_split(doc, next, &there, &rows[0].0, first_part)?;
        if first_rows.is_none_or(|r| first_top - r[first_part - 1].bottom + gap > end - floor + 0.5) {
            return Ok(false);
        }
    }
    // Heights are compared from each page's own lower edge.
    let from_foot = |b: &Body| b.lowest().map(|y| y - b.media[1]);
    let lowest = match (fixed, super::page_margins(doc, page)) {
        (Some((limit, _)), _) => Some(limit),
        (None, Some([_, _, bottom, _])) => Some(bottom),
        (None, None) => {
            let around = lowest_around(doc, page, media, &[page, next])?;
            let theirs = from_foot(&there).filter(|_| same_size(media, next_media));
            [from_foot(&here), theirs, around, super::margins::page_foot(doc, page)].into_iter().flatten().reduce(f64::min)
        }
    };
    let Some(lowest) = lowest else {
        return Ok(false);
    };
    let limit = (media[1] + lowest).max(here.foot.map_or(f64::NEG_INFINITY, |f| f + FOOT_GAP));
    let room = end - limit;
    let count = rows.iter().take_while(|(_, _, bottom)| first_top - bottom + gap <= room + 0.5).count().min(allowed.unwrap_or(usize::MAX));
    // The band after those, when it is a paragraph alone, gives its first rows (not the one the
    // pull stops at).
    let split = match rows.get(count).filter(|_| allowed != Some(count)) {
        Some((band, ..)) => rows_to_split(doc, next, &there, band, if count == 0 { first_part } else { MIN_ROWS })?.and_then(|para| {
            let fit = para.iter().take_while(|r| first_top - r.bottom + gap <= room + 0.5).count().min(para.len() - MIN_ROWS);
            (fit >= if count == 0 { first_part } else { MIN_ROWS }).then_some((there.things[band[0]].0, para, fit))
        }),
        None => None,
    };
    if count == 0 && split.is_none() {
        return Ok(false);
    }
    let moved: Vec<Thing> = rows[..count].iter().flat_map(|(members, ..)| members.iter().map(|i| there.things[*i].0)).collect();
    // What moved on from this page comes back as far across as it went.
    let dx = fixed.map(|(_, from)| from).or(from).map_or_else(|| across(&there, &here), |from| -from.across);
    let dy = end - gap - first_top;

    let targets: Vec<ObjectTarget> = moved
        .iter()
        .filter_map(|t| match t {
            Thing::Paragraph(i) => Some(ObjectTarget { kind: ObjectKind::Text, index: *i }),
            Thing::Picture(i) => Some(ObjectTarget { kind: ObjectKind::Image, index: *i }),
            Thing::Path(_) => None,
        })
        .collect();
    let mut shapes: Vec<(usize, [f64; 4])> =
        moved.iter().filter_map(|t| if let Thing::Path(i) = t { Some((there.paths[*i].paint, there.paths[*i].rect)) } else { None }).collect();
    let mut removed = moved.clone();
    if let Some((paragraph, ..)) = &split {
        removed.push(*paragraph);
    }
    if !fits_across(&there, &removed, &here, dx) {
        return Ok(false);
    }
    let mut work = doc.clone();
    // A split paragraph: its first rows go with the rest; its other rows are drawn again where
    // they are, as a paragraph of their own, and the paragraph itself is taken off.
    let mut rest = None;
    if let Some((_, para, fit)) = &split {
        shapes.extend(para[..*fit].iter().flat_map(|r| r.shows.iter().copied()));
        let tail: Vec<(usize, [f64; 4])> = para[*fit..].iter().flat_map(|r| r.shows.iter().copied()).collect();
        rest = Some(copy_objects_with_paths(&work, next, &[], &tail, &BTreeSet::new())?);
    }
    let copied = copy_objects_with_paths(&work, next, &targets, &shapes, &taken_numbers(&there, &removed, &here, goes_on.as_ref()))?;
    paste_objects(&mut work, page, &copied, [dx, dy])?;
    remove(&mut work, next, &there, &removed)?;
    if let Some(rest) = &rest {
        paste_objects(&mut work, next, rest, [0.0, 0.0])?;
    }
    // The rest of the next page moves up to where its first band began.
    let new_top = match &split {
        Some((_, para, fit)) => Some(para[*fit].top),
        None => rows.get(count).map(|(_, top, _)| *top),
    };
    if let Some(top) = &new_top {
        let after = body(&work, next, next_media)?;
        // With all that had moved on gone, what was there before is as high as it was.
        let all = opened.filter(|o| split.is_none() && allowed == Some(count) && opens_with(&after, o.id));
        let rise = all.and_then(|o| rise_to(&after, o)).unwrap_or(first_top - top);
        if rise.abs() > 0.01 {
            raise(&mut work, next, &after, rise)?;
        }
        if all.is_some() {
            keep_opened_with(&mut work, page, None)?;
        }
    }
    *doc = work;
    Ok(true)
}

/// A band: its things (indexes), its top and its bottom.
type Band = (Vec<usize>, f64, f64);

/// The first column (from the left) of `here` whose text goes lower than `limit`, with its bands
/// (indexes into the column's own things) and the first band that does.
fn first_overflowing_column(here: &Body, limit: f64) -> Option<(usize, Vec<Band>, usize)> {
    here.columns().iter().enumerate().find_map(|(c, col)| {
        let local: Vec<(Thing, [f64; 4])> = col.members.iter().map(|i| here.things[*i]).collect();
        let rows = bands(&local);
        let first = overflow(&rows, limit)?;
        Some((c, rows, first))
    })
}

/// What one step of [`flow_columns`] did.
enum Flowed {
    Nothing,
    /// The foot of a column went to the top of the next one on the same page.
    Column,
    /// The foot of the last column went to the top of the first column of the next page.
    NextPage,
}

/// Text that no longer fits at the foot of a column flows to the top of the next column, and what
/// no longer fits at the foot of the last column to the top of the next page's first column, as a
/// word processor's does: the page and then the pages after it, one step at a time, until every
/// column ends where its page's text area does. Nothing is lost: a column that cannot flow on (no
/// next page, a next page of another size or without columns) is left as it is. Gives the
/// last page that changed; with `None` the document is unchanged.
fn flow_columns(doc: &mut Document, page: usize) -> Result<Option<usize>, EditError> {
    let mut work = doc.clone();
    let mut queue = std::collections::VecDeque::from([page]);
    let mut moved = None;
    let mut steps = 0;
    while let Some(p) = queue.pop_front() {
        let Some(media) = upright_box(&work, p)? else { continue };
        if is_form(&work, p) {
            continue;
        }
        let here = body(&work, p, media)?;
        if here.columns().is_empty() {
            continue;
        }
        // Read before this page's steps: the pages after it are not yet changed by them.
        let limit = floor(&work, p, &here)?;
        while steps < MAX_FLOW_STEPS {
            steps += 1;
            match flow_step(&mut work, p, limit)? {
                Flowed::Nothing => break,
                Flowed::Column => moved = moved.max(Some(p)),
                Flowed::NextPage => {
                    moved = moved.max(Some(p + 1));
                    if !queue.contains(&(p + 1)) {
                        queue.push_back(p + 1);
                    }
                }
            }
        }
    }
    if moved.is_some() {
        *doc = work;
    }
    Ok(moved)
}

/// The most steps one [`flow_columns`] takes.
const MAX_FLOW_STEPS: usize = 400;

/// Moves the foot of the first column of `page` that goes lower than `limit` to the top of the
/// next column. A paragraph that is cut by the limit gives its last rows; the bands after it go
/// whole.
fn flow_step(doc: &mut Document, page: usize, limit: f64) -> Result<Flowed, EditError> {
    let Some(media) = upright_box(doc, page)? else {
        return Ok(Flowed::Nothing);
    };
    let here = body(doc, page, media)?;
    let columns = here.columns();
    let Some((c, rows, first)) = first_overflowing_column(&here, limit) else {
        return Ok(Flowed::Nothing);
    };
    let col = &columns[c];
    let global = |band: &[usize]| -> Vec<usize> { band.iter().map(|i| col.members[*i]).collect() };
    // The band that crosses the limit gives its last rows when it is a paragraph that can be cut.
    let cut = if rows[first].1 > limit + 0.5 { split_first_band_at(doc, page, &here, &global(&rows[first].0), limit)? } else { None };
    let (tail_top, from_band) = match &cut {
        Some((para, fit)) => (para[*fit].top, first + 1),
        None => (rows[first].1, first),
    };
    let tail_bottom = rows[rows.len() - 1].2;
    let mut moved: Vec<Thing> = rows[from_band..].iter().flat_map(|(members, ..)| global(members).into_iter().map(|i| here.things[i].0)).collect();
    let [least, most] = gap_range(doc, page);
    let gap = match rows.windows(2).map(|w| w[0].2 - w[1].1).reduce(f64::min) {
        Some(g) if first > 0 || cut.is_some() => g,
        _ => DEFAULT_GAP,
    }
    .clamp(least.max(GAP[0]), most);
    let mut removed = moved.clone();
    let mut tail_shapes: Vec<(usize, [f64; 4])> =
        moved.iter().filter_map(|t| if let Thing::Path(i) = t { Some((here.paths[*i].paint, here.paths[*i].rect)) } else { None }).collect();
    let mut head_shapes: Vec<(usize, [f64; 4])> = Vec::new();
    if let Some((para, fit)) = &cut {
        tail_shapes.extend(para[*fit..].iter().flat_map(|r| r.shows.iter().copied()));
        head_shapes.extend(para[..*fit].iter().flat_map(|r| r.shows.iter().copied()));
        removed.push(here.things[col.members[rows[first].0[0]]].0);
        // Its other rows are drawn again from the shapes, not moved as a paragraph.
        moved.retain(|t| *t != here.things[col.members[rows[first].0[0]]].0);
    }
    let targets: Vec<ObjectTarget> = moved
        .iter()
        .filter_map(|t| match t {
            Thing::Paragraph(i) => Some(ObjectTarget { kind: ObjectKind::Text, index: *i }),
            Thing::Picture(i) => Some(ObjectTarget { kind: ObjectKind::Image, index: *i }),
            Thing::Path(_) => None,
        })
        .collect();
    let height = tail_top - tail_bottom + gap;
    // A paragraph cut between two columns of one page is two: its rows would stand side by side.
    let cut_id =
        cut.as_ref().and_then(|_| if let Thing::Paragraph(i) = here.things[col.members[rows[first].0[0]]].0 { here.blocks[i].id } else { None });
    let renumbered: BTreeSet<u64> = cut_id.into_iter().filter(|_| c + 1 < columns.len()).collect();
    let mut work = doc.clone();
    let copied = copy_objects_with_paths(&work, page, &targets, &tail_shapes, &renumbered)?;
    let head = if head_shapes.is_empty() { None } else { Some(copy_objects_with_paths(&work, page, &[], &head_shapes, &BTreeSet::new())?) };
    // The top and the left edge of the column it goes to, and what stands in it.
    let (landing_page, flowed) = if let Some(next_column) = columns.get(c + 1) { (page, Some(next_column.x)) } else { (page + 1, None) };
    if landing_page == page {
        let to = flowed.unwrap_or([0.0, 0.0]);
        remove(&mut work, page, &here, &removed)?;
        if let Some(head) = &head {
            paste_objects(&mut work, page, head, [0.0, 0.0])?;
        }
        let now = body(&work, page, media)?;
        let Some(target) = now.columns().into_iter().find(|k| (k.x[0] - to[0]).abs() < 2.0) else {
            return Ok(Flowed::Nothing);
        };
        let land = target.members.iter().map(|i| now.things[*i].1[3]).fold(f64::NEG_INFINITY, f64::max);
        let (dx, land) = (to[0] - col.x[0], if land.is_finite() { land } else { tail_top });
        shift_column(&mut work, page, &now, &target, land, height)?;
        paste_objects(&mut work, page, &copied, [dx, land - tail_top])?;
    } else {
        let Ok(Some(next_media)) = upright_box(doc, landing_page) else {
            return Ok(Flowed::Nothing);
        };
        if !same_size(media, next_media) {
            return Ok(Flowed::Nothing);
        }
        let there = body(doc, landing_page, next_media)?;
        let top = |k: &Column, from: &Body| k.members.iter().map(|i| from.things[*i].1[3]).fold(f64::NEG_INFINITY, f64::max);
        match there.columns().into_iter().next() {
            Some(target) => {
                let land = top(&target, &there);
                shift_column(&mut work, landing_page, &there, &target, land, height)?;
                paste_objects(&mut work, landing_page, &copied, [target.x[0] - col.x[0], land - tail_top])?;
            }
            // A page with nothing on it (made for the overflow): the text starts where the
            // first column of this page starts.
            None if there.things.is_empty() => {
                paste_objects(&mut work, landing_page, &copied, [columns[0].x[0] - col.x[0], top(&columns[0], &here) - tail_top])?;
            }
            None => return Ok(Flowed::Nothing),
        }
        remove(&mut work, page, &here, &removed)?;
        if let Some(head) = &head {
            paste_objects(&mut work, page, head, [0.0, 0.0])?;
        }
    }
    *doc = work;
    Ok(if landing_page == page { Flowed::Column } else { Flowed::NextPage })
}

/// Moves what stands in `target` of `page` (read as `body`) down by `by`.
fn shift_column(doc: &mut Document, page: usize, body: &Body, target: &Column, land: f64, by: f64) -> Result<(), EditError> {
    let things: Vec<Thing> = target.members.iter().map(|i| body.things[*i].0).collect();
    let lowest = target.members.iter().map(|i| body.things[*i].1[1]).fold(f64::INFINITY, f64::min);
    let clips: Vec<usize> = body
        .clips
        .iter()
        .copied()
        .filter(|i| {
            let r = body.paths[*i].rect;
            r[3] <= land + 0.5 && r[1] >= lowest - 0.5 && r[0] >= target.x[0] - 1.0 && r[2] <= target.x[1] + 1.0
        })
        .collect();
    if things.is_empty() {
        return Ok(());
    }
    translate(doc, page, body, &things, &clips, [0.0, -by])
}

/// [`split_first_band`] for any band: how many leading rows of a single splittable paragraph stay
/// above `limit` (at least one, and not all of them).
fn split_first_band_at(doc: &Document, page: usize, here: &Body, band: &[usize], limit: f64) -> Result<Option<(Vec<Row>, usize)>, EditError> {
    let Some(para) = rows_to_split(doc, page, here, band, MIN_ROWS)? else {
        return Ok(None);
    };
    let fit = para.iter().take_while(|r| r.bottom >= limit - 0.5).count();
    Ok((fit >= 1 && fit < para.len()).then_some((para, fit)))
}
