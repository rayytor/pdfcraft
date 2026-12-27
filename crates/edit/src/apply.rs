use pdfcraft_fonts::shaped_text::{is_thai, thai_refusal, thai_width};

use super::marks::{
    Background, BatesSettings, Context, HeaderFooter, MARK_FACE, MarkFace, MarkFont, MarkKind, MarkText, Watermark, add_picture_resource,
    bates_start, expand, matrix_number, n, picture, rgb, shrink_matrix,
};
use super::place::{
    END, Isolation, add_page_resources, add_resources, begin, check, check_on_top, contents, free_font_name, isolation, page_fonts, page_list, place,
    place_inside_wrapper, stream_tag, undrawable, wrapper_role,
};
use super::{Dict, Document, EditError, Object, added, backdrop, helvetica_width};

/// Commit one complete mark operation only after every selected page succeeds. The snapshot
/// shares original bytes, cross-references, caches and unchanged objects; only the overlay table
/// and document metadata are copied. Dropping a failed stage also drops removed marks, changed
/// page/resources/backdrop dictionaries and new objects, including the allocation cursor.
fn apply_mark_transaction(doc: &mut Document, apply: impl FnOnce(&mut Document) -> Result<(), EditError>) -> Result<(), EditError> {
    let mut staged = doc.clone();
    apply(&mut staged)?;
    *doc = staged;
    Ok(())
}

/// Add a header and footer to `pages` (0-based). With `replace`, existing headers and footers on
/// those pages are removed first (Acrobat's Replace Existing). The whole call is atomic:
/// on error, the document (including earlier selected pages) is unchanged.
pub fn add_header_footer(doc: &mut Document, pages: &[usize], hf: &HeaderFooter, replace: bool, cx: &Context) -> Result<(), EditError> {
    apply_mark_transaction(doc, |staged| add_header_footer_in_place(staged, pages, hf, replace, cx))
}

fn add_header_footer_in_place(doc: &mut Document, pages: &[usize], hf: &HeaderFooter, replace: bool, cx: &Context) -> Result<(), EditError> {
    let all = page_list(doc);
    check(pages, all.len())?;
    if hf.text.iter().all(|t| t.trim().is_empty()) {
        return Err(EditError::Invalid("type the header or footer text first".into()));
    }
    if let Some(why) = hf.text.iter().find_map(|t| thai_refusal(t)) {
        return Err(EditError::Invalid(why));
    }
    // Letters and accents typed apart are drawn as one, as fonts have them.
    let hf = &HeaderFooter { text: hf.text.each_ref().map(|t| pdfcraft_fonts::composed(t)), ..hf.clone() };
    let filename = hf.filename.clone().or_else(|| cx.filename.clone()).map(|f| pdfcraft_fonts::composed(&f));
    let shown_name = filename.as_deref().filter(|_| hf.text.iter().any(|t| t.contains("<<filename>>")));
    let other_font = MarkFont::needed(hf.font, hf.text.iter().flat_map(|t| t.lines()).chain(shown_name)).map_err(undrawable)?;
    if !(hf.font_size.is_finite() && hf.font_size > 0.0 && hf.font_size <= 200.0 && hf.margins.iter().all(|m| m.is_finite() && *m >= 0.0)) {
        return Err(EditError::Invalid("invalid font size or margins".into()));
    }
    // Page numbers count up from start_number, so the last selected page needs the most room.
    // Refuse the whole run before drawing anything: headers applied to some pages and then a
    // failed page number would leave the document half changed.
    // The settings' own file name goes before the context's.
    let cx = &Context { filename, ..cx.clone() };
    // How many numbers after the first one page `k` of the chosen ones is.
    let step = |k: usize| if hf.number_by_place { pages.get(k).copied().unwrap_or(k) } else { k };
    let last_number = u64::from(hf.start_number)
        .checked_add((0..pages.len()).map(step).max().unwrap_or(0) as u64)
        .ok_or_else(|| EditError::Invalid("the header page numbers are too large".into()))?;
    if last_number > u64::from(u32::MAX) {
        return Err(EditError::Invalid(format!(
            "the header start number {} leaves no room for {} pages (page numbers stop at {})",
            hf.start_number,
            pages.len(),
            u32::MAX
        )));
    }
    // The same goes for Bates numbers: the last selected page must still fit in a u64.
    let bates0 = hf.text.iter().find_map(|t| bates_start(t)).unwrap_or(1);
    if bates0.checked_add(pages.len().saturating_sub(1) as u64).is_none() {
        return Err(EditError::Invalid(format!(
            "the Bates start number {bates0} leaves no room for {} pages (Bates numbers stop at {})",
            pages.len(),
            u64::MAX
        )));
    }
    // Shrinking needs room on every page: refuse before anything is drawn or replaced.
    let shrinks = pages
        .iter()
        .map(|&i| hf.shrink.then(|| shrink_matrix(hf, all[i].display_size(doc), all[i].view_matrix(doc))).transpose())
        .collect::<Result<Vec<_>, _>>()?;
    for &i in pages {
        check_on_top(doc, &all[i])?;
    }
    if replace {
        remove_marks(doc, pages, MarkKind::HeaderFooter)?;
    }
    let all = page_list(doc);
    let count = all.len();
    let number_of = |k: usize| {
        u32::try_from(u64::from(hf.start_number) + step(k) as u64).map_err(|_| EditError::Invalid("the header page numbers are too large".into()))
    };
    let bates_of = |k: usize| bates0.checked_add(k as u64).ok_or_else(|| EditError::Invalid("the Bates numbers are too large".into()));
    // Every line drawn on any page (a Bates prefix may join a template's Thai), for its fonts.
    let mut every_line = std::collections::BTreeSet::new();
    if other_font.is_some() || hf.text.iter().chain(cx.filename.as_ref()).any(|t| t.chars().any(is_thai)) {
        for k in 0..pages.len() {
            let (number, bates) = (number_of(k)?, bates_of(k)?);
            every_line.extend(hf.text.iter().flat_map(|t| expand(t, number, count, bates, cx).lines().map(str::to_owned).collect::<Vec<_>>()));
        }
    }
    let thai = MarkText::new(doc, &all, pages, every_line.iter().map(String::as_str))?;
    let other = other_font.map(|font| MarkFace::new(doc, &all, pages, &font, every_line.iter().map(String::as_str))).transpose()?;
    for (k, &i) in pages.iter().enumerate() {
        let page = &all[i];
        let (w, h) = page.display_size(doc);
        let (number, bates) = (number_of(k)?, bates_of(k)?);
        let size = hf.font_size;
        let [top, bottom, left, right] = hf.margins;
        // The page resource the face is added under: the usual name, unless the page already
        // draws another font by it, which must not change under the header.
        let preferred = match hf.font {
            added::Family::Helvetica => "PCHelv",
            added::Family::Times => "PCTimes",
            added::Family::Courier => "PCCour",
        };
        let base = hf.font.base_font(false, false);
        let resource = match &other {
            Some(face) => face.resource.clone(),
            None => free_font_name(doc, &page_fonts(doc, page), preferred, base),
        };
        let mut body: Vec<u8> = format!("BT\n/{resource} {} Tf\n{}\n", n(size), rgb(hf.color)).into_bytes();
        let mut current = None;
        let mut underlines = String::new();
        for (slot, template) in hf.text.iter().enumerate() {
            if template.trim().is_empty() {
                continue;
            }
            let lines: Vec<String> = expand(template, number, count, bates, cx).lines().map(str::to_owned).collect();
            let header = slot < 3;
            let line_h = size * 1.2;
            for (li, line) in lines.iter().enumerate() {
                // Centred and right-aligned text is placed by its width in the chosen face.
                let face = |s: &str, size: f64| other.as_ref().map_or_else(|| hf.font.width(s, size, false, false), |o| o.width(s, size));
                let encode = |s: &str| other.as_ref().map_or_else(|| pdfcraft_fonts::win_ansi(s), |o| o.encode(s));
                let tw = thai_width(line, size, face);
                let x = match slot % 3 {
                    0 => left,
                    1 => (w - tw) / 2.0,
                    _ => w - right - tw,
                };
                // Headers hang below the top margin; footers sit on the bottom margin.
                let y = if header { h - top - size * 0.8 - li as f64 * line_h } else { bottom + (lines.len() - 1 - li) as f64 * line_h };
                thai.show(&mut body, line, x, y, size, &resource, encode, |s| face(s, size), &mut current);
                if hf.underline {
                    underlines.push_str(&format!("{} {} {} {} re f\n", n(x), n(y - size * 0.15), n(tw), n((size * 0.06).max(0.4))));
                }
            }
        }
        body.extend_from_slice(b"ET\n");
        if !underlines.is_empty() {
            body.extend(format!("{}\n{underlines}", rgb(hf.color)).bytes());
        }
        let mut content = begin(MarkKind::HeaderFooter, "Header", page.view_matrix(doc)).into_bytes();
        content.extend(body);
        content.extend_from_slice(END.as_bytes());
        // A name already there is that very font (see `free_font_name`): left as it is.
        if let Some(face) = &other {
            face.add_to(doc, page)?;
        } else if !page_fonts(doc, page).contains(resource.as_bytes()) {
            add_page_resources(doc, page, None, &[(resource.into_bytes(), base)])?;
        }
        thai.add_to(doc, &page_list(doc)[i])?;
        let page = &page_list(doc)[i];
        place(doc, page, MarkKind::HeaderFooter, content, false)?;
        if let Some(Some(m)) = shrinks.get(k) {
            let cm = format!("{} cm\n", m.map(matrix_number).join(" "));
            let page = &page_list(doc)[i];
            place_inside_wrapper(doc, page, MarkKind::HeaderFooter.tag(), cm.into_bytes())?;
        }
    }
    Ok(())
}

/// Add a text or picture watermark to `pages`. All selected pages, including mark replacement,
/// form one transaction; on error, the document is unchanged.
pub fn add_watermark(doc: &mut Document, pages: &[usize], wm: &Watermark, replace: bool) -> Result<(), EditError> {
    apply_mark_transaction(doc, |staged| add_watermark_in_place(staged, pages, wm, replace))
}

fn add_watermark_in_place(doc: &mut Document, pages: &[usize], wm: &Watermark, replace: bool) -> Result<(), EditError> {
    let all = page_list(doc);
    check(pages, all.len())?;
    let text = wm.text.trim();
    if text.is_empty() && wm.source.is_none() {
        return Err(EditError::Invalid("type the watermark text first".into()));
    }
    if let Some(why) = wm.source.is_none().then(|| thai_refusal(text)).flatten() {
        return Err(EditError::Invalid(why));
    }
    if let Some(c) = wm.first_undrawable() {
        return Err(undrawable(c));
    }
    if !(wm.opacity.is_finite()
        && wm.rotation.is_finite()
        && wm.font_size.is_finite()
        && wm.font_size >= 0.0
        && wm.offset.iter().all(|o| o.is_finite()))
    {
        return Err(EditError::Invalid("invalid watermark settings".into()));
    }
    if !(wm.show_on_screen || wm.show_in_print) {
        return Err(EditError::Invalid("show the watermark on screen, in print or both".into()));
    }
    if wm.tiled && !wm.tile_spacing.iter().all(|v| v.is_finite() && *v >= 0.0) {
        return Err(EditError::Invalid("the gaps between the watermarks must be 0 or more".into()));
    }
    if !wm.behind {
        for &i in pages {
            check_on_top(doc, &all[i])?;
        }
    }
    if replace {
        remove_marks(doc, pages, MarkKind::Watermark)?;
    }
    let opacity = wm.opacity.clamp(0.0, 1.0);
    // Shown on screen only or in print only: an optional content group around the mark.
    let layer = if wm.show_on_screen == wm.show_in_print { None } else { Some(watermark_layer(doc, wm.show_on_screen)?) };
    let (layer_open, layer_close) = match layer {
        Some(r) => (format!("/OC /{} BDC\n", layer_name(r)), "EMC\n"),
        None => (String::new(), ""),
    };
    let lines: Vec<&str> = text.lines().collect();
    let thai = if wm.source.is_none() { MarkText::new(doc, &page_list(doc), pages, lines.iter().copied())? } else { MarkText::default() };
    for &i in pages {
        let page = page_list(doc)[i].clone();
        let (w, h) = page.display_size(doc);
        if let Some(src) = &wm.source {
            let mut content = begin(MarkKind::Watermark, "Watermark", page.view_matrix(doc));
            content.push_str(&format!("/PCGS{} gs\n", (opacity * 100.0).round() as i64));
            content.push_str(&layer_open);
            if wm.tiled {
                let scale = if wm.scale.is_finite() && wm.scale > 0.0 { wm.scale } else { 1.0 };
                let k = (w / src.size.0.max(0.01)).min(h / src.size.1.max(0.01)) * scale;
                for at in tiles((w, h), (src.size.0 * k, src.size.1 * k), wm)? {
                    content.push_str("q\n");
                    content.push_str(&picture(src, (w, h), wm.scale, wm.rotation, at));
                    content.push_str("Q\n");
                }
            } else {
                content.push_str(&picture(src, (w, h), wm.scale, wm.rotation, wm.offset));
            }
            content.push_str(layer_close);
            content.push_str(END);
            add_resources(doc, &page, Some(opacity), None)?;
            add_picture_resource(doc, &page_list(doc)[i].clone(), src)?;
            if let Some(r) = layer {
                add_layer_resource(doc, &page_list(doc)[i].clone(), r)?;
            }
            let page = &page_list(doc)[i];
            place(doc, page, MarkKind::Watermark, content.into_bytes(), wm.behind)?;
            continue;
        }
        let widest = lines.iter().map(|l| thai_width(l, 1.0, helvetica_width)).fold(0.0, f64::max).max(0.01);
        let size =
            if wm.font_size > 0.0 { wm.font_size } else { ((w * w + h * h).sqrt() * if wm.tiled { 0.1 } else { 0.5 } / widest).clamp(6.0, 300.0) };
        let (s, c) = wm.rotation.to_radians().sin_cos();
        let line_h = size * 1.15;
        let total = line_h * (lines.len() as f64 - 1.0);
        let places = if wm.tiled { tiles((w, h), (widest * size, total + size), wm)? } else { vec![wm.offset] };
        let mut content = begin(MarkKind::Watermark, "Watermark", page.view_matrix(doc)).into_bytes();
        content.extend(format!("/PCGS{} gs\n{layer_open}", (opacity * 100.0).round() as i64).bytes());
        for at in &places {
            let (cx, cy) = (w / 2.0 + at[0], h / 2.0 + at[1]);
            if wm.tiled {
                content.extend_from_slice(b"q\n");
            }
            content.extend(
                format!("{} {} {} {} {} {} cm\nBT\n/PCHelv {} Tf\n{}\n", n(c), n(s), n(-s), n(c), n(cx), n(cy), n(size), rgb(wm.color)).bytes(),
            );
            let mut current = None;
            for (li, line) in lines.iter().enumerate() {
                let tw = thai_width(line, size, helvetica_width);
                thai.show(
                    &mut content,
                    line,
                    -tw / 2.0,
                    total / 2.0 - li as f64 * line_h - size * 0.35,
                    size,
                    "PCHelv",
                    pdfcraft_fonts::win_ansi,
                    |s| helvetica_width(s, size),
                    &mut current,
                );
            }
            content.extend_from_slice(b"ET\n");
            if wm.tiled {
                content.extend_from_slice(b"Q\n");
            }
        }
        content.extend_from_slice(layer_close.as_bytes());
        content.extend_from_slice(END.as_bytes());
        add_resources(doc, &page, Some(opacity), None)?;
        thai.add_to(doc, &page_list(doc)[i])?;
        if let Some(r) = layer {
            add_layer_resource(doc, &page_list(doc)[i].clone(), r)?;
        }
        let page = &page_list(doc)[i];
        place(doc, page, MarkKind::Watermark, content, wm.behind)?;
    }
    Ok(())
}

/// The most copies a tiled watermark draws on one page.
const MAX_TILES: usize = 2_000;

/// Where the copies of a tiled watermark go on a page of `size`: the offsets of their centres from
/// the page's. `stamp` is one copy's width and height. The grid is turned with the watermark and
/// covers the page to its corners; copies wholly off the page are left out.
fn tiles(size: (f64, f64), stamp: (f64, f64), wm: &Watermark) -> Result<Vec<[f64; 2]>, EditError> {
    let (w, h) = size;
    let (dx, dy) = ((stamp.0 + wm.tile_spacing[0]).max(1.0), (stamp.1 + wm.tile_spacing[1]).max(1.0));
    let (s, c) = wm.rotation.to_radians().sin_cos();
    // Half of one copy's upright box, and how far from the page's centre a copy can still show.
    let (hw, hh) = ((stamp.0 * c.abs() + stamp.1 * s.abs()) / 2.0, (stamp.0 * s.abs() + stamp.1 * c.abs()) / 2.0);
    let reach = (w / 2.0 + hw).hypot(h / 2.0 + hh) + wm.offset[0].hypot(wm.offset[1]);
    let (nx, ny) = ((reach / dx).ceil(), (reach / dy).ceil());
    if !(nx.is_finite() && ny.is_finite()) || (2.0 * nx + 1.0) * (2.0 * ny + 1.0) > 1e6 {
        return Err(EditError::Invalid("the watermarks are too small and too close together to repeat over the page".into()));
    }
    let (nx, ny) = (nx as i64, ny as i64);
    let mut out = Vec::new();
    for j in (-ny..=ny).rev() {
        for i in -nx..=nx {
            let (x, y) = (i as f64 * dx, j as f64 * dy);
            let at = [x * c - y * s + wm.offset[0], x * s + y * c + wm.offset[1]];
            if at[0].abs() < w / 2.0 + hw && at[1].abs() < h / 2.0 + hh {
                out.push(at);
            }
        }
    }
    if out.len() > MAX_TILES {
        return Err(EditError::Invalid("the watermarks are too small and too close together to repeat over the page".into()));
    }
    Ok(out)
}

/// The key that marks an optional content group as a watermark's.
const LAYER_KEY: &[u8] = b"PCMark";

fn layer_name(group: pdfcraft_cos::ObjRef) -> String {
    format!("PCOC{}", group.num)
}

/// Whether `o` is a group [`watermark_layer`] made.
fn is_watermark_layer(doc: &Document, o: &Object) -> bool {
    doc.resolve(o).as_dict().is_some_and(|d| d.name(LAYER_KEY) == Some(MarkKind::Watermark.tag().as_bytes()))
}

/// The document's optional content properties, its catalog's copy.
fn layer_properties(doc: &Document) -> Dict {
    let catalog = doc.root().map(|r| doc.get(r));
    catalog
        .as_ref()
        .and_then(|c| c.as_dict())
        .and_then(|c| c.get(b"OCProperties"))
        .map(|o| doc.resolve(o))
        .and_then(|o| o.as_dict().cloned())
        .unwrap_or_default()
}

fn list_of(doc: &Document, d: &Dict, key: &[u8]) -> Vec<Object> {
    d.get(key).map(|o| doc.resolve(o)).and_then(|o| o.as_array().cloned()).unwrap_or_default()
}

/// The optional content group of a watermark shown on screen only (`screen`) or in print only:
/// its `/Usage` says which, and the document's default configuration applies it when viewing and
/// when printing (ISO 32000-2 § 8.11.4.4). One already there is used again.
fn watermark_layer(doc: &mut Document, screen: bool) -> Result<pdfcraft_cos::ObjRef, EditError> {
    let name = if screen { "Watermark (screen only)" } else { "Watermark (print only)" };
    let mut properties = layer_properties(doc);
    let mut groups = list_of(doc, &properties, b"OCGs");
    let same = |o: &&Object| {
        is_watermark_layer(doc, o)
            && doc.resolve(o).as_dict().and_then(|d| d.get(b"Name").and_then(Object::as_string).map(|s| s.to_text())).as_deref() == Some(name)
    };
    if let Some(r) = groups.iter().find(same).and_then(Object::as_ref) {
        return Ok(r);
    }
    let state = |on: bool| Object::name(if on { "ON" } else { "OFF" });
    let one = |key: &[u8], value: Object| {
        let mut d = Dict::new();
        d.set(key.to_vec(), value);
        Object::Dict(d)
    };
    let mut usage = Dict::new();
    usage.set(b"View".to_vec(), one(b"ViewState", state(screen)));
    usage.set(b"Print".to_vec(), one(b"PrintState", state(!screen)));
    let mut group = Dict::new();
    group.set(b"Type".to_vec(), Object::name("OCG"));
    group.set(b"Name".to_vec(), pdfcraft_cos::PdfString::text(name));
    group.set(b"Usage".to_vec(), Object::Dict(usage));
    group.set(LAYER_KEY.to_vec(), Object::name(MarkKind::Watermark.tag()));
    let group = doc.add(Object::Dict(group));
    groups.push(Object::Ref(group));
    properties.set(b"OCGs".to_vec(), Object::Array(groups));
    let mut config = properties.get(b"D").map(|o| doc.resolve(o)).and_then(|o| o.as_dict().cloned()).unwrap_or_default();
    let mut automatic = list_of(doc, &config, b"AS");
    for event in ["View", "Print"] {
        let mut apply = Dict::new();
        apply.set(b"Event".to_vec(), Object::name(event));
        apply.set(b"Category".to_vec(), Object::Array(vec![Object::name(event)]));
        apply.set(b"OCGs".to_vec(), Object::Array(vec![Object::Ref(group)]));
        automatic.push(Object::Dict(apply));
    }
    config.set(b"AS".to_vec(), Object::Array(automatic));
    if !screen {
        // For viewers that don't follow /Usage.
        let mut off = list_of(doc, &config, b"OFF");
        off.push(Object::Ref(group));
        config.set(b"OFF".to_vec(), Object::Array(off));
    }
    properties.set(b"D".to_vec(), Object::Dict(config));
    set_layer_properties(doc, Some(properties))?;
    Ok(group)
}

fn set_layer_properties(doc: &mut Document, properties: Option<Dict>) -> Result<(), EditError> {
    let root = doc.root().ok_or_else(|| EditError::Invalid("the document has no catalog".into()))?;
    doc.update_dict(root, |d| match properties {
        Some(p) => d.set(b"OCProperties".to_vec(), Object::Dict(p)),
        None => {
            d.remove(b"OCProperties");
        }
    })?;
    Ok(())
}

/// Take the watermarks' optional content groups out of the document once no page has a watermark.
fn drop_watermark_layers(doc: &mut Document) -> Result<(), EditError> {
    let mut properties = layer_properties(doc);
    let groups = list_of(doc, &properties, b"OCGs");
    if !groups.iter().any(|o| is_watermark_layer(doc, o)) || marks_present(doc).contains(&MarkKind::Watermark) {
        return Ok(());
    }
    let kept: Vec<Object> = groups.into_iter().filter(|o| !is_watermark_layer(doc, o)).collect();
    if kept.is_empty() {
        return set_layer_properties(doc, None);
    }
    properties.set(b"OCGs".to_vec(), Object::Array(kept));
    let mut config = properties.get(b"D").map(|o| doc.resolve(o)).and_then(|o| o.as_dict().cloned()).unwrap_or_default();
    let mut automatic = list_of(doc, &config, b"AS");
    automatic.retain(|a| !doc.resolve(a).as_dict().is_some_and(|d| list_of(doc, d, b"OCGs").iter().any(|o| is_watermark_layer(doc, o))));
    let mut off = list_of(doc, &config, b"OFF");
    off.retain(|o| !is_watermark_layer(doc, o));
    for (key, list) in [(&b"AS"[..], automatic), (b"OFF", off)] {
        if list.is_empty() {
            config.remove(key);
        } else {
            config.set(key.to_vec(), Object::Array(list));
        }
    }
    properties.set(b"D".to_vec(), Object::Dict(config));
    set_layer_properties(doc, Some(properties))
}

/// Name the optional content group `group` in `page`'s own `/Properties` resources.
fn add_layer_resource(doc: &mut Document, page: &pdfcraft_model::Page, group: pdfcraft_cos::ObjRef) -> Result<(), EditError> {
    let mut res = page.dict.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_default();
    let mut names = res.get(b"Properties").map(|x| doc.resolve(x)).and_then(|x| x.as_dict().cloned()).unwrap_or_default();
    names.set(layer_name(group).into_bytes(), Object::Ref(group));
    res.set(b"Properties".to_vec(), Object::Dict(names));
    doc.update_dict(page.obj, |d| d.set(b"Resources".to_vec(), Object::Dict(res)))?;
    Ok(())
}

/// Number `pages` (0-based, in the order given) with Bates numbers, a mark of their own beside any
/// header and footer. With `replace`, Bates numbers already on those pages are removed first. The
/// whole call is atomic: on error, the document is unchanged.
pub fn add_bates(doc: &mut Document, pages: &[usize], settings: &BatesSettings, replace: bool) -> Result<(), EditError> {
    apply_mark_transaction(doc, |staged| add_bates_in_place(staged, pages, settings, replace))
}

fn add_bates_in_place(doc: &mut Document, pages: &[usize], bates: &BatesSettings, replace: bool) -> Result<(), EditError> {
    let all = page_list(doc);
    check(pages, all.len())?;
    if bates.slot > 5 {
        return Err(EditError::Invalid("the Bates number's place must be one of the six places on the page".into()));
    }
    if !(3..=15).contains(&bates.digits) {
        return Err(EditError::Invalid("a Bates number has 3 to 15 digits".into()));
    }
    if bates.start < 0 {
        return Err(EditError::Invalid("the first Bates number must be 0 or more".into()));
    }
    let size = bates.font_size;
    if !(size.is_finite() && size > 0.0 && size <= 200.0 && bates.angle.is_finite() && bates.margins.iter().all(|m| m.is_finite() && *m >= 0.0)) {
        return Err(EditError::Invalid("invalid font size, margins or angle".into()));
    }
    for text in [&bates.prefix, &bates.suffix] {
        if let Some(why) = thai_refusal(text) {
            return Err(EditError::Invalid(why));
        }
        if let Some(c) = pdfcraft_fonts::shaped_text::first_undrawable_in_line(text) {
            return Err(undrawable(c));
        }
    }
    for &i in pages {
        check_on_top(doc, &all[i])?;
    }
    if replace {
        remove_marks(doc, pages, MarkKind::Bates)?;
    }
    let texts: Vec<String> = (0..pages.len()).map(|k| bates.text(k)).collect();
    let thai = MarkText::new(doc, &page_list(doc), pages, texts.iter().map(String::as_str))?;
    let face = |s: &str, size: f64| bates.font.width(s, size, false, false);
    let preferred = match bates.font {
        added::Family::Helvetica => "PCHelv",
        added::Family::Times => "PCTimes",
        added::Family::Courier => "PCCour",
    };
    let base = bates.font.base_font(false, false);
    let (s, c) = bates.angle.to_radians().sin_cos();
    for (&i, text) in pages.iter().zip(&texts) {
        let page = page_list(doc)[i].clone();
        let (w, h) = page.display_size(doc);
        let resource = free_font_name(doc, &page_fonts(doc, &page), preferred, base);
        let [top, bottom, left, right] = bates.margins;
        // The number's box, from its baseline to its capitals' height, and that box turned.
        let (tw, th) = (thai_width(text, size, face), size * 0.8);
        let (bw, bh) = (tw * c.abs() + th * s.abs(), tw * s.abs() + th * c.abs());
        let cx = match bates.slot % 3 {
            0 => left + bw / 2.0,
            1 => w / 2.0,
            _ => w - right - bw / 2.0,
        };
        let cy = if bates.slot < 3 { h - top - bh / 2.0 } else { bottom + bh / 2.0 };
        let mut content = begin(MarkKind::Bates, "Header", page.view_matrix(doc)).into_bytes();
        content.extend(
            format!(
                "{} {} {} {} {} {} cm\nBT\n/{resource} {} Tf\n{}\n",
                matrix_number(c),
                matrix_number(s),
                matrix_number(-s),
                matrix_number(c),
                n(cx),
                n(cy),
                n(size),
                rgb(bates.color)
            )
            .bytes(),
        );
        thai.show(&mut content, text, -tw / 2.0, -th / 2.0, size, &resource, pdfcraft_fonts::win_ansi, |s| face(s, size), &mut None);
        content.extend_from_slice(b"ET\n");
        content.extend_from_slice(END.as_bytes());
        if !page_fonts(doc, &page).contains(resource.as_bytes()) {
            add_page_resources(doc, &page, None, &[(resource.into_bytes(), base)])?;
        }
        thai.add_to(doc, &page_list(doc)[i])?;
        let page = &page_list(doc)[i];
        place(doc, page, MarkKind::Bates, content, false)?;
    }
    Ok(())
}

/// Add a solid-colour background behind the content of `pages`. With `bg.replace_backdrop`, a
/// white backdrop a page paints itself is replaced first, so the background shows (see
/// [`backdrop`]); a picture backdrop (a scan) still hides it. All selected pages, including
/// replacement and backdrop edits, form one transaction; on error, the document is unchanged.
pub fn add_background(doc: &mut Document, pages: &[usize], bg: &Background, replace: bool) -> Result<(), EditError> {
    apply_mark_transaction(doc, |staged| add_background_in_place(staged, pages, bg, replace))
}

fn add_background_in_place(doc: &mut Document, pages: &[usize], bg: &Background, replace: bool) -> Result<(), EditError> {
    let all = page_list(doc);
    check(pages, all.len())?;
    if replace {
        remove_marks(doc, pages, MarkKind::Background)?;
    }
    let opacity = if bg.opacity.is_finite() { bg.opacity.clamp(0.0, 1.0) } else { 1.0 };
    for &i in pages {
        let mut page = page_list(doc)[i].clone();
        if bg.replace_backdrop && backdrop::replace(doc, &page)? {
            page = page_list(doc)[i].clone();
        }
        let (w, h) = page.display_size(doc);
        let mut content = begin(MarkKind::Background, "Background", page.view_matrix(doc));
        match &bg.source {
            Some(src) => {
                content.push_str(&format!("/PCGS{} gs\n", (opacity * 100.0).round() as i64));
                content.push_str(&picture(src, (w, h), bg.scale, 0.0, [0.0; 2]));
            }
            None => content.push_str(&format!("/PCGS{} gs\n{}\n0 0 {} {} re f\n", (opacity * 100.0).round() as i64, rgb(bg.color), n(w), n(h))),
        }
        content.push_str(END);
        add_resources(doc, &page, Some(opacity), None)?;
        if let Some(src) = &bg.source {
            add_picture_resource(doc, &page_list(doc)[i].clone(), src)?;
        }
        let page = &page_list(doc)[i];
        place(doc, page, MarkKind::Background, content.into_bytes(), true)?;
    }
    Ok(())
}

/// Remove marks of `kind` from `pages`; returns how many were removed. Wrappers left with
/// nothing after them go too, restoring the original content list; a wrapper that content
/// after it still relies on (another tool's appended stream) stays. Removing backgrounds also
/// turns a backdrop [`add_background`] replaced back on where that is still safe; the pages where
/// it isn't are [`backdrops_left_off`].
pub fn remove_marks(doc: &mut Document, pages: &[usize], kind: MarkKind) -> Result<usize, EditError> {
    let all = page_list(doc);
    check(pages, all.len())?;
    let mut removed = 0;
    for &i in pages {
        let page = &all[i];
        if kind == MarkKind::Background {
            backdrop::restore(doc, page)?;
        }
        let list = contents(doc, page)?;
        let before = list.len();
        let mut kept: Vec<Object> = list.into_iter().filter(|o| stream_tag(doc, o).as_deref() != Some(kind.tag())).collect();
        removed += before - kept.len();
        // Strip only wrapper pairs whose close ends the list (after stripping the pairs after
        // it): nothing comes after them to need the state they restore. Pairs come from the
        // operators; for content that can't be read that precisely, from the wrapper streams
        // alone, so updating a mark there doesn't nest another wrapper each time.
        if before != kept.len() {
            let wrappers = match isolation(doc, &kept) {
                Isolation::Clean { wrappers, .. } => wrappers,
                Isolation::Unknown { .. } | Isolation::TooDeep => {
                    let mut opens = Vec::new();
                    let mut pairs = Vec::new();
                    for (i, o) in kept.iter().enumerate() {
                        match wrapper_role(doc, o) {
                            Some(true) => opens.push(i),
                            Some(false) => pairs.extend(opens.pop().map(|open| (open, i))),
                            None => {}
                        }
                    }
                    pairs
                }
            };
            let pairs: std::collections::HashMap<usize, usize> = wrappers.into_iter().map(|(open, close)| (close, open)).collect();
            let mut discarded = std::collections::HashSet::new();
            let mut end = kept.len();
            while let Some(close) = end.checked_sub(1) {
                if discarded.contains(&close) {
                    end = close;
                } else if let Some(&open) = pairs.get(&close) {
                    discarded.insert(open);
                    discarded.insert(close);
                    end = close;
                } else {
                    break;
                }
            }
            kept = kept.into_iter().enumerate().filter(|(i, _)| !discarded.contains(i)).map(|(_, o)| o).collect();
        }
        if before != kept.len() {
            if kind == MarkKind::HeaderFooter {
                drop_mark_faces(doc, page, &kept)?;
            }
            doc.update_dict(page.obj, |d| d.set(b"Contents".to_vec(), Object::Array(kept)))?;
        }
    }
    if kind == MarkKind::Watermark && removed > 0 {
        drop_watermark_layers(doc)?;
    }
    Ok(removed)
}

/// Take the fonts embedded for headers ([`MarkFace`]) off `page`, whose contents are now `kept`,
/// unless something there still names one (or can't be read).
fn drop_mark_faces(doc: &mut Document, page: &pdfcraft_model::Page, kept: &[Object]) -> Result<(), EditError> {
    let Some(mut res) = page.dict.get(b"Resources").and_then(|r| doc.dict(r)) else { return Ok(()) };
    let Some(mut fonts) = res.get(b"Font").and_then(|f| doc.dict(f)) else { return Ok(()) };
    let names: Vec<Vec<u8>> = fonts.iter().map(|(name, _)| name.clone()).filter(|name| name.starts_with(MARK_FACE.as_bytes())).collect();
    if names.is_empty() {
        return Ok(());
    }
    for o in kept {
        let Object::Stream(s) = &*doc.resolve(o) else { return Ok(()) };
        let Ok(data) = s.decoded_within(pdfcraft_cos::MAX_PAGE_DECODED) else { return Ok(()) };
        if data.windows(MARK_FACE.len()).any(|w| w == MARK_FACE.as_bytes()) {
            return Ok(());
        }
    }
    for name in &names {
        fonts.remove(name);
    }
    res.set(b"Font".to_vec(), Object::Dict(fonts));
    doc.update_dict(page.obj, |d| d.set(b"Resources".to_vec(), Object::Dict(res)))?;
    Ok(())
}

/// The pages (0-based) that have a mark of `kind`.
pub fn pages_marked(doc: &Document, kind: MarkKind) -> Vec<usize> {
    let marked = |o: &Object| stream_tag(doc, o).as_deref() == Some(kind.tag());
    let on = |page: &pdfcraft_model::Page| {
        page.dict.get(b"Contents").is_some_and(|c| match &*doc.resolve(c) {
            Object::Array(list) => list.iter().any(marked),
            _ => marked(c),
        })
    };
    page_list(doc).iter().enumerate().filter(|(_, page)| on(page)).map(|(i, _)| i).collect()
}

/// Which kinds of marks the document has (for enabling Update/Remove).
pub fn marks_present(doc: &Document) -> Vec<MarkKind> {
    added::scan_markers(doc).marks
}
