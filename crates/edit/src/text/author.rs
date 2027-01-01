//! Word-like authoring and text-block reconstruction tools:
//! - [`create_text_block`]: write a new editable rich-text block onto any page (including blank pages).
//! - [`join_text_blocks`]: merge 2+ text blocks in reading order into a single block.
//! - [`split_text_block`]: split one text block at a character boundary into two stacked blocks.
//! - [`remove_kerning`]: rewrite a block cleanly without irregular `TJ` kerning adjustments.
//! - [`convert_text_to_outlines`]: convert a text block's glyphs into vector PDF path operators.

use pdfcraft_content::{Matrix, Op, serialize_ops};
use pdfcraft_cos::{Dict, Document, ObjRef, Object, Stream};
use pdfcraft_fonts::installed::FontClass;
use pdfcraft_fonts::pdf::Metrics;
use pdfcraft_fonts::{OutlineSegment, glyph_outline_by_char};

use super::blocks::{BlockKey, BlockStyle, TextBlock, block_overlapping, last_drawn_block};
use super::decor::{STRIKETHROUGH, UNDERLINE, mark_script};
use super::fallback::{source_encodes, source_family, source_show, source_space, source_width};
use super::lines::{
    content_streams, dropped_advances, dropped_side_effects, joined, page_dict, reopen_text_object, rewritten_contents, splice, text_lines,
};
use super::rewrite::{
    LineEdit, coincident_ops, emit_text_matrix, installed_fonts, preferred_fallback_font, refuse_clipping_text, rewrite_block, set_standard_font,
    shows_before_paragraph, underline_ops,
};
use super::{EditError, TextLine, page_blocks};

/// Appends an untagged editable content stream to `page`, isolating any dirty graphics state left
/// open by preceding streams with `q … Q`.
fn append_editable_stream(doc: &mut Document, page: &pdfcraft_model::Page, content: Vec<u8>) -> Result<ObjRef, EditError> {
    let mut list = crate::place::contents(doc, page)?;
    let behind_kinds = [crate::MarkKind::Background.tag(), crate::MarkKind::Watermark.tag()];
    let behind_marks = list.iter().take_while(|o| crate::place::stream_tag(doc, o).is_some_and(|t| behind_kinds.contains(&t.as_str()))).count();
    let wrap = match crate::place::isolation(doc, &list) {
        crate::place::Isolation::Clean { suffix, marked, .. } => suffix.map(|split| (split, 0, marked)),
        crate::place::Isolation::Unknown { unclosed, marked } => (behind_marks < list.len()).then_some((behind_marks, unclosed, marked)),
        crate::place::Isolation::TooDeep => {
            return Err(EditError::Invalid("the page's marked content is nested too deeply to add text on top".into()));
        }
    };
    if let Some((split, unclosed, marked)) = wrap {
        let mut close_bytes = b"\nEMC".repeat(marked);
        close_bytes.extend_from_slice(&b"\nQ".repeat(unclosed));
        close_bytes.extend_from_slice(crate::place::WRAP_CLOSE);
        let open = Object::Ref(doc.add(Object::Stream(Stream::from_raw(crate::place::tagged("Wrap"), crate::place::WRAP_OPEN.to_vec()))));
        let close = Object::Ref(doc.add(Object::Stream(Stream::from_raw(crate::place::tagged("Wrap"), close_bytes))));
        list.insert(split.min(list.len()), open);
        list.push(close);
    }
    let stream_ref = doc.add(Object::Stream(Stream::flate(Dict::new(), &content)));
    list.push(Object::Ref(stream_ref));
    doc.update_dict(page.obj, |d| d.set(b"Contents".to_vec(), Object::Array(list)))?;
    Ok(stream_ref)
}

/// Wraps the last content stream of `page` with `prefix` before and `suffix` after its bytes.
fn wrap_last_stream(doc: &mut Document, page: usize, prefix: &[u8], suffix: &[u8]) -> Result<(), EditError> {
    let p = page_dict(doc, page)?;
    let mut list = crate::place::contents(doc, &p)?;
    let Some(last) = list.last() else { return Ok(()) };
    let Object::Stream(stream) = &*doc.resolve(last) else { return Ok(()) };
    let decoded = stream.decoded_strict().map_err(|e| EditError::Invalid(format!("the page stream could not be decoded: {e}")))?;
    let mut wrapped = Vec::with_capacity(prefix.len() + decoded.len() + suffix.len() + 2);
    wrapped.extend_from_slice(prefix);
    wrapped.push(b'\n');
    wrapped.extend_from_slice(&decoded);
    wrapped.push(b'\n');
    wrapped.extend_from_slice(suffix);
    let mut dict = stream.dict.clone();
    dict.remove(b"Length");
    dict.remove(b"Filter");
    dict.remove(b"DecodeParms");
    let replacement = doc.add(Object::Stream(Stream::flate(dict, &wrapped)));
    if let Some(slot) = list.last_mut() {
        *slot = Object::Ref(replacement);
    }
    doc.update_dict(p.obj, |d| d.set(b"Contents".to_vec(), Object::Array(list)))?;
    Ok(())
}

/// Create a new editable rich-text block inside `rect` (`[x0, y0, x1, y1]` in PDF user space) on
/// `page` (0-based), wrapping at `rect[2] - rect[0]` and starting at the top `rect[3]`.
///
/// Works on any page including brand-new blank pages. Empty or whitespace-only `text` emits a
/// minimal valid content stream without error; non-empty `text` respects every [`BlockStyle`] and
/// [`RangeStyle`](super::RangeStyle) field and is immediately returned by [`super::text_blocks`].
pub fn create_text_block(doc: &mut Document, page: usize, rect: [f64; 4], text: &str, style: &BlockStyle) -> Result<LineEdit, EditError> {
    if !rect.iter().all(|v| v.is_finite()) {
        return Err(EditError::Invalid("the text block rectangle must use finite coordinates".into()));
    }
    if let Some(size) = style.size
        && (!size.is_finite() || size <= 0.0 || size > 14_400.0)
    {
        return Err(EditError::Invalid("the font size must be a positive finite number".into()));
    }
    if let Some(rot) = style.rotation
        && !rot.is_finite()
    {
        return Err(EditError::Invalid("the text rotation must be finite".into()));
    }
    let _ = page_dict(doc, page)?;
    let x0 = rect[0].min(rect[2]);
    let x1 = rect[0].max(rect[2]);
    let y1 = rect[1].max(rect[3]);
    let box_width = (x1 - x0).max(1.0);
    let size = style.size.unwrap_or(12.0).clamp(0.1, 14_400.0);
    let baseline = y1 - 0.85 * size;

    let mut work = doc.clone();
    let p = page_dict(&work, page)?;
    let mut res = p.dict.get(b"Resources").and_then(|r| work.resolve(r).as_dict().cloned()).unwrap_or_default();
    let mut fonts_res = res.get(b"Font").and_then(|f| work.resolve(f).as_dict().cloned()).unwrap_or_default();

    let (fam, bold, italic) = style.family.unwrap_or((crate::added::Family::Helvetica, false, false));
    let bold = style.bold.unwrap_or(bold);
    let italic = style.italic.unwrap_or(italic);
    let base = fam.base_font(bold, italic);
    let seed_font_name = crate::place::free_font_name(&work, &fonts_res, &format!("PCEd{}", base.replace('-', "")), base);
    let mut font_dict = Dict::new();
    font_dict.set(b"Type".to_vec(), Object::name("Font"));
    font_dict.set(b"Subtype".to_vec(), Object::name("Type1"));
    font_dict.set(b"BaseFont".to_vec(), Object::name(base));
    font_dict.set(b"Encoding".to_vec(), Object::name("WinAnsiEncoding"));
    set_standard_font(&mut work, &mut fonts_res, &seed_font_name, font_dict);
    res.set(b"Font".to_vec(), Object::Dict(fonts_res));
    work.update_dict(p.obj, |d| d.set(b"Resources".to_vec(), Object::Dict(res)))?;

    let n = pdfcraft_content::num;
    let color = style.color.unwrap_or([0.0, 0.0, 0.0]);
    if color.iter().any(|c| !c.is_finite() || !(0.0..=1.0).contains(c)) {
        return Err(EditError::Invalid("the text colour must be RGB values from 0 to 1".into()));
    }

    if text.trim().is_empty() {
        let ops = vec![
            Op::new("q", vec![]),
            Op::new("BMC", vec![Object::name("P")]),
            Op::new("BT", vec![]),
            Op::new("Tf", vec![Object::name(&seed_font_name), n(size)]),
            Op::new("rg", color.map(n).to_vec()),
            Op::new("Tm", vec![n(1.0), n(0.0), n(0.0), n(1.0), n(x0), n(baseline)]),
            Op::new("Tj", vec![Object::String(pdfcraft_cos::PdfString::literal(b" ".to_vec()))]),
            Op::new("ET", vec![]),
            Op::new("EMC", vec![]),
            Op::new("Q", vec![]),
        ];
        let p = page_dict(&work, page)?;
        append_editable_stream(&mut work, &p, serialize_ops(&ops))?;
        *doc = work;
        return Ok(LineEdit::default());
    }

    // A letter stands where the text goes, and is rewritten into it. Text of the page that it happens
    // to stand right after or under must not take it for its own, or the rewrite would replace that
    // text: then it is drawn in a size that text has not.
    let mut seeded = None;
    for seed_size in [size, size * 0.4, size * 2.5] {
        let mut trial = work.clone();
        let seed_ops = vec![
            Op::new("q", vec![]),
            Op::new("BMC", vec![Object::name("P")]),
            Op::new("BT", vec![]),
            Op::new("Tf", vec![Object::name(&seed_font_name), n(seed_size)]),
            Op::new("rg", color.map(n).to_vec()),
            Op::new("Tm", vec![n(1.0), n(0.0), n(0.0), n(1.0), n(x0), n(baseline)]),
            Op::new("Tj", vec![Object::String(pdfcraft_cos::PdfString::literal(b"X".to_vec()))]),
            Op::new("ET", vec![]),
            Op::new("EMC", vec![]),
            Op::new("Q", vec![]),
        ];
        let p = page_dict(&trial, page)?;
        append_editable_stream(&mut trial, &p, serialize_ops(&seed_ops))?;
        if let Some(at) = seed_block(&trial, page, x0, baseline)? {
            seeded = Some((trial, at));
            break;
        }
    }
    let Some((seeded, seed_idx)) = seeded else {
        return Err(EditError::Invalid("the newly created text block could not be located".into()));
    };
    work = seeded;

    let mut effective = style.clone();
    effective.width = style.width.or(Some(box_width));
    effective.size = style.size.or(Some(size));
    effective.color = style.color.or(Some(color));
    effective.rotation = None;
    let edit = rewrite_block(&mut work, page, seed_idx, Some(text), &effective)?;

    if let Some(deg) = style.rotation
        && deg.abs() > 1e-6
    {
        let laid = super::text_blocks(&work, page)?;
        let new_rect = last_drawn_block(&laid).and_then(|i| laid.get(i)).map_or(rect, |b| b.rect);
        let (cx, cy) = ((new_rect[0] + new_rect[2]) / 2.0, (new_rect[1] + new_rect[3]) / 2.0);
        let (s, c) = deg.to_radians().sin_cos();
        let u = Matrix([1.0, 0.0, 0.0, 1.0, -cx, -cy]).then(&Matrix([c, s, -s, c, 0.0, 0.0])).then(&Matrix([1.0, 0.0, 0.0, 1.0, cx, cy]));
        let prefix = serialize_ops(&[Op::new("q", vec![]), Op::new("cm", u.0.iter().map(|v| n(*v)).collect())]);
        let suffix = serialize_ops(&[Op::new("Q", vec![])]);
        wrap_last_stream(&mut work, page, &prefix, &suffix)?;
    }

    *doc = work;
    Ok(edit)
}

/// The block that is the seed letter at `x`, `baseline` and nothing else, the last one drawn there.
fn seed_block(doc: &Document, page: usize, x: f64, baseline: f64) -> Result<Option<usize>, EditError> {
    let lines = super::text_lines(doc, page)?;
    let here = |i: &usize| {
        lines.get(*i).is_some_and(|l| {
            let origin = l.baseline();
            l.text.trim() == "X" && (origin[0] - x).abs() < 0.5 && (origin[1] - baseline).abs() < 0.5
        })
    };
    let blocks = super::text_blocks(doc, page)?;
    let alone = blocks.iter().enumerate().filter(|(_, b)| b.text.trim() == "X" && b.lines.iter().any(here));
    Ok(alone.max_by_key(|(_, b)| b.lines.iter().max().copied()).map(|(i, _)| i))
}

/// Merge two or more text blocks on `page` (sorted in reading order, joined with spaces/newlines)
/// into one [`TextBlock`] using the first block's font, style and width, deleting the merged-in
/// blocks cleanly.
pub fn join_text_blocks(doc: &mut Document, page: usize, blocks: &[usize]) -> Result<LineEdit, EditError> {
    let mut unique: Vec<usize> = Vec::new();
    for &idx in blocks {
        if !unique.contains(&idx) {
            unique.push(idx);
        }
    }
    if unique.len() < 2 {
        return Err(EditError::Invalid("select at least two text blocks to join".into()));
    }
    let all = super::text_blocks(doc, page)?;
    let mut selected: Vec<(usize, TextBlock)> = Vec::with_capacity(unique.len());
    for idx in unique {
        let b = all.get(idx).cloned().ok_or_else(|| EditError::Invalid(format!("page {} has no paragraph {}", page + 1, idx + 1)))?;
        selected.push((idx, b));
    }
    selected.sort_by(|(_, a), (_, b)| {
        let row_tol = a.size.min(b.size).max(1.0) * 0.5;
        if (a.rect[3] - b.rect[3]).abs() <= row_tol { a.rect[0].total_cmp(&b.rect[0]) } else { b.rect[3].total_cmp(&a.rect[3]) }
    });

    let mut combined = String::new();
    for (pos, (_, blk)) in selected.iter().enumerate() {
        let piece = if blk.reflow_text.trim().is_empty() { blk.text.trim() } else { blk.reflow_text.trim() };
        if pos > 0 {
            let prev = &selected[pos - 1].1;
            let row_tol = prev.size.min(blk.size).max(1.0) * 0.5;
            let same_row = (prev.rect[3] - blk.rect[3]).abs() <= row_tol;
            let vert_gap = prev.rect[1] - blk.rect[3];
            if !same_row && vert_gap > prev.size.max(1.0) * 0.8 {
                combined.push('\n');
            } else if !combined.ends_with(' ') && !combined.ends_with('\n') {
                combined.push(' ');
            }
        }
        combined.push_str(piece);
    }

    let (first_idx, first_block) = selected.first().cloned().ok_or_else(|| EditError::Invalid("no text blocks to join".into()))?;
    let first_width = (first_block.rect[2] - first_block.rect[0]).max(first_block.size.max(1.0));
    let first_key = BlockKey::of(&first_block);
    let others: Vec<(usize, BlockKey)> = selected.iter().skip(1).map(|(i, b)| (*i, BlockKey::of(b))).collect();

    let mut work = doc.clone();
    for (orig_idx, key) in others {
        let now = super::text_blocks(&work, page)?;
        if let Some(found) = key.find(&now, orig_idx) {
            rewrite_block(&mut work, page, found, Some(""), &BlockStyle::default())?;
        }
    }
    let now = super::text_blocks(&work, page)?;
    let target_idx = first_key
        .find(&now, first_idx)
        .ok_or_else(|| EditError::Invalid("the first text block could not be located after removing others".into()))?;
    let edit = rewrite_block(&mut work, page, target_idx, Some(&combined), &BlockStyle { width: Some(first_width), ..Default::default() })?;
    *doc = work;
    Ok(edit)
}

/// Split `block` on `page` at character index `at_char` into two separate [`TextBlock`]s stacked
/// vertically with a clean paragraph gap, preserving formatting on both halves.
pub fn split_text_block(doc: &mut Document, page: usize, block: usize, at_char: usize) -> Result<LineEdit, EditError> {
    let blocks = super::text_blocks(doc, page)?;
    let target = blocks.get(block).cloned().ok_or_else(|| EditError::Invalid(format!("page {} has no paragraph {}", page + 1, block + 1)))?;
    let source_text = if target.reflow_text.is_empty() { target.text.as_str() } else { target.reflow_text.as_str() };
    let total_chars = source_text.chars().count();
    if at_char == 0 || at_char >= total_chars {
        return Err(EditError::Invalid("split position must be strictly inside the text block".into()));
    }
    let split_byte = source_text.char_indices().nth(at_char).map_or(source_text.len(), |(b, _)| b);
    let first_half = source_text.get(..split_byte).unwrap_or_default().trim_end();
    let second_half = source_text.get(split_byte..).unwrap_or_default().trim_start();
    if first_half.is_empty() || second_half.is_empty() {
        return Err(EditError::Invalid("split position must leave non-empty text in both halves".into()));
    }

    let block_width = (target.rect[2] - target.rect[0]).max(target.size.max(1.0));
    let mut work = doc.clone();

    let copied = crate::objects::copy_objects(&work, page, &[crate::objects::ObjectTarget { kind: crate::objects::ObjectKind::Text, index: block }])?;

    let first_edit = rewrite_block(&mut work, page, block, Some(first_half), &BlockStyle { width: Some(block_width), ..Default::default() })?;

    let after_first = super::text_blocks(&work, page)?;
    let first_rect = block_overlapping(&after_first, target.rect)
        .and_then(|i| after_first.get(i))
        .or_else(|| after_first.get(block))
        .map_or(target.rect, |b| b.rect);
    let gap = (target.size * 0.6).max(6.0);
    let dy = (first_rect[1] - gap) - target.rect[3];

    let before_paste = after_first.len();
    crate::objects::paste_objects(&mut work, page, &copied, [0.0, dy])?;
    wrap_last_stream(&mut work, page, b"/P BMC", b"EMC")?;

    let after_paste = super::text_blocks(&work, page)?;
    let pasted_rect = [target.rect[0], target.rect[1] + dy, target.rect[2], target.rect[3] + dy];
    let second_idx = after_paste
        .iter()
        .enumerate()
        .skip(before_paste)
        .find(|(_, b)| b.text == target.text)
        .map(|(i, _)| i)
        .or_else(|| {
            after_paste
                .iter()
                .enumerate()
                .filter(|(_, b)| (b.rect[3] - pasted_rect[3]).abs() <= target.size.max(1.0) && b.text == target.text)
                .map(|(i, _)| i)
                .next_back()
        })
        .or_else(|| block_overlapping(&after_paste, pasted_rect))
        .ok_or_else(|| EditError::Invalid("the split second half could not be located".into()))?;

    let second_edit = rewrite_block(&mut work, page, second_idx, Some(second_half), &BlockStyle { width: Some(block_width), ..Default::default() })?;
    // Ensure the second half stays in its own marked paragraph scope so tight paragraph gaps never
    // merge the two split blocks back into one on reload.
    wrap_last_stream(&mut work, page, b"/P BMC", b"EMC")?;

    *doc = work;
    let mut fonts = first_edit.fonts;
    fonts.extend(second_edit.fonts);
    Ok(LineEdit { substituted: first_edit.substituted.or(second_edit.substituted), fonts })
}

/// Rewrite `block` on `page` cleanly without irregular `TJ` kerning adjustments while preserving
/// its text, font, size, colour and position.
pub fn remove_kerning(doc: &mut Document, page: usize, block: usize) -> Result<LineEdit, EditError> {
    let lines = text_lines(doc, page)?;
    let blocks = page_blocks(doc, page, &lines);
    let target = blocks.get(block).cloned().ok_or_else(|| EditError::Invalid(format!("page {} has no paragraph {}", page + 1, block + 1)))?;
    let members: Vec<&TextLine> = target.lines.iter().filter_map(|i| lines.get(*i)).collect();
    if members.is_empty() {
        return Err(EditError::Invalid("the paragraph has no source runs".into()));
    }
    members.iter().try_for_each(|line| line.ensure_editable())?;
    let mut dropped = coincident_ops(&lines, &members);
    dropped.extend(members.iter().flat_map(|l| l.ops.iter().copied()));
    dropped.extend(super::decor::rules_with(&lines, &dropped));
    refuse_clipping_text(&lines, &dropped)?;

    let p = page_dict(doc, page)?;
    let res = p.dict.get(b"Resources").and_then(|r| doc.resolve(r).as_dict().cloned()).unwrap_or_default();
    let fonts_res = res.get(b"Font").and_then(|f| doc.resolve(f).as_dict().cloned()).unwrap_or_default();

    // Check if every member line can be re-encoded directly in its own font.
    let mut line_metrics: Vec<(Metrics, String)> = Vec::with_capacity(members.len());
    let mut all_encodable = true;
    for l in &members {
        let Some(dict) = fonts_res.get(l.font.as_bytes()).and_then(|f| doc.resolve(f).as_dict().cloned()) else {
            all_encodable = false;
            break;
        };
        let m = Metrics::from_dict(doc, &dict);
        let indic_text = if m.visual_order || l.visual_order { crate::indic::to_visual(&l.text) } else { l.text.clone() };
        let shown = crate::bidi::to_visual(&indic_text);
        if !source_encodes(&m, &shown) {
            all_encodable = false;
            break;
        }
        line_metrics.push((m, shown));
    }

    if !all_encodable {
        return rewrite_block(doc, page, block, Some(&target.editor_text), &BlockStyle { char_spacing: Some(0.0), ..Default::default() });
    }

    let streams = content_streams(doc, &p.dict)?;
    let pieces = joined(&streams);
    let ops = super::held::ops(&pieces);
    let last = members.last().copied().ok_or_else(|| EditError::Invalid("the paragraph has no source runs".into()))?;
    let emit = &last.origin;
    let start = last.ops.first().copied().unwrap_or(emit.bt_op);
    let split = shows_before_paragraph(&ops, emit.bt_op, start, &dropped);
    let after = if split { &emit.state } else { &emit.bt_state };
    let at = if split { start } else { emit.bt_op };

    let n = pdfcraft_content::num;
    let mut block_ops = vec![Op::new("q", vec![]), Op::new("BMC", vec![Object::name("P")])];
    for (l, (m, shown)) in members.iter().zip(&line_metrics) {
        let tm = emit_text_matrix(&l.origin, emit)?;
        let tf_size = l.origin.state.font.as_ref().map_or(l.size / l.origin.k.max(1e-6), |(_, sz)| *sz);
        let space = source_space(doc, &fonts_res, m);
        block_ops.push(Op::new("q", vec![]));
        block_ops.extend(l.origin.state.paint_ops(after, emit.ctm));
        block_ops.push(Op::new("BT", vec![]));
        block_ops.extend(l.origin.state.ops());
        block_ops.push(Op::new("Tm", tm.iter().map(|v| n(*v)).collect()));
        let state = &l.origin.state;
        let shows = block_ops.len();
        block_ops.extend(source_show(m, shown, tf_size, space, state.char_spacing, state.word_spacing)?);
        mark_script(&mut block_ops, shows, l.script);
        block_ops.push(Op::new("ET", vec![]));
        // The text is as wide as its font makes it now, and its underline as long.
        let width = source_width(m, shown, tf_size, space, state.char_spacing, state.word_spacing) * state.scale;
        for up in [l.underline.then_some(UNDERLINE), l.strikethrough.then_some(STRIKETHROUGH)].into_iter().flatten() {
            block_ops.extend(underline_ops(&state.fill, &tm, tf_size, &[(0.0, width, state.rise + up * tf_size)]));
        }
        block_ops.push(Op::new("Q", vec![]));
    }
    block_ops.push(Op::new("EMC", vec![]));
    block_ops.push(Op::new("Q", vec![]));
    block_ops.extend(after.ops().into_iter().filter(|op| !op.is("Tf") || after.font.is_some()));
    if split {
        block_ops.insert(0, Op::new("ET", vec![]));
        block_ops.extend(reopen_text_object(emit.tlm, emit.tm, after.font.as_ref().map(|(_, size)| *size), after.scale));
    }

    let mut work = doc.clone();
    let mut advances = dropped_advances(&work, &ops, &res, &dropped);
    let new_data = splice(&pieces, &ops, |i| {
        let mut insert = if i == at { std::mem::take(&mut block_ops) } else { Vec::new() };
        let keep = !dropped.contains(&i);
        insert.extend(dropped_side_effects(&ops, i, keep, split.then_some(start)));
        insert.extend(advances.remove(&i));
        (insert, keep)
    });
    let contents = rewritten_contents(&mut work, &streams, new_data)?;
    work.update_dict(p.obj, |d| d.set(b"Contents".to_vec(), contents))?;
    *doc = work;
    Ok(LineEdit::default())
}

/// Resolves SFNT TrueType/OpenType bytes with extractable vector outlines for `line`, or returns
/// a clear [`EditError`] when the font has no extractable outlines (e.g. Type 3 bitmap font).
fn outline_font_bytes(doc: &Document, fonts_res: &Dict, line: &TextLine) -> Result<Vec<u8>, EditError> {
    let font_dict = fonts_res.get(line.font.as_bytes()).and_then(|f| doc.resolve(f).as_dict().cloned());
    if let Some(ref dict) = font_dict
        && dict.name(b"Subtype") == Some(b"Type3")
    {
        return Err(EditError::Invalid(format!("font '{}' is a Type 3 font and has no extractable vector outlines", line.base_font)));
    }
    let non_space: Vec<char> = line.text.chars().filter(|c| !c.is_whitespace()).collect();
    let covers_all = |bytes: &[u8]| non_space.iter().all(|&c| glyph_outline_by_char(bytes, c).is_ok());

    if let Some(ref dict) = font_dict
        && let Some(bytes) = pdfcraft_fonts::pdf::embedded_sfnt(doc, dict)
        && covers_all(&bytes)
    {
        return Ok(bytes);
    }

    // Try installed system TrueType/OpenType fonts matching the face/class.
    let class = match source_family(&line.base_font) {
        crate::added::Family::Times => FontClass::Serif,
        crate::added::Family::Courier => FontClass::Mono,
        crate::added::Family::Helvetica => FontClass::Sans,
    };
    let installed = installed_fonts();
    let preferred = preferred_fallback_font();
    for (face, _) in installed.candidates_with_fallback(&line.base_font, line.bold, line.italic, class, preferred.as_deref()) {
        if let Some(bytes) = face.bytes()
            && covers_all(&bytes)
        {
            return Ok((*bytes).clone());
        }
    }

    // Try bundled document faces matching this font family.
    for face in pdfcraft_fonts::embedding::matching_faces(&line.base_font) {
        if covers_all(face.bytes) {
            return Ok(face.bytes.to_vec());
        }
    }

    // Standard-14 fonts (Helvetica, Times, Courier, etc.) can fall back to the bundled Inter
    // vector font when no system fonts are available (e.g. headless/sandboxed environments).
    if pdfcraft_fonts::Std14::from_base_font(&line.base_font).is_some() && covers_all(pdfcraft_fonts::INTER_REGULAR) {
        return Ok(pdfcraft_fonts::INTER_REGULAR.to_vec());
    }

    Err(EditError::Invalid(format!("font '{}' has no extractable vector outlines", line.base_font)))
}

/// Convert `block` on `page` into real PDF vector path operators (`m`, `l`, `c`, `h`, `f` / `S` /
/// `B`), replacing its text operators in the content stream so the page renders without requiring
/// the font. Returns a clear [`EditError`] if any font in the block has no extractable vector
/// outlines (such as a Type 3 bitmap font).
pub fn convert_text_to_outlines(doc: &mut Document, page: usize, block: usize) -> Result<(), EditError> {
    let lines = text_lines(doc, page)?;
    let blocks = page_blocks(doc, page, &lines);
    let target = blocks.get(block).cloned().ok_or_else(|| EditError::Invalid(format!("page {} has no paragraph {}", page + 1, block + 1)))?;
    let members: Vec<&TextLine> = target.lines.iter().filter_map(|i| lines.get(*i)).collect();
    if members.is_empty() {
        return Err(EditError::Invalid("the paragraph has no source runs".into()));
    }
    members.iter().try_for_each(|line| line.ensure_editable())?;
    let mut dropped = coincident_ops(&lines, &members);
    dropped.extend(members.iter().flat_map(|l| l.ops.iter().copied()));
    refuse_clipping_text(&lines, &dropped)?;
    // Its underlines stay where they are, as the outlines do: drawings like them from here on.

    let p = page_dict(doc, page)?;
    let res = p.dict.get(b"Resources").and_then(|r| doc.resolve(r).as_dict().cloned()).unwrap_or_default();
    let fonts_res = res.get(b"Font").and_then(|f| doc.resolve(f).as_dict().cloned()).unwrap_or_default();

    let streams = content_streams(doc, &p.dict)?;
    let pieces = joined(&streams);
    let ops = super::held::ops(&pieces);
    let last = members.last().copied().ok_or_else(|| EditError::Invalid("the paragraph has no source runs".into()))?;
    let emit = &last.origin;
    let start = last.ops.first().copied().unwrap_or(emit.bt_op);
    let split = shows_before_paragraph(&ops, emit.bt_op, start, &dropped);
    let after = if split { &emit.state } else { &emit.bt_state };
    let at = if split { start } else { emit.bt_op };

    let n = pdfcraft_content::num;
    let mut outline_ops = vec![Op::new("q", vec![])];

    for l in &members {
        let sfnt = outline_font_bytes(doc, &fonts_res, l)?;
        let metrics = fonts_res.get(l.font.as_bytes()).and_then(|f| doc.resolve(f).as_dict().cloned()).map(|d| Metrics::from_dict(doc, &d));
        let emitted_tm = Matrix(emit_text_matrix(&l.origin, emit)?);
        let state = &l.origin.state;
        let tf_size = state.font.as_ref().map_or(l.size / l.origin.k.max(1e-6), |(_, sz)| *sz);
        let scale = state.scale;
        let rise = state.rise;

        let visual = crate::bidi::to_visual(&l.text);
        let use_char_x = l.upright() && !l.logical_order && !l.visual_order && visual == l.text && l.char_x.len() == l.text.chars().count();
        let text_to_user_x = Matrix(l.origin.tm).then(&Matrix(l.origin.ctm)).0[0];

        let mut path_ops: Vec<Op> = Vec::new();
        let mut pen_x = 0.0;
        for (i, ch) in visual.chars().enumerate() {
            let tx = if use_char_x && text_to_user_x.abs() > 1e-9 { (l.char_x[i] - l.origin.x) / text_to_user_x } else { pen_x };
            let glyph = if ch.is_whitespace() {
                None
            } else {
                Some(glyph_outline_by_char(&sfnt, ch).map_err(|_| {
                    EditError::Invalid(format!("font '{}' has no extractable vector outline for U+{:04X}", l.base_font, u32::from(ch)))
                })?)
            };
            if let Some(ref g) = glyph {
                for seg in &g.segments {
                    let pt = |gx: f64, gy: f64| emitted_tm.apply(tx + gx * tf_size * scale, rise + gy * tf_size);
                    match *seg {
                        OutlineSegment::MoveTo(gx, gy) => {
                            let (x, y) = pt(gx, gy);
                            path_ops.push(Op::new("m", vec![n(x), n(y)]));
                        }
                        OutlineSegment::LineTo(gx, gy) => {
                            let (x, y) = pt(gx, gy);
                            path_ops.push(Op::new("l", vec![n(x), n(y)]));
                        }
                        OutlineSegment::CurveTo(x1, y1, x2, y2, x3, y3) => {
                            let (ax, ay) = pt(x1, y1);
                            let (bx, by) = pt(x2, y2);
                            let (cx, cy) = pt(x3, y3);
                            path_ops.push(Op::new("c", vec![n(ax), n(ay), n(bx), n(by), n(cx), n(cy)]));
                        }
                        OutlineSegment::Close => {
                            path_ops.push(Op::new("h", vec![]));
                        }
                    }
                }
            }
            // Advance pen_x using the PDF font's own width when available, else the outline advance.
            let char_adv = metrics
                .as_ref()
                .and_then(|m| {
                    let mut buf = [0u8; 4];
                    let encoded = m.encode(ch.encode_utf8(&mut buf))?;
                    let sum: f64 = m
                        .codes(&encoded)
                        .iter()
                        .map(|(code, len)| {
                            m.width(*code) * tf_size + state.char_spacing + if m.is_space(*code, *len) { state.word_spacing } else { 0.0 }
                        })
                        .sum();
                    Some(sum)
                })
                .unwrap_or_else(|| {
                    let adv = glyph.as_ref().map_or(0.33, |g| g.advance);
                    adv * tf_size + state.char_spacing + if ch == ' ' { state.word_spacing } else { 0.0 }
                });
            pen_x += char_adv * scale;
        }

        if path_ops.is_empty() || state.render_mode == 3 {
            continue;
        }

        outline_ops.push(Op::new("q", vec![]));
        outline_ops.extend(state.paint_ops(after, emit.ctm));
        if !state.fill.is_empty() {
            outline_ops.extend(state.fill.iter().cloned());
        } else {
            outline_ops.push(Op::new("rg", l.color.map(n).to_vec()));
        }
        outline_ops.extend(path_ops);
        let paint = match state.render_mode {
            1 => "S",
            2 => "B",
            _ => "f",
        };
        outline_ops.push(Op::new(paint, vec![]));
        outline_ops.push(Op::new("Q", vec![]));
    }
    outline_ops.push(Op::new("Q", vec![]));

    outline_ops.extend(after.ops().into_iter().filter(|op| !op.is("Tf") || after.font.is_some()));
    if split {
        outline_ops.insert(0, Op::new("ET", vec![]));
        outline_ops.extend(reopen_text_object(emit.tlm, emit.tm, after.font.as_ref().map(|(_, size)| *size), after.scale));
    }

    let mut work = doc.clone();
    let mut advances = dropped_advances(&work, &ops, &res, &dropped);
    let new_data = splice(&pieces, &ops, |i| {
        let mut insert = if i == at { std::mem::take(&mut outline_ops) } else { Vec::new() };
        let keep = !dropped.contains(&i);
        insert.extend(dropped_side_effects(&ops, i, keep, split.then_some(start)));
        insert.extend(advances.remove(&i));
        (insert, keep)
    });
    let contents = rewritten_contents(&mut work, &streams, new_data)?;
    work.update_dict(p.obj, |d| d.set(b"Contents".to_vec(), contents))?;
    *doc = work;
    Ok(())
}
