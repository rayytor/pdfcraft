//! Page boxes (ISO 32000-2 §14.11.2): Acrobat's Set Page Boxes and Crop, execution plan M4.4.
//!
//! The crop, bleed, trim and art boxes default to their "parent" box (crop → media; the others
//! → crop) and are clipped to the media box. Margins are measured inward from the media box in
//! default user space (unrotated), as Acrobat's dialog does.

use pdfcraft_cos::{Dict, Document, ObjRef, Object, Stream};

use crate::{OrganizeError, check, import_pages, walk};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageBox {
    Media,
    Crop,
    Bleed,
    Trim,
    Art,
}

impl PageBox {
    pub fn key(self) -> &'static [u8] {
        match self {
            PageBox::Media => b"MediaBox",
            PageBox::Crop => b"CropBox",
            PageBox::Bleed => b"BleedBox",
            PageBox::Trim => b"TrimBox",
            PageBox::Art => b"ArtBox",
        }
    }

    pub fn from_name(s: &str) -> Option<Self> {
        let lower = s.trim().to_ascii_lowercase();
        match lower.strip_suffix("box").unwrap_or(&lower) {
            "media" => Some(Self::Media),
            "crop" => Some(Self::Crop),
            "bleed" => Some(Self::Bleed),
            "trim" => Some(Self::Trim),
            "art" => Some(Self::Art),
            _ => None,
        }
    }
}

/// What to set a box to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BoxSpec {
    /// Back to its default (the parent box).
    Remove,
    /// An absolute rectangle in default user space.
    Rect([f64; 4]),
    /// Margins inward from the media box: left, bottom, right, top (points).
    Margins([f64; 4]),
}

/// Parses a 4-number PDF rectangle `[x0, y0, x1, y1]` into `[xmin, ymin, xmax, ymax]` when it has
/// finite coordinates and positive width and height.
fn rect_of(o: Option<&Object>, doc: &Document) -> Option<[f64; 4]> {
    let o = doc.resolve(o?);
    let v: Vec<f64> = o.as_array()?.iter().filter_map(|x| doc.resolve(x).as_f64()).collect();
    if v.len() != 4 || !v.iter().all(|x| x.is_finite()) {
        return None;
    }
    let r = [v[0].min(v[2]), v[1].min(v[3]), v[0].max(v[2]), v[1].max(v[3])];
    let (w, h) = (r[2] - r[0], r[3] - r[1]);
    (w > 0.0 && h > 0.0 && w.is_finite() && h.is_finite()).then_some(r)
}

/// Returns the coordinate-wise intersection of two normalized `[xmin, ymin, xmax, ymax]` rectangles.
fn intersect(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]
}

/// Clips rectangle `a` to `b`, returning `None` when their intersection has no positive area.
fn clip(a: [f64; 4], b: [f64; 4]) -> Option<[f64; 4]> {
    let r = intersect(a, b);
    (r[2] > r[0] && r[3] > r[1]).then_some(r)
}

/// The effective boxes of every page: media, crop, bleed, trim, art.
pub fn page_boxes(doc: &Document) -> Result<Vec<[[f64; 4]; 5]>, OrganizeError> {
    Ok(walk(doc)?
        .iter()
        .map(|(page, inherited)| {
            let obj = doc.get(*page);
            let d = obj.as_dict().cloned().unwrap_or_default();
            let own = |k: &[u8]| rect_of(d.get(k).or_else(|| inherited.get(k)), doc);
            let media = own(b"MediaBox").unwrap_or([0.0, 0.0, 612.0, 792.0]);
            let crop = own(b"CropBox").and_then(|c| clip(c, media)).unwrap_or(media);
            let child = |k: &[u8]| rect_of(d.get(k), doc).and_then(|c| clip(c, media)).unwrap_or(crop);
            [media, crop, child(b"BleedBox"), child(b"TrimBox"), child(b"ArtBox")]
        })
        .collect())
}

/// Set a box on `pages` (0-based). Margins apply to each page's own media box.
pub fn set_page_box(doc: &mut Document, pages: &[usize], which: PageBox, spec: BoxSpec) -> Result<(), OrganizeError> {
    let all = walk(doc)?;
    check(pages, all.len())?;
    let boxes = page_boxes(doc)?;
    let bad = |m: &str| OrganizeError::InvalidBox(m.to_string());
    if which == PageBox::Media && spec == BoxSpec::Remove {
        return Err(bad("the media box can't be removed"));
    }
    // Validate every page first so a failure changes nothing.
    let mut plan = Vec::new();
    for &i in pages {
        let media = boxes[i][0];
        let rect = match spec {
            BoxSpec::Remove => None,
            BoxSpec::Rect(r) => {
                if !r.iter().all(|x| x.is_finite()) {
                    return Err(bad("the rectangle is not a number"));
                }
                let r = [r[0].min(r[2]), r[1].min(r[3]), r[0].max(r[2]), r[1].max(r[3])];
                Some(if which == PageBox::Media { r } else { intersect(r, media) })
            }
            BoxSpec::Margins(m) => {
                if !m.iter().all(|x| x.is_finite() && *x >= 0.0) {
                    return Err(bad("margins must be zero or more"));
                }
                Some([media[0] + m[0], media[1] + m[1], media[2] - m[2], media[3] - m[3]])
            }
        };
        if let Some(r) = rect {
            let (w, h) = (r[2] - r[0], r[3] - r[1]);
            if !w.is_finite() || !h.is_finite() {
                return Err(bad("the rectangle is not a number"));
            }
            if w < 1.0 || h < 1.0 {
                return Err(bad(&format!("page {} would be smaller than a point", i + 1)));
            }
        }
        plan.push((i, all[i].0, rect, media));
    }
    for &(_, page, rect, _) in &plan {
        doc.update_dict(page, |d| match rect {
            Some(r) => d.set(which.key().to_vec(), Object::Array(r.iter().map(|v| Object::Real(*v)).collect())),
            None => {
                d.remove(which.key());
            }
        })?;
    }
    if spec == BoxSpec::Remove && which == PageBox::Crop {
        // An inherited crop box from an ancestor `/Pages` node would come back after removal:
        // pin the page's media box explicitly only when an ancestor still supplies a valid CropBox.
        let after = walk(doc)?;
        for &(i, page, _, media) in &plan {
            if after.get(i).and_then(|(_, inh)| rect_of(inh.get(b"CropBox"), doc)).is_some() {
                doc.update_dict(page, |d| d.set(b"CropBox".to_vec(), Object::Array(media.iter().map(|v| Object::Real(*v)).collect())))?;
            }
        }
    }
    Ok(())
}

fn pdf_num(v: f64) -> String {
    let mut buf = Vec::new();
    pdfcraft_cos::serialize(&Object::Real(v), &mut buf);
    String::from_utf8_lossy(&buf).into_owned()
}

/// Wrap `page`'s `/Contents` with `prefix` and `suffix` streams when the page has content. Added
/// items (Edit a PDF ▸ Add content) are left outside: each is placed by a matrix of its own, which
/// its editor rewrites, so the content before, between and after them is wrapped on its own.
fn wrap_page_contents(doc: &mut Document, page: ObjRef, prefix: &[u8], suffix: &[u8]) -> Result<(), OrganizeError> {
    let existing: Vec<Object> = {
        let obj = doc.get(page);
        let Some(d) = obj.as_dict() else { return Ok(()) };
        match d.get(b"Contents").cloned() {
            None => Vec::new(),
            Some(Object::Ref(r)) => match doc.get(r).as_array() {
                Some(a) => a.clone(),
                None => vec![Object::Ref(r)],
            },
            Some(Object::Array(a)) => a,
            Some(other) => vec![Object::Ref(doc.add(other))],
        }
    };
    if existing.is_empty() {
        return Ok(());
    }
    let open = Object::Ref(doc.add(Object::Stream(Stream::from_raw(Dict::new(), prefix.to_vec()))));
    let close = Object::Ref(doc.add(Object::Stream(Stream::from_raw(Dict::new(), suffix.to_vec()))));
    let mut list = Vec::with_capacity(existing.len() + 2);
    let mut inside = false;
    for entry in existing {
        let added = doc.resolve(&entry).as_dict().is_some_and(|d| d.get(b"PCAdded").is_some());
        if added == inside {
            list.push(if added { close.clone() } else { open.clone() });
            inside = !added;
        }
        list.push(entry);
    }
    if inside {
        list.push(close);
    }
    doc.update_dict(page, |d| d.set(b"Contents".to_vec(), Object::Array(list)))?;
    Ok(())
}

/// Transform an even-length coordinate array `[x0, y0, x1, y1, ...]` by `(sx, sy, tx, ty)`.
fn transform_coords(doc: &Document, arr: &[Object], sx: f64, sy: f64, tx: f64, ty: f64) -> Option<Vec<Object>> {
    if arr.is_empty() || !arr.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(arr.len());
    for pair in arr.as_chunks::<2>().0 {
        let x = doc.resolve(&pair[0]).as_f64()?;
        let y = doc.resolve(&pair[1]).as_f64()?;
        out.push(Object::Real(x * sx + tx));
        out.push(Object::Real(y * sy + ty));
    }
    Some(out)
}

/// Transform an annotation dictionary's geometry by `(sx, sy, tx, ty)`.
/// Returns the transformed `/Rect` (normalized) if one existed.
fn transform_annot_dict(doc: &Document, d: &mut Dict, sx: f64, sy: f64, tx: f64, ty: f64) -> Option<[f64; 4]> {
    let mut new_rect = None;
    if let Some(rect) = rect_of(d.get(b"Rect"), doc) {
        let r = [rect[0] * sx + tx, rect[1] * sy + ty, rect[2] * sx + tx, rect[3] * sy + ty];
        let norm = [r[0].min(r[2]), r[1].min(r[3]), r[0].max(r[2]), r[1].max(r[3])];
        d.set(b"Rect".to_vec(), Object::Array(norm.iter().map(|v| Object::Real(*v)).collect()));
        new_rect = Some(norm);
    }
    for key in [b"QuadPoints".as_slice(), b"L", b"Vertices", b"CL"] {
        if let Some(val) = d.get(key)
            && let Some(arr) = doc.resolve(val).as_array()
            && let Some(updated) = transform_coords(doc, arr, sx, sy, tx, ty)
        {
            d.set(key.to_vec(), Object::Array(updated));
        }
    }
    if let Some(val) = d.get(b"InkList")
        && let Some(strokes) = doc.resolve(val).as_array()
    {
        let mut updated_strokes = Vec::with_capacity(strokes.len());
        let mut ok = true;
        for stroke in strokes {
            if let Some(arr) = doc.resolve(stroke).as_array()
                && let Some(pts) = transform_coords(doc, arr, sx, sy, tx, ty)
            {
                updated_strokes.push(Object::Array(pts));
            } else {
                ok = false;
                break;
            }
        }
        if ok && !updated_strokes.is_empty() {
            d.set(b"InkList".to_vec(), Object::Array(updated_strokes));
        }
    }
    new_rect
}

/// Scale/translate all annotations on `page`; when `clip_box` is `Some`, drop annotations whose
/// transformed `/Rect` does not intersect `clip_box`.
fn transform_page_annots(
    doc: &mut Document,
    page: ObjRef,
    sx: f64,
    sy: f64,
    tx: f64,
    ty: f64,
    clip_box: Option<[f64; 4]>,
) -> Result<(), OrganizeError> {
    let annots_obj = doc.get(page).as_dict().and_then(|d| d.get(b"Annots").cloned());
    let Some(annots_obj) = annots_obj else { return Ok(()) };
    let list = match doc.resolve(&annots_obj).as_array() {
        Some(a) => a.clone(),
        None => return Ok(()),
    };
    let mut kept = Vec::with_capacity(list.len());
    let mut changed_array = false;
    for item in list {
        match item {
            Object::Ref(r) => {
                let Some(mut d) = doc.get(r).as_dict().cloned() else {
                    kept.push(Object::Ref(r));
                    continue;
                };
                let rect = transform_annot_dict(doc, &mut d, sx, sy, tx, ty);
                if let (Some(cbox), Some(ar)) = (clip_box, rect)
                    && clip(ar, cbox).is_none()
                {
                    changed_array = true;
                    continue;
                }
                doc.set(r, Object::Dict(d));
                kept.push(Object::Ref(r));
            }
            Object::Dict(mut d) => {
                let rect = transform_annot_dict(doc, &mut d, sx, sy, tx, ty);
                changed_array = true;
                if let (Some(cbox), Some(ar)) = (clip_box, rect)
                    && clip(ar, cbox).is_none()
                {
                    continue;
                }
                kept.push(Object::Dict(d));
            }
            other => kept.push(other),
        }
    }
    if changed_array {
        doc.update_dict(page, |d| {
            if kept.is_empty() {
                d.remove(b"Annots");
            } else {
                d.set(b"Annots".to_vec(), Object::Array(kept));
            }
        })?;
    }
    Ok(())
}

/// Resize `pages` (0-based) to `[0, 0, width, height]` points.
///
/// The size is the page as it is stored: on a page turned by a quarter (`/Rotate` 90 or 270) the
/// viewer shows `height` across and `width` down. Updates `/MediaBox` and clears `/CropBox` (pinning it when an ancestor supplies one).
/// When `scale_content` is `true`, computes a uniform aspect-preserving scale and centering
/// translation from each page's previous visible box to `[0, 0, width, height]`, wraps its
/// content stream in `q s 0 0 s tx ty cm ... Q`, and scales annotation coordinates proportionally.
///
/// What is resized is the page as it is seen. On a cropped page (visible box smaller than the media
/// box) the content is clipped to that box and comments wholly outside it go, so what was cut off
/// stays cut off; without `scale_content` the visible box moves to the new page's lower left corner.
///
/// Added items are left to the caller, with what is returned: each page resized, and the matrix
/// its user space went through (the identity on an uncropped page without `scale_content`).
pub fn resize_pages(
    doc: &mut Document,
    pages: &[usize],
    width: f64,
    height: f64,
    scale_content: bool,
) -> Result<Vec<(usize, [f64; 6])>, OrganizeError> {
    if !(width.is_finite() && height.is_finite() && width >= 1.0 && height >= 1.0 && width <= 1e6 && height <= 1e6) {
        return Err(OrganizeError::InvalidBox("page width and height must be finite and at least 1 point".into()));
    }
    let all = walk(doc)?;
    check(pages, all.len())?;
    let boxes = page_boxes(doc)?;
    let mut unique = pages.to_vec();
    unique.sort_unstable();
    unique.dedup();
    let mut maps = Vec::with_capacity(unique.len());
    let target_box = [0.0, 0.0, width, height];
    let target_arr: Vec<Object> = target_box.iter().map(|v| Object::Real(*v)).collect();
    for &i in &unique {
        let page = all[i].0;
        let old_visible = boxes[i][1];
        let (ow, oh) = ((old_visible[2] - old_visible[0]).max(1e-6), (old_visible[3] - old_visible[1]).max(1e-6));
        doc.update_dict(page, |d| {
            d.set(b"MediaBox".to_vec(), Object::Array(target_arr.clone()));
            d.remove(b"CropBox");
            d.remove(b"BleedBox");
            d.remove(b"TrimBox");
            d.remove(b"ArtBox");
        })?;
        let cropped = old_visible != boxes[i][0];
        if !(scale_content || cropped) {
            maps.push((i, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]));
            continue;
        }
        let (s, left, bottom) = if scale_content {
            let s = (width / ow).min(height / oh);
            (s, (width - ow * s) / 2.0, (height - oh * s) / 2.0)
        } else {
            (1.0, 0.0, 0.0)
        };
        let (tx, ty) = (left - old_visible[0] * s, bottom - old_visible[1] * s);
        let mut prefix = format!("q\n{} 0 0 {} {} {} cm\n", pdf_num(s), pdf_num(s), pdf_num(tx), pdf_num(ty));
        let mut seen = None;
        if cropped {
            prefix.push_str(&format!("{} {} {} {} re W n\n", pdf_num(old_visible[0]), pdf_num(old_visible[1]), pdf_num(ow), pdf_num(oh)));
            seen = Some([left, bottom, left + ow * s, bottom + oh * s]);
        }
        wrap_page_contents(doc, page, prefix.as_bytes(), b"\nQ\n")?;
        transform_page_annots(doc, page, s, s, tx, ty, seen)?;
        maps.push((i, [s, 0.0, 0.0, s, tx, ty]));
    }
    // If an ancestor `/Pages` node still supplies an inherited CropBox, pin CropBox explicitly.
    let after = walk(doc)?;
    for &i in &unique {
        if after.get(i).and_then(|(_, inh)| rect_of(inh.get(b"CropBox"), doc)).is_some() {
            let page = all[i].0;
            doc.update_dict(page, |d| d.set(b"CropBox".to_vec(), Object::Array(target_arr.clone())))?;
        }
    }
    Ok(maps)
}

/// Normalize, validate, sort, and deduplicate cut fractions in `(0.0, 1.0)`.
fn normalize_cuts(cuts: &[f64]) -> Result<Vec<f64>, OrganizeError> {
    let mut out = Vec::with_capacity(cuts.len());
    for &c in cuts {
        if !(c.is_finite() && c > 0.0 && c < 1.0) {
            return Err(OrganizeError::Invalid("split cuts must be finite fractions strictly between 0 and 1".into()));
        }
        out.push(c);
    }
    out.sort_by(f64::total_cmp);
    out.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
    Ok(out)
}

/// Split `page` (0-based) into a grid of sub-pages along normalized `vertical_cuts` (left-to-right
/// fractions in `(0.0, 1.0)`) and `horizontal_cuts` (top-to-bottom fractions in `(0.0, 1.0)`), both
/// of the page as it is shown (its crop box, turned by `/Rotate`).
///
/// Replaces `page` with `(horizontal_cuts.len() + 1) * (vertical_cuts.len() + 1)` tile pages in
/// reading order (top-to-bottom, left-to-right), each with a tight `[0, 0, tile_w, tile_h]`
/// `MediaBox` and `CropBox` and origin-shifted, clipped content. Added items are left to the caller,
/// with what is returned: the matrix the user space of each tile page went through, in order.
pub fn split_page(doc: &mut Document, page: usize, vertical_cuts: &[f64], horizontal_cuts: &[f64]) -> Result<Vec<[f64; 6]>, OrganizeError> {
    let all = walk(doc)?;
    check(&[page], all.len())?;
    let v_cuts = normalize_cuts(vertical_cuts)?;
    let h_cuts = normalize_cuts(horizontal_cuts)?;
    if v_cuts.is_empty() && h_cuts.is_empty() {
        return Err(OrganizeError::Invalid("specify at least one vertical or horizontal cut between 0 and 1".into()));
    }
    let boxes = page_boxes(doc)?;
    let visible = boxes[page][1];
    let rotate = crate::page_rotation(doc, page)?;
    let (vw, vh) = (visible[2] - visible[0], visible[3] - visible[1]);
    let (dw, dh) = if rotate % 180 == 0 { (vw, vh) } else { (vh, vw) };
    let [vx0, vy0, vx1, vy1] = visible;
    let view: [f64; 6] = match rotate {
        90 => [0.0, 1.0, -1.0, 0.0, vx1, vy0],
        180 => [-1.0, 0.0, 0.0, -1.0, vx1, vy1],
        270 => [0.0, -1.0, 1.0, 0.0, vx0, vy1],
        _ => [1.0, 0.0, 0.0, 1.0, vx0, vy0],
    };
    let apply_view = |x: f64, y: f64| (view[0] * x + view[2] * y + view[4], view[1] * x + view[3] * y + view[5]);

    let mut xs = Vec::with_capacity(v_cuts.len() + 2);
    xs.push(0.0);
    xs.extend_from_slice(&v_cuts);
    xs.push(1.0);
    let mut ys = Vec::with_capacity(h_cuts.len() + 2);
    ys.push(0.0);
    ys.extend_from_slice(&h_cuts);
    ys.push(1.0);

    let mut tiles = Vec::with_capacity((ys.len() - 1) * (xs.len() - 1));
    for row in ys.windows(2) {
        let (fy_top, fy_bot) = (row[0], row[1]);
        let dy0 = dh * (1.0 - fy_bot);
        let dy1 = dh * (1.0 - fy_top);
        for col in xs.windows(2) {
            let (fx_left, fx_right) = (col[0], col[1]);
            let dx0 = dw * fx_left;
            let dx1 = dw * fx_right;
            let (ux0, uy0) = apply_view(dx0, dy0);
            let (ux1, uy1) = apply_view(dx1, dy1);
            let tile = [ux0.min(ux1), uy0.min(uy1), ux0.max(ux1), uy0.max(uy1)];
            if tile[2] - tile[0] < 1.0 || tile[3] - tile[1] < 1.0 {
                return Err(OrganizeError::InvalidBox("split tile would be smaller than a point".into()));
            }
            tiles.push(tile);
        }
    }

    let count = tiles.len();
    if count > 1 {
        let src = doc.clone();
        let copies = vec![page; count - 1];
        import_pages(doc, &src, &copies, page + 1)?;
    }

    let updated = walk(doc)?;
    let mut maps = Vec::with_capacity(count);
    for (idx, tile) in tiles.iter().enumerate() {
        let target_page = updated.get(page + idx).ok_or(OrganizeError::NoSuchPage(page + idx))?.0;
        let (tx0, ty0, tw, th) = (tile[0], tile[1], tile[2] - tile[0], tile[3] - tile[1]);
        let tile_box = [0.0, 0.0, tw, th];
        let tile_arr: Vec<Object> = tile_box.iter().map(|v| Object::Real(*v)).collect();
        doc.update_dict(target_page, |d| {
            d.set(b"MediaBox".to_vec(), Object::Array(tile_arr.clone()));
            d.set(b"CropBox".to_vec(), Object::Array(tile_arr.clone()));
            d.remove(b"BleedBox");
            d.remove(b"TrimBox");
            d.remove(b"ArtBox");
        })?;
        let prefix = format!("q\n0 0 {} {} re W n\n1 0 0 1 {} {} cm\n", pdf_num(tw), pdf_num(th), pdf_num(-tx0), pdf_num(-ty0));
        wrap_page_contents(doc, target_page, prefix.as_bytes(), b"\nQ\n")?;
        transform_page_annots(doc, target_page, 1.0, 1.0, -tx0, -ty0, Some(tile_box))?;
        maps.push([1.0, 0.0, 0.0, 1.0, -tx0, -ty0]);
    }
    Ok(maps)
}
