//! A page's margins (Dokuman): where its text may go, kept in the page's `/PieceInfo` (§14.5, the
//! place for a program's own data about a page). A PDF has no margins of its own: for a document
//! that came from elsewhere they are read off the pages around (see [`super::pull`]). A document
//! being written has no full pages around to read them off, so the program that starts one says
//! what they are.

use pdfcraft_cos::{Dict, Document, Object, pdf_date};

use super::{EditError, page_dict};

/// The name the data is kept under in `/PieceInfo`.
const OWNER: &[u8] = b"Dokuman";
const KEY: &[u8] = b"Margins";
/// How low the page's content went before text was pushed on from it ([`page_foot`]).
const FOOT: &[u8] = b"Foot";
/// Where each paragraph stood that moved on from the page ([`came_from`]).
const GAPS: &[u8] = b"Gaps";
/// What the page after it began with before that ([`opened_with`]).
const OPENED: &[u8] = b"Opened";

/// The margins of `page` in points, from its own edges: top, right, bottom, left. `None` when the
/// page says none, or what it says is no margin of a page of its size.
pub fn page_margins(doc: &Document, page: usize) -> Option<[f64; 4]> {
    margins_of(doc, &pdfcraft_model::page(doc, page)?)
}

/// What the program keeps with a page whose dictionary is `page`.
fn private(doc: &Document, page: &Dict) -> Option<Dict> {
    let inner = |d: &Dict, key: &[u8]| d.get(key).map(|o| doc.resolve(o)).and_then(|o| o.as_dict().cloned());
    inner(&inner(&inner(page, b"PieceInfo")?, OWNER)?, b"Private")
}

/// How low (points above its lower edge) the content of `page` went before text overflowed it and moved on
/// to the next page: what comes back may go as low. The pages around may end higher, and the page
/// itself does once its text is shorter.
pub(super) fn page_foot(doc: &Document, page: usize) -> Option<f64> {
    private(doc, &pdfcraft_model::page(doc, page)?.dict)?.get(FOOT)?.as_f64().filter(|v| v.is_finite())
}

/// Keeps `foot` as [`page_foot`] of `page`, unless the page went lower before.
pub(super) fn keep_page_foot(doc: &mut Document, page: usize, foot: f64) -> Result<(), EditError> {
    if !foot.is_finite() || page_foot(doc, page).is_some_and(|known| known <= foot) {
        return Ok(());
    }
    keep(doc, page, FOOT, Object::Real(foot))
}

/// Where a paragraph stood before it moved on to the next page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct CameFrom {
    /// How far under what was above it.
    pub gap: f64,
    /// How far across it went when it moved.
    pub across: f64,
}

/// Where paragraph number `id` stood on `page` before it moved on to the next page: there it stands again
/// when it comes back.
pub(super) fn came_from(doc: &Document, page: usize, id: u64) -> Option<CameFrom> {
    gaps(doc, page).into_iter().find(|(known, _)| *known == id).map(|(_, from)| from)
}

/// Keeps `from` as [`came_from`] of paragraph number `id` with `page`.
pub(super) fn keep_came_from(doc: &mut Document, page: usize, id: u64, from: CameFrom) -> Result<(), EditError> {
    /// So many paragraphs are remembered, the latest ones.
    const MOST: usize = 32;
    let Ok(number) = i64::try_from(id) else { return Ok(()) };
    let mut all: Vec<(u64, CameFrom)> = gaps(doc, page).into_iter().filter(|(known, _)| *known != id).collect();
    all.drain(..all.len().saturating_sub(MOST - 1));
    let entry = |id: i64, from: CameFrom| [Object::Int(id), Object::Real(from.gap), Object::Real(from.across)];
    let mut list: Vec<Object> = all.into_iter().filter_map(|(id, from)| Some(entry(i64::try_from(id).ok()?, from))).flatten().collect();
    list.extend(entry(number, from));
    keep(doc, page, GAPS, Object::Array(list))
}

fn gaps(doc: &Document, page: usize) -> Vec<(u64, CameFrom)> {
    let list = pdfcraft_model::page(doc, page).and_then(|p| private(doc, &p.dict)).and_then(|d| d.get(GAPS).cloned());
    let Some(Object::Array(list)) = list else { return Vec::new() };
    let number = |o: &Object| o.as_f64().filter(|v| v.is_finite());
    let (entries, _) = list.as_chunks::<3>();
    entries
        .iter()
        .filter_map(|[id, gap, across]| Some((u64::try_from(id.as_int()?).ok()?, CameFrom { gap: number(gap)?, across: number(across)? })))
        .collect()
}

/// What the page after a page opened with before text of that page moved on to it: the paragraph's number,
/// and how high its box went (above the lower edge of its page).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Opened {
    pub(super) id: u64,
    pub(super) top: f64,
}

/// What the page after `page` opened with before text of `page` moved on to it.
pub(super) fn opened_with(doc: &Document, page: usize) -> Option<Opened> {
    let private = private(doc, &pdfcraft_model::page(doc, page)?.dict)?;
    let [id, top] = private.get(OPENED)?.as_array()?.as_slice() else { return None };
    Some(Opened { id: u64::try_from(id.as_int()?).ok()?, top: top.as_f64().filter(|t| t.is_finite())? })
}

/// Keeps `opened` as [`opened_with`] of `page`; `None` once all that moved on is back.
pub(super) fn keep_opened_with(doc: &mut Document, page: usize, opened: Option<Opened>) -> Result<(), EditError> {
    let value = match opened.map(|o| (i64::try_from(o.id), o.top)) {
        Some((Ok(id), top)) => Object::Array(vec![Object::Int(id), Object::Real(top)]),
        _ if opened_with(doc, page).is_none() => return Ok(()),
        _ => Object::Null,
    };
    keep(doc, page, OPENED, value)
}

/// Keeps `value` under `key` with `page`. Nothing that is drawn changes.
fn keep(doc: &mut Document, page: usize, key: &[u8], value: Object) -> Result<(), EditError> {
    let target = page_dict(doc, page)?;
    let mut info = target.dict.get(b"PieceInfo").map(|o| doc.resolve(o)).and_then(|o| o.as_dict().cloned()).unwrap_or_default();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    let stamp = Object::String(pdfcraft_cos::PdfString::literal(pdf_date(now).into_bytes()));
    let mut private = private(doc, &target.dict).unwrap_or_default();
    private.set(key.to_vec(), value);
    let mut own = Dict::new();
    own.set(b"LastModified".to_vec(), stamp.clone());
    own.set(b"Private".to_vec(), Object::Dict(private));
    info.set(OWNER.to_vec(), Object::Dict(own));
    doc.update_dict(target.obj, |d| {
        d.set(b"PieceInfo".to_vec(), Object::Dict(info));
        // §14.5: a page with `/PieceInfo` says when it last changed.
        d.set(b"LastModified".to_vec(), stamp);
    })?;
    Ok(())
}

fn margins_of(doc: &Document, page: &pdfcraft_model::Page) -> Option<[f64; 4]> {
    let private = private(doc, &page.dict)?;
    let list = private.get(KEY).map(|o| doc.resolve(o))?;
    let numbers: Vec<f64> = list.as_array()?.iter().filter_map(|v| doc.resolve(v).as_f64()).collect();
    let margins: [f64; 4] = numbers.try_into().ok()?;
    let [x0, y0, x1, y1] = page.crop(doc);
    fits(margins, (x1 - x0).abs(), (y1 - y0).abs()).then_some(margins)
}

/// How far from the page's left and right edges a line that grows stops: its margins, or 36 pt
/// (half an inch) where it says none.
pub(crate) fn side_margins(doc: &Document, page: &pdfcraft_model::Page) -> [f64; 2] {
    margins_of(doc, page).map_or([36.0, 36.0], |[_, right, _, left]| [left, right])
}

/// The left and right edges text on `page` runs between, for a paragraph (box `rect`, `rows` rows)
/// the page's margins hold and that is laid out between them: a single row, or rows that nearly
/// fill the space (a row's last word leaves up to a fifth of it free). `None` for a page without
/// margins of its own, and for a paragraph laid out in a narrower box.
pub(crate) fn column(doc: &Document, page: &pdfcraft_model::Page, rect: [f64; 4], rows: usize) -> Option<[f64; 2]> {
    let [_, right, _, left] = margins_of(doc, page)?;
    let crop = page.crop(doc);
    let [l, r] = [crop[0] + left, crop[2] - right];
    let holds = rect[0] >= l - 1.0 && rect[2] <= r + 1.0;
    (holds && (rows == 1 || r - rect[2] <= (r - l) * 0.2)).then_some([l, r])
}

/// How far from the paragraph's left edge (`rect[0] + dx`) a word may run before it must break:
/// to the page's margin where the paragraph is laid out between margins (see [`column`]), for a
/// single line to the margin it grows up to, and for rows that fill a page's width to the width
/// of the widest of them. Infinity for the rest (a small box, where one word wider than it may
/// stand on a row of its own), and for a centred paragraph.
pub(crate) fn break_room(doc: &Document, page: &pdfcraft_model::Page, rect: [f64; 4], rows: usize, dx: f64, centred: bool) -> f64 {
    // A column of vertical text is much taller than wide: its glyphs advance down the page.
    let vertical = rows == 1 && rect[3] - rect[1] > 3.0 * (rect[2] - rect[0]);
    if centred || vertical {
        return f64::INFINITY;
    }
    if let Some([_, edge]) = column(doc, page, rect, rows) {
        return (edge - (rect[0] + dx)).max(1.0);
    }
    let crop = page.crop(doc);
    let [left, right] = side_margins(doc, page);
    let (text_left, text_right) = (crop[0] + left, crop[2] - right);
    let own = (rect[2] - rect[0]).max(1.0);
    if rows == 1 {
        (text_right - (rect[0] + dx)).max(own)
    } else if own >= 0.6 * (text_right - text_left) {
        own
    } else {
        f64::INFINITY
    }
}

/// [`column`] for the alignment asked for: a paragraph aligned left keeps its own indent, one that
/// was centred or at the right goes back to the margin.
pub(crate) fn alignment_column(
    doc: &Document,
    page: &pdfcraft_model::Page,
    rect: [f64; 4],
    rows: usize,
    style: &super::BlockStyle,
    centred: bool,
) -> Option<[f64; 2]> {
    use crate::added::Align;
    let align = style.align?;
    if style.width.is_some() || style.offset.is_some() || style.rotation.is_some() {
        return None;
    }
    let [l, r] = column(doc, page, rect, rows)?;
    let indented = !centred && rect[0] - l <= (r - l) * 0.2;
    match align {
        Align::Center | Align::Right => Some([l, r]),
        _ if indented => Some([rect[0].max(l), r]),
        _ => Some([l, r]),
    }
}

/// Whether `margins` leave room for text on a page `width` by `height` points.
fn fits([top, right, bottom, left]: [f64; 4], width: f64, height: f64) -> bool {
    [top, right, bottom, left].iter().all(|m| m.is_finite() && *m >= 0.0) && left + right < width && top + bottom < height
}

/// Keeps `margins` (top, right, bottom, left, in points) with each of `pages`. Nothing that is
/// drawn changes.
pub fn set_page_margins(doc: &mut Document, pages: &[usize], margins: [f64; 4]) -> Result<(), EditError> {
    let mut work = doc.clone();
    for &page in pages {
        let found = pdfcraft_model::page(&work, page).ok_or(EditError::NoSuchPage(page))?;
        let [x0, y0, x1, y1] = found.crop(&work);
        if !fits(margins, (x1 - x0).abs(), (y1 - y0).abs()) {
            return Err(EditError::Invalid("the margins leave no room on the page".into()));
        }
        keep(&mut work, page, KEY, Object::Array(margins.iter().map(|m| Object::Real(*m)).collect()))?;
    }
    *doc = work;
    Ok(())
}
