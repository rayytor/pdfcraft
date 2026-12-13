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

use std::collections::{BTreeMap, BTreeSet};

use pdfcraft_cos::Document;

use super::push::{PagePath, furniture_where, page_paths, translate_paths};
use super::{
    BlockKey, BlockStyle, EditError, TextBlock, content_streams, joined, page_dict, rewrite_block, text_blocks, text_lines, translate_blocks,
};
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
/// A paragraph split over two pages has at least this many rows on each.
const MIN_ROWS: usize = 2;
/// A page that ends this much of its height above the pages around it ends short: the last page
/// of a chapter.
const SHORT: f64 = 0.2;
/// Pages whose boxes differ by more than this (points) are not of one layout.
const SAME_SIZE: f64 = 1.0;
/// Left and right pages are lined up when their text starts no farther apart than this.
const MAX_MIRROR: f64 = 72.0;
/// A thing this much of the page's width and height is a background.
const BACKGROUND: f64 = 0.9;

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
}

impl Body {
    /// Whether the page sets text in columns side by side: two paragraphs of several rows that
    /// stand level with each other, one to the right of the other. Its bands (a row across the
    /// page) are no bands of one flow of text then, and moving them between pages loses text.
    fn in_columns(&self) -> bool {
        let tall: Vec<[f64; 4]> =
            self.things.iter().filter(|(t, _)| matches!(t, Thing::Paragraph(_))).map(|(_, r)| *r).filter(|r| r[3] - r[1] > 40.0).collect();
        tall.iter().enumerate().any(|(i, a)| {
            tall[i + 1..].iter().any(|b| {
                let level = a[3].min(b[3]) - a[1].max(b[1]);
                level > 0.5 * (a[3] - a[1]).min(b[3] - b[1]) && (a[2] <= b[0] + 1.0 || b[2] <= a[0] + 1.0)
            })
        })
    }

    fn lowest(&self) -> Option<f64> {
        self.things.iter().map(|(_, r)| r[1]).reduce(f64::min)
    }
}

/// The page's box, or `None` when the page is turned (`/Rotate`): its rows don't run across it.
fn upright_box(doc: &Document, page: usize) -> Result<Option<[f64; 4]>, EditError> {
    let p = page_dict(doc, page)?;
    let turned = p.dict.get(b"Rotate").map(|r| doc.resolve(r)).and_then(|r| r.as_f64()).is_some_and(|r| r.rem_euclid(360.0).abs() > 0.01);
    let read = |key: &[u8]| {
        let array = p.dict.get(key).map(|b| doc.resolve(b))?;
        let nums: Vec<f64> = array.as_array()?.iter().filter_map(|v| doc.resolve(v).as_f64()).collect();
        (nums.len() == 4).then(|| [nums[0].min(nums[2]), nums[1].min(nums[3]), nums[0].max(nums[2]), nums[1].max(nums[3])])
    };
    Ok(if turned { None } else { read(b"CropBox").or_else(|| read(b"MediaBox")) })
}

fn body(doc: &Document, page: usize, media: [f64; 4]) -> Result<Body, EditError> {
    let blocks = text_blocks(doc, page)?;
    let height = media[3] - media[1];
    let fixed = furniture_where(doc, page, &blocks, true);
    let middle = (media[1] + media[3]) / 2.0;
    let (mut head, mut foot, mut foot_end) = (None::<f64>, None::<f64>, None::<f64>);
    for i in &fixed {
        let r = blocks[*i].rect;
        if (r[1] + r[3]) / 2.0 >= middle {
            head = Some(head.map_or(r[1], |h| h.min(r[1])));
        } else {
            foot = Some(foot.map_or(r[3], |f| f.max(r[3])));
            foot_end = Some(foot_end.map_or(r[1], |f| f.min(r[1])));
        }
    }
    let width = media[2] - media[0];
    // In the body: its middle under the header, on the page (or pushed under its lower edge by an
    // overflow), and no background. What is drawn beside the footer belongs to the footer; text
    // that is not the footer itself is body text wherever an overflow pushed it.
    let placed = |r: [f64; 4]| {
        let centre = (r[1] + r[3]) / 2.0;
        let background = r[2] - r[0] >= width * BACKGROUND && r[3] - r[1] >= height * BACKGROUND;
        head.is_none_or(|h| centre < h) && r[3] > media[1] - height && r[1] < media[3] && !background
    };
    let by_footer = |r: [f64; 4]| {
        let centre = (r[1] + r[3]) / 2.0;
        foot.zip(foot_end).is_some_and(|(top, end)| centre <= top && centre >= end - FOOT_ZONE)
    };
    // What is drawn beside the footer belongs to it when a page around draws the like at that
    // height (a rule or an ornament by the page number); a shape an overflow pushed down there
    // does not repeat. The pages around are read only when something lies there.
    let around = std::cell::OnceCell::new();
    let repeats = |r: [f64; 4]| {
        let others: &Vec<[f64; 4]> = around.get_or_init(|| {
            let mut out = Vec::new();
            for p in [page.checked_sub(2), page.checked_sub(1), Some(page + 1), Some(page + 2)].into_iter().flatten() {
                out.extend(page_paths(doc, p).unwrap_or_default().into_iter().map(|path| path.rect));
                let added: BTreeSet<_> = crate::added_on(doc, p).into_iter().map(|a| a.obj).collect();
                out.extend(
                    crate::images::selectable_images(doc, p, &added).unwrap_or_default().into_iter().filter_map(|(_, image)| image.visible_rect),
                );
            }
            out
        });
        // The same size at the same height; left and right pages mirror each other.
        others.iter().any(|o| (o[1] - r[1]).abs() < 2.0 && (o[3] - r[3]).abs() < 2.0 && ((o[2] - o[0]) - (r[2] - r[0])).abs() < 2.0)
    };
    let in_body = |r: [f64; 4]| placed(r) && !(by_footer(r) && repeats(r));
    let mut things = Vec::new();
    for (i, b) in blocks.iter().enumerate() {
        if !fixed.contains(&i) && placed(b.rect) {
            things.push((Thing::Paragraph(i), b.rect));
        }
    }
    let added: BTreeSet<_> = crate::added_on(doc, page).into_iter().map(|a| a.obj).collect();
    for (i, image) in crate::images::selectable_images(doc, page, &added)? {
        if let Some(r) = image.visible_rect.filter(|r| in_body(*r)) {
            things.push((Thing::Picture(i), r));
        }
    }
    let paths = page_paths(doc, page)?;
    // The page's own shapes, and those an earlier pull put here; not those of added items and marks.
    let streams = content_streams(doc, &page_dict(doc, page)?.dict)?;
    let pieces = joined(&streams);
    let ops = pieces.parse().ops;
    let own = |op: &usize| ops.get(*op).and_then(|o| streams.get(pieces.pieces_of(o).0)).is_some_and(|s| crate::place::is_own(doc, &s.entry));
    let mut clips = Vec::new();
    for (i, p) in paths.iter().enumerate() {
        // An underline goes with its text.
        if p.rule || !p.ops.iter().all(own) || !own(&p.paint) {
            continue;
        }
        if !p.painted {
            clips.push(i);
        } else if in_body(p.rect) {
            things.push((Thing::Path(i), p.rect));
        }
    }
    let wide = |b: &&TextBlock| b.rect[2] - b.rect[0] >= width * 0.4;
    let left = things
        .iter()
        .filter_map(|(t, _)| if let Thing::Paragraph(i) = t { blocks.get(*i) } else { None })
        .filter(wide)
        .map(|b| b.rect[0])
        .reduce(f64::min);
    Ok(Body { blocks, paths, things, clips, foot, left, media })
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
/// now), then pictures, then paragraphs, each found again by its text and box.
fn translate(doc: &mut Document, page: usize, body: &Body, things: &[Thing], clips: &[usize], offset: [f64; 2]) -> Result<(), EditError> {
    let moves: BTreeMap<usize, f64> = things
        .iter()
        .filter_map(|t| if let Thing::Path(i) = t { Some(*i) } else { None })
        .chain(clips.iter().copied())
        .map(|i| (i, -offset[1]))
        .collect();
    translate_paths(doc, page, &body.paths, &moves)?;
    let pictures: Vec<usize> = things.iter().filter_map(|t| if let Thing::Picture(i) = t { Some(*i) } else { None }).collect();
    if !pictures.is_empty() {
        translate_images(doc, page, &pictures, offset)?;
    }
    let paragraphs: Vec<usize> = things.iter().filter_map(|t| if let Thing::Paragraph(i) = t { Some(*i) } else { None }).collect();
    if !paragraphs.is_empty() {
        let now = text_blocks(doc, page)?;
        let found = paragraphs
            .iter()
            .map(|i| {
                BlockKey::of(&body.blocks[*i])
                    .find(&now, *i)
                    .ok_or_else(|| EditError::Invalid("a paragraph of the next page could not be moved".into()))
            })
            .collect::<Result<Vec<_>, _>>()?;
        translate_blocks(doc, page, &found, offset)?;
    }
    Ok(())
}

/// Takes `things` off `page`.
fn remove(doc: &mut Document, page: usize, body: &Body, things: &[Thing]) -> Result<(), EditError> {
    let paths: Vec<usize> = things.iter().filter_map(|t| if let Thing::Path(i) = t { Some(*i) } else { None }).collect();
    super::push::delete_paths(doc, page, &body.paths, &paths)?;
    // A deleted picture renumbers those after it: from the last to the first.
    let mut pictures: Vec<usize> = things.iter().filter_map(|t| if let Thing::Picture(i) = t { Some(*i) } else { None }).collect();
    pictures.sort_unstable_by(|a, b| b.cmp(a));
    for i in pictures {
        change_image(doc, page, i, &ImageChange::Delete)?;
    }
    // A deleted paragraph can renumber the others: each is found again by its text and box.
    for t in things {
        let Thing::Paragraph(i) = t else { continue };
        let now = text_blocks(doc, page)?;
        if let Some(found) = BlockKey::of(&body.blocks[*i]).find(&now, *i) {
            rewrite_block(doc, page, found, Some(""), &BlockStyle::default())?;
        }
    }
    Ok(())
}

/// A row of a paragraph: its top and bottom, the operators that show it, and their boxes.
struct Row {
    top: f64,
    bottom: f64,
    shows: Vec<(usize, [f64; 4])>,
}

/// The rows of the paragraph a band is, from the top down, when the band is one upright paragraph
/// of rows one under the other that can be split between two pages.
fn rows_to_split(doc: &Document, page: usize, body: &Body, band: &[usize]) -> Result<Option<Vec<Row>>, EditError> {
    let [only] = band else { return Ok(None) };
    let Thing::Paragraph(index) = body.things[*only].0 else {
        return Ok(None);
    };
    let block = &body.blocks[index];
    if block.rows.len() < 2 * MIN_ROWS || block.rotation.abs() > 0.01 || block.invisible {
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

/// Whether `page` ends well above the pages around it, as the last page of a chapter does (or
/// has nothing on it). What comes after such a page starts on a page of its own: when the page
/// gives its first things to the page before it, it is not filled up again from the page after.
pub fn page_ends_short(doc: &Document, page: usize) -> Result<bool, EditError> {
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
    pull(doc, page, None)
}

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
fn floor(doc: &Document, page: usize, here: &Body) -> Result<Option<f64>, EditError> {
    let height = (here.media[3] - here.media[1]).max(0.0);
    let low = match super::page_margins(doc, page) {
        Some([_, _, bottom, _]) => bottom,
        None => {
            let last = pdfcraft_model::pages(doc).len().saturating_sub(1);
            let ends = ends_around(doc, page, here.media, &[page])?;
            let lowest = ends.iter().map(|(_, low)| *low).reduce(f64::min);
            let told = ends.iter().any(|(p, low)| *p != last && *low <= height * SHORT);
            let default = DEFAULT_BOTTOM_MARGIN.min(height * 0.1);
            match lowest {
                Some(low) if told => low,
                Some(low) => low.min(default),
                None => default,
            }
        }
    };
    Ok(Some((here.media[1] + low).max(here.foot.map_or(f64::NEG_INFINITY, |f| f + FOOT_GAP))))
}

/// The first band of `rows` that ends under `limit`: it and those after it overflow.
fn overflow(rows: &[(Vec<usize>, f64, f64)], limit: f64) -> Option<usize> {
    rows.iter().position(|(_, _, bottom)| *bottom < limit - 0.5)
}

/// How many leading rows of band 0 stay above `limit` when band 0 itself overflows and is a single
/// splittable paragraph (leaving at least [`MIN_ROWS`] rows on each side).
fn split_first_band(doc: &Document, page: usize, here: &Body, band: &[usize], limit: f64) -> Result<Option<(Vec<Row>, usize)>, EditError> {
    let Some(para) = rows_to_split(doc, page, here, band)? else {
        return Ok(None);
    };
    let fit = para.iter().take_while(|r| r.bottom >= limit - 0.5).count().min(para.len().saturating_sub(MIN_ROWS));
    Ok((fit >= MIN_ROWS).then_some((para, fit)))
}

/// Whether the content of `page` goes lower than the pages around it do (or below the default
/// bottom margin on a standalone page).
pub fn page_overflows(doc: &Document, page: usize) -> Result<bool, EditError> {
    let Some(media) = upright_box(doc, page)? else {
        return Ok(false);
    };
    let here = body(doc, page, media)?;
    if here.in_columns() {
        return Ok(false);
    }
    let Some(limit) = floor(doc, page, &here)? else {
        return Ok(false);
    };
    let rows = bands(&here.things);
    match overflow(&rows, limit) {
        Some(first) if first > 0 => Ok(true),
        Some(0) => Ok(split_first_band(doc, page, &here, &rows[0].0, limit)?.is_some()),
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
    let next = page + 1;
    let (Some(media), Ok(Some(next_media))) = (upright_box(doc, page)?, upright_box(doc, next)) else {
        return Ok(false);
    };
    if !same_size(media, next_media) {
        return Ok(false);
    }
    let here = body(doc, page, media)?;
    if here.in_columns() {
        return Ok(false);
    }
    let Some(limit) = floor(doc, page, &here)? else {
        return Ok(false);
    };
    let rows = bands(&here.things);
    let Some(first) = overflow(&rows, limit) else {
        return Ok(false);
    };
    if first == 0 {
        let Some((para, fit)) = split_first_band(doc, page, &here, &rows[0].0, limit)? else {
            return Ok(false);
        };
        let there = body(doc, next, next_media)?;
        let tail_top = para[fit].top;
        let tail_bottom = rows.get(1..).and_then(|rest| rest.last()).map_or(para[para.len() - 1].bottom, |r| r.2);
        let land = landing(doc, next, &there, rows[0].1 - media[1]);
        let dx = match (here.left, there.left) {
            (Some(a), Some(b)) if (a - b).abs() <= MAX_MIRROR => b - a,
            _ => 0.0,
        };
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
        let mut work = doc.clone();
        let head_copied = copy_objects_with_paths(&work, page, &[], &head_shapes)?;
        let tail_copied = copy_objects_with_paths(&work, page, &targets, &tail_shapes)?;
        if let Some(lowest) = there.lowest() {
            let things: Vec<Thing> = there.things.iter().map(|(t, _)| *t).collect();
            let clips: Vec<usize> =
                there.clips.iter().copied().filter(|i| there.paths[*i].rect[3] <= land + 0.5 && there.paths[*i].rect[1] >= lowest - 0.5).collect();
            translate(&mut work, next, &there, &things, &clips, [0.0, -(tail_top - tail_bottom + DEFAULT_GAP)])?;
        }
        paste_objects(&mut work, next, &tail_copied, [dx, land - tail_top])?;
        remove(&mut work, page, &here, &removed)?;
        paste_objects(&mut work, page, &head_copied, [0.0, 0.0])?;
        *doc = work;
        return Ok(true);
    }
    let there = body(doc, next, next_media)?;
    let (top, bottom) = (rows[first].1, rows[rows.len() - 1].2);
    let [least, most] = gap_range(doc, page);
    let gap = (rows[first - 1].2 - top).max(0.0);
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
    let dx = match (here.left, there.left) {
        (Some(a), Some(b)) if (a - b).abs() <= MAX_MIRROR => b - a,
        _ => 0.0,
    };
    let mut work = doc.clone();
    let copied = copy_objects_with_paths(&work, page, &targets, &shapes)?;
    if let Some(lowest) = there.lowest() {
        let things: Vec<Thing> = there.things.iter().map(|(t, _)| *t).collect();
        let clips: Vec<usize> =
            there.clips.iter().copied().filter(|i| there.paths[*i].rect[3] <= land + 0.5 && there.paths[*i].rect[1] >= lowest - 0.5).collect();
        translate(&mut work, next, &there, &things, &clips, [0.0, -(top - bottom + gap.clamp(least, most))])?;
    }
    paste_objects(&mut work, next, &copied, [dx, land - top])?;
    remove(&mut work, page, &here, &moved)?;
    // The rows of the first band that fit above the limit come back.
    pull(&mut work, page, Some((limit - media[1], gap)))?;
    *doc = work;
    Ok(true)
}

/// [`pull_from_next_page`]; with `fixed`, the room ends that high above the page's lower edge
/// instead of where the pages around end, and the first band lands that far under the page's
/// last thing (what an overflow just moved away comes back to where it was).
fn pull(doc: &mut Document, page: usize, fixed: Option<(f64, f64)>) -> Result<bool, EditError> {
    let next = page + 1;
    let (Some(media), Ok(Some(next_media))) = (upright_box(doc, page)?, upright_box(doc, next)) else {
        return Ok(false);
    };
    if !same_size(media, next_media) {
        return Ok(false);
    }
    let here = body(doc, page, media)?;
    let there = body(doc, next, next_media)?;
    if here.in_columns() || there.in_columns() {
        return Ok(false);
    }
    let rows = bands(&there.things);
    let Some((_, first_top, first_bottom)) = rows.first().cloned() else {
        return Ok(false);
    };
    let [least, most] = gap_range(doc, page);
    let gap = match fixed {
        Some((_, gap)) => gap,
        None => match rows.get(1) {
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
        let first_rows = rows_to_split(doc, next, &there, &rows[0].0)?;
        if first_rows.is_none_or(|r| first_top - r[MIN_ROWS - 1].bottom + gap > end - floor + 0.5) {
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
            [from_foot(&here), from_foot(&there), around].into_iter().flatten().reduce(f64::min)
        }
    };
    let Some(lowest) = lowest else {
        return Ok(false);
    };
    let limit = (media[1] + lowest).max(here.foot.map_or(f64::NEG_INFINITY, |f| f + FOOT_GAP));
    let room = end - limit;
    let count = rows.iter().take_while(|(_, _, bottom)| first_top - bottom + gap <= room + 0.5).count();
    // The band after those, when it is a paragraph alone, gives its first rows.
    let split = match rows.get(count) {
        Some((band, ..)) => rows_to_split(doc, next, &there, band)?.and_then(|para| {
            let fit = para.iter().take_while(|r| first_top - r.bottom + gap <= room + 0.5).count().min(para.len() - MIN_ROWS);
            (fit >= MIN_ROWS).then_some((there.things[band[0]].0, para, fit))
        }),
        None => None,
    };
    if count == 0 && split.is_none() {
        return Ok(false);
    }
    let moved: Vec<Thing> = rows[..count].iter().flat_map(|(members, ..)| members.iter().map(|i| there.things[*i].0)).collect();
    let dx = match (here.left, there.left) {
        (Some(a), Some(b)) if (a - b).abs() <= MAX_MIRROR => a - b,
        _ => 0.0,
    };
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
    let mut work = doc.clone();
    // A split paragraph: its first rows go with the rest; its other rows are drawn again where
    // they are, as a paragraph of their own, and the paragraph itself is taken off.
    let mut rest = None;
    if let Some((paragraph, para, fit)) = &split {
        shapes.extend(para[..*fit].iter().flat_map(|r| r.shows.iter().copied()));
        let tail: Vec<(usize, [f64; 4])> = para[*fit..].iter().flat_map(|r| r.shows.iter().copied()).collect();
        rest = Some(copy_objects_with_paths(&work, next, &[], &tail)?);
        removed.push(*paragraph);
    }
    let copied = copy_objects_with_paths(&work, next, &targets, &shapes)?;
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
        let rise = first_top - top;
        let after = body(&work, next, next_media)?;
        let lowest = after.lowest().unwrap_or(next_media[1]);
        // What is left, as the page numbers it now, and the clips that lie among it.
        let things: Vec<Thing> = after.things.iter().map(|(t, _)| *t).collect();
        let clips: Vec<usize> =
            after.clips.iter().copied().filter(|i| after.paths[*i].rect[3] <= *top + 0.5 && after.paths[*i].rect[1] >= lowest - 0.5).collect();
        if rise > 0.01 && !things.is_empty() {
            translate(&mut work, next, &after, &things, &clips, [0.0, rise])?;
        }
    }
    *doc = work;
    Ok(true)
}
