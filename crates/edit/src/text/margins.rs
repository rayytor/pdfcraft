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
