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

/// The margins of `page` in points, from its own edges: top, right, bottom, left. `None` when the
/// page says none, or what it says is no margin of a page of its size.
pub fn page_margins(doc: &Document, page: usize) -> Option<[f64; 4]> {
    margins_of(doc, &pdfcraft_model::page(doc, page)?)
}

fn margins_of(doc: &Document, page: &pdfcraft_model::Page) -> Option<[f64; 4]> {
    let inner = |d: &Dict, key: &[u8]| d.get(key).map(|o| doc.resolve(o)).and_then(|o| o.as_dict().cloned());
    let private = inner(&inner(&inner(&page.dict, b"PieceInfo")?, OWNER)?, b"Private")?;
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
        let target = page_dict(&work, page)?;
        let mut info = target.dict.get(b"PieceInfo").map(|o| work.resolve(o)).and_then(|o| o.as_dict().cloned()).unwrap_or_default();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        let stamp = Object::String(pdfcraft_cos::PdfString::literal(pdf_date(now).into_bytes()));
        let mut private = Dict::new();
        private.set(KEY.to_vec(), Object::Array(margins.iter().map(|m| Object::Real(*m)).collect()));
        let mut own = Dict::new();
        own.set(b"LastModified".to_vec(), stamp.clone());
        own.set(b"Private".to_vec(), Object::Dict(private));
        info.set(OWNER.to_vec(), Object::Dict(own));
        work.update_dict(target.obj, |d| {
            d.set(b"PieceInfo".to_vec(), Object::Dict(info));
            // §14.5: a page with `/PieceInfo` says when it last changed.
            d.set(b"LastModified".to_vec(), stamp);
        })?;
    }
    *doc = work;
    Ok(())
}
