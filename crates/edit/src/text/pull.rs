//! Content comes back from the next page (Dokuman): when a page ends higher than it may (text was
//! deleted and what lay under it moved up), the first things of the next page move over into the
//! room, and the rest of that page moves up by as much, as a word processor's pages do.
//!
//! Things are taken in bands from the top of the next page down (a band is everything whose
//! heights overlap: a list item with its number and box, a picture with the labels on it, a table
//! with its rules). Only whole bands move, as many as fit; a paragraph is never split in two.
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

use super::push::{PagePath, furniture, page_paths, translate_paths};
use super::{BlockKey, BlockStyle, EditError, TextBlock, content_streams, joined, page_dict, rewrite_block, text_blocks, translate_blocks};
use crate::images::{ImageChange, change_image, translate_images};
use crate::objects::{ObjectKind, ObjectTarget, copy_objects_with_paths, paste_objects};

/// A band lands no nearer than this to the thing above it, and no farther (points).
const GAP: [f64; 2] = [4.0, 24.0];
/// The gap when the next page has one band only.
const DEFAULT_GAP: f64 = 12.0;
/// The room ends this far above the page's footer at the least (points).
const FOOT_GAP: f64 = 2.0;
/// How many pages before and after tell how low text goes.
const AROUND: usize = 2;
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
    let fixed = furniture(doc, page, &blocks);
    let middle = (media[1] + media[3]) / 2.0;
    let (mut head, mut foot) = (None::<f64>, None::<f64>);
    for i in &fixed {
        let r = blocks[*i].rect;
        if (r[1] + r[3]) / 2.0 >= middle {
            head = Some(head.map_or(r[1], |h| h.min(r[1])));
        } else {
            foot = Some(foot.map_or(r[3], |f| f.max(r[3])));
        }
    }
    let (width, height) = (media[2] - media[0], media[3] - media[1]);
    // In the body: its middle between the header and the footer, on the page, and no background.
    let in_body = |r: [f64; 4]| {
        let centre = (r[1] + r[3]) / 2.0;
        let background = r[2] - r[0] >= width * BACKGROUND && r[3] - r[1] >= height * BACKGROUND;
        head.is_none_or(|h| centre < h) && foot.is_none_or(|f| centre > f) && r[3] > media[1] && r[1] < media[3] && !background
    };
    let mut things = Vec::new();
    for (i, b) in blocks.iter().enumerate() {
        if !fixed.contains(&i) && in_body(b.rect) {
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
    let own = |op: &usize| {
        ops.get(*op)
            .and_then(|o| streams.get(pieces.pieces_of(o).0))
            .is_some_and(|s| crate::place::stream_tag(doc, &s.entry).is_none_or(|tag| tag == "Pasted"))
    };
    let mut clips = Vec::new();
    for (i, p) in paths.iter().enumerate() {
        if !p.ops.iter().all(own) || !own(&p.paint) {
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

fn same_size(a: [f64; 4], b: [f64; 4]) -> bool {
    (a[2] - a[0] - (b[2] - b[0])).abs() <= SAME_SIZE && (a[3] - a[1] - (b[3] - b[1])).abs() <= SAME_SIZE
}

/// How low the pages around `page` go (`AROUND` each way, of its size, without `skip`), from
/// each page's own lower edge.
fn lowest_around(doc: &Document, page: usize, media: [f64; 4], skip: &[usize]) -> Result<Option<f64>, EditError> {
    let mut lowest = None::<f64>;
    for p in (page.saturating_sub(AROUND)..=page + AROUND).filter(|p| !skip.contains(p)) {
        let Ok(Some(m)) = upright_box(doc, p) else { continue };
        if same_size(media, m)
            && let Some(y) = body(doc, p, m)?.lowest()
        {
            lowest = Some(lowest.map_or(y - m[1], |l| l.min(y - m[1])));
        }
    }
    Ok(lowest)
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
    let next = page + 1;
    let (Some(media), Ok(Some(next_media))) = (upright_box(doc, page)?, upright_box(doc, next)) else {
        return Ok(false);
    };
    if !same_size(media, next_media) {
        return Ok(false);
    }
    let here = body(doc, page, media)?;
    let there = body(doc, next, next_media)?;
    let rows = bands(&there.things);
    let Some((_, first_top, first_bottom)) = rows.first().cloned() else {
        return Ok(false);
    };
    let gap = rows.get(1).map_or(DEFAULT_GAP, |(_, top, _)| first_bottom - top).clamp(GAP[0], GAP[1]);
    // With nothing left on the page, the first band lands as high as it was on its own.
    let end = here.lowest().unwrap_or(first_top - next_media[1] + media[1] + gap);
    // The first band does not fit even in all the room there can be: no need to read more pages.
    let floor = here.foot.map_or(media[1], |f| f + FOOT_GAP);
    if first_top - first_bottom + gap > end - floor + 0.5 {
        return Ok(false);
    }
    // Heights are compared from each page's own lower edge.
    let from_foot = |b: &Body| b.lowest().map(|y| y - b.media[1]);
    let around = lowest_around(doc, page, media, &[page, next])?;
    let lowest = [from_foot(&here), from_foot(&there), around].into_iter().flatten().reduce(f64::min);
    let Some(lowest) = lowest else {
        return Ok(false);
    };
    let limit = (media[1] + lowest).max(here.foot.map_or(f64::NEG_INFINITY, |f| f + FOOT_GAP));
    let room = end - limit;
    let count = rows.iter().take_while(|(_, _, bottom)| first_top - bottom + gap <= room + 0.5).count();
    if count == 0 {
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
    let shapes: Vec<(usize, [f64; 4])> =
        moved.iter().filter_map(|t| if let Thing::Path(i) = t { Some((there.paths[*i].paint, there.paths[*i].rect)) } else { None }).collect();
    let mut work = doc.clone();
    let copied = copy_objects_with_paths(&work, next, &targets, &shapes)?;
    paste_objects(&mut work, page, &copied, [dx, dy])?;
    remove(&mut work, next, &there, &moved)?;
    // The rest of the next page moves up to where its first band began.
    if let Some((_, top, _)) = rows.get(count) {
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
