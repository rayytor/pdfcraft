//! Pages that are laid out as a whole (Dokuman): a page with a figure drawn among its text, or
//! with footnotes at its foot, was set page by page. Text that overflows it does not go on to the
//! next page: moved there band by band, a paper's diagrams came apart, its footnotes landed in
//! the middle of the next page, and that page overflowed in turn, to the end of the paper.
//! A page of plain text, with or without tables, flows (see [`super::pull`]).

use pdfcraft_content::Op;
use pdfcraft_cos::{Document, Object};

use super::push::{furniture_where, page_paths, transformations};
use super::{EditError, content_streams, joined, page_dict, text_blocks};

/// A curved or slanted shape at least this long (points) is part of a figure: smaller ones are
/// bullets, tick marks and the corners of a sign.
const FIGURE: f64 = 18.0;
/// A line that rises or falls by less than this (points) is level or upright.
const SLANT: f64 = 2.0;
/// The rule over the footnotes is at least this long (points)...
const NOTE_RULE: f64 = 30.0;
/// ... and at most this part of the text's width: a longer one parts the text or belongs to a table.
const NOTE_RULE_SHARE: f64 = 0.6;
/// Footnotes are set at least this much smaller than the text (points).
const NOTE_SMALLER: f64 = 0.7;

/// Whether `page` draws a figure among its text (a curved or slanted shape of its own content,
/// not one of its background), or has footnotes under a short rule at its foot.
pub fn page_is_laid_out(doc: &Document, page: usize) -> Result<bool, EditError> {
    let p = page_dict(doc, page)?;
    let crop = p.crop(doc);
    let (width, height) = (crop[2] - crop[0], crop[3] - crop[1]);
    let paths = page_paths(doc, page)?;
    let streams = content_streams(doc, &p.dict)?;
    let ops = super::held::ops(&joined(&streams));
    let ctms = transformations(&ops);
    let slanted = |indexes: &[usize]| {
        let mut at: Option<(f64, f64)> = None;
        indexes.iter().filter_map(|i| ops.get(*i).zip(ctms.get(*i))).any(|(op, ctm): (&Op, _)| {
            let nums: Vec<f64> = op.operands.iter().filter_map(Object::as_f64).collect();
            let to = match (op.op.as_slice(), nums.as_slice()) {
                (b"c" | b"v" | b"y", _) => return true,
                (b"m" | b"l", [x, y]) => ctm.apply(*x, *y),
                _ => return false,
            };
            let from = at.replace(to);
            op.is("l") && from.is_some_and(|(x, y)| (to.0 - x).abs() > SLANT && (to.1 - y).abs() > SLANT)
        })
    };
    let shown = |r: [f64; 4]| r[0] < crop[2] && r[2] > crop[0] && r[1] < crop[3] && r[3] > crop[1];
    let figure = paths.iter().filter(|p| p.painted && !p.rule && shown(p.rect)).any(|p| {
        let (w, h) = (p.rect[2] - p.rect[0], p.rect[3] - p.rect[1]);
        w.max(h) >= FIGURE && !(w > width * 0.9 && h > height * 0.9) && slanted(&p.ops)
    });
    if figure {
        return Ok(true);
    }
    let blocks = text_blocks(doc, page)?;
    let fixed = furniture_where(doc, page, &blocks, true);
    let body: Vec<_> = blocks.iter().enumerate().filter(|(i, b)| !fixed.contains(i) && b.rotation.abs() < 0.01).map(|(_, b)| b).collect();
    let (Some(left), Some(right)) = (body.iter().map(|b| b.rect[0]).reduce(f64::min), body.iter().map(|b| b.rect[2]).reduce(f64::max)) else {
        return Ok(false);
    };
    let note_rule = |r: [f64; 4]| {
        let (w, h) = (r[2] - r[0], r[3] - r[1]);
        let level = h < SLANT && w >= NOTE_RULE && w <= (right - left) * NOTE_RULE_SHARE && r[1] < (crop[1] + crop[3]) / 2.0;
        let size = |under: bool| {
            let side = body.iter().filter(|b| if under { b.rect[3] <= r[1] + SLANT } else { b.rect[1] >= r[3] - SLANT });
            // The size most of the letters there have.
            let mut sizes: Vec<(f64, usize)> = side.map(|b| (b.size, b.text.chars().count())).collect();
            sizes.sort_by(|a, b| a.0.total_cmp(&b.0));
            let half = sizes.iter().map(|(_, n)| n).sum::<usize>() / 2;
            let mut seen = 0;
            sizes
                .iter()
                .find(|(_, n)| {
                    seen += n;
                    seen > half
                })
                .map(|(size, _)| *size)
        };
        // The first thing under it starts at its left end.
        let starts = body.iter().filter(|b| b.rect[3] <= r[1] + SLANT).max_by(|a, b| a.rect[3].total_cmp(&b.rect[3]));
        level
            && starts.is_some_and(|b| b.rect[0] - r[0] < b.size * 3.0 && r[0] - b.rect[0] < b.size && r[1] - b.rect[3] < b.size * 2.0)
            && size(true).zip(size(false)).is_some_and(|(notes, text)| notes <= text - NOTE_SMALLER)
    };
    // Word processors draw that rule as a row of dashes.
    let dashes = |b: &&&super::TextBlock| {
        let text = b.text.trim();
        text.chars().count() >= 4 && text.chars().all(|c| matches!(c, '-' | '_' | '\u{2010}'..='\u{2015}'))
    };
    let drawn = paths.iter().filter(|p| p.painted && !p.rule).map(|p| p.rect);
    Ok(drawn.chain(body.iter().filter(dashes).map(|b| [b.rect[0], b.rect[1], b.rect[2], b.rect[1]])).any(note_rule))
}
