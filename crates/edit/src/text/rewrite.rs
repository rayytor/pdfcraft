use super::blocks::{BlockStyle, TextBlock, TextScript, paragraph_separator, row_break, wrap_rows};
use super::decor::{STRIKETHROUGH, UNDERLINE, WEIGHT, mark_script, rule_ops};
use super::fallback::{
    Encoder, MAX_TYPE3_GLYPHS, Type3Fallback, Type3Run, drop_unused_fallback_fonts, is_variation_selector, needs_type3, no_japanese_font,
    source_character_advance, source_encodes, source_fallback_runs, source_family, source_program_completes, source_show, source_space, source_width,
    type3_encode, type3_font,
};
use super::interp::{Carry, Origin, TextState, interpret};
use super::lines::{
    content_streams, dropped_advances, dropped_side_effects, first_op_after_damage, joined, page_dict, reopen_text_object, rewritten_contents,
    show_side_effects, splice, text_lines,
};
use super::{
    Dict, Document, EditError, GapStretch, HashMap, HashSet, LOOSE_GAP_STRETCH, Matrix, Metrics, Object, Op, PdfString, TextLine, TextSession,
    alignment_frame, among_small_capitals, beside_edge, drawn_word_gap, gap_widening, group_blocks_around, is_centred, justified_edge, page_blocks,
    parse, rewrite_changed_words, rewrite_styled_block, row_limits, source_glyphs,
};

/// What replacing a line did.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct LineEdit {
    /// `Some(font)` when the line's font couldn't show the new text and Helvetica was used.
    pub substituted: Option<String>,
    /// Each font of the paragraph that lacked a letter of the new text, and the font that drew
    /// that letter instead (the paragraph rewrite fills this in; see [`FontSubstitute`]).
    pub fonts: Vec<FontSubstitute>,
}

/// A paragraph font couldn't show some typed letters (its embedded subset lacks them), so
/// another font drew those letters. Letters the paragraph's font has keep that font.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontSubstitute {
    /// The paragraph's font, without its subset tag (`TimesNewRomanPSMT`).
    pub requested: String,
    /// The font the letters were drawn with: an installed font's PostScript name
    /// (`TimesNewRomanPSMT`, `LiberationSerif`), or the built-in stand-in (`Inter`, `Times-Roman`).
    pub used: String,
    pub kind: SubstituteKind,
    /// The letters drawn with it, each once, in order of first appearance.
    pub chars: String,
}

/// What kind of font drew the letters the paragraph's font lacks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubstituteKind {
    /// The same font (family and style), installed on this computer, embedded into the file:
    /// the letters look like the text around them.
    SameFontInstalled,
    /// No installed font matches: the closest installed font of the same kind (serif,
    /// sans-serif or monospaced, bold and italic kept), embedded into the file. It looks different.
    OtherInstalledFont,
    /// No installed font could draw the letters: PdfCraft's built-in stand-in (its bundled
    /// outlines, or a standard PDF font the viewer supplies). It looks different.
    BuiltIn,
}

impl SubstituteKind {
    /// Whether the letters look different from the text around them (a warning is due).
    pub fn differs(self) -> bool {
        self != SubstituteKind::SameFontInstalled
    }
}

/// Adds `ch`, drawn in `used` for `requested`, to `list`: one entry per pair of fonts.
///
/// Not a space of any width: it draws nothing, so nothing looks different (Dokuman: a running
/// head's em space, which its font has no code for, raised the warning that letters were drawn
/// in another font).
pub(crate) fn note_substitute(list: &mut Vec<FontSubstitute>, requested: &str, used: &str, kind: SubstituteKind, ch: char) {
    if ch.is_whitespace() || super::fallback::is_zero_width_space(ch) {
        return;
    }
    let requested = super::strip_subset_tag(requested);
    match list.iter_mut().find(|s| s.requested == requested && s.used == used) {
        Some(s) => {
            if !s.chars.contains(ch) {
                s.chars.push(ch);
            }
        }
        None => list.push(FontSubstitute { requested: requested.to_owned(), used: used.to_owned(), kind, chars: ch.to_string() }),
    }
}

/// The fonts installed on this computer that may complete a paragraph font. Unit tests see none
/// unless they set some ([`TEST_INSTALLED_FONTS`]), so they don't depend on this computer's fonts.
pub(crate) fn installed_fonts() -> std::sync::Arc<pdfcraft_fonts::installed::InstalledFonts> {
    #[cfg(test)]
    {
        TEST_INSTALLED_FONTS.with(|f| f.borrow().clone())
    }
    #[cfg(not(test))]
    {
        pdfcraft_fonts::installed::InstalledFonts::system()
    }
}

#[cfg(test)]
thread_local! {
    /// The installed fonts [`installed_fonts`] gives on this test's thread.
    pub(crate) static TEST_INSTALLED_FONTS: std::cell::RefCell<std::sync::Arc<pdfcraft_fonts::installed::InstalledFonts>> = Default::default();
}

thread_local! {
    /// Scoped preferred fallback font family for text editing on this thread.
    static PREFERRED_FALLBACK_FONT: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// Runs `f` with `family` set as the preferred installed fallback font family to try first
/// when a document's embedded font subset lacks glyphs during text editing.
pub fn with_fallback_font<R>(family: Option<&str>, f: impl FnOnce() -> R) -> R {
    struct Guard(Option<String>);
    impl Drop for Guard {
        fn drop(&mut self) {
            PREFERRED_FALLBACK_FONT.with(|slot| *slot.borrow_mut() = self.0.take());
        }
    }
    let next = family.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    let prev = PREFERRED_FALLBACK_FONT.with(|slot| slot.borrow_mut().replace(next.unwrap_or_default()).filter(|s| !s.is_empty()));
    if family.map(str::trim).is_none_or(str::is_empty) {
        PREFERRED_FALLBACK_FONT.with(|slot| *slot.borrow_mut() = None);
    }
    let _guard = Guard(prev);
    f()
}

/// The preferred installed fallback font family active on this thread, if any.
pub(crate) fn preferred_fallback_font() -> Option<String> {
    PREFERRED_FALLBACK_FONT.with(|slot| slot.borrow().clone().filter(|s| !s.is_empty()))
}

/// Replace the text of line `line` (an index into [`text_lines`]) on `page` with `text`.
pub fn replace_line(doc: &mut Document, page: usize, line: usize, text: &str) -> Result<LineEdit, EditError> {
    let edit = replace_line_with_limit(doc, page, line, text, MAX_TYPE3_GLYPHS)?;
    drop_unused_fallback_fonts(doc, page);
    Ok(edit)
}

/// Refuses a rewrite that would remove text drawn as a clipping path (`4 Tr` to `7 Tr`). Such
/// glyphs are not ink but a mask, and whatever is painted through them takes their shape.
/// Removing the glyphs removes the mask, and the fill or image behind floods its own rectangle
/// instead -- the artwork is destroyed, in a file that still opens without a warning (#3429).
/// `clear_block` already refuses these for the same reason.
///
/// Every line the rewrite drops is checked, not only the one being replaced: a line's runs need
/// not share a rendering mode (see [`TextLine::clips`]), and [`coincident_ops`] drops a whole
/// overlapping line without regard to its mode -- so a mask could go with text that is ink.
pub(super) fn refuse_clipping_text(lines: &[TextLine], dropped: &std::collections::HashSet<usize>) -> Result<(), EditError> {
    if lines.iter().any(|l| l.clips && l.ops.iter().any(|op| dropped.contains(op))) {
        return Err(EditError::Invalid("text used as a clipping path cannot be edited: its glyphs mask the artwork behind them".into()));
    }
    Ok(())
}

/// Takes all the text of the paragraphs `blocks` (indexes into [`text_blocks`]) off `page`, with
/// their underlines, in one pass over the page's content: the same as emptying them one by one
/// with [`rewrite_block`] (text after them in a text object keeps its place), without reading the
/// page again for each. What lies under them does not move up. On an error nothing changes.
pub fn delete_blocks(doc: &mut Document, page: usize, blocks: &[usize]) -> Result<(), EditError> {
    delete_blocks_but(doc, page, blocks, None)
}

/// [`delete_blocks`] leaving paragraph `stays` whole, also where it draws the same words in the same
/// place as a deleted one (a text joined onto its heading, whose later rows can fall on the old
/// ones): those are otherwise taken for a shadow of the deleted words, and go with them.
pub(super) fn delete_blocks_beside(doc: &mut Document, page: usize, blocks: &[usize], stays: usize) -> Result<(), EditError> {
    delete_blocks_but(doc, page, blocks, Some(stays))
}

fn delete_blocks_but(doc: &mut Document, page: usize, blocks: &[usize], stays: Option<usize>) -> Result<(), EditError> {
    let lines = text_lines(doc, page)?;
    let all = page_blocks(doc, page, &lines);
    let mut targets: Vec<&TextLine> = Vec::new();
    for index in blocks {
        let block = all.get(*index).ok_or_else(|| EditError::Invalid(format!("page {} has no paragraph {}", page + 1, index + 1)))?;
        targets.extend(block.lines.iter().filter_map(|i| lines.get(*i)));
    }
    targets.iter().try_for_each(|line| line.ensure_editable())?;
    let mut dropped = coincident_ops(&lines, &targets);
    dropped.extend(targets.iter().flat_map(|l| l.ops.iter().copied()));
    drop_ops(doc, page, &lines, dropped, stays.and_then(|i| all.get(i)))
}

/// Where the text of paragraphs `blocks` (indexes into [`text_blocks`]) stands among the text
/// `page` shows: 0 is its first text-showing operator. Taking drawings or pictures off the page
/// does not change these places, as it does the operators' indexes.
pub(super) fn shown_places(doc: &Document, page: usize, blocks: &[usize]) -> Result<std::collections::BTreeSet<usize>, EditError> {
    let ops = paragraph_ops(doc, page, blocks, true)?;
    Ok(showing_ops(doc, page)?.into_iter().enumerate().filter(|(_, op)| ops.contains(op)).map(|(place, _)| place).collect())
}

/// The indexes of the operators of `page` that show text, in order.
fn showing_ops(doc: &Document, page: usize) -> Result<Vec<usize>, EditError> {
    let ops = super::held::ops(&joined(&content_streams(doc, &page_dict(doc, page)?.dict)?));
    Ok(ops.iter().enumerate().filter(|(_, o)| ["Tj", "TJ", "'", "\""].iter().any(|k| o.is(k))).map(|(i, _)| i).collect())
}

/// [`delete_blocks`] for the text at `places` ([`shown_places`]), however it groups now.
pub(super) fn delete_shown(doc: &mut Document, page: usize, places: &std::collections::BTreeSet<usize>) -> Result<(), EditError> {
    if places.is_empty() {
        return Ok(());
    }
    let showing = showing_ops(doc, page)?;
    let shows: std::collections::HashSet<usize> = showing.iter().copied().collect();
    let mut dropped: std::collections::HashSet<usize> = places.iter().filter_map(|place| showing.get(*place).copied()).collect();
    let lines = text_lines(doc, page)?;
    // A row that goes whole takes along what else is its own: its marked content and its shadow.
    let whole: Vec<&TextLine> = lines.iter().filter(|l| l.ops.iter().filter(|op| shows.contains(op)).all(|op| dropped.contains(op))).collect();
    dropped.extend(coincident_ops(&lines, &whole));
    dropped.extend(whole.iter().flat_map(|l| l.ops.iter().copied()));
    drop_ops(doc, page, &lines, dropped, None)
}

/// Takes the operators `dropped` of `page` (whose rows are `lines`) and the underlines of their
/// text off it, but for what `stays` draws.
fn drop_ops(
    doc: &mut Document,
    page: usize,
    lines: &[TextLine],
    mut dropped: std::collections::HashSet<usize>,
    stays: Option<&TextBlock>,
) -> Result<(), EditError> {
    let staying = stays.into_iter().flat_map(|b| &b.lines).filter_map(|i| lines.get(*i)).flat_map(|l| &l.ops);
    let staying: std::collections::HashSet<usize> = staying.copied().collect();
    dropped.retain(|op| !staying.contains(op));
    dropped.extend(super::decor::rules_with(lines, &dropped));
    refuse_clipping_text(lines, &dropped)?;
    let p = page_dict(doc, page)?;
    let res = p.dict.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_default();
    let streams = content_streams(doc, &p.dict)?;
    let pieces = joined(&streams);
    let ops = super::held::ops(&pieces);
    let mut advances = dropped_advances(doc, &ops, &res, &dropped);
    let new_data = splice(&pieces, &ops, |i| {
        let keep = !dropped.contains(&i);
        let mut insert = dropped_side_effects(&ops, i, keep, None);
        insert.extend(advances.remove(&i));
        (insert, keep)
    });
    let contents = rewritten_contents(doc, &streams, new_data)?;
    doc.update_dict(p.obj, |d| d.set(b"Contents".to_vec(), contents))?;
    Ok(())
}

/// [`replace_line`] with the most unique characters one generated font may hold (tests lower it).
pub(crate) fn replace_line_with_limit(doc: &mut Document, page: usize, line: usize, text: &str, max_glyphs: usize) -> Result<LineEdit, EditError> {
    let text = text.replace(row_break, " ");
    let lines = text_lines(doc, page)?;
    let target = lines.get(line).cloned().ok_or_else(|| EditError::Invalid(format!("page {} has no line {}", page + 1, line + 1)))?;
    target.ensure_editable()?;
    // Copies of the line drawn on the same baseline go with it, so the replacement is all that
    // shows. Which operators go is settled here, before any font is generated, so that a refusal
    // leaves the document untouched.
    let mut drops = coincident_ops(&lines, &[&target]);
    drops.extend(target.ops.iter().copied());
    refuse_clipping_text(&lines, &drops)?;
    let p = page_dict(doc, page)?;
    let mut res = p.dict.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_default();
    let mut fonts_res = res.get(b"Font").map(|f| doc.resolve(f)).and_then(|f| f.as_dict().cloned()).unwrap_or_default();
    let streams = content_streams(doc, &p.dict)?;
    let pieces = joined(&streams);
    let ops = super::held::ops(&pieces);
    let first = target.ops.first().copied().filter(|i| *i < ops.len()).ok_or_else(|| EditError::Invalid("the page's content changed".into()))?;
    // The line's own font, when it can show every character.
    let font = fonts_res.get(target.font.as_bytes()).and_then(|f| doc.resolve(f).as_dict().cloned()).map(|d| Metrics::from_dict(doc, &d));
    let visual_indic = font.as_ref().is_some_and(|m| m.visual_order) || target.visual_order;
    let indic_text = if visual_indic { crate::indic::to_visual(&text) } else { text.clone() };
    // Typed in logical order; drawn left to right (right-to-left runs reversed).
    let shown = crate::bidi::to_visual(&indic_text);
    let reused = font.as_ref().filter(|m| source_encodes(m, &shown));
    let mut substituted = None;
    let mut replacement: Vec<Op> = Vec::new();
    // ' and " also move to the next line (and " sets the spacing); keep that.
    replacement.extend(ops.get(first).map(show_side_effects).unwrap_or_default());
    match reused {
        Some(metrics) => replacement.extend(source_show(
            metrics,
            &shown,
            target.origin.state.font.as_ref().map_or(target.size, |(_, size)| *size),
            source_space(doc, &fonts_res, metrics),
            target.origin.state.char_spacing,
            target.origin.state.word_spacing,
        )?),
        None => {
            let fallback_shown = crate::bidi::to_visual(&text);
            if needs_type3(&text) {
                let fallback = type3_font(doc, &mut fonts_res, &text, source_family(&target.base_font), target.bold, max_glyphs)?;
                let runs = type3_encode(&fallback, &fallback_shown)
                    .ok_or_else(|| EditError::Invalid(format!("\"{text}\" can't be shown by the {} fallback", fallback.family)))?;
                let size = font_size_before(&ops, first).unwrap_or(target.size);
                let spacing = target.origin.state.char_spacing;
                for run in runs {
                    replacement.push(Op::new("Tf", vec![Object::name(&run.name), pdfcraft_content::num(size)]));
                    if let Some(tc) = run.spacing {
                        // A variation selector's empty glyph: shown at spacing zero, then the
                        // line's own spacing back, so it adds no advance.
                        replacement.push(Op::new("Tc", vec![pdfcraft_content::num(tc)]));
                        replacement.push(Op::new("Tj", vec![Object::String(PdfString::literal(run.bytes))]));
                        replacement.push(Op::new("Tc", vec![pdfcraft_content::num(spacing)]));
                    } else {
                        replacement.push(Op::new("Tj", vec![Object::String(PdfString::literal(run.bytes))]));
                    }
                }
                replacement.push(Op::new("Tf", vec![Object::name(&target.font), pdfcraft_content::num(size)]));
                substituted = Some(format!("{} Type3", fallback.family));
            } else {
                let win = pdfcraft_fonts::win_ansi(&fallback_shown);
                // WinAnsi turns what it can't show into '?'; refuse rather than print the wrong thing.
                let back: String = win.iter().map(|b| char::from_u32(u32::from(*b)).unwrap_or('?')).collect();
                if fallback_shown.chars().zip(back.chars()).any(|(a, b)| b == '?' && a != '?') {
                    return Err(EditError::Invalid(format!("\"{text}\" has characters neither {} nor Helvetica can show", target.base_font)));
                }
                // The size in text space: the current Tf's size.
                let size = font_size_before(&ops, first).unwrap_or(target.size);
                let family = source_family(&target.base_font);
                let base = family.base_font(target.bold, target.italic);
                let substitute_name = format!("PCEd{}", base.replace('-', ""));
                replacement.push(Op::new("Tf", vec![Object::name(&substitute_name), pdfcraft_content::num(size)]));
                replacement.push(Op::new("Tj", vec![Object::String(PdfString::literal(win))]));
                replacement.push(Op::new("Tf", vec![Object::name(&target.font), pdfcraft_content::num(size)]));
                substituted = Some(base.to_string());
                let mut f = Dict::new();
                f.set(b"Type".to_vec(), Object::name("Font"));
                f.set(b"Subtype".to_vec(), Object::name("Type1"));
                f.set(b"BaseFont".to_vec(), Object::name(base));
                f.set(b"Encoding".to_vec(), Object::name("WinAnsiEncoding"));
                set_standard_font(doc, &mut fonts_res, &substitute_name, f);
            }
        }
    }
    // Rebuild: the line's first operator becomes the replacement, its others go. Each other
    // dropped `'` or `"` (a later run, or a copy on the same baseline) leaves its line move and
    // spacing behind, as the first one does inside the replacement, and a dropped copy its advance
    // where text after it is placed by that (the line's own runs give way to the replacement's).
    let mut advances = dropped_advances(doc, &ops, &res, &drops);
    for i in &target.ops {
        advances.remove(i);
    }
    let new_data = splice(&pieces, &ops, |i| {
        if i == first {
            return (std::mem::take(&mut replacement), false);
        }
        let keep = !drops.contains(&i);
        let mut insert = dropped_side_effects(&ops, i, keep, None);
        insert.extend(advances.remove(&i));
        (insert, keep)
    });
    let contents = rewritten_contents(doc, &streams, new_data)?;
    let page_ref = p.obj;
    if substituted.is_some() {
        res.set(b"Font".to_vec(), Object::Dict(fonts_res));
    }
    doc.update_dict(page_ref, |d| {
        d.set(b"Contents".to_vec(), contents);
        if substituted.is_some() {
            d.set(b"Resources".to_vec(), Object::Dict(res));
        }
    })?;
    Ok(LineEdit { substituted, ..Default::default() })
}

/// Puts the standard-font dictionary `font` in `fonts_res` as `name`: as an object of its own, not
/// a dictionary inside the resources, since readers that list a page's fonts by object (Poppler's
/// `pdffonts`) fail on a font without a number. An object of the page with that dictionary already
/// is kept.
pub(crate) fn set_standard_font(doc: &mut Document, fonts_res: &mut Dict, name: &str, font: Dict) {
    let same = fonts_res.get(name.as_bytes()).is_some_and(|f| matches!(f, Object::Ref(_)) && doc.dict(f).is_some_and(|d| d == font));
    if !same {
        let font = Object::Ref(doc.add(Object::Dict(font)));
        fonts_res.set(name.as_bytes().to_vec(), font);
    }
}

/// The size of the last `Tf` before operator `at`.
fn font_size_before(ops: &[Op], at: usize) -> Option<f64> {
    ops[..at].iter().rev().find(|o| o.is("Tf")).and_then(|o| o.num(1))
}

/// Operators of every line that is another drawing of one of `targets` (fake bold, an invisible
/// text layer). A surviving copy would show the old text under the replacement.
///
/// A copy overlaps a target by more than half the smaller box and sits on the same baseline
/// (within the tolerance that joins showing operators onto one line). A neighbouring line can
/// share box area when the leading is tighter than the font's ascent plus descent; its baseline
/// is farther away, so it stays.
/// The operators of one `/PCBlank` marker: an empty row a rewrite wrote after the text shown before
/// it. A hanging one carries `/Hang 1` ([`TextBlock::blank_hang`]).
pub(crate) fn blank_marker(hung: bool, gap: f64) -> [Op; 2] {
    if hung || gap > 0.0 {
        let mut properties = Dict::new();
        if hung {
            properties.set(b"Hang".to_vec(), Object::Int(1));
        }
        if gap > 0.0 {
            properties.set(b"Gap".to_vec(), Object::Real(gap));
        }
        [Op::new("BDC", vec![Object::name("PCBlank"), Object::Dict(properties)]), Op::new("EMC", vec![])]
    } else {
        [Op::new("BMC", vec![Object::name("PCBlank")]), Op::new("EMC", vec![])]
    }
}

/// The operators of the `/PCBlank` markers (empty rows a rewrite wrote) that stand right after
/// each of the operators `of`: they belong to the text shown there.
pub(crate) fn blank_marker_ops(ops: &[Op], of: &std::collections::HashSet<usize>) -> Vec<usize> {
    let mut found = Vec::new();
    for &op in of {
        let mut at = op.saturating_add(1);
        // Past what closes the text object, the graphics state and the paragraph's own marker,
        // and past text state set after the row that draws nothing (the rise a paragraph moved
        // down by is set back after its row: `0 Ts`).
        while let Some(o) = ops.get(at) {
            if (o.is("BMC") || o.is("BDC")) && o.name(0) == Some(b"PCBlank") && ops.get(at.saturating_add(1)).is_some_and(|n| n.is("EMC")) {
                found.extend([at, at.saturating_add(1)]);
                at = at.saturating_add(2);
            } else if matches!(o.op.as_slice(), b"ET" | b"Q" | b"EMC" | b"Ts" | b"Tc" | b"Tw" | b"Tz" | b"TL") {
                at = at.saturating_add(1);
            } else {
                break;
            }
        }
    }
    found.sort_unstable();
    found.dedup();
    found
}

/// Gives paragraph `block` of `page` exactly `rows` empty rows after its last row, as markers
/// in its text object (nothing is drawn): the page's text is read back with them
/// ([`TextLine::blank_after`]). For an edit that only added or took away line ends at the
/// paragraph's end and so leaves its letters as they are. With `hang` the last of them is marked
/// as hanging ([`TextBlock::blank_hang`]); `None` keeps the page's own.
pub(crate) fn set_blank_rows(
    doc: &mut Document,
    page: usize,
    source: &TextBlock,
    rows: usize,
    hang: Option<bool>,
    gap: Option<f64>,
) -> Result<(), EditError> {
    let lines = text_lines(doc, page)?;
    let Some(last) = source.rows.last().into_iter().flatten().filter_map(|i| lines.get(*i)).flat_map(|l| l.ops.iter().copied()).max() else {
        return Ok(());
    };
    let p = page_dict(doc, page)?;
    let streams = content_streams(doc, &p.dict)?;
    let pieces = joined(&streams);
    let ops = super::held::ops(&pieces);
    let old = blank_marker_ops(&ops, &std::iter::once(last).collect());
    let after = last.saturating_add(1);
    // The last empty row hangs when asked to, or when it did and nothing says otherwise.
    let hangs = rows > 0 && hang.unwrap_or_else(|| old.iter().any(|i| ops.get(*i).is_some_and(|o| o.is("BDC"))));
    let hung_now = old
        .iter()
        .any(|i| ops.get(*i).is_some_and(|o| o.is("BDC") && o.operands.get(1).and_then(Object::as_dict).is_some_and(|d| d.get(b"Hang").is_some())));
    // The room the last row keeps goes with that row: kept while rows are only added, gone with it.
    let gap_now = if rows < old.len() / 2 { 0.0 } else { source.blank_gap };
    let gap = if rows == 0 { 0.0 } else { gap.unwrap_or(gap_now).max(0.0) };
    if (old.len() == rows.saturating_mul(2) && hangs == hung_now && (gap - source.blank_gap).abs() < 1e-6) || ops.get(after).is_none() {
        return Ok(());
    }
    let new_data = splice(&pieces, &ops, |i| {
        let insert = if i == after {
            (0..rows).flat_map(|n| blank_marker(hangs && n + 1 == rows, if n + 1 == rows { gap } else { 0.0 })).collect()
        } else {
            Vec::new()
        };
        (insert, !old.contains(&i))
    });
    let contents = rewritten_contents(doc, &streams, new_data)?;
    doc.update_dict(p.obj, |d| d.set(b"Contents".to_vec(), contents))?;
    Ok(())
}

pub(crate) fn coincident_ops(lines: &[TextLine], targets: &[&TextLine]) -> std::collections::HashSet<usize> {
    let area = |r: [f64; 4]| ((r[2] - r[0]) * (r[3] - r[1])).max(0.0);
    let mut drop = std::collections::HashSet::new();
    for line in lines {
        let copy = targets.iter().any(|target| {
            let same_text = line.text.trim() == target.text.trim() || (line.origin.state.render_mode == 3) != (target.origin.state.render_mode == 3);
            same_text && overlaps_half(line.rect, target.rect, area) && on_same_baseline(line, target)
        });
        if copy {
            drop.extend(line.ops.iter().copied());
        }
    }
    drop
}

fn overlaps_half(a: [f64; 4], b: [f64; 4], area: impl Fn([f64; 4]) -> f64) -> bool {
    let ix = (b[2].min(a[2]) - b[0].max(a[0])).max(0.0);
    let iy = (b[3].min(a[3]) - b[1].max(a[1])).max(0.0);
    let small = area(b).min(area(a));
    small > 0.0 && ix * iy / small > 0.5
}

/// Perpendicular distance between baselines, in user space. Horizontal text compares height;
/// turned text compares the distance across the writing direction.
fn on_same_baseline(line: &TextLine, target: &TextLine) -> bool {
    let (dir, target_dir) = (line.direction(), target.direction());
    let same_dir = (dir.0 - target_dir.0).abs() < 1e-3 && (dir.1 - target_dir.1).abs() < 1e-3;
    let same_size = line.size.min(target.size) >= line.size.max(target.size) * 0.8;
    let angle = target.rotation().to_radians();
    let (sin, cos) = if angle.is_finite() { angle.sin_cos() } else { (0.0, 1.0) };
    let dx = line.origin.x - target.origin.x;
    let dy = line.origin.baseline - target.origin.baseline;
    let offset = dx.mul_add(-sin, dy * cos).abs();
    let size = line.size.min(target.size).max(1.0);
    same_dir && same_size && offset.is_finite() && offset < size * 0.3
}

/// `text` with each line or paragraph separator (U+2028, U+2029) after its last letter written as
/// a `\n`.
fn trailing_breaks_as_line_ends(text: &str) -> String {
    let body = text.trim_end();
    let tail: String = text[body.len()..].chars().map(|c| if matches!(c, '\u{2028}' | '\u{2029}') { '\n' } else { c }).collect();
    format!("{body}{tail}")
}

/// Rewrite paragraph `block` with new text (or its own) and formatting, rewrapped to its width.
pub fn rewrite_block(doc: &mut Document, page: usize, block: usize, text: Option<&str>, style: &BlockStyle) -> Result<LineEdit, EditError> {
    if !style.ids {
        return rewrite_block_checked(doc, page, block, text, style);
    }
    // The page's paragraphs get their numbers first, so that none of the steps below can regroup
    // them, and the rows this edit writes get theirs after it. A page whose content can't be
    // written (a damaged stream) stays without, and is edited as before.
    let mut work = doc.clone();
    let key = super::text_blocks(&work, page)?.get(block).map(super::BlockKey::of);
    let (block, adopt) = match super::ids::label_page(&mut work, page, None) {
        Ok(()) => {
            let now = super::text_blocks(&work, page)?;
            let block = key.and_then(|k| k.find(&now, block)).unwrap_or(block);
            // What the edit writes is this paragraph's: the runs without a number that had one before, or are new.
            let parted = style.paragraphs && text.is_some_and(|t| t.contains(['\n', '\u{2029}']));
            let edited = now.get(block).and_then(|b| {
                let unnumbered = super::ids::unnumbered(&work, page);
                Some(super::settings::Edited { id: b.id?, settings: b.settings, size: b.size, style, parted, unnumbered })
            });
            (block, edited)
        }
        Err(_) => {
            work = doc.clone();
            (block, None)
        }
    };
    let plain = BlockStyle { ids: false, ..style.clone() };
    let edit = rewrite_block_checked(&mut work, page, block, text, &plain)?;
    let mut labelled = work.clone();
    if super::ids::label_page(&mut labelled, page, adopt.as_ref()).is_ok() {
        work = labelled;
    }
    *doc = work;
    Ok(edit)
}

fn rewrite_block_checked(doc: &mut Document, page: usize, block: usize, text: Option<&str>, style: &BlockStyle) -> Result<LineEdit, EditError> {
    // A line break typed after the paragraph's last letter (U+2028, Shift+Enter) is an empty row
    // at its end, as a line end there is.
    let ended = text.map(trailing_breaks_as_line_ends);
    let text = ended.as_deref().or(text);
    let check = KeptText::before(doc, page, block, text, style)?;
    // Measured here, before the edit moves anything: the steps of the edit use this one.
    let gapped;
    let style = if style.paragraphs && style.typed_gap.is_none() && text.is_some_and(|t| t.contains('\n')) {
        let lines = super::text_lines(doc, page)?;
        let blocks = group_blocks_around(&lines, &|| super::push::drawn_boxes(doc, page));
        let cells = || super::cells::table_cells(doc, page).unwrap_or_default();
        match typed_paragraph_gap(&lines, &blocks, block, text, style, &|| super::push::furniture_where(doc, page, &blocks, true), &cells) {
            Some(gap) => {
                gapped = BlockStyle { typed_gap: Some(gap), ..style.clone() };
                &gapped
            }
            // A page with no gap between its paragraphs (a list's tight rows) has none for the new
            // one: said here, as after the room for it is made (`push_below`) its neighbours lie a
            // row farther and the page would seem to have a gap.
            None if style.space_after.is_none() && blocks.get(block).is_some_and(|b| text.is_some_and(|t| line_end_added(t, &b.reflow_text))) => {
                gapped = BlockStyle { typed_gap: Some(0.0), ..style.clone() };
                &gapped
            }
            None => style,
        }
    } else {
        style
    };
    let mut work = doc.clone();
    let was = text.and_then(|_| super::text_blocks(doc, page).ok()?.get(block).map(|b| b.rect));
    let edit = if style.push_below {
        super::push::rewrite_pushing(&mut work, page, block, text, style)?
    } else {
        rewrite_block_unchecked(&mut work, page, block, text, style)?
    };
    // The empty rows the paragraph now ends with are the ones the text ends with (a row kept as
    // it was keeps its old markers).
    if let (Some(t), Some(rect)) = (text, was) {
        let now = super::text_blocks(&work, page)?;
        let letters = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
        if let Some(found) = super::block_overlapping(&now, rect).and_then(|i| now.get(i)).filter(|b| letters(&b.editor_text) == letters(t)) {
            set_blank_rows(&mut work, page, found, t[t.trim_end().len()..].matches('\n').count(), style.blank_hang, style.blank_gap)?;
        }
    }
    if let Some(check) = check {
        check.after(&work, page)?;
    }
    *doc = work;
    Ok(edit)
}

/// Whether `text` has a line end its paragraph's text `old` has not: one more, or one more
/// before its last letter. The empty row a line end typed at the paragraph's end made (Enter, then
/// the next paragraph typed on that row in a later edit) has its line end in `old` already, but
/// only as an empty row: the paragraph typed on it is new, and set apart as one split off is.
pub(crate) fn line_end_added(text: &str, old: &str) -> bool {
    let inner = |t: &str| t.trim_end_matches('\n').matches('\n').count();
    text.matches('\n').count() > old.matches('\n').count() || inner(text) > inner(old)
}

/// [`rewrite_block`] without [`BlockStyle::push_below`] and without checking what it leaves.
pub(crate) fn rewrite_block_unchecked(
    doc: &mut Document,
    page: usize,
    block: usize,
    text: Option<&str>,
    style: &BlockStyle,
) -> Result<LineEdit, EditError> {
    let edit = rewrite_block_with_limit(doc, page, block, text, style, MAX_TYPE3_GLYPHS)?;
    drop_unused_fallback_fonts(doc, page);
    Ok(edit)
}

/// Where the last letter of a row ends: a space typed after it is no part of its edge.
fn letters_end(row: &[usize], lines: &[TextLine]) -> f64 {
    row.iter().filter_map(|i| lines.get(*i)).flat_map(|l| &l.ink).map(|r| r[2]).fold(f64::NEG_INFINITY, f64::max)
}

/// Whether a left-to-right paragraph is right-aligned, and so should keep its right edge as its
/// text changes (PdfCraft #2582, #10020). Of several rows it is when all end at one edge and the
/// last starts far to the right of the first. A single row is when its left edge is on no margin
/// and lines up with no other text, and its right edge is
///
/// - on the right margin;
/// - or level with the right edge of two other lines, or of one whose left edge lines up with
///   nothing either (a date over a name).
///
/// Level is half a point: on a page of ragged lines some line ends within a few points of any
/// place, and a row taken for right-aligned by such a line would move under the typing. A row that
/// fits none of it keeps growing to the right from its left edge.
fn right_anchored(b: &TextBlock, lines: &[TextLine], margins: [f64; 2]) -> bool {
    let (left, right) = (b.rect[0], b.rows.iter().map(|row| letters_end(row, lines)).fold(f64::NEG_INFINITY, f64::max));
    if b.rotation.abs() > 0.01 || ![left, right, margins[0], margins[1]].iter().all(|v| v.is_finite()) {
        return false;
    }
    let near = b.size.abs().clamp(0.5, 4.0);
    if b.rows.len() > 1 {
        let last = b.rows.last().and_then(|row| super::regions::row_rect(row, lines));
        return b.rows.iter().all(|row| (letters_end(row, lines) - right).abs() <= 0.5)
            && last.is_some_and(|last| last[0] - left > b.size.abs() * 4.0);
    }
    let others = || lines.iter().enumerate().filter(|(i, l)| !b.lines.contains(i) && !l.text.trim().is_empty());
    // Whether line `own` starts where another line does.
    let starts_level = |own: Option<usize>, left: f64, by: f64| others().any(|(i, l)| Some(i) != own && (l.rect[0] - left).abs() <= by);
    // A row that ends right on the margin comes past the other lines' left edge, and close to the
    // left margin, as it is typed on: only one that starts just there says nothing.
    let level = if (right - margins[1]).abs() <= 0.5 { 0.02 } else { near };
    if (left - margins[0]).abs() <= level || starts_level(None, left, level) {
        return false;
    }
    if (right - margins[1]).abs() <= near {
        return true;
    }
    let mut ends = others().filter(|(i, _)| (letters_end(&[*i], lines) - right).abs() <= 0.5);
    match (ends.next(), ends.next()) {
        (Some(_), Some(_)) => true,
        (Some((i, other)), None) => !starts_level(Some(i), other.rect[0], near),
        _ => false,
    }
}

/// The edges a new text of block `b` is set right-aligned between, where `b` is right-aligned
/// ([`right_anchored`]) and nothing else is asked for that says where its text goes.
fn right_column(doc: &Document, page: usize, b: &TextBlock, lines: &[TextLine], text: Option<&str>, style: &BlockStyle) -> Option<[f64; 2]> {
    let asked = style.width.is_some()
        || style.offset.is_some()
        || style.indent.is_some()
        || style.in_column.is_some()
        || !matches!(style.align, None | Some(crate::added::Align::Right));
    if asked || !text.is_some_and(|t| t != b.editor_text && t != b.reflow_text && !crate::bidi::rtl_base(t)) {
        return None;
    }
    right_aligned_between(doc, page, b, lines)
}

/// The edges block `b` is set right-aligned between: the left margin and where its rows end. `None`
/// where it does not read as right-aligned ([`right_anchored`], or the settings it carries).
pub(super) fn right_aligned_between(doc: &Document, page: usize, b: &TextBlock, lines: &[TextLine]) -> Option<[f64; 2]> {
    if let Some(known) = b.settings {
        return (known.align == crate::added::Align::Right).then_some([known.first, known.right]);
    }
    let found = pdfcraft_model::page(doc, page)?;
    let (crop, sides) = (found.crop(doc), super::side_margins(doc, &found));
    let margins = [crop[0] + sides[0], crop[2] - sides[1]];
    let right = b.rows.iter().map(|row| letters_end(row, lines)).fold(f64::NEG_INFINITY, f64::max);
    // A row nearly as wide as the page has its middle near the page's: with its end right on the
    // margin and its middle off the page's by more than a rounding, it is no centred title.
    let middle = (crop[0] + crop[2]) / 2.0;
    let on_margin = (right - margins[1]).abs() <= 0.5 && ((b.rect[0] + right) / 2.0 - middle).abs() > 0.01;
    let centred = !on_margin && is_centred(b, lines, middle, b.size);
    (!centred && right_anchored(b, lines, margins)).then(|| [margins[0].min(b.rect[0]), right])
}

/// What a paragraph rewrite must leave on its page: the letters the page shows between its crop
/// box's left and right edges, less the paragraph's, plus the draft's (white space and hyphens aside, which wraps add
/// and take away). A rewrite that loses or doubles letters, or draws some off the page, is
/// refused instead of saved: an edit never silently drops content.
pub(crate) struct KeptText {
    expected: HashMap<char, i64>,
    /// Count only letters between the crop box's edges: not when the edit asks for a size, width
    /// or place, which may set text past them on purpose.
    within: bool,
}

impl KeptText {
    /// `None` for what isn't checked: invisible (OCR) text, whose edits may cover words the scan
    /// still shows.
    pub(crate) fn before(doc: &Document, page: usize, block: usize, text: Option<&str>, style: &BlockStyle) -> Result<Option<Self>, EditError> {
        let blocks = super::text_blocks(doc, page)?;
        let Some(source) = blocks.get(block) else { return Ok(None) };
        if source.invisible {
            return Ok(None);
        }
        let within = style.size.is_none()
            && style.width.is_none()
            && style.offset.is_none()
            && style.indent.is_none()
            && style.rotation.is_none()
            && style.ranges.iter().all(|r| r.size.is_none());
        let mut expected = shown_letters(doc, page, within)?;
        for c in source.editor_text.chars().filter(|c| counted_letter(*c)) {
            *expected.entry(c).or_default() -= 1;
        }
        for c in text.unwrap_or(&source.editor_text).chars().filter(|c| counted_letter(*c)) {
            *expected.entry(c).or_default() += 1;
        }
        Ok(Some(Self { expected, within }))
    }

    pub(crate) fn after(&self, doc: &Document, page: usize) -> Result<(), EditError> {
        let shown = shown_letters(doc, page, self.within)?;
        let lost: String = self.expected.iter().filter(|(c, n)| shown.get(c).copied().unwrap_or(0) < **n).map(|(c, _)| *c).collect();
        let extra: String = shown.iter().filter(|(c, n)| self.expected.get(c).copied().unwrap_or(0) < **n).map(|(c, _)| *c).collect();
        if lost.is_empty() && extra.is_empty() {
            return Ok(());
        }
        let mut lost: Vec<char> = lost.chars().collect();
        lost.sort_unstable();
        let mut extra: Vec<char> = extra.chars().collect();
        extra.sort_unstable();
        Err(EditError::Invalid(format!(
            "the edit was not applied: the rewritten page would not show the paragraph's text as typed (letters missing or off the page: {:?}; letters doubled: {:?})",
            lost.into_iter().collect::<String>(),
            extra.into_iter().collect::<String>()
        )))
    }
}

/// Letters that count in [`KeptText`]: not white space, and not a hyphen a wrap may add or take away.
fn counted_letter(c: char) -> bool {
    !c.is_whitespace() && !c.is_control() && !row_break(c) && !matches!(c, '-' | '\u{ad}' | '\u{2010}')
}

/// How far one text-space unit up moves along the baseline, in text-space x units: what a slant in
/// the text or the content matrix does to a step down.
pub(super) fn line_shear(tm: [f64; 6], ctm: [f64; 6]) -> f64 {
    let [a, b, c, d, ..] = Matrix(tm).then(&Matrix(ctm)).0;
    let shear = (a * c + b * d) / (a * a + b * b);
    if shear.is_finite() { shear } else { 0.0 }
}

/// How often the page shows each [`counted_letter`] (`within`: between its crop box's left and right edges):
/// a word counts when the middle of its box is (a line without word boxes, when its box's middle
/// is). Not its top and bottom: text pushed down past the bottom edge is the push's matter.
/// A line drawn again over itself (a shadow, a fake bold) counts once: a rewrite replaces both.
fn shown_letters(doc: &Document, page: usize, within: bool) -> Result<HashMap<char, i64>, EditError> {
    let crop = page_dict(doc, page)?.crop(doc);
    let inside = |r: [f64; 4]| {
        let x = (r[0] + r[2]) / 2.0;
        !within || (x >= crop[0].min(crop[2]) && x <= crop[0].max(crop[2]))
    };
    let mut out: HashMap<char, i64> = HashMap::new();
    // A copy as [`coincident_ops`] tells one, which a rewrite drops: the same text over more than
    // half the box, on the same baseline. A fake bold may sit a third of a point off its line
    // (Dokuman: a report's "Contents" heading, whose edit was refused for losing the copy's letters).
    let area = |r: [f64; 4]| ((r[2] - r[0]) * (r[3] - r[1])).max(0.0);
    let mut seen: HashMap<String, Vec<TextLine>> = HashMap::new();
    for line in text_lines(doc, page)? {
        let copies = seen.entry(line.text.trim().to_owned()).or_default();
        if copies.iter().any(|other| overlaps_half(line.rect, other.rect, area) && on_same_baseline(&line, other)) {
            continue;
        }
        copies.push(line.clone());
        let words: Vec<&str> = line.text.split_whitespace().collect();
        if words.len() == line.ink.len() {
            for (word, ink) in words.iter().zip(&line.ink) {
                if inside(*ink) {
                    for c in word.chars().filter(|c| counted_letter(*c)) {
                        *out.entry(c).or_default() += 1;
                    }
                }
            }
        } else if inside(line.rect) {
            for c in line.text.chars().filter(|c| counted_letter(*c)) {
                *out.entry(c).or_default() += 1;
            }
        }
    }
    Ok(out)
}

/// [`rewrite_block`] with the most unique characters one generated font may hold (tests lower it).
pub(crate) fn rewrite_block_with_limit(
    doc: &mut Document,
    page: usize,
    block: usize,
    text: Option<&str>,
    style: &BlockStyle,
    max_glyphs: usize,
) -> Result<LineEdit, EditError> {
    TextSession::open(doc, page, block)?.commit_with_limit(doc, text, style, max_glyphs)
}

struct RewriteDispatch {
    upright: bool,
    use_styled_path: bool,
}

/// `beside`: some row has something beside it that keeps it short ([`beside_edges`]); only the
/// styled path lays each row out in its own room.
#[allow(clippy::too_many_arguments)]
fn choose_rewrite_path(
    doc: &Document,
    fonts: &Dict,
    block: &TextBlock,
    members: &[&TextLine],
    first: &TextLine,
    text: Option<&str>,
    style: &BlockStyle,
    beside: bool,
) -> Result<RewriteDispatch, EditError> {
    let registered_face = fonts.iter().any(|(name, _)| name.starts_with(b"PCFull"));
    // Hebrew is written back in drawing order by the single-style path. Styled regions do not
    // reorder right-to-left runs.
    let hebrew = text.unwrap_or(&block.text).chars().any(crate::bidi::is_hebrew);
    if hebrew && (!style.ranges.is_empty() || style.resource.is_some()) {
        return Err(EditError::Invalid(
            "formatting part of right-to-left (Hebrew) text, or choosing a document font for it, isn't supported yet".into(),
        ));
    }
    // Turned text is rewritten in its own text space by the single-style path. Styled layout uses
    // page x-coordinates and cannot safely apply those operations to rotated runs.
    let upright = members.iter().all(|line| line.upright());
    if !upright && (!style.ranges.is_empty() || style.resource.is_some()) {
        return Err(EditError::Invalid("formatting part of turned text, or choosing a document font for it, isn't supported yet".into()));
    }
    let visual_indic = members.iter().any(|line| line.visual_order);
    let has_special_text = text.is_some_and(|draft| {
        draft.contains(row_break)
            || pdfcraft_fonts::source_shaping::required(draft)
            || !pdfcraft_fonts::embedding::matching_faces(&block.base_font).is_empty()
    });
    let mixed_looks = members.iter().any(|line| line.mixed_fonts || line.font != first.font || line.size != first.size || line.color != first.color);
    let has_multiple_runs = block.rows.iter().any(|row| row.len() > 1) || mixed_looks;
    // Nor does the single-style path tell underlined or raised words from the others.
    let marks = |line: &TextLine| (line.underline, line.strikethrough, line.script);
    // Nor does it draw a highlight again behind the words it keeps: only the styled path does.
    let mixed_marks = members.iter().any(|line| marks(line) != marks(first) || line.highlight.is_some());
    // Rows that start at different places (an indented first row) are each laid out from their own
    // start only by the styled path; the single-style one starts every row where the first does.
    let row_starts: Vec<f64> = block
        .rows
        .iter()
        .filter_map(|row| row.iter().filter_map(|i| members_line(block, members, *i)).map(|l| l.visible_left()).reduce(f64::min))
        .collect();
    let indented = upright
        && row_starts.iter().copied().fold(f64::NEG_INFINITY, f64::max) - row_starts.iter().copied().fold(f64::INFINITY, f64::min) > first.size * 0.5;
    let other_reasons = has_special_text
        || registered_face
        || text.is_some_and(|draft| source_program_completes(doc, fonts, first, draft))
        || text.is_some_and(|draft| installed_may_complete(doc, fonts, first, draft))
        || indented
        || beside
        || style.in_column.is_some()
        || (style.list_item && text.is_some_and(|draft| draft.split('\n').any(opens_with_marker)))
        // Only the styled path leaves the rows a text edit does not reach as the source drew them.
        || (text.is_some() && block.rows.len() > 1 && only_text(style));
    let source_requires_styled_path = other_reasons || has_multiple_runs;
    let explicit_styled_text = !style.ranges.is_empty() || style.resource.is_some();
    Ok(RewriteDispatch {
        upright,
        use_styled_path: upright
            && !hebrew
            && !visual_indic
            && (explicit_styled_text
                || mixed_marks
                || (source_requires_styled_path && style.family.is_none() && style.bold.is_none() && style.italic.is_none())),
    })
}

/// Whether `style` asks for the paragraph's text to be rewritten and nothing else: no formatting,
/// size, width or place (what typing in Dokuman sends, and Find and Replace, whose `sources` only
/// name the paragraph's own runs).
fn only_text(style: &BlockStyle) -> bool {
    BlockStyle {
        sources: Vec::new(),
        push_below: false,
        paragraphs: false,
        list_item: false,
        rows_made: 0,
        lead_made: 0,
        blank_hang: None,
        blank_gap: None,
        typed_gap: None,
        next_body: None,
        neighbour_edges: None,
        ..style.clone()
    } == BlockStyle::default()
}

/// Whether `c` is a sign that opens a list item: a bullet, or the arrow lesson books set in its
/// place (Dokuman: a list of arrows read as one paragraph, and an edit of it lost its font).
pub(crate) fn bullet_sign(c: char) -> bool {
    matches!(c, '\u{2022}' | '\u{27A1}')
}

/// Whether `line` opens with a list marker: a bullet ([`bullet_sign`]), or up to four digits and a
/// point, then a space. Google Docs writes a zero-width space between the point and the space.
fn opens_with_marker(line: &str) -> bool {
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    match digits {
        0 => line.strip_prefix(bullet_sign).is_some_and(|rest| rest.starts_with(' ')),
        1..=4 => line[digits..].strip_prefix('.').is_some_and(|rest| rest.trim_start_matches('\u{200B}').starts_with(' ')),
        _ => false,
    }
}

/// For each row of an upright, multi-row `block`, the right edge a rewrite of it may reach when
/// something the page draws beside it ([`row_limits`], `drawn` gives the boxes) keeps it short of
/// the paragraph's right edge ([`beside_edge`]); `None` for the others. Empty when no row has one.
fn beside_edges(block: &TextBlock, lines: &[TextLine], drawn: &dyn Fn() -> Vec<[f64; 4]>) -> Vec<Option<f64>> {
    if block.rows.len() < 2 || block.rotation.abs() >= 0.01 || block.invisible {
        return Vec::new();
    }
    let limits = row_limits(block, lines, &drawn());
    let edges: Vec<Option<f64>> = block
        .rows
        .iter()
        .zip(&limits)
        .map(|(row, limit)| {
            let limit = (*limit)?;
            let end = row.iter().filter_map(|i| lines.get(*i)).map(|l| l.rect[2]).reduce(f64::max)?;
            let size = row.first().and_then(|i| lines.get(*i)).map_or(1.0, |l| l.size.max(1.0));
            Some(beside_edge(limit, end, block.rect[2], size)).filter(|edge| *edge < block.rect[2] - 0.01)
        })
        .collect();
    if edges.iter().any(Option::is_some) { edges } else { Vec::new() }
}

/// Whether `text` has letters `line`'s font can't show and this computer has fonts installed
/// that may draw them: the styled rewrite looks there for the same font (or the closest one)
/// and keeps the letters the source font has in it, where the single-style rewrite would set
/// them in a built-in stand-in.
fn installed_may_complete(doc: &Document, fonts: &Dict, line: &TextLine, text: &str) -> bool {
    let Some(metrics) = fonts.get(line.font.as_bytes()).and_then(|f| doc.resolve(f).as_dict().cloned()).map(|f| Metrics::from_dict(doc, &f)) else {
        return false;
    };
    let mut seen = HashSet::new();
    let missing = text.chars().filter(|c| !c.is_whitespace() && !row_break(*c) && seen.insert(*c)).any(|c| !source_encodes(&metrics, &c.to_string()));
    missing && !installed_fonts().is_empty()
}

/// The source line `index` (into the page's lines) of `block`, among its `members` (in the order of `block.lines`).
fn members_line<'a>(block: &TextBlock, members: &[&'a TextLine], index: usize) -> Option<&'a TextLine> {
    block.lines.iter().position(|i| *i == index).and_then(|at| members.get(at).copied())
}

/// The paragraph's text for writing back: explicit line breaks stay (#1443), and so does each typed
/// U+0020 space: a run of them is not folded into one (#4199, #3797). Every [`row_break`] is a break
/// too; other white space is written as one space.
fn paragraph_text(text: &str) -> String {
    text.replace("\r\n", "\n")
        .chars()
        .map(|c| match c {
            c if row_break(c) => '\n',
            c if paragraph_separator(c) => ' ',
            c => c,
        })
        .collect()
}

/// `text` (a paragraph's [`paragraph_text`]) with each letter the edit left alone, and that the
/// page drew in font `name` with another glyph than the one `metrics` writes for the character,
/// as a stand-in for that glyph ([`Metrics::stand_in`]).
fn keep_source_glyphs(metrics: &mut Metrics, name: &str, block: &TextBlock, lines: &[TextLine], text: String) -> String {
    // The text for writing back has the draft's characters one for one, but for a `\r\n`.
    if text.contains('\r') {
        return text;
    }
    let in_font = |line: usize| lines.get(line).is_some_and(|source| source.font == name);
    let kept = source_glyphs(block, lines, &text);
    // Which of the small letters the edit left alone the page drew as small capitals.
    let small: Vec<Option<bool>> = text
        .chars()
        .zip(&kept)
        .map(|(c, kept)| (*kept).filter(|(line, _)| c.is_lowercase() && in_font(*line)).map(|(_, code)| metrics.small_capital(code, c)))
        .collect();
    text.chars()
        .zip(kept)
        .enumerate()
        .map(|(at, (c, kept))| {
            match kept {
                Some((line, code)) if in_font(line) => metrics.stand_in(code, c),
                Some(_) => None,
                // A typed letter: among small capitals it is one too.
                None => metrics.typed_stand_in(c, among_small_capitals(&small, at, |_| true)),
            }
            .unwrap_or(c)
        })
        .collect()
}

/// Where a paragraph sits on its page, for choosing the width it is laid out in.
struct ParaGeometry {
    rect: [f64; 4],
    frame: [f64; 4],
    crop: [f64; 4],
    /// The page's left and right margins.
    sides: [f64; 2],
    /// The margins the paragraph is laid out between, where the page says them ([`super::column`]).
    column: Option<[f64; 2]>,
    /// The settings it carries.
    known: Option<super::ParagraphSettings>,
    upright: bool,
    /// The text-to-user scale.
    k: f64,
    /// The size in text space.
    size: f64,
    /// The requested horizontal move, in points.
    dx: f64,
    single_line: bool,
    anchored_right: bool,
    centred: bool,
}

impl ParaGeometry {
    /// A paragraph keeps its width (or takes the one asked for); a single line grows to the right
    /// (to the left when right-to-left), up to the page's margin.
    fn width(&self, requested: Option<f64>) -> Result<f64, EditError> {
        let [left, _, right, _] = self.rect;
        let own = (right - left).max(self.size * self.k);
        let width = match requested {
            // Capped at the largest page PDF allows (14 400 pt), even for text set larger than that
            // (`clamp` panics when its minimum is the larger, or NaN).
            Some(w) if w.is_finite() => w.clamp((self.size * self.k).min(14_400.0), 14_400.0),
            Some(_) => return Err(EditError::Invalid("the paragraph's width must be a number".into())),
            // Turned text: the page's margins are along another axis. A single line grows (below).
            None if !self.upright => (self.frame[2] - self.frame[0]).max(self.size * self.k),
            None if self.anchored_right => own.max(right + self.dx - (self.crop[0] + self.sides[0])),
            None if let Some(known) = self.known => match self.centred {
                true => own.max(known.right - known.first),
                false => own.max(known.right - (left + self.dx)),
            },
            // A centred line is not stretched to the margin: its own box is the frame it is centred in.
            None if self.single_line && !self.centred => own.max(self.crop[2] - self.sides[1] - (left + self.dx)),
            // Its box ends with its widest row: typed on, it has the room up to the page's margin.
            None if !self.centred => own.max(self.column.map_or(0.0, |[_, edge]| edge - (left + self.dx))),
            None => own,
        };
        if width.is_finite() { Ok(width) } else { Err(EditError::Invalid("the paragraph's width must be a number".into())) }
    }
}

/// How far a baseline starting at `origin` and running along `direction` goes before it is 36 pt
/// from the page edge `low` or `high`.
fn margin_reach(origin: f64, direction: f64, low: f64, high: f64) -> f64 {
    if direction > 1e-6 {
        (high - 36.0 - origin) / direction
    } else if direction < -1e-6 {
        (low + 36.0 - origin) / direction
    } else {
        f64::INFINITY
    }
}

/// A turned single line grows to fit, up to where its baseline reaches the page's margin.
fn turned_line_width(first: &TextLine, crop: [f64; 4], offset: [f64; 2], width: f64, text: &str, advance: &Advance<'_>) -> f64 {
    let (x0, y0) = (first.origin.x + offset[0], first.origin.baseline + offset[1]);
    let (ux, uy) = first.direction();
    let tx = margin_reach(x0, ux, crop[0], crop[2]);
    let ty = margin_reach(y0, uy, crop[1], crop[3]);
    let cap = width.max(tx.min(ty)).min(14_400.0);
    text.split('\n').map(|line| advance.of(line)).fold(width, f64::max).min(cap)
}

/// The widths of the paragraph's text in the font it will be written in, in user space.
struct Advance<'a> {
    partial_advances: &'a HashMap<char, Option<f64>>,
    /// The source font, when its glyphs are reused.
    source: Option<&'a Metrics>,
    type3: Option<&'a Type3Fallback>,
    family: crate::added::Family,
    bold: bool,
    italic: bool,
    size: f64,
    space: f64,
    char_spacing: f64,
    word_spacing: f64,
    scale: f64,
    k: f64,
}

impl Advance<'_> {
    fn of(&self, s: &str) -> f64 {
        // A variation selector draws nothing and adds no spacing: it takes no room.
        let extra = s.chars().filter(|ch| !is_variation_selector(*ch)).count() as f64 * self.char_spacing;
        let t = match (self.source, self.type3) {
            (Some(m), _) => {
                let visual_s = if m.visual_order { crate::indic::to_visual(s) } else { s.to_owned() };
                source_width(m, &visual_s, self.size, self.space, self.char_spacing, self.word_spacing)
            }
            (None, Some(fallback)) => {
                // Each character's count in `s`, from one pass over `s`.
                let mut counts: HashMap<char, usize> = HashMap::new();
                let mut source_advance = 0.0;
                let mut fallback_count = 0usize;
                for c in s.chars() {
                    // The selector is emitted with zero spacing, so it cannot widen the line.
                    if is_variation_selector(c) {
                        continue;
                    }
                    if let Some(width) = self.partial_advances.get(&c).copied().flatten() {
                        source_advance += width;
                    } else {
                        let count = counts.entry(c).or_insert(0);
                        *count = count.saturating_add(1);
                        fallback_count = fallback_count.saturating_add(1);
                    }
                }
                source_advance
                    + fallback.widths.iter().map(|(ch, width)| counts.get(ch).copied().unwrap_or(0) as f64 * width * self.size).sum::<f64>()
                    + fallback_count as f64 * self.char_spacing
                    + s.matches(' ').count() as f64 * self.word_spacing
            }
            (None, None) => {
                self.family.std14(self.bold, self.italic).text_width(s, self.size) + extra + s.matches(' ').count() as f64 * self.word_spacing
            }
        };
        t * self.scale * self.k
    }
}

/// The font a rewritten paragraph is shown in, and how its text is encoded.
struct FontChoice {
    show_font: String,
    encode: Encoder,
    /// The stand-in face to tell the caller about.
    substituted: Option<String>,
}

/// What [`choose_font`] needs to know about the paragraph.
struct FontInputs<'a> {
    /// The source font, when its glyphs are reused.
    source: Option<&'a Metrics>,
    type3: Option<&'a Type3Fallback>,
    font_name: &'a str,
    flat: &'a str,
    source_base_font: &'a str,
    family: crate::added::Family,
    bold: bool,
    italic: bool,
    family_requested: bool,
}

fn choose_font(doc: &mut Document, inputs: &FontInputs<'_>, fonts_res: &mut Dict) -> Result<FontChoice, EditError> {
    if let Some(m) = inputs.source.cloned() {
        let name = inputs.font_name.to_owned();
        return Ok(FontChoice {
            show_font: name.clone(),
            encode: Box::new(move |s: &str| m.encode(s).map(|bytes| vec![Type3Run { name: name.clone(), bytes, spacing: None }])),
            substituted: None,
        });
    }
    if let Some(fallback) = inputs.type3.cloned() {
        let substituted = Some(format!("{} Type3", fallback.family));
        let first = fallback.names.first().cloned().ok_or_else(no_japanese_font)?;
        return Ok(FontChoice { show_font: first, encode: Box::new(move |s: &str| type3_encode(&fallback, s)), substituted });
    }
    let flat = inputs.flat;
    let win = pdfcraft_fonts::win_ansi(flat);
    let back: String = win.iter().map(|c| char::from_u32(u32::from(*c)).unwrap_or('?')).collect();
    let base = inputs.family.base_font(inputs.bold, inputs.italic);
    if flat.chars().zip(back.chars()).any(|(a, c)| c == '?' && a != '?') {
        return Err(EditError::Invalid(format!("\"{flat}\" has characters neither {} nor {base} can show", inputs.source_base_font)));
    }
    let mut f = Dict::new();
    f.set(b"Type".to_vec(), Object::name("Font"));
    f.set(b"Subtype".to_vec(), Object::name("Type1"));
    f.set(b"BaseFont".to_vec(), Object::name(base));
    f.set(b"Encoding".to_vec(), Object::name("WinAnsiEncoding"));
    // Named after its face, as the line and region rewrites name theirs: one name for every
    // stand-in would repoint the paragraphs set in an earlier one at this face (#4280).
    let name = format!("PCEd{}", base.replace('-', ""));
    set_standard_font(doc, fonts_res, &name, f);
    let substituted = (!inputs.family_requested).then(|| base.to_string());
    let shown = name.clone();
    Ok(FontChoice {
        show_font: name,
        encode: Box::new(move |s: &str| Some(vec![Type3Run { name: shown.clone(), bytes: pdfcraft_fonts::win_ansi(s), spacing: None }])),
        substituted,
    })
}

/// The paragraph's move in the space it is drawn in: the move is in page space, so it is taken
/// back through the CTM's linear part. Checked before the fallback fonts are written: a refused
/// paragraph leaves the document as it was.
fn drawn_movement(ctm: [f64; 6], dx: f64, dy: f64) -> Result<Option<(f64, f64)>, EditError> {
    if dx == 0.0 && dy == 0.0 {
        return Ok(None);
    }
    let back = Matrix([ctm[0], ctm[1], ctm[2], ctm[3], 0.0, 0.0])
        .invert()
        .ok_or_else(|| EditError::Invalid("the paragraph is drawn in a space it can't be moved in".into()))?;
    Ok(Some(back.apply(dx, dy)))
}

/// The paragraph's first text matrix, taken from where its text starts to where it is written.
pub(super) fn emit_text_matrix(first: &Origin, emit: &Origin) -> Result<[f64; 6], EditError> {
    if first.ctm == emit.ctm {
        return Ok(first.tm);
    }
    let emit_inv = Matrix(emit.ctm).invert().ok_or_else(|| EditError::Invalid("the paragraph has a singular transform".into()))?;
    Ok(Matrix(first.tm).then(&Matrix(first.ctm)).then(&emit_inv).0)
}

/// Line spacing in text space: the paragraph's own (scaled with the size), or 1.2 × the size.
struct LeadScale {
    k: f64,
    size: f64,
    old_size: f64,
    leading: f64,
}

fn line_lead(block: &TextBlock, lines: &[TextLine], style: &BlockStyle, scale: &LeadScale) -> f64 {
    if let Some(m) = style.line_spacing {
        return scale.size * m.clamp(0.5, 5.0);
    }
    // From the first two rows (a row may hold several runs).
    let rows = block.rows.first().zip(block.rows.get(1)).and_then(|(upper, lower)| upper.first().zip(lower.first()));
    if let Some((upper, lower)) = rows.and_then(|(upper, lower)| lines.get(*upper).zip(lines.get(*lower))) {
        return (upper.frame_origin().1 - lower.frame_origin().1) / scale.k * scale.size / scale.old_size;
    }
    if let Some(known) = block.settings {
        return known.step / scale.k * scale.size / scale.old_size;
    }
    if scale.leading > 0.0 { scale.leading } else { scale.size * 1.2 }
}

/// The stroking twin of a fill colour operator.
fn stroke_twin(fill: &Op) -> Op {
    let name = match fill.op.as_slice() {
        b"g" => "G",
        b"rg" => "RG",
        b"k" => "K",
        b"cs" => "CS",
        b"sc" => "SC",
        _ => "SCN",
    };
    Op::new(name, fill.operands.clone())
}

/// Underlines in text space (the paragraph's text matrix), in its fill colour.
pub(super) fn underline_ops(fill: &[Op], tm: &[f64; 6], size: f64, underlines: &[(f64, f64, f64)]) -> Vec<Op> {
    let n = pdfcraft_content::num;
    let mut ops = vec![Op::new("q", vec![]), Op::new("cm", tm.iter().map(|v| n(*v)).collect())];
    ops.extend(fill.iter().map(stroke_twin));
    if fill.is_empty() {
        ops.push(Op::new("G", vec![n(0.0)]));
    }
    ops.push(Op::new("w", vec![n(size * WEIGHT)]));
    // A row of no words has none.
    for (x0, x1, y) in underlines.iter().filter(|(x0, x1, _)| x1 > x0) {
        ops.extend(rule_ops((*x0, *y), (*x1, *y)));
    }
    ops.push(Op::new("Q", vec![]));
    ops
}

/// Alignment: each line's offset from the left edge.
struct Alignment {
    width: f64,
    k: f64,
    anchored_right: bool,
    right_edge: f64,
    rtl: bool,
}

impl Alignment {
    /// `visible` is the width the line is aligned on, in user space, and `align` its row's
    /// alignment; the offset is in text space.
    fn offset(&self, visible: f64, align: Option<crate::added::Align>) -> f64 {
        let free = (self.width - visible).max(0.0) / self.k;
        match align {
            Some(crate::added::Align::Center) => free / 2.0,
            // A right-to-left line anchored at its right edge may start left of the old box.
            Some(crate::added::Align::Right) if self.anchored_right => (self.right_edge - visible) / self.k,
            Some(crate::added::Align::Right) => free,
            // A justified right-to-left paragraph ends its last line at the right edge.
            Some(crate::added::Align::Justify) if self.rtl => free,
            _ => 0.0,
        }
    }
}

/// Everything the wrapped lines of one paragraph are written with.
struct LineWriter<'a> {
    source_name: &'a str,
    partial_chars: Option<&'a HashSet<char>>,
    advance: &'a Advance<'a>,
    alignment: Alignment,
    encode: &'a Encoder,
    source: Option<&'a Metrics>,
    /// The paragraph's alignment, and the rows aligned on their own ([`BlockStyle::aligns`]).
    align: Option<crate::added::Align>,
    aligns: &'a [Option<crate::added::Align>],
    /// The paragraphs typed after a heading ([`BlockStyle::next_body`]): how far their first
    /// rows start from where the heading's does (text space), and their alignment.
    next_body: Option<(f64, Option<crate::added::Align>)>,
    /// Whether `Tw` reaches every shown space.
    word_spacing_reaches_spaces: bool,
    /// How far a row of a paragraph that keeps its own justification may stretch its gaps; `None`
    /// when justifying was asked for, which fills every row.
    gap_stretch: Option<&'a GapStretch>,
    width: f64,
    scale: f64,
    k: f64,
    size: f64,
    space: f64,
    char_spacing: f64,
    base_word_spacing: f64,
    lead: f64,
    /// See [`line_shear`].
    shear: f64,
    space_after: f64,
    /// How far the rows a wrap starts are moved from where the paragraph's first row starts (user
    /// space, negative: to the left).
    soft_shift: f64,
    /// What the paragraph is set as, for telling it from the page again.
    script: TextScript,
    /// Where the paragraph's first row starts, when each line is written as a paragraph of its own
    /// ([`BlockStyle::paragraphs`]).
    paragraphs: Option<[f64; 6]>,
    /// The last of the empty rows the text ends with hangs ([`BlockStyle::blank_hang`]).
    blank_hang: bool,
    /// The room the last empty row keeps besides its row ([`BlockStyle::blank_gap`]).
    blank_gap: f64,
}

/// What carries over from one line to the next.
struct LineCursor {
    x: f64,
    y: f64,
    tw_set: f64,
    shown_font: String,
    /// Whether a row with letters was written before: an empty row after one is marked.
    drawn: bool,
    /// The last line with letters: the empty rows after it are marked once, at the end.
    text_until: usize,
}

impl LineWriter<'_> {
    /// Row `row`'s alignment: its own, or the paragraph's.
    fn align_of(&self, row: usize) -> Option<crate::added::Align> {
        if let (Some((_, align)), true) = (self.next_body, row > 0) {
            return Some(align.unwrap_or(crate::added::Align::Left));
        }
        self.aligns.get(row).copied().flatten().or(self.align)
    }

    /// Justify: each line but the last fills the width. A stretched line shows only its words, as
    /// before #4199: word spacing would reach the spaces before its first word and after its
    /// last, so they are left out. Nothing to stretch over, or a paragraph drawn at `0 Tz`, isn't
    /// justified. A line a wrap ends (`wraps`: the next word did not fit in it) fills the width
    /// however wide its gaps come to be, as in a word processor. The rows a wrap starts (`soft`) start
    /// `soft_shift` away from the first and end at the same edge.
    fn stretch(&self, index: usize, body: &str, (last, wraps): (bool, bool), justify: bool, soft: bool) -> f64 {
        let interior = body.matches(' ').count();
        if justify && !last && interior > 0 && self.scale.abs() > 1e-6 {
            let most = self.gap_stretch.filter(|_| !wraps).map_or(f64::INFINITY, |g| g.most(index, body) * self.size.abs());
            let room = if soft && index > 0 { self.width - self.soft_shift } else { self.width };
            Some((room - self.advance.of(body)).max(0.0) / self.k / self.scale / interior as f64)
                .filter(|tw| tw.is_finite())
                .map_or(0.0, |tw| gap_widening(tw, most, self.size.abs(), self.gap_stretch.map_or(LOOSE_GAP_STRETCH, GapStretch::loose)))
        } else {
            0.0
        }
    }

    /// The text to show for a line and the width it is aligned on. Other lines show every space
    /// typed. A left-to-right one is aligned on its width up to its last word; a right-to-left
    /// one on its whole width, since the spaces typed after its last word are drawn on its left
    /// and the ones before its first on its right.
    fn shown<'t>(&self, line: &'t str, body: &'t str, tw: f64) -> (&'t str, f64) {
        if tw > 0.0 {
            (body, self.advance.of(body))
        } else if crate::bidi::rtl_base(line) {
            (line, self.advance.of(line))
        } else {
            (line, self.advance.of(line.trim_end_matches(' ')))
        }
    }

    /// Writes one wrapped line of its logical draft row, returning its baseline span (x0, x1, y) in text space. `wrap`: whether
    /// this line continues the previous one because a word did not fit, and, when it does, how
    /// many separator characters the wrap consumed (0 for a Chinese/Japanese word split). `ends`:
    /// whether it is the last line, and whether a wrap ends it.
    fn write_line(
        &self,
        index: usize,
        line: &str,
        wrap: (usize, bool, usize),
        ends: (bool, bool),
        cursor: &mut LineCursor,
        ops: &mut Vec<Op>,
    ) -> Result<(f64, f64, f64), EditError> {
        let n = pdfcraft_content::num;
        let (row, soft, gap) = wrap;
        let line_align = self.align_of(row);
        let body = line.trim_matches(' ');
        let interior = body.matches(' ').count();
        let justify_tw = self.stretch(index, body, ends, line_align == Some(crate::added::Align::Justify), soft);
        let tw = if justify_tw > 0.0 { justify_tw } else { self.base_word_spacing };
        let (shown, visible) = self.shown(line, body, justify_tw);
        let dx = if justify_tw > 0.0 { 0.0 } else { self.alignment.offset(visible, line_align) };
        // The rows a wrap starts keep to the column's left edge.
        let dx = if soft && index > 0 { dx + self.soft_shift / self.k } else { dx };
        let step_y = if index > 0 { self.lead + if !soft { self.space_after } else { 0.0 } } else { 0.0 };
        // A step down in slanted text also moves along the row: that part is taken back, so every
        // row and its underline start where the alignment puts them.
        let dx = dx - (cursor.y - step_y) * self.shear;
        // A paragraph of its own: a text object of its own in a `/P` of its own, at its place.
        // The text state goes on from one text object to the next (ISO 32000-1 §9.3.1).
        let own = self.paragraphs.filter(|_| index > 0 && !soft);
        if let Some(tm) = own {
            cursor.y -= step_y;
            cursor.x = dx + self.next_body.map_or(0.0, |(start, _)| start);
            if body.is_empty() {
                // An empty row, as typed (Dokuman): nothing is drawn, and a marker says the room
                // is a row of its own, which reads back as the end of the paragraph above it.
                // Not after nothing: there is no paragraph for it to end.
                if cursor.drawn && index < cursor.text_until {
                    ops.extend([Op::new("BMC", vec![Object::name("PCBlank")]), Op::new("EMC", vec![])]);
                }
                return Ok((dx, dx, cursor.y));
            }
            ops.extend([Op::new("ET", vec![]), Op::new("EMC", vec![]), Op::new("BMC", vec![Object::name("P")]), Op::new("BT", vec![])]);
            let at = Matrix([1.0, 0.0, 0.0, 1.0, cursor.x, cursor.y]).then(&Matrix(tm));
            ops.push(Op::new("Tm", at.0.iter().map(|v| n(*v)).collect()));
        } else if index > 0 {
            // Inside this text object, so the marker starts and ends here. `/PCHard` is a newline
            // that was already in the text. `/PCSoft` rejoins when the box widens, with `/N` the
            // exact number of separator characters the wrap consumed (0 for a Chinese/Japanese
            // word split), so a rejoin restores what was actually there instead of guessing a
            // single space and silently dropping the rest of a typed run (#2529).
            if soft {
                let mut properties = Dict::new();
                properties.set(b"N".to_vec(), Object::Int(i64::try_from(gap).unwrap_or(i64::MAX)));
                ops.push(Op::new("BDC", vec![Object::name("PCSoft"), Object::Dict(properties)]));
            } else {
                ops.push(Op::new("BMC", vec![Object::name("PCHard")]));
            }
            ops.push(Op::new("EMC", vec![]));
        }
        if own.is_none() {
            if index > 0 || dx != 0.0 {
                ops.push(Op::new("Td", vec![n(dx - cursor.x), n(-step_y)]));
            }
            cursor.x = dx;
            cursor.y -= step_y;
        }
        // Word spacing reaches only single-byte code 32 (ISO 32000-1 §9.3.3), so where a space is
        // shown with another code (a composite font, a generated Type 3 font, a subset without a
        // space) the extra space follows each space as a TJ adjustment instead.
        let stretch = if self.word_spacing_reaches_spaces { 0.0 } else { tw };
        let tw = tw - stretch;
        if tw != cursor.tw_set {
            ops.push(Op::new("Tw", vec![n(tw)]));
            cursor.tw_set = tw;
        }
        let shows = ops.len();
        // Each wrapped line in typing order; drawn left to right (right-to-left runs reversed).
        let visual = crate::bidi::to_visual(shown);
        // Partial reuse must reach show_piece: its missing spaces and glyphs belong to the fallback.
        if let Some(metrics) = self.source.filter(|m| self.partial_chars.is_none() && m.encode(" ").is_none()) {
            let indic_line = if metrics.visual_order { crate::indic::to_visual(&visual) } else { visual };
            ops.extend(source_show(metrics, &indic_line, self.size, self.space, self.char_spacing, tw + stretch)?);
        } else {
            // Stretched without word spacing: shown up to and including each space, then moved on.
            let pieces: Vec<&str> = if stretch != 0.0 { visual.split_inclusive(' ').collect() } else { vec![visual.as_str()] };
            for piece in pieces {
                self.show_piece(piece, line, tw, cursor, ops)?;
                if stretch != 0.0 && piece.ends_with(' ') {
                    ops.push(Op::new("TJ", vec![Object::Array(vec![n(-1000.0 * stretch / self.size)])]));
                }
            }
        }
        mark_script(ops, shows, self.script);
        cursor.drawn = true;
        // Underlined/struck to the line's last word, over its stretched gaps.
        let w = (visible + justify_tw * interior as f64 * self.scale * self.k) / self.k;
        Ok((dx, dx + w, cursor.y))
    }

    fn show_piece(&self, piece: &str, line: &str, tw: f64, cursor: &mut LineCursor, ops: &mut Vec<Op>) -> Result<(), EditError> {
        let n = pdfcraft_content::num;
        for (source, run) in source_fallback_runs(piece, self.partial_chars) {
            if let Some(metrics) = self.source.filter(|_| self.partial_chars.is_none() || source) {
                if cursor.shown_font != self.source_name {
                    ops.push(Op::new("Tf", vec![Object::name(self.source_name), n(self.size)]));
                    cursor.shown_font = self.source_name.to_owned();
                }
                let indic_piece = if metrics.visual_order { crate::indic::to_visual(run) } else { run.to_owned() };
                ops.extend(source_show(metrics, &indic_piece, self.size, self.space, self.char_spacing, tw)?);
            } else {
                for run in (self.encode)(run).ok_or_else(|| EditError::Invalid(format!("\"{line}\" can't be shown")))? {
                    if run.name != cursor.shown_font {
                        ops.push(Op::new("Tf", vec![Object::name(&run.name), n(self.size)]));
                        cursor.shown_font = run.name;
                    }
                    if let Some(tc) = run.spacing {
                        // A variation selector's empty glyph: shown at spacing zero, then the paragraph's
                        // own spacing back, so it adds no advance.
                        ops.push(Op::new("Tc", vec![n(tc)]));
                        ops.push(Op::new("Tj", vec![Object::String(PdfString::literal(run.bytes))]));
                        ops.push(Op::new("Tc", vec![n(self.char_spacing)]));
                    } else {
                        ops.push(Op::new("Tj", vec![Object::String(PdfString::literal(run.bytes))]));
                    }
                }
            }
        }
        Ok(())
    }

    /// Writes every wrapped line, returning their underlines.
    fn write_all(&self, wrapped: &[(String, bool, usize)], cursor: &mut LineCursor, ops: &mut Vec<Op>) -> Result<Vec<(f64, f64, f64)>, EditError> {
        let mut row = 0usize;
        let text_until = wrapped.iter().rposition(|(line, ..)| !line.trim().is_empty());
        cursor.text_until = text_until.unwrap_or(0);
        let spans = wrapped
            .iter()
            .enumerate()
            .map(|(i, (line, soft, gap))| {
                if i > 0 && !soft {
                    row = row.saturating_add(1);
                }
                let wraps = wrapped.get(i + 1).is_some_and(|(_, soft, _)| *soft);
                self.write_line(i, line, (row, *soft, *gap), (i + 1 == wrapped.len(), wraps), cursor, ops)
            })
            .collect::<Result<Vec<_>, _>>()?;
        // The empty rows typed at the end, as one marker each: drawn as nothing, but rows of the
        // paragraph when it is read again.
        if let Some(last) = text_until {
            let count = wrapped.iter().skip(last.saturating_add(1)).count();
            for n in 0..count {
                let last = n.saturating_add(1) == count;
                ops.extend(blank_marker(self.blank_hang && last, if last { self.blank_gap } else { 0.0 }));
            }
        }
        Ok(spans)
    }
}

/// The operators that write a paragraph in its own graphics state, so a new colour (or anything
/// else) stops at the paragraph.
struct BlockPlan<'a> {
    block: &'a TextBlock,
    lines: &'a [TextLine],
    style: &'a BlockStyle,
    emit: &'a Origin,
    after: &'a TextState,
    movement: Option<(f64, f64)>,
    rotation: Option<(f64, [f64; 2])>,
    state: TextState,
    tm: [f64; 6],
    size: f64,
    underline: bool,
    strikethrough: bool,
    reset_tr: bool,
}

fn block_ops(plan: &BlockPlan<'_>, writer: &LineWriter<'_>, wrapped: &[(String, bool, usize)], show_font: String) -> Result<Vec<Op>, EditError> {
    let n = pdfcraft_content::num;
    let mut ops = vec![Op::new("q", vec![])];
    ops.extend(reveal_ops(plan.block, plan.lines, plan.style, plan.emit.ctm)?);
    // Moved: a translation inside that state.
    let mut ctm = Matrix(plan.emit.ctm);
    if let Some((ax, ay)) = plan.movement {
        ops.push(Op::new("cm", vec![n(1.0), n(0.0), n(0.0), n(1.0), n(ax), n(ay)]));
        ctm = Matrix([1.0, 0.0, 0.0, 1.0, ax, ay]).then(&ctm);
    }
    if let Some((delta_deg, [cx, cy])) = plan.rotation {
        let (s, c) = delta_deg.to_radians().sin_cos();
        let u = Matrix([1.0, 0.0, 0.0, 1.0, -cx, -cy]).then(&Matrix([c, s, -s, c, 0.0, 0.0])).then(&Matrix([1.0, 0.0, 0.0, 1.0, cx, cy]));
        let inv = ctm.invert().ok_or_else(|| EditError::Invalid("the paragraph has a singular transform".into()))?;
        let rot_cm = ctm.then(&u).then(&inv);
        ops.push(Op::new("cm", rot_cm.0.iter().map(|v| n(*v)).collect()));
        ctm = rot_cm.then(&ctm);
    }
    // Painted as the paragraph was, including what its text object set before the first show.
    let mut drawn_from = plan.after.clone();
    if plan.block.invisible {
        drawn_from.render_mode = 0;
    }
    ops.extend(plan.state.paint_ops(&drawn_from, ctm.0));
    // A paragraph of its own, as the styled rewrite marks every one it writes whole: told by its
    // place alone, a row typed over a heading read as one paragraph with it, and the next letter
    // typed, sent for the row alone, took the heading off the page.
    ops.push(Op::new("BMC", vec![Object::name("P")]));
    ops.push(Op::new("BT", vec![]));
    let mut state = plan.state.clone();
    state.word_spacing = 0.0;
    // The font the next run is shown in: the one the BT sets, until a run of another fallback subset.
    let mut cursor = LineCursor { x: 0.0, y: 0.0, tw_set: 0.0, shown_font: show_font.clone(), drawn: false, text_until: 0 };
    state.font = Some((show_font, plan.size));
    if let Some([r, g, bl]) = plan.style.color {
        state.fill = vec![Op::new("rg", vec![n(r), n(g), n(bl)])];
    }
    ops.extend(state.ops());
    ops.push(Op::new("Tm", plan.tm.iter().map(|v| n(*v)).collect()));
    let spans = writer.write_all(wrapped, &mut cursor, &mut ops)?;
    ops.extend([Op::new("ET", vec![]), Op::new("EMC", vec![])]);
    if plan.reset_tr {
        ops.push(Op::new("Tr", vec![Object::Int(0)]));
    }
    if plan.underline {
        let underlines: Vec<(f64, f64, f64)> = spans.iter().map(|&(x0, x1, y)| (x0, x1, y + state.rise + plan.size * UNDERLINE)).collect();
        ops.extend(underline_ops(&state.fill, &plan.tm, plan.size, &underlines));
    }
    if plan.strikethrough {
        let strikes: Vec<(f64, f64, f64)> = spans.iter().map(|&(x0, x1, y)| (x0, x1, y + state.rise + plan.size * STRIKETHROUGH)).collect();
        ops.extend(underline_ops(&state.fill, &plan.tm, plan.size, &strikes));
    }
    ops.push(Op::new("Q", vec![]));
    Ok(ops)
}

/// Whether text shown earlier in the same text object stays first: the paragraph then goes where
/// its last row was, after any backgrounds between the rows, or between two halves of the text
/// object. The paragraph's own operators (and another drawing on the same baseline: a fake-bold
/// second copy, an invisible text layer) go, so the new text is all that may show.
pub(super) fn shows_before_paragraph(ops: &[Op], from: usize, to: usize, dropped: &std::collections::HashSet<usize>) -> bool {
    ops.get(from..to)
        .unwrap_or_default()
        .iter()
        .enumerate()
        .any(|(i, op)| matches!(op.op.as_slice(), b"Tj" | b"TJ" | b"'" | b"\"") && !dropped.contains(&(from + i)))
}

/// A paragraph's single style, with the text-space values read from where it starts.
struct ParaStyle {
    state: TextState,
    size: f64,
    old_size: f64,
    k: f64,
}

/// Spacing and scaling (text state), with the chosen values. `phrase` is the size an OCR phrase
/// is drawn at when none is chosen, in place of its first word's own (#3313).
fn paragraph_style(first: &TextLine, style: &BlockStyle, phrase: Option<f64>) -> Result<(String, ParaStyle), EditError> {
    if [
        style.size,
        style.line_spacing,
        style.char_spacing,
        style.word_spacing,
        style.scale,
        style.space_after,
        style.indent,
        style.rotation,
        style.stroke_width,
    ]
    .iter()
    .flatten()
    .any(|v| !v.is_finite())
        || style.color.is_some_and(|c| c.iter().any(|v| !v.is_finite() || !(0.0..=1.0).contains(v)))
        || style.stroke_color.is_some_and(|c| c.iter().any(|v| !v.is_finite() || !(0.0..=1.0).contains(v)))
        || style.space_after.is_some_and(|v| !(0.0..=14_400.0).contains(&v))
        || style.stroke_width.is_some_and(|v| !(0.0..=14_400.0).contains(&v))
    {
        return Err(EditError::Invalid("the paragraph's formatting must use finite numbers".into()));
    }
    let n = pdfcraft_content::num;
    let o = &first.origin;
    let (font_name, old_size) = o.state.font.clone().ok_or_else(|| EditError::Invalid("the paragraph has no font".into()))?;
    let k = o.k.max(1e-6);
    // The size in text space: points ÷ the text-to-user scale.
    let base_size = style.size.or(phrase).map_or(old_size, |pt| (pt / k).max(0.1));
    let mut size = base_size;
    let mut state = o.state.clone();
    if let Some(script) = style.script.filter(|script| *script != first.script || style.size.is_some()) {
        // From the size and the height the text has without the script it is set in.
        let plain_size = old_size / first.script.size_factor();
        let base_size = if style.size.or(phrase).is_some() { base_size } else { plain_size };
        size = (base_size * script.size_factor()).max(0.1);
        state.rise += base_size * script.rise_factor() - plain_size * first.script.rise_factor();
    }
    if let Some(c) = style.char_spacing {
        state.char_spacing = c / k;
    }
    if let Some(w) = style.word_spacing {
        state.word_spacing = w / k;
    }
    if let Some(sc) = style.scale {
        state.scale = (sc / 100.0).clamp(0.1, 10.0);
    }
    if let Some(mode) = style.render_mode {
        state.render_mode = mode.pdf_mode();
    }
    if let Some([r, g, b]) = style.stroke_color {
        state.stroke = vec![Op::new("RG", vec![n(r), n(g), n(b)])];
    }
    if let Some(sw) = style.stroke_width {
        state.line_width = Some(sw / o.ctm[2].hypot(o.ctm[3]).max(1e-6));
    }
    // At the phrase's size, the first word's text matrix still carries its own width: scale it
    // back, so the line is as wide as the scan whatever size OCR guessed for that word.
    if phrase.is_some() && style.size.is_none() && style.scale.is_none() {
        state.scale = (state.scale * old_size / size).clamp(0.1, 10.0);
    }
    Ok((font_name, ParaStyle { state, size, old_size, k }))
}

/// The font the paragraph's existing runs use, for reusing its glyphs.
struct SourceFont {
    metrics: Option<Metrics>,
    reuse: bool,
    space: f64,
}

/// A font with no space glyph (TeX's Type 1 fonts) takes the paragraph's `drawn_gap` for its space.
fn source_font(
    doc: &Document,
    fonts_res: &Dict,
    font_name: &str,
    first: &TextLine,
    flat: &str,
    style: &BlockStyle,
    drawn_gap: Option<f64>,
) -> SourceFont {
    let metrics = fonts_res.get(font_name.as_bytes()).and_then(|f| doc.resolve(f).as_dict().cloned()).map(|d| Metrics::from_dict(doc, &d));
    let visual_indic = metrics.as_ref().is_some_and(|m| m.visual_order) || first.visual_order;
    let indic_text = if visual_indic { crate::indic::to_visual(flat) } else { flat.to_owned() };
    let reuse =
        style.family.is_none() && style.bold.is_none() && style.italic.is_none() && metrics.as_ref().is_some_and(|m| source_encodes(m, &indic_text));
    let space = metrics.as_ref().map_or(0.33, |m| match drawn_gap {
        Some(gap) if m.encode(" ").is_none() => gap,
        _ => source_space(doc, fonts_res, m),
    });
    SourceFont { metrics, reuse, space }
}

/// The left and right edges of the column paragraph `at`, of one row, stands in: those of the
/// nearest paragraph of several rows, set no larger than it, that holds it (it starts at or right of
/// that one's left edge, not far from it, and ends within its right edge). What is typed on, or joined, onto such a row
/// goes on to that edge, and its next rows start at the left one. `None` where no paragraph does.
pub(super) fn neighbour_edges(blocks: &[TextBlock], at: usize) -> Option<[f64; 2]> {
    let this = blocks.get(at)?;
    if this.rows.len() != 1 || this.rotation.abs() >= 0.01 || this.invisible {
        return None;
    }
    let size = this.size.max(1.0);
    blocks
        .iter()
        .enumerate()
        .filter(|(i, b)| {
            *i != at
                && b.rows.len() >= 2
                && !b.invisible
                && b.rotation.abs() < 0.01
                && b.rect[0] <= this.rect[0] + 1.0
                && this.rect[0] - b.rect[0] <= size * 8.0
                && b.rect[2] >= this.rect[2] - 1.0
                // A title or heading set larger than the row is no column of text it stands in
                // (the title over the heading "Abstract" gave it the title's narrow right edge).
                && b.size <= this.size + 0.5
        })
        .map(|(_, b)| (((b.rect[1] - this.rect[3]).max(this.rect[1] - b.rect[3])).max(0.0), [b.rect[0], b.rect[2]]))
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, edges)| edges)
}

/// Where an indent of paragraph `at` may take its left edge at most (Dokuman), and the right edge its
/// rows have room up to, in user space. A third of the column it stands in stays for its text: that
/// of the nearest paragraph of several rows it starts within, or the space between the page's
/// margins where the page says them; other text beside it ends both. A paragraph alone in a box of
/// its own keeps room for some words. `None` for turned text.
fn indent_limit_of(doc: &Document, found: &pdfcraft_model::Page, blocks: &[TextBlock], at: usize) -> Option<[f64; 2]> {
    let this = blocks.get(at).filter(|b| b.rotation.abs() < 0.01 && !b.invisible)?;
    let size = this.size.max(1.0);
    let others = || blocks.iter().enumerate().filter(|(i, b)| *i != at && !b.invisible && b.rotation.abs() < 0.01).map(|(_, b)| b);
    let away = |b: &TextBlock| (b.rect[1] - this.rect[3]).max(this.rect[1] - b.rect[3]).max(0.0);
    let one_row = this.rows.len() == 1;
    let starts_in =
        |b: &&TextBlock| b.rows.len() >= 2 && b.size <= this.size + 0.5 && b.rect[0] <= this.rect[0] + 1.0 && b.rect[2] > this.rect[0] + size;
    let column = others().filter(starts_in).min_by(|a, b| away(a).total_cmp(&away(b))).map(|b| [b.rect[0], b.rect[2]]);
    let crop = found.crop(doc);
    let [side_left, side_right] = super::side_margins(doc, found);
    let level = |b: &&TextBlock| b.rect[0] >= this.rect[0] + size && b.rect[1] < this.rect[3] - 1.0 && b.rect[3] > this.rect[1] + 1.0;
    let beside = others().filter(level).map(|b| b.rect[0] - size * 0.5).fold(f64::INFINITY, f64::min);
    let room = if one_row { this.rect[2].max(crop[2] - side_right).min(beside) } else { this.rect[2] };
    let known = super::column(doc, found, this.rect, this.rows.len()).or(column);
    let [left, right] = known.unwrap_or([crop[0] + side_left, room]);
    // Text wider than that paragraph is set in a wider column of its own.
    let wider = !one_row && this.rect[2] - this.rect[0] > right - left + 1.0;
    let right = if wider { right.max(this.rect[2]) } else { right }.min(beside);
    let third = (right - left) / 3.0;
    let least = if known.is_some() { third } else { third.min(size * 8.0) };
    Some([right - least.max(size), room])
}

/// [`indent_limit_of`] for paragraph `block` of `page`, for a program's Increase Indent: a step past
/// it does nothing. [`rewrite_block`] stops there too.
pub fn indent_limit(doc: &Document, page: usize, block: usize) -> Result<Option<f64>, EditError> {
    let blocks = super::text_blocks(doc, page)?;
    Ok(pdfcraft_model::page(doc, page).and_then(|found| indent_limit_of(doc, &found, &blocks, block)).map(|[limit, _]| limit))
}

/// `style` with its indent only as far as it may go ([`indent_limit_of`]), or in the frame it lays
/// the paragraph out in to where a third of that is left; and a row's room ending at the text beside
/// it, which a heading indented towards it ran over. `None` where nothing changes.
fn limited_indent(doc: &Document, page: usize, blocks: &[TextBlock], at: usize, style: &BlockStyle) -> Option<BlockStyle> {
    let indent = style.indent.filter(|indent| *indent > 0.0)?;
    let this = blocks.get(at)?;
    let left = this.rect[0] + style.offset.map_or(0.0, |[dx, _]| dx);
    let (limit, neighbour_edges) = if let Some(width) = style.width {
        (left + width * 2.0 / 3.0, style.neighbour_edges)
    } else {
        let found = pdfcraft_model::page(doc, page)?;
        let [limit, room] = indent_limit_of(doc, &found, blocks, at)?;
        (limit, style.neighbour_edges.or_else(|| (this.rows.len() == 1).then_some([left, room])))
    };
    Some(BlockStyle { indent: Some(indent.min((limit - left).max(0.0))), neighbour_edges, ..style.clone() })
}

/// A column's `edges` with its right one moved out to the mirror of the page's left margin, where
/// the column nearly fills the room up to there (nine tenths of it): its rows end ragged, each
/// short of the frame they were set in, and the frame of a page with one column ends as far from
/// the right edge as it starts from the left. A heading over such a column reaches past the
/// column's widest row (Dokuman: a report's heading ended 11 pt right of the text under it;
/// with a letter deleted and typed again, its last word went down a row). A column of several
/// beside each other is far narrower than that room and keeps its edges.
pub(super) fn to_mirrored_margin(edges: [f64; 2], crop: [f64; 4]) -> [f64; 2] {
    let [left, right] = edges;
    let mirror = crop[2] - (left - crop[0]);
    if left > crop[0] && mirror > right && right - left >= 0.9 * (mirror - left) { [left, mirror] } else { edges }
}

/// How paragraph `at` is laid out when `style` sets it to the left, justifies or indents it
/// ([`BlockStyle::in_column`]): `None` for another change, and for a paragraph that is not set from
/// its left edge (centred, set to the right, of one row, turned), which is laid out anew.
fn kept_column(
    doc: &Document,
    page: usize,
    lines: &[TextLine],
    blocks: &[TextBlock],
    at: usize,
    text: Option<&str>,
    style: &BlockStyle,
) -> Option<super::InColumn> {
    use crate::added::Align;
    let this = blocks.get(at)?;
    let asked = style.align;
    let wanted = matches!(asked, Some(Align::Left | Align::Justify)) || (asked.is_none() && style.indent.is_some());
    let others = style.width.is_some()
        || style.offset.is_some()
        || style.rotation.is_some()
        || style.word_spacing.is_some()
        || !style.aligns.is_empty()
        || style.unflow.is_some()
        || style.family.is_some()
        || style.bold.is_some()
        || style.italic.is_some();
    if !wanted || others || this.rows.len() < 2 || this.invisible || this.rotation.abs() >= 0.01 {
        return None;
    }
    let members: Vec<&TextLine> = this.lines.iter().filter_map(|i| lines.get(*i)).collect();
    if crate::bidi::rtl_base(&this.editor_text)
        || text.unwrap_or(&this.text).chars().any(crate::bidi::is_hebrew)
        || members.iter().any(|l| l.visual_order || !l.upright())
    {
        return None;
    }
    let found = pdfcraft_model::page(doc, page)?;
    let crop = found.crop(doc);
    if is_centred(this, lines, (crop[0] + crop[2]) / 2.0, this.size) || !starts_at_left(this, lines) {
        return None;
    }
    let stretched = justified_edge(this, lines);
    let right = stretched.or_else(|| super::column(doc, &found, this.rect, this.rows.len()).map(|[_, right]| right)).unwrap_or_else(|| {
        // Ragged rows end short of the column's edge: the paragraphs above and below say where it is.
        blocks
            .iter()
            .enumerate()
            .filter(|(i, b)| *i != at && b.rows.len() >= 2 && !b.invisible && b.rotation.abs() < 0.01 && (b.size - this.size).abs() <= 0.5)
            .filter(|(_, b)| b.rect[0] <= this.rect[0] + 1.5 && this.rect[0] - b.rect[0] <= (b.rect[2] - b.rect[0]) / 2.0)
            .map(|(_, b)| justified_edge(b, lines).unwrap_or(b.rect[2]))
            .filter(|right| right - this.rect[2] <= (this.rect[2] - this.rect[0]) * 0.1)
            .fold(this.settings.map_or(this.rect[2], |known| known.right.max(this.rect[2])), f64::max)
    });
    let justify = asked == Some(Align::Justify);
    Some(super::InColumn { right, justified: justify || (asked.is_none() && stretched.is_some()), asked: justify })
}

/// Whether the rows of `block` are set from its left edge: the rows a wrap began in each of its
/// lines start at one place, and its rows do not all end at one right edge while they start apart
/// (text set to the right).
pub(super) fn starts_at_left(block: &TextBlock, lines: &[TextLine]) -> bool {
    let tolerance = block.size.max(1.0) * 0.1;
    let wrapped = block.wrapped_rows();
    let agree = |values: &[f64]| {
        let (least, most) = values.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(l, m), v| (l.min(*v), m.max(*v)));
        most - least <= tolerance
    };
    let (mut starts, mut ends) = (Vec::new(), Vec::new());
    let mut of_line: Vec<f64> = Vec::new();
    for (row, soft) in block.rows.iter().zip(wrapped.iter().copied().chain(std::iter::repeat(false))) {
        let shown = || row.iter().filter_map(|i| lines.get(*i)).filter(|l| !l.text.trim().is_empty());
        let start = shown().map(|l| l.visible_left()).fold(f64::INFINITY, f64::min);
        let end = shown().filter_map(|l| l.ink.last()).map(|b| b[2]).fold(f64::NEG_INFINITY, f64::max);
        if !(start.is_finite() && end.is_finite()) {
            continue;
        }
        if !soft {
            of_line.clear();
        } else {
            of_line.push(start);
            if !agree(&of_line) {
                return false;
            }
        }
        starts.push(start);
        ends.push(end);
    }
    agree(&starts) || !agree(&ends)
}

/// The right edge of the column paragraph `at`, of several rows, is set in, for a paragraph whose
/// letters are made larger or smaller: its own rows end ragged, each a word short of the edge, and
/// rewrapped at the widest of them it would narrow with every step. The edge is the widest right
/// edge of the other paragraphs of several rows, set no larger than it, that start at its left
/// edge. `None` where there is none wider than its own.
fn column_edges(blocks: &[TextBlock], at: usize) -> Option<[f64; 2]> {
    let this = blocks.get(at)?;
    if this.rows.len() < 2 || this.rotation.abs() >= 0.01 || this.invisible {
        return None;
    }
    let right = blocks
        .iter()
        .enumerate()
        .filter(|(i, b)| {
            *i != at
                && b.rows.len() >= 2
                && !b.invisible
                && b.rotation.abs() < 0.01
                && (b.rect[0] - this.rect[0]).abs() <= 1.5
                && b.size <= this.size + 0.5
        })
        .map(|(_, b)| b.rect[2])
        .fold(this.rect[2], f64::max);
    (right > this.rect[2] + 1.0).then_some([this.rect[0], right])
}

/// The width a numbered listing (paragraph `at`: rows that open with 1, 2, 3 ...) has to type on in:
/// from its left edge to the right edge of the nearest paragraph of several rows that holds it
/// (the caption under a figure), where there is one.
pub(super) fn listing_width(blocks: &[TextBlock], at: usize) -> Option<f64> {
    let this = blocks.get(at)?;
    if this.rows.len() < 3 || this.rotation.abs() >= 0.01 || this.invisible {
        return None;
    }
    let numbers: Vec<u64> = this.reflow_text.lines().filter_map(|row| row.split_whitespace().next()?.parse().ok()).collect();
    let counted = numbers.len() >= 3 && numbers.windows(2).all(|w| w[1] == w[0] + 1) && numbers.len() * 2 >= this.rows.len();
    if !counted {
        return None;
    }
    let size = this.size.max(1.0);
    blocks
        .iter()
        .enumerate()
        .filter(|(i, b)| {
            *i != at
                && b.rows.len() >= 2
                && !b.invisible
                && b.rotation.abs() < 0.01
                && b.rect[0] <= this.rect[0] + 1.0
                && this.rect[0] - b.rect[0] <= size * 8.0
                && b.rect[2] >= this.rect[2] + 1.0
        })
        .map(|(_, b)| (((b.rect[1] - this.rect[3]).max(this.rect[1] - b.rect[3])).max(0.0), b.rect[2] - this.rect[0]))
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, width)| width)
}

/// The gap to set between the paragraphs that a line end typed into paragraph `at` makes of it
/// (user space): the one the page has between its paragraphs of the same size, above or below
/// this one (the least of them); its page number and running lines (`furniture`) are none. `None`
/// when no line end was added, a gap was asked for, or the page has no gap to follow. Only the
/// paragraphs of the same table cell (`cells`: the page's) count, or for a paragraph in no cell
/// those in none: the text of the cell above or below is as far away as the table's rows are
/// high, which is no gap between paragraphs (a list item split in a Google Docs table stood two
/// rows under its first half).
fn typed_paragraph_gap(
    lines: &[TextLine],
    blocks: &[TextBlock],
    at: usize,
    text: Option<&str>,
    style: &BlockStyle,
    furniture: &dyn Fn() -> std::collections::BTreeSet<usize>,
    cells: &dyn Fn() -> Vec<[f64; 4]>,
) -> Option<f64> {
    let this = blocks.get(at)?;
    let added = text.is_some_and(|t| line_end_added(t, &this.reflow_text));
    if !style.paragraphs || style.space_after.is_some() || !added || this.rotation.abs() >= 0.01 || this.invisible {
        return None;
    }
    let baseline = |row: Option<&Vec<usize>>| row.and_then(|r| r.first()).and_then(|i| lines.get(*i)).map(|l| l.baseline()[1]);
    let first = baseline(this.rows.first())?;
    let last = baseline(this.rows.last())?;
    let size = this.size.max(1.0);
    // A lone row's as the rewrite sets the next one, which the gap is added to.
    let leading = match (this.rows.len(), this.lines.first().and_then(|i| lines.get(*i))) {
        (1, Some(first)) => super::regions::source_leading(this, lines, first),
        _ => super::editor::source_row_step(lines, this).filter(|l| *l > 0.0).unwrap_or(size * 1.2),
    };
    // After a heading: the gap that makes the rows as far apart as the page has the heading from
    // the body paragraph, the rows of body text being as far apart as the heading's size says.
    if let Some(next) = style.next_body {
        let gap = if next.pitch > 0.0 { next.pitch - leading } else { next.size };
        return Some(gap).filter(|gap| *gap >= 1.0);
    }
    let column = |b: &TextBlock| {
        let room = (this.rect[2].min(b.rect[2]) - this.rect[0].max(b.rect[0])).max(0.0);
        room > 0.5 * (this.rect[2] - this.rect[0]).min(b.rect[2] - b.rect[0])
    };
    // The distance to the page number is no gap between paragraphs: a paragraph split at the foot of
    // a page was set so far apart that its last row ran into the number.
    let fixed = furniture();
    let cells = cells();
    let own_cell = super::cells::cell_of(&cells, this.rect);
    // The gap to the nearest paragraph above and to the nearest below.
    let (mut above, mut below): (Option<f64>, Option<f64>) = (None, None);
    for (i, b) in blocks.iter().enumerate() {
        if i == at || fixed.contains(&i) || b.invisible || b.rotation.abs() >= 0.01 || (b.size - this.size).abs() > 1.0 || !column(b) {
            continue;
        }
        if super::cells::cell_of(&cells, b.rect) != own_cell {
            continue;
        }
        let (Some(b_first), Some(b_last)) = (baseline(b.rows.first()), baseline(b.rows.last())) else { continue };
        // Above: its last row to this one's first; below: this one's last row to its first. The
        // empty rows typed at the end of the upper one (Enter) are rows, not a gap between them.
        let blank = |upper: &TextBlock| super::editor::end_rows(&upper.reflow_text) * leading;
        let (gap, side) = if b_last > first {
            (b_last - first - leading - blank(b), &mut above)
        } else if b_first < last {
            (last - b_first - leading - blank(this), &mut below)
        } else {
            continue;
        };
        if side.is_none_or(|nearest| gap < nearest) {
            *side = Some(gap);
        }
    }
    // The nearer neighbour on each side counts, and a gap too large is no paragraph gap (a figure
    // between two paragraphs). A page whose paragraphs touch (a TeX two-column paper) has no gap:
    // a farther paragraph's gap, a heading's, is not what is between the paragraphs here.
    let gaps: Vec<f64> = [above, below].into_iter().flatten().filter(|gap| *gap <= size * 4.0).collect();
    let tightest = gaps.iter().copied().reduce(f64::min)?;
    (tightest >= 1.0).then_some(tightest)
}

/// [`rewrite_block_with_limit`] with the page's [`text_lines`], read from `doc` as it is now.
pub(crate) fn rewrite_block_from(
    doc: &mut Document,
    page: usize,
    lines: Vec<TextLine>,
    block: usize,
    text: Option<&str>,
    style: &BlockStyle,
    max_glyphs: usize,
) -> Result<LineEdit, EditError> {
    let drawn = std::cell::OnceCell::new();
    let drawn_boxes = || drawn.get_or_init(|| super::push::drawn_boxes(doc, page)).clone();
    let blocks = group_blocks_around(&lines, &drawn_boxes);
    let b = blocks.get(block).cloned().ok_or_else(|| EditError::Invalid(format!("page {} has no paragraph {}", page + 1, block + 1)))?;
    // A line end typed into a paragraph makes a paragraph of its own, set apart from the one it
    // was split from as paragraphs of the page are (Dokuman, as in Word).
    let spaced;
    let style = match style.typed_gap.filter(|_| style.space_after.is_none()).or_else(|| {
        let furniture = || super::push::furniture_where(doc, page, &blocks, true);
        let cells = || super::cells::table_cells(doc, page).unwrap_or_default();
        typed_paragraph_gap(&lines, &blocks, block, text, style, &furniture, &cells)
    }) {
        Some(gap) => {
            spaced = BlockStyle { space_after: Some(gap), ..style.clone() };
            &spaced
        }
        None => style,
    };
    // The right edge of each row that something beside it keeps short of the paragraph's (Dokuman:
    // text flowing around a picture); a rewrite gives that row only the room up to it.
    let edges = beside_edges(&b, &lines, &drawn_boxes);
    // The pictures the rows flow around (Dokuman's Wrap Text Around), where they are now.
    let around = super::wrap::added_picture_rects(doc, page, &style.flow_around)?;
    // Existing PDF paragraphs do not yet persist selected-row alignment intent. Refuse
    // that operation before writing anything; whole-paragraph `align` remains supported.
    if style.aligns.iter().any(Option::is_some) {
        return Err(EditError::Invalid(
            "selected-row alignment of existing paragraphs is not supported until it can be preserved across editing sessions".into(),
        ));
    }
    // A paragraph of several rows set from its left edge stays so: set to the left, justified or
    // indented, its rows keep their places in it and its column its right edge (`in_column`).
    let turned = b.rotation.abs() > 0.01;
    let limited;
    let columned;
    let mut edges = edges;
    let style = match kept_column(doc, page, &lines, &blocks, block, text, style).filter(|_| around.is_empty()) {
        Some(column) => {
            limited = limited_indent(doc, page, &blocks, block, style).and_then(|s| s.indent).or(style.indent).unwrap_or(0.0);
            let far_left = pdfcraft_model::page(doc, page).map_or(0.0, |found| found.crop(doc)[0].max(0.0)) - b.rect[0];
            let dx = limited.max(far_left);
            edges.iter_mut().flatten().for_each(|edge| *edge -= dx);
            columned = BlockStyle { align: None, indent: None, offset: (dx != 0.0).then_some([dx, 0.0]), in_column: Some(column), ..style.clone() };
            &columned
        }
        None => style,
    };
    let edges = edges.as_slice();
    // An alignment for a one-row paragraph is laid out across the column it sits in, as a
    // paragraph of that width moved to its left edge.
    let framed;
    // Where the page says its margins, that column is the space between them, for any paragraph.
    let between = pdfcraft_model::page(doc, page).filter(|_| !turned).and_then(|found| {
        let crop = found.crop(doc);
        let centred = is_centred(&b, &lines, (crop[0] + crop[2]) / 2.0, b.size);
        super::alignment_column(doc, &found, b.rect, b.rows.len(), style, centred)
    });
    let page_centre = pdfcraft_model::page(doc, page).map_or(f64::NAN, |found| {
        let crop = found.crop(doc);
        (crop[0] + crop[2]) / 2.0
    });
    let style = match between.or_else(|| alignment_frame(&lines, &blocks, &b, style, text.unwrap_or(&b.editor_text), page_centre)) {
        Some([left, right]) => {
            framed = BlockStyle { width: Some(right - left), offset: Some([left - b.rect[0], 0.0]), ..style.clone() };
            &framed
        }
        None => style,
    };
    // Right-aligned text grows to the left: it is set from the left margin to where its rows end.
    let righted;
    let style = match right_column(doc, page, &b, &lines, text, style) {
        Some([left, right]) => {
            righted = BlockStyle {
                align: Some(crate::added::Align::Right),
                width: Some(right - left),
                offset: Some([left - b.rect[0], 0.0]),
                ..style.clone()
            };
            &righted
        }
        None => style,
    };
    // An indent leaves the paragraph room for its text: pressed on and on, it squeezed a heading to
    // a letter a row at the page's edge, and what lay under it off the page.
    let limited;
    let style = match limited_indent(doc, page, &blocks, block, style) {
        Some(kept) => {
            limited = kept;
            &limited
        }
        None => style,
    };
    // A paragraph of one row has the edges its settings say, or the column of the paragraphs beside
    // it, where there are some.
    let edged;
    let recorded = b.settings.filter(|_| b.rows.len() == 1).map(|known| [known.rest, known.right]);
    let beside = || neighbour_edges(&blocks, block).map(|edges| page_dict(doc, page).map_or(edges, |p| to_mirrored_margin(edges, p.crop(doc))));
    // Nor past the text on its line, or the side of its cell: a column that goes on past those is not its own.
    let within = || {
        let edges = beside();
        let Some(room) = super::room::row_room(doc, page, &lines, &blocks, block) else { return edges };
        let margin = page_dict(doc, page).map_or(room, |p| p.crop(doc)[2] - super::side_margins(doc, &p)[1]);
        edges.filter(|[_, right]| *right <= room + 1.0).or(Some([b.rect[0], room.min(margin)]))
    };
    let style = match recorded.or_else(within).filter(|_| {
        style.width.is_none()
            && style.offset.is_none()
            && style.indent.is_none()
            && style.align.is_none()
            && style.neighbour_edges.is_none()
            && text.is_some_and(|t| t != b.editor_text && t != b.reflow_text)
    }) {
        Some(edges) => {
            edged = BlockStyle { neighbour_edges: Some(edges), ..style.clone() };
            &edged
        }
        None => style,
    };
    // A paragraph made larger or smaller wraps at the edge of the column it stands in, not at its
    // own widest row (rows made larger end ragged, and each step would narrow it further).
    let columned;
    let resizing = style.size.is_some() || style.ranges.iter().any(|r| r.size.is_some());
    let style = match column_edges(&blocks, block)
        .filter(|_| resizing && style.width.is_none() && style.offset.is_none() && style.align.is_none() && style.neighbour_edges.is_none())
    {
        Some(edges) => {
            columned = BlockStyle { neighbour_edges: Some(edges), ..style.clone() };
            &columned
        }
        None => style,
    };
    // A numbered listing has no right edge of its own but its longest line: a letter typed at the
    // end of that line would wrap it. It has the room of the column it stands in.
    let listed;
    let style = match listing_width(&blocks, block).filter(|_| {
        style.width.is_none()
            && style.offset.is_none()
            && style.indent.is_none()
            && style.align.is_none()
            && text.is_some_and(|t| t != b.editor_text && t != b.reflow_text)
    }) {
        Some(width) => {
            listed = BlockStyle { width: Some(width), ..style.clone() };
            &listed
        }
        None => style,
    };
    let members: Vec<&TextLine> = b.lines.iter().map(|i| &lines[*i]).collect();
    // One clipping run is enough: rewriting the paragraph would drop its mask with the rest.
    let mut dropped = coincident_ops(&lines, &members);
    dropped.extend(members.iter().flat_map(|l| l.ops.iter().copied()));
    dropped.extend(super::decor::rules_with(&lines, &dropped));
    refuse_clipping_text(&lines, &dropped)?;
    let first = members.first().copied().ok_or_else(|| EditError::Invalid("the paragraph has no source runs".into()))?;
    members.iter().try_for_each(|line| line.ensure_editable())?;
    let p = page_dict(doc, page)?;
    // Revealed OCR text may go on top of the page (see `revealed_under_paint`): a page that can't
    // take that is refused here, before either rewrite path changes anything.
    if b.invisible {
        crate::check_on_top(doc, &p)?;
    }
    let flowing = !around.is_empty() || style.unflow.is_some();
    if !flowing && let Some(edit) = text.and_then(|draft| rewrite_changed_words(doc, page, &b, &lines, draft, style, max_glyphs)) {
        return Ok(edit);
    }
    let mut res = p.dict.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_default();
    let mut fonts_res = res.get(b"Font").map(|f| doc.resolve(f)).and_then(|f| f.as_dict().cloned()).unwrap_or_default();
    // A justified paragraph cut to one row is laid out as one of several rows is: only the styled path
    // squeezes a row's gaps to keep its last word in it.
    let stays_justified = b.rows.len() == 1 && !turned && b.settings.is_some_and(|known| known.align == crate::added::Align::Justify);
    let dispatch = choose_rewrite_path(doc, &fonts_res, &b, &members, first, text, style, !edges.is_empty() || flowing || stays_justified)?;
    if flowing && !dispatch.use_styled_path {
        return Err(EditError::Invalid("this paragraph's text (turned, right-to-left or in another font) can't flow around a picture".into()));
    }
    // The styled path justifies too: each row a wrap ends is stretched to the frame's edge
    // (`stretch_edge`), whatever formats its runs have.
    if dispatch.use_styled_path {
        return rewrite_styled_block(doc, page, &b, &lines, text, style, max_glyphs, edges, &around);
    }
    let upright = dispatch.upright;
    let streams = content_streams(doc, &p.dict)?;
    let pieces = joined(&streams);
    let ops = super::held::ops(&pieces);
    // The empty rows a rewrite wrote after the paragraph go with it: the new text says which stay.
    let markers = blank_marker_ops(&ops, &dropped);
    dropped.extend(markers);
    let text = paragraph_text(text.unwrap_or(&b.text));
    // The characters to show, for choosing fonts: the breaks are moves, not glyphs.
    let flat = text.replace('\n', " ");
    let o = &first.origin;
    let last = members.last().copied().unwrap_or(first);
    let emit = &last.origin;
    let (font_name, ParaStyle { state: o_state, size, old_size, k }) = paragraph_style(first, style, b.phrase_size())?;
    let mut source = source_font(doc, &fonts_res, &font_name, first, &flat, style, drawn_word_gap(&b, &lines));
    let reuse = source.reuse;
    // Preserve every drawable source glyph; cache missing-glyph lookups as well.
    let visual_indic = source.metrics.as_ref().is_some_and(|m| m.visual_order) || first.visual_order;
    let hebrew = flat.chars().any(crate::bidi::is_hebrew);
    // Written in the paragraph's own font, each letter the edit left alone keeps the glyph the
    // page drew it with, by a stand-in the font writes as that glyph (see `source_glyphs`).
    let text = match source.metrics.as_mut().filter(|_| reuse && upright && !hebrew && !visual_indic) {
        Some(m) => keep_source_glyphs(m, &font_name, &b, &lines, text),
        None => text,
    };
    let source_advances: HashMap<char, Option<f64>> = source
        .metrics
        .as_ref()
        .filter(|_| {
            !reuse
                && upright
                && !hebrew
                && !visual_indic
                && style.family.is_none()
                && style.bold.is_none()
                && style.italic.is_none()
                && needs_type3(&flat)
        })
        .map(|m| {
            let mut advances = HashMap::new();
            for ch in flat.chars() {
                advances.entry(ch).or_insert_with(|| source_character_advance(m, ch, size, o_state.char_spacing));
            }
            advances
        })
        .unwrap_or_default();
    let source_chars: HashSet<char> = source_advances.iter().filter_map(|(&ch, width)| width.map(|_| ch)).collect();
    let partial_reuse = !source_chars.is_empty();
    // The chosen style also determines the real Japanese fallback outlines and advances.
    let (family, bold, italic) = style.family.unwrap_or((source_family(&b.base_font), b.bold, b.italic));
    let bold = style.bold.unwrap_or(bold);
    let italic = style.italic.unwrap_or(italic);
    let [dx, dy] = style.offset.unwrap_or([0.0, 0.0]);
    if !(dx.is_finite() && dy.is_finite()) {
        return Err(EditError::Invalid("the paragraph can't be moved that far".into()));
    }
    // Right-to-left text (more Hebrew or Arabic letters than Latin) is right-aligned unless an
    // alignment is asked for, and a single right-to-left line keeps its right edge as it grows.
    let rtl = crate::bidi::rtl_base(&flat);
    let anchored_right = rtl && upright && style.width.is_none() && members.len() == 1;
    // The paragraph's width along its lines: in user space unless it is turned.
    let frame = if upright {
        b.rect
    } else {
        members.iter().map(|l| l.frame_rect()).reduce(|a, f| [a[0].min(f[0]), a[1].min(f[1]), a[2].max(f[2]), a[3].max(f[3])]).unwrap_or(b.rect)
    };
    // A centred title is laid out in the box it already sits in, so it keeps its centre as it
    // grows or wraps, rather than being grown to the right up to the page's margin (#2581).
    // Turned text is left alone: its centre lives along its own baseline, not in page space.
    let crop = p.crop(doc);
    let centred = upright && !rtl && style.width.is_none() && style.align.is_none() && is_centred(&b, &lines, (crop[0] + crop[2]) / 2.0, first.size);
    let effective_indent = style.indent.map_or(0.0, |ind| ind.max(crop[0].max(0.0) - (b.rect[0] + dx)));
    // Centred text that carries its settings is centred in the space they give it, wider than its rows.
    let to_frame = b.settings.filter(|_| centred).map_or(0.0, |known| (known.first - b.rect[0]).min(0.0));
    let move_dx = dx + effective_indent + to_frame;
    let geometry = ParaGeometry {
        rect: b.rect,
        frame,
        crop,
        sides: super::side_margins(doc, &p),
        column: super::column(doc, &p, b.rect, b.rows.len()),
        known: b.settings,
        upright,
        k,
        size,
        dx: move_dx,
        single_line: members.len() == 1,
        anchored_right,
        centred,
    };
    // The room between the page's margins, where it has them: a word wider than that breaks.
    let margin_room = super::break_room(doc, &p, b.rect, b.rows.len(), move_dx, centred || !upright);
    let width = geometry.width(style.width)?;
    let width = if style.indent.is_some() { (width - effective_indent).clamp((size * k).min(14_400.0), 14_400.0) } else { width };
    // A justified paragraph keeps its justification and wraps to the edge its rows were stretched
    // to (Dokuman), not to its box, which reaches past it by the space each row ends in.
    let auto_justified = (upright
        && !rtl
        && !centred
        && style.width.is_none()
        && style.align.is_none()
        && style.aligns.is_empty()
        && style.word_spacing.is_none()
        && style.indent.is_none()
        && style.rotation.is_none())
    .then(|| justified_edge(&b, &lines))
    .flatten();
    let width = auto_justified.map_or(width, |edge| (edge - b.rect[0]).max(1.0));
    // A paragraph of one row is as wide as the column it stands in, and its next rows start at that
    // column's left edge, not where the first row's indent does.
    let edges = style.neighbour_edges.filter(|_| upright && !centred && !anchored_right && !rtl && b.rows.len() == 1);
    let own = if style.indent.is_some() { size * k } else { b.rect[2] - b.rect[0] };
    let width = edges.map_or(width, |[_, right]| (right - (b.rect[0] + move_dx)).max(own));
    // Its settings may hang the next rows; the edge of a paragraph beside it is never farther in.
    let hang = if b.settings.is_some() { f64::INFINITY } else { 0.0 };
    let soft_shift = edges.map_or(0.0, |[left, _]| (left - b.rect[0]).min(hang));
    let align = if centred {
        Some(crate::added::Align::Center)
    } else {
        style.align.or(rtl.then_some(crate::added::Align::Right)).or(auto_justified.map(|_| crate::added::Align::Justify))
    };
    // Where a right-aligned line ends, from the paragraph's left edge (user space).
    let right_edge = if anchored_right { (b.rect[2] - b.rect[0]).max(0.0) } else { width };
    let movement = drawn_movement(emit.ctm, move_dx, dy)?;
    let rotation = style.rotation.and_then(|deg| {
        let delta = deg - b.rotation;
        (delta.abs() > 1e-6).then_some((delta, [(b.rect[0] + b.rect[2]) / 2.0 + dx, (b.rect[1] + b.rect[3]) / 2.0 + dy]))
    });
    let tm = emit_text_matrix(o, emit)?;
    let type3 = if !reuse && needs_type3(&flat) {
        let missing: String = flat.chars().filter(|ch| !source_chars.contains(ch)).collect();
        Some(type3_font(doc, &mut fonts_res, &missing, family, bold, max_glyphs)?)
    } else {
        None
    };
    let source_metrics = source.metrics.as_ref().filter(|_| reuse);
    let base_word_spacing = if align == Some(crate::added::Align::Justify) { 0.0 } else { style.word_spacing.map_or(0.0, |w| w / k) };
    let advance = Advance {
        partial_advances: &source_advances,
        source: source_metrics,
        type3: type3.as_ref(),
        family,
        bold,
        italic,
        size,
        space: source.space,
        char_spacing: o_state.char_spacing,
        // Rows are drawn without word spacing unless `style.word_spacing` is set or a justified
        // row stretches it (`block_ops`).
        word_spacing: if align == Some(crate::added::Align::Justify) { 0.0 } else { o_state.word_spacing },
        scale: o_state.scale,
        k,
    };
    let width = if !upright && style.width.is_none() && members.len() == 1 {
        turned_line_width(first, crop, [move_dx, dy], width, &text, &advance)
    } else {
        width
    };
    let right_edge = if anchored_right { right_edge } else { width };
    let wrapped = wrap_rows(&text, width + 0.5, width - soft_shift + 0.5, margin_room + 0.5, |s| advance.of(s));
    let font = choose_font(
        doc,
        &FontInputs {
            source: source_metrics,
            type3: type3.as_ref(),
            font_name: &font_name,
            flat: &flat,
            source_base_font: &b.base_font,
            family,
            bold,
            italic,
            family_requested: style.family.is_some(),
        },
        &mut fonts_res,
    )?;
    let lead = line_lead(&b, &lines, style, &LeadScale { k, size, old_size, leading: o_state.leading });
    let space_after = style.space_after.unwrap_or(0.0) / k;
    let start = last.ops.first().copied().unwrap_or(emit.bt_op);
    let split = shows_before_paragraph(&ops, emit.bt_op, start, &dropped);
    // What the text after the paragraph expects, and what is in force where the paragraph is
    // drawn: the state at its BT (or where it was split).
    let after = if split { &emit.state } else { &emit.bt_state };
    // Word spacing reaches only single-byte code 32 (ISO 32000-1 §9.3.3); see `write_line`.
    let word_spacing_reaches_spaces = match source_metrics {
        Some(m) => m.encode(" ").is_some_and(|b| m.codes(&b).iter().all(|(c, len)| m.is_space(*c, *len))),
        None => type3.is_none(),
    };
    let gap_stretch = GapStretch::of(&b, &lines);
    let writer = LineWriter {
        source_name: &font_name,
        partial_chars: partial_reuse.then_some(&source_chars),
        advance: &advance,
        alignment: Alignment { width, k, anchored_right, right_edge, rtl },
        soft_shift,
        encode: &font.encode,
        source: source.metrics.as_ref().filter(|_| reuse || partial_reuse),
        align,
        aligns: &style.aligns,
        next_body: style
            .next_body
            .filter(|_| upright && b.rows.len() == 1)
            .map(|n| (((edges.map_or(b.rect[0], |[left, _]| left) + n.indent) - b.rect[0]) / k, n.align)),
        word_spacing_reaches_spaces,
        gap_stretch: (auto_justified.is_some() && style.align.is_none()).then_some(&gap_stretch),
        width,
        scale: o_state.scale,
        k,
        size,
        space: source.space,
        char_spacing: o_state.char_spacing,
        base_word_spacing,
        lead,
        shear: line_shear(tm, emit.ctm),
        space_after,
        script: style.script.unwrap_or(first.script),
        paragraphs: (style.paragraphs && text.contains('\n')).then_some(tm),
        blank_hang: style.blank_hang.unwrap_or(b.blank_hang),
        blank_gap: style.blank_gap.unwrap_or(b.blank_gap),
    };
    let at = if split { start } else { emit.bt_op };
    // Revealed OCR text that something is painted over goes on top of the page, where it starts
    // from the initial state.
    let widest = wrapped.iter().map(|(l, _, _)| advance.of(l)).fold(width, f64::max);
    let reach = crate::Reach { rect: b.rect, offset: [move_dx, dy], width: widest, rows: wrapped.len(), pitch: (lead + space_after) * k, upright };
    let over = crate::revealed_under_paint(doc, page, b.invisible, reach.bounds(), &ops, at);
    let initial = TextState::initial();
    let drawn_from = if over { &initial } else { after };
    let reset_tr = style.render_mode.is_some() && o_state.render_mode != 0;
    let plan = BlockPlan {
        block: &b,
        lines: &lines,
        style,
        emit,
        after: drawn_from,
        movement,
        rotation,
        state: o_state,
        tm,
        size,
        underline: style.underline.unwrap_or_else(|| members.iter().all(|l| l.underline)),
        strikethrough: style.strikethrough.unwrap_or_else(|| members.iter().all(|l| l.strikethrough)),
        reset_tr,
    };
    let mut block_ops = block_ops(&plan, &writer, &wrapped, font.show_font.clone())?;
    let on_top = crate::lift_on_top(over, &mut block_ops);
    block_ops.extend(after.ops().into_iter().filter(|op| !op.is("Tf") || after.font.is_some()));
    if split {
        block_ops.insert(0, Op::new("ET", vec![]));
        block_ops.extend(reopen_text_object(emit.tlm, emit.tm, after.font.as_ref().map(|(_, size)| *size), after.scale));
    }
    let mut advances = dropped_advances(doc, &ops, &res, &dropped);
    // The groups, text objects and markers the dropped rows leave empty go with them.
    let gone = super::emptied(&ops, &dropped, at);
    let new_data = splice(&pieces, &ops, |i| {
        let mut insert = if i == at { std::mem::take(&mut block_ops) } else { Vec::new() };
        if gone.contains(&i) {
            return (insert, false);
        }
        let keep = !dropped.contains(&i);
        insert.extend(dropped_side_effects(&ops, i, keep, split.then_some(start)));
        insert.extend(advances.remove(&i));
        (insert, keep)
    });
    let contents = rewritten_contents(doc, &streams, new_data)?;
    let new_font = !reuse;
    if new_font {
        res.set(b"Font".to_vec(), Object::Dict(fonts_res));
    }
    let page_ref = p.obj;
    doc.update_dict(page_ref, |d| {
        d.set(b"Contents".to_vec(), contents);
        if new_font {
            d.set(b"Resources".to_vec(), Object::Dict(res));
        }
    })?;
    crate::draw_on_top(doc, &p, emit.ctm, &on_top)?;
    // The letters the paragraph's font couldn't show, and the stand-in that drew them.
    let mut fonts = Vec::new();
    if let Some(used) = &font.substituted {
        let used = used.strip_suffix(" Type3").unwrap_or(used);
        let lacking = |ch: &char| !ch.is_whitespace() && !source_chars.contains(ch);
        for ch in flat.chars().filter(lacking) {
            note_substitute(&mut fonts, &b.base_font, used, SubstituteKind::BuiltIn, ch);
        }
    }
    Ok(LineEdit { substituted: font.substituted, fonts })
}

/// The cover (when [`BlockStyle::cover`] asks for one) and visible rendering that start a
/// rewritten invisible paragraph, drawn in the space whose CTM is `ctm`. Nothing for visible text.
/// The paragraph's `q`/`Q` restores the rendering mode for the invisible text after it; one
/// painted over where it was is drawn on top of the page instead ([`crate::draw_on_top`]).
/// What covering the word in `rect` paints: scanned ink reaches a little past the recognised box,
/// but not past `between`, the words on either side that stay. It always covers the word itself.
pub(crate) fn cover_box(rect: [f64; 4], between: Option<[f64; 2]>) -> [f64; 4] {
    let pad = ((rect[3] - rect[1]).abs() * 0.1).clamp(0.5, 2.0);
    let [left, right] = between.unwrap_or([f64::NEG_INFINITY, f64::INFINITY]);
    [(rect[0] - pad).max(left.min(rect[0])), rect[1] - pad, (rect[2] + pad).min(right.max(rect[2])), rect[3] + pad]
}

pub(crate) fn reveal_ops(block: &TextBlock, lines: &[TextLine], style: &BlockStyle, ctm: [f64; 6]) -> Result<Vec<Op>, EditError> {
    if !block.invisible {
        return Ok(Vec::new());
    }
    let n = pdfcraft_content::num;
    let mut ops = Vec::new();
    if let Some(colour) = style.cover {
        if colour.iter().any(|c| !c.is_finite() || !(0.0..=1.0).contains(c)) {
            return Err(EditError::Invalid("the cover colour must be RGB values from 0 to 1".into()));
        }
        let back = Matrix(ctm).invert().ok_or_else(|| EditError::Invalid("the paragraph is drawn in a space it can't be covered in".into()))?;
        ops.push(Op::new("q", vec![]));
        ops.push(Op::new("rg", colour.map(n).to_vec()));
        for rect in block.lines.iter().filter_map(|i| lines.get(*i)).map(|l| cover_box(l.rect, style.cover_between)) {
            let corners = [[rect[0], rect[1]], [rect[2], rect[1]], [rect[2], rect[3]], [rect[0], rect[3]]];
            for (i, [x, y]) in corners.into_iter().enumerate() {
                let (x, y) = back.apply(x, y);
                if !(x.is_finite() && y.is_finite()) {
                    return Err(EditError::Invalid("the paragraph's area can't be covered".into()));
                }
                ops.push(Op::new(if i == 0 { "m" } else { "l" }, vec![n(x), n(y)]));
            }
            ops.push(Op::new("h", vec![]));
        }
        ops.push(Op::new("f", vec![]));
        ops.push(Op::new("Q", vec![]));
    }
    ops.push(Op::new("Tr", vec![Object::Int(0)]));
    Ok(ops)
}

/// Existing paragraph indexes, excluding streams owned by an added-content item.
pub(crate) fn selectable_blocks(
    doc: &Document,
    page: usize,
    excluded: &std::collections::BTreeSet<pdfcraft_cos::ObjRef>,
) -> Result<Vec<(usize, TextBlock)>, EditError> {
    let p = page_dict(doc, page)?;
    let streams = content_streams(doc, &p.dict)?;
    let lines = text_lines(doc, page)?;
    Ok(page_blocks(doc, page, &lines)
        .into_iter()
        .enumerate()
        .filter(|(_, b)| {
            !b.lines
                .iter()
                .filter_map(|i| lines.get(*i))
                .any(|l| streams.get(l.stream).and_then(|s| s.entry.as_ref()).is_some_and(|r| excluded.contains(&r)))
        })
        .collect())
}

/// The vertical advance per unit of font size of a font that writes vertically: `/DW2`'s w1
/// (default −1000, §9.7.4.3), or `None` for horizontal text. Per-glyph `/W2` entries are not
/// read. An encoding whose writing mode can't be read is an error, as in [`vertical_encoding`];
/// listing text treats it as horizontal and records the error (see [`Ts::unreadable`]).
pub(super) fn vertical_advance(doc: &Document, font: &Dict) -> Result<Option<f64>, EditError> {
    if !vertical_encoding(doc, font)? {
        return Ok(None);
    }
    let descendant = font.get(b"DescendantFonts").and_then(|d| doc.resolve(d).as_array().and_then(|a| a.first().cloned()));
    let w1 = descendant
        .and_then(|d| doc.resolve(&d).as_dict().and_then(|d| d.get(b"DW2").cloned()))
        .and_then(|a| doc.resolve(&a).as_array().and_then(|a| a.get(1).cloned()))
        .and_then(|w| doc.resolve(&w).as_f64())
        .filter(|w| w.is_finite())
        .unwrap_or(-1000.0);
    Ok(Some(w1 / 1000.0))
}

/// Detect vertical CMaps before moving horizontal text. A broken/cyclic embedded CMap is
/// refused rather than guessing which direction TJ advances its text matrix.
fn vertical_encoding(doc: &Document, font: &Dict) -> Result<bool, EditError> {
    if font.name(b"Subtype") != Some(b"Type0") {
        return Ok(false);
    }
    let mut next = font.get(b"Encoding").cloned();
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..8 {
        let Some(o) = next.take() else { return Ok(false) };
        if let Some(r) = o.as_ref()
            && !seen.insert(r)
        {
            return Err(EditError::Invalid("the text encoding is cyclic".into()));
        }
        match &*doc.resolve(&o) {
            Object::Name(n) => return Ok(n.ends_with(b"-V")),
            Object::Stream(stream) => {
                if let Some(mode) = stream.dict.get(b"WMode") {
                    match mode.as_int() {
                        Some(1) => return Ok(true),
                        Some(0) => {}
                        _ => return Err(EditError::Invalid("the text writing mode is invalid".into())),
                    }
                }
                let bytes = stream
                    .decoded_within(8 * 1024 * 1024)
                    .map_err(|_| EditError::Invalid("the text encoding cannot be decoded within its size limit".into()))?;
                let ops = parse(&bytes).ops;
                if let Some(mode) = ops.iter().rev().find(|op| op.is("def") && op.name(0) == Some(b"WMode")) {
                    return match mode.num(1) {
                        Some(0.0) => Ok(false),
                        Some(1.0) => Ok(true),
                        _ => Err(EditError::Invalid("the text writing mode is invalid".into())),
                    };
                }
                next = stream
                    .dict
                    .get(b"UseCMap")
                    .cloned()
                    .or_else(|| ops.iter().rev().find(|op| op.is("usecmap")).and_then(|op| op.operands.first().cloned()));
            }
            _ => return Err(EditError::Invalid("the text encoding is invalid".into())),
        }
    }
    Err(EditError::Invalid("the text encoding is nested too deeply".into()))
}

/// The text-showing operators of paragraphs `indexes`, and those of their underlines (from [`page_blocks`] of the page's
/// lines), as indexes among the page's joined operators. `editable`: refuse a line that can't be
/// edited (moving rewrites its operators; copying takes them as they are).
pub(crate) fn paragraph_ops(doc: &Document, page: usize, indexes: &[usize], editable: bool) -> Result<std::collections::BTreeSet<usize>, EditError> {
    let mut selected = std::collections::BTreeSet::new();
    if indexes.is_empty() {
        return Ok(selected);
    }
    let lines = text_lines(doc, page)?;
    let blocks = page_blocks(doc, page, &lines);
    for index in indexes {
        let b = blocks.get(*index).ok_or_else(|| EditError::Invalid("a selected paragraph no longer exists".into()))?;
        for line in &b.lines {
            let l = lines.get(*line).ok_or_else(|| EditError::Invalid("a selected text line no longer exists".into()))?;
            if editable {
                l.ensure_editable()?;
            }
            selected.extend(l.ops.iter().chain(&l.rules).copied());
        }
    }
    Ok(selected)
}

/// Where each text-showing operator of `ops` (a page's joined operators, drawn with `resources`)
/// starts its glyphs: the text matrix there, and its rendering mode (`Tr`).
pub(crate) fn show_starts(doc: &Document, ops: &[Op], resources: &Dict) -> Result<HashMap<usize, (Matrix, i64)>, EditError> {
    let shown = interpret(doc, ops, resources, &mut HashMap::new(), &mut Carry::new(), None, None)?;
    Ok(shown.into_iter().map(|s| (s.op, (s.starts.unwrap_or(s.tm), s.state.render_mode))).collect())
}

/// Translate paragraphs together without re-encoding glyphs, changing fonts or reflowing.
/// Numeric TJ offsets and text rise temporarily move each selected show operation, then
/// restore both advances and rise. The PDF reader advances the original glyph bytes itself:
/// no approximate font metrics are used to position following, unselected text (§9.4.4).
pub(crate) fn translate_blocks(doc: &mut Document, page: usize, indexes: &[usize], offset: [f64; 2]) -> Result<(), EditError> {
    if indexes.is_empty() {
        return Ok(());
    }
    let selected = paragraph_ops(doc, page, indexes, true)?;
    translate_shows(doc, page, &selected.into_iter().map(|op| (op, offset)).collect(), true)
}

/// The rectangles (`re`) of the clips that hold nothing but text that `moves` moves
/// ([`own_clip_scopes`]).
pub(super) fn clips_of_text(
    doc: &Document,
    page: usize,
    moves: &std::collections::BTreeMap<usize, [f64; 2]>,
) -> Result<std::collections::BTreeSet<usize>, EditError> {
    let p = page_dict(doc, page)?;
    let streams = content_streams(doc, &p.dict)?;
    let pieces = joined(&streams);
    let ops = super::held::ops(&pieces);
    let hidden = first_op_after_damage(&streams, &pieces, &ops);
    let scopes = own_clip_scopes(&ops, moves, hidden);
    // The rectangle is the first operator after the scope's `q` and its transformations.
    Ok(scopes.into_iter().filter_map(|s| (s.q + 1..s.end).find(|i| ops.get(*i).is_some_and(|o| o.is("re")))).collect())
}

/// Operators a field's own clip scope may hold besides its clip and text: text and colour state,
/// marked content, and the text-showing operators themselves (and, inside a nested `q … Q` such
/// as an edit writes, `cm`). Anything that paints otherwise (a path, a picture, a shading) makes
/// the clip shared, not the text's own.
const IN_OWN_CLIP: [&str; 40] = [
    "BT", "ET", "Tj", "TJ", "'", "\"", "Tf", "Tc", "Tw", "Tz", "TL", "Ts", "Tr", "Td", "TD", "Tm", "T*", "g", "G", "rg", "RG", "k", "K", "cs", "CS",
    "sc", "SC", "scn", "SCN", "gs", "w", "J", "j", "M", "d", "ri", "i", "BMC", "BDC", "EMC",
];

/// Whether a `TJ` shows glyphs: one of numbers only (the shift an earlier move wrote around a
/// row) shows nothing.
fn shows_glyphs(op: &Op) -> bool {
    !op.is("TJ") || op.operands.iter().any(|a| matches!(a, Object::Array(items) if items.iter().any(|i| matches!(i, Object::String(_)))))
}

/// A clip scope [`own_clip_scopes`] found: its `q` and `Q`, the CTM at its `q`, and how far all of
/// its text moves.
struct ClipScope {
    q: usize,
    end: usize,
    ctm: Matrix,
    offset: [f64; 2],
}

/// The scopes `q [cm…] re W n … Q` whose clip holds only text and whose text-showing operators
/// all move by one offset (`moves`), as report generators draw each field (#9276).
/// Such a clip belongs to the selected text alone, so it may move with it. A scope whose `Q` is
/// at or past `hidden` ([`first_op_after_damage`]) is left out: a stream between that wasn't
/// read may draw in it too.
fn own_clip_scopes(ops: &[Op], moves: &std::collections::BTreeMap<usize, [f64; 2]>, hidden: usize) -> Vec<ClipScope> {
    let is_show = |o: &Op| o.is("Tj") || (o.is("TJ") && shows_glyphs(o)) || o.is("'") || o.is("\"");
    let mut scopes = Vec::new();
    let mut ctm = Matrix::IDENTITY;
    let mut stack = Vec::new();
    let mut i = 0;
    // A field's clip nested in a shared one (often a page-wide clip) is judged on its own: the
    // shared clip stays, and the text shows wherever that allows. The walk stays linear without
    // skipping nested scopes: `re` ends a scan, and a nested clip's scan starts after its `re`.
    while let Some(op) = ops.get(i) {
        if op.is("q") {
            let mut j = i + 1;
            while ops.get(j).is_some_and(|o| o.is("cm")) {
                j += 1;
            }
            let clip = ops.get(j).is_some_and(|o| o.is("re"))
                && ops.get(j + 1).is_some_and(|o| o.is("W") || o.is("W*"))
                && ops.get(j + 2).is_some_and(|o| o.is("n"));
            if clip {
                let mut k = j + 3;
                let mut shows = 0_usize;
                let mut own = true;
                let mut offset: Option<[f64; 2]> = None;
                let mut depth = 0_usize;
                while let Some(o) = ops.get(k) {
                    if o.is("q") && depth < 64 {
                        depth += 1;
                    } else if o.is("Q") {
                        let Some(up) = depth.checked_sub(1) else { break };
                        depth = up;
                    } else if !(IN_OWN_CLIP.iter().any(|name| o.is(name)) || (depth > 0 && o.is("cm"))) {
                        break;
                    }
                    if is_show(o) {
                        let by = moves.get(&k).copied();
                        own &= by.is_some() && offset.is_none_or(|o| Some(o) == by);
                        offset = by;
                        shows += 1;
                    }
                    k += 1;
                }
                // A scan stopped by other drawing, short of its `Q`, found a shared clip.
                if own
                    && shows > 0
                    && k < hidden
                    && ops.get(k).is_some_and(|o| o.is("Q"))
                    && let Some(offset) = offset
                {
                    scopes.push(ClipScope { q: i, end: k, ctm, offset });
                }
            }
        }
        match op.op.as_slice() {
            b"q" => {
                if stack.len() >= 1024 {
                    break;
                }
                stack.push(ctm);
            }
            b"Q" => ctm = stack.pop().unwrap_or(ctm),
            b"cm" => {
                if let Some(m) = op.nums::<6>() {
                    ctm = Matrix(m).then(&ctm);
                }
            }
            _ => {}
        }
        i += 1;
    }
    scopes
}

/// [`translate_blocks`] for single operators: each of `moves` (an operator's index among the
/// page's streams parsed joined, and how far it moves in user space) is moved on its own, so rows
/// of one paragraph can move apart (Dokuman: text making room for a picture, `text/wrap.rs`).
/// `with_clips`: text alone in a clip of its own takes the clip along. Not where the page's
/// drawings move too, whose clips have been moved then ([`super::clips`]).
pub(crate) fn translate_shows(
    doc: &mut Document,
    page: usize,
    moves: &std::collections::BTreeMap<usize, [f64; 2]>,
    with_clips: bool,
) -> Result<(), EditError> {
    if moves.is_empty() {
        return Ok(());
    }
    let p = page_dict(doc, page)?;
    let streams = content_streams(doc, &p.dict)?;
    let res = p.dict.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_default();
    let fonts = res.get(b"Font").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_default();
    let pieces = joined(&streams);
    let ops = super::held::ops(&pieces);
    let shown = interpret(doc, &ops, &res, &mut HashMap::new(), &mut Carry::new(), None, None)?;
    let mut patches = HashMap::new();
    // Keep full precision: a tiny rounded text-space change can be magnified by a CTM,
    // and restoring rise/spacing must not alter following unselected text.
    let n = Object::Real;
    // Text alone in a clip of its own moves with that clip (PdfCraft #9276): one translation after
    // the scope's `q` moves both, where moving the glyphs alone would leave them clipped out.
    let hidden = first_op_after_damage(&streams, &pieces, &ops);
    let mut in_moved_clip = std::collections::BTreeSet::new();
    let scopes = if with_clips { own_clip_scopes(&ops, moves, hidden) } else { Vec::new() };
    for ClipScope { q, end, ctm, offset } in scopes {
        let inverse = Matrix([ctm.0[0], ctm.0[1], ctm.0[2], ctm.0[3], 0.0, 0.0]).invert();
        let Some([a, b, c, d, _, _]) = inverse.map(|m| m.0) else { continue };
        let (dx, dy) = (a * offset[0] + c * offset[1], b * offset[0] + d * offset[1]);
        if ![dx, dy].iter().all(|v| v.is_finite() && v.abs() <= 1e12) {
            continue;
        }
        // A translation already first in the scope (one an earlier move put there) takes this
        // one too, so moving a field again doesn't add a `cm` each time.
        let first = ops.get(q + 1).filter(|o| o.is("cm")).and_then(|o| o.nums::<6>());
        match first {
            Some([1.0, 0.0, 0.0, 1.0, e, f]) => {
                patches.insert(q + 1, vec![Op::new("cm", [1.0, 0.0, 0.0, 1.0, e + dx, f + dy].into_iter().map(n).collect())]);
            }
            _ => {
                let open = ops.get(q).cloned().ok_or_else(|| EditError::Invalid("a selected text operation is missing".into()))?;
                patches.insert(q, vec![open, Op::new("cm", [1.0, 0.0, 0.0, 1.0, dx, dy].into_iter().map(n).collect())]);
            }
        }
        in_moved_clip.extend(q..end);
    }
    let mut moved = std::collections::BTreeSet::new();
    for s in shown.into_iter() {
        let Some(&offset) = moves.get(&s.op) else { continue };
        if !(0..=3).contains(&s.state.render_mode) {
            return Err(EditError::Invalid("text used as a clipping path cannot be moved in a group".into()));
        }
        let font = fonts
            .get(&s.font)
            .map(|f| doc.resolve(f))
            .and_then(|f| f.as_dict().cloned())
            .ok_or_else(|| EditError::Invalid("a selected paragraph has no font".into()))?;
        if vertical_encoding(doc, &font)? {
            return Err(EditError::Invalid("vertical text cannot be moved in a group".into()));
        }
        moved.insert(s.op);
        if in_moved_clip.contains(&s.op) {
            continue;
        }
        let inverse = s.tm.then(&s.state.ctm).invert().ok_or_else(|| EditError::Invalid("a selected paragraph has no area".into()))?;
        let [a, b, c, d, _, _] = inverse.0;
        let (dx, dy) = (a * offset[0] + c * offset[1], b * offset[0] + d * offset[1]);
        let denominator = s.state.size * s.state.scale;
        let shift = if dx == 0.0 {
            0.0
        } else if denominator.abs() > 1e-12 {
            -1000.0 * dx / denominator
        } else {
            return Err(EditError::Invalid("a selected paragraph has no horizontal advance".into()));
        };
        let rise = s.state.rise + dy;
        if ![shift, rise, dx, dy].iter().all(|v| v.is_finite() && v.abs() <= 1e12) {
            return Err(EditError::Invalid("the paragraph move is too large".into()));
        }
        let original = ops.get(s.op).ok_or_else(|| EditError::Invalid("a selected text operation is missing".into()))?;
        let mut replacement = Vec::new();
        let show = if original.is("'") || original.is("\"") {
            if original.is("\"") {
                let spacing = original
                    .operands
                    .get(..2)
                    .filter(|a| a.iter().all(|o| o.as_f64().is_some()))
                    .ok_or_else(|| EditError::Invalid("a text operation has invalid spacing".into()))?;
                for (operator, operand) in ["Tw", "Tc"].into_iter().zip(spacing) {
                    replacement.push(Op::new(operator, vec![operand.clone()]));
                }
            }
            replacement.push(Op::new("T*", vec![]));
            Op::new("Tj", vec![original.operands.last().cloned().ok_or_else(|| EditError::Invalid("a text operation has no string".into()))?])
        } else {
            original.clone()
        };
        if dy != 0.0 {
            replacement.push(Op::new("Ts", vec![n(rise)]));
        }
        if shift != 0.0 {
            replacement.push(Op::new("TJ", vec![Object::Array(vec![n(shift)])]));
        }
        replacement.push(show);
        if shift != 0.0 {
            replacement.push(Op::new("TJ", vec![Object::Array(vec![n(-shift)])]));
        }
        if dy != 0.0 {
            replacement.push(Op::new("Ts", vec![n(s.state.rise)]));
        }
        patches.insert(s.op, replacement);
    }
    // A line's operators also hold the marked-content operators around its glyphs (an
    // `/ActualText` span); they show nothing and stay as they are.
    let showing = moves.keys().filter(|i| ops.get(**i).is_some_and(|o| ["Tj", "TJ", "'", "\""].iter().any(|k| o.is(k)) && shows_glyphs(o))).count();
    if moved.len() != showing {
        return Err(EditError::Invalid("a selected text operation cannot be moved".into()));
    }
    // The underlines and highlights of the moved text go as far.
    let drawn: Vec<usize> = moves.keys().copied().filter(|i| ops.get(*i).is_some_and(|o| o.is("m") || o.is("l") || o.is("re"))).collect();
    if !drawn.is_empty() {
        let ctms = super::push::transformations(&ops);
        for i in drawn {
            let (Some(op), Some(ctm), Some(&[dx, dy])) = (ops.get(i), ctms.get(i), moves.get(&i)) else { continue };
            let inverse = ctm.invert().ok_or_else(|| EditError::Invalid("an underline has no area".into()))?;
            // A line's point, or a highlight's corner (its first two numbers of four).
            let corner = |at: usize| op.operands.get(at).and_then(Object::as_f64);
            let (x, y) = corner(0).zip(corner(1)).ok_or_else(|| EditError::Invalid("an underline has an unreadable coordinate".into()))?;
            let [a, b, c, d, _, _] = inverse.0;
            let moved = [a.mul_add(dx, c * dy) + x, b.mul_add(dx, d * dy) + y];
            if !moved.iter().all(|v| v.is_finite()) {
                return Err(EditError::Invalid("the paragraph move is too large".into()));
            }
            let mut operands = moved.map(n).to_vec();
            // A highlight's box keeps its width and height.
            operands.extend(op.operands.iter().skip(2).cloned());
            patches.insert(i, vec![Op::new(String::from_utf8_lossy(&op.op).as_ref(), operands)]);
        }
    }
    let data = splice(&pieces, &ops, |i| patches.remove(&i).map_or((Vec::new(), true), |v| (v, false)));
    let contents = rewritten_contents(doc, &streams, data)?;
    doc.update_dict(p.obj, |d| d.set(b"Contents".to_vec(), contents))?;
    Ok(())
}
