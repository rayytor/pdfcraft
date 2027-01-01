use super::blocks::{BlockStyle, TextBlock};
use super::fallback::MAX_TYPE3_GLYPHS;
use super::lines::{page_dict, text_lines};
use super::rewrite::{LineEdit, rewrite_block_from};
use super::{DecodeBudget, Dict, Document, EditError, Object, TextLine, TextSession};

/// An embedded source font or an approved bundled document-font choice.
/// Source bytes stay in memory and are never installed or copied into another document.
#[derive(Clone, Debug)]
pub struct TextEditorFont {
    pub resource: String,
    pub face: String,
    pub bytes: Vec<u8>,
    /// A selectable replacement, rather than a source/matching preview face. Merely listing
    /// this choice must not reload an open editor's font atlas.
    pub choice_only: bool,
}

/// Reserved document-font choice for explicitly replacing text with the bundled Thai face.
/// This is a selector, never a font resource written into a PDF.
const BUILTIN_THAI_FONT: &str = "builtin:thai";
/// How deep a row's descenders reach below its baseline, in ems.
const DESCENT: f64 = 0.2;

pub(super) fn builtin_thai_choice(fonts: &Dict) -> String {
    let mut choice = BUILTIN_THAI_FONT.to_owned();
    while fonts.contains(choice.as_bytes()) {
        choice.push('_');
    }
    choice
}

pub fn text_editor_fonts(doc: &Document, page: usize) -> Result<Vec<TextEditorFont>, EditError> {
    let p = page_dict(doc, page)?;
    let resources = p.dict.get(b"Resources").and_then(|o| doc.dict(o)).unwrap_or_default();
    let fonts = resources.get(b"Font").and_then(|o| doc.dict(o)).unwrap_or_default();
    let mut budget = 32_usize << 20;
    // Every program decoded counts, usable or not, so aliases of one program can't repeat the work.
    let mut decode = DecodeBudget::new(2 * budget, 0);
    let mut result = Vec::new();
    for (name, font) in fonts.iter().take(128) {
        let Some(font) = doc.dict(font) else { continue };
        let Some(bytes) = pdfcraft_fonts::pdf::embedded_sfnt_within(doc, &font, &mut decode) else { continue };
        if bytes.len() > budget {
            continue;
        }
        budget -= bytes.len();
        result.push(TextEditorFont {
            resource: String::from_utf8_lossy(name).into_owned(),
            face: pdfcraft_fonts::pdf::base_font_name(doc, &font).rsplit('+').next().unwrap_or_default().to_owned(),
            bytes,
            choice_only: false,
        });
    }
    // The approved full face follows all source subsets in the editor's font stack. It can
    // display newly inserted glyphs before Apply without changing the source text's face.
    let source_faces: Vec<_> = result.iter().map(|p| p.face.clone()).collect();
    for face in source_faces {
        for full in pdfcraft_fonts::embedding::matching_faces(&face) {
            if full.bytes.len() > budget || result.iter().any(|p| p.resource == format!("PCApproved{}", full.name())) {
                continue;
            }
            budget -= full.bytes.len();
            result.push(TextEditorFont {
                resource: format!("PCApproved{}", full.name()),
                face: face.clone(),
                bytes: full.bytes.to_vec(),
                choice_only: false,
            });
        }
    }
    // A missing source family must not make the bundled Thai replacement undiscoverable.
    // Offering it does not change the source; callers explicitly select this choice to replace it.
    if let Some(thai) = pdfcraft_fonts::document_thai_font()
        && thai.bytes.len() <= budget
    {
        result.push(TextEditorFont {
            resource: builtin_thai_choice(&fonts),
            face: thai.family.into(),
            bytes: thai.bytes.to_vec(),
            choice_only: true,
        });
    }
    Ok(result)
}

/// Load an explicit full face into this page's resources. Nothing on the page is replaced;
/// the new resource can complete matching source subsets or be chosen in a text style.
pub fn register_text_font(doc: &mut Document, page: usize, bytes: &[u8]) -> Result<String, EditError> {
    pdfcraft_fonts::embedding::validate_document_input(bytes).map_err(EditError::Invalid)?;
    let (_, postscript) = pdfcraft_fonts::embedding::names(bytes).map_err(EditError::Invalid)?;
    let p = page_dict(doc, page)?;
    let mut resources = p.dict.get(b"Resources").and_then(|o| doc.dict(o)).unwrap_or_default();
    let mut fonts = resources.get(b"Font").and_then(|o| doc.dict(o)).unwrap_or_default();
    let name = pdfcraft_fonts::embedding::embed(doc, &mut fonts, bytes, &postscript).map_err(EditError::Invalid)?;
    resources.set(b"Font".to_vec(), Object::Dict(fonts));
    doc.update_dict(p.obj, |d| d.set(b"Resources".to_vec(), Object::Dict(resources)))?;
    Ok(name)
}

/// How many line breaks `text` ends with (after its last letter).
pub(crate) fn end_rows(text: &str) -> f64 {
    text[text.trim_end().len()..].matches('\n').count() as f64
}

/// The step between rows (baseline, leading) of a paragraph: the least between two of them, or
/// one leading when there is one row.
fn row_step(mut rows: Vec<(f64, f64)>) -> f64 {
    rows.sort_by(|a, b| b.0.total_cmp(&a.0));
    let size = rows.last().map_or(0.0, |r| r.1 / 1.2);
    let step = rows.windows(2).map(|w| w[0].0 - w[1].0).filter(|d| *d > size * 0.3).fold(f64::INFINITY, f64::min);
    if step.is_finite() { step } else { rows.last().map_or(0.0, |r| r.1) }
}

/// [`row_step`] of paragraph `source` among the page's `lines`, if it has a row with letters; of a
/// lone row, the one its settings say.
pub(crate) fn source_row_step(lines: &[TextLine], source: &TextBlock) -> Option<f64> {
    if let Some(known) = source.settings.filter(|_| source.rows.len() == 1) {
        return Some(known.step);
    }
    let rows: Vec<(f64, f64)> = source
        .lines
        .iter()
        .filter_map(|i| lines.get(*i))
        .filter(|l| !l.text.trim().is_empty())
        .map(|l| (l.baseline()[1], l.wrap_leading()))
        .collect();
    (!rows.is_empty()).then(|| row_step(rows))
}

/// Read-only draft bounds, measured with the same PDF rewrite used by Apply/Save.
#[derive(Clone, Debug, PartialEq)]
pub struct TextEditLayout {
    pub source_rect: [f64; 4],
    pub draft_rect: Option<[f64; 4]>,
    pub overflow: bool,
    /// The lowest baseline of the source's rows and of the draft's (user space, upright text):
    /// how far the draft grows down by its rows, whatever its fonts' descents.
    pub(crate) baselines: Option<(f64, f64)>,
}

pub fn text_edit_layout(doc: &Document, page: usize, block: usize, text: &str, style: &BlockStyle) -> Result<TextEditLayout, EditError> {
    TextSession::open(doc, page, block)?.layout(text, style)
}

/// A draft of paragraph `source` (number `block` among the page's `lines`) laid out by the rewrite
/// Apply runs, on a copy of `doc`.
pub(crate) fn layout_draft(
    doc: &Document,
    page: usize,
    lines: &[TextLine],
    source: &TextBlock,
    block: usize,
    text: &str,
    style: &BlockStyle,
) -> Result<TextEditLayout, EditError> {
    layout_draft_kept(doc, page, lines, source, block, text, style).map(|(layout, _)| layout)
}

/// [`layout_draft`], with the copy of `doc` the draft was written into and what writing it did
/// (`None` when the draft is the paragraph as it is and nothing was written): the rewrite itself,
/// so a caller that keeps it need not write the draft a second time.
pub(crate) fn layout_draft_kept(
    doc: &Document,
    page: usize,
    lines: &[TextLine],
    source: &TextBlock,
    block: usize,
    text: &str,
    style: &BlockStyle,
) -> Result<(TextEditLayout, Option<(Document, LineEdit)>), EditError> {
    if text == source.editor_text
        && (BlockStyle { push_below: false, ids: false, paragraphs: false, list_item: false, ..style.clone() }) == BlockStyle::default()
    {
        return Ok((TextEditLayout { source_rect: source.rect, draft_rect: Some(source.rect), overflow: false, baselines: None }, None));
    }
    // Subtract the untouched runs by value, rather than by operator offsets: a rewrite may
    // split BT/ET or add font resources. A multiset also handles coincident repeated text.
    // Boxes are compared to a hundredth of a point: rewriting the stream can move a later,
    // untouched line by a rounding error (the text matrix it reopens with is written rounded, and
    // lines after it in the same text object move with it), which would make it count as part of
    // the draft, and push everything below down by the rows it spans (Dokuman). Its size and
    // colour are written rounded too (9.999756 as 9.9998), so they are compared as closely.
    let key = |line: &TextLine| (line.text.clone(), line.font.clone());
    // Each untouched line's box, size and colour, by its text and font.
    type Drawn = ([f64; 4], f64, [f64; 3]);
    let mut untouched: std::collections::BTreeMap<_, Vec<Drawn>> = std::collections::BTreeMap::new();
    for (index, line) in lines.iter().enumerate() {
        if !source.lines.contains(&index) {
            untouched.entry(key(line)).or_default().push((line.rect, line.size, line.color));
        }
    }
    let near = |a: f64, b: f64| (a - b).abs() < 0.01;
    let mut draft = doc.clone();
    let written = rewrite_block_from(&mut draft, page, lines.to_vec(), block, Some(text), style, MAX_TYPE3_GLYPHS)?;
    let mut rect: Option<[f64; 4]> = None;
    let mut lowest: Option<f64> = None;
    // The draft's rows, by their baselines and the leading each was written with.
    let mut rows: Vec<(f64, f64)> = Vec::new();
    // Each written row's baseline and size, for the depth of the lowest one's descenders.
    let mut sized: Vec<(f64, f64)> = Vec::new();
    for line in text_lines(&draft, page)? {
        if let Some(rects) = untouched.get_mut(&key(&line))
            && let Some(at) = rects.iter().position(|(r, size, color)| {
                r.iter().zip(&line.rect).all(|(a, b)| near(*a, *b))
                    && near(*size, line.size)
                    && color.iter().zip(&line.color).all(|(a, b)| (a - b).abs() < 0.001)
            })
        {
            rects.swap_remove(at);
            continue;
        }
        // Spaces typed after a row's last word are drawn but show nothing, so an upright row is
        // measured to the end of its last word: they don't make a draft overflow (#4199).
        let mut r = line.rect;
        if line.upright() && !line.ink.is_empty() {
            if crate::bidi::rtl_base(&line.text) {
                r[0] = r[0].max(line.ink.iter().map(|i| i[0]).fold(f64::INFINITY, f64::min));
            } else {
                r[2] = r[2].min(line.ink.iter().map(|i| i[2]).fold(f64::NEG_INFINITY, f64::max));
            }
        }
        rect = Some(rect.map_or(r, |a| [a[0].min(r[0]), a[1].min(r[1]), a[2].max(r[2]), a[3].max(r[3])]));
        if !line.text.trim().is_empty() {
            lowest = Some(lowest.map_or(line.baseline()[1], |b: f64| b.min(line.baseline()[1])));
            rows.push((line.baseline()[1], line.wrap_leading()));
            sized.push((line.baseline()[1], line.size));
        }
    }
    // Empty rows typed at the end (Enter pressed after the last word) are drawn as nothing, but
    // take their room as empty rows between words do: a row each, at the paragraph's leading.
    // Those the paragraph ended with already are in its own room, and so are those made for it.
    let empty_rows = end_rows(text) - end_rows(&source.editor_text) - style.rows_unseen(source) as f64;
    if empty_rows != 0.0
        && let Some(low) = lowest
    {
        // The paragraph's own leading, as long as no other one is asked for: the room an empty
        // row made is the room it gives back, however the rows of the draft are spaced.
        let own = (style.line_spacing.is_none() && style.size.is_none()).then(|| source_row_step(lines, source)).flatten();
        let step = own.unwrap_or_else(|| row_step(rows));
        lowest = Some(low - empty_rows * step);
        if let Some(r) = rect.as_mut() {
            r[1] = r[1].min(low - empty_rows * step);
        }
    }
    let source_lowest =
        source.lines.iter().filter_map(|i| lines.get(*i)).filter(|l| !l.text.trim().is_empty()).map(|l| l.baseline()[1]).reduce(f64::min);
    // A lowest row made larger reaches lower by the depth its larger descenders add (smaller: less
    // low), which what lies below makes room for (or takes back) as for a row's move.
    let size_at = |rows: &mut dyn Iterator<Item = (f64, f64)>, baseline: Option<f64>| {
        baseline.map_or(0.0, |b| rows.filter(|(at, _)| (at - b).abs() < 0.01).map(|(_, size)| size).fold(0.0, f64::max))
    };
    let old_size = size_at(
        &mut source.lines.iter().filter_map(|i| lines.get(*i)).filter(|l| !l.text.trim().is_empty()).map(|l| (l.baseline()[1], l.size)),
        source_lowest,
    );
    let new_size = size_at(&mut sized.iter().copied(), lowest);
    // Only where the edit sets sizes: a new row without the larger bullet of the row above it is
    // no row made smaller (a new item of a tight list ran a little into the item after it).
    let resizes = style.size.is_some() || style.ranges.iter().any(|r| r.size.is_some());
    if resizes && old_size > 0.1 && new_size > 0.1 && empty_rows == 0.0 {
        lowest = lowest.map(|low| low - DESCENT * (new_size - old_size));
    }
    let upright = source.rotation.abs() < 0.01;
    let overflow = rect
        .is_some_and(|r| r[0] < source.rect[0] - 0.5 || r[1] < source.rect[1] - 0.5 || r[2] > source.rect[2] + 0.5 || r[3] > source.rect[3] + 0.5);
    Ok((
        TextEditLayout { source_rect: source.rect, draft_rect: rect, overflow, baselines: source_lowest.zip(lowest).filter(|_| upright) },
        Some((draft, written)),
    ))
}
