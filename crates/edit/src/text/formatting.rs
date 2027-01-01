//! One change of a paragraph's formatting after another, as one change of the paragraph the first
//! of them began with (Dokuman): what a program needs to give the page back as it was when the
//! last takes the others back.

use crate::added::Align;

use super::blocks::{BlockStyle, RangeStyle, TextRenderMode};
use super::rewrite::starts_at_left;
use super::{Document, EditError, text_lines};

/// Whether `style` changes a paragraph's alignment, its indent and the looks of its letters at
/// most: what [`merged_formatting`] can take together.
pub fn is_plain_formatting(style: &BlockStyle) -> bool {
    BlockStyle {
        align: None,
        indent: None,
        ranges: Vec::new(),
        width: None,
        push_below: false,
        paragraphs: false,
        list_item: false,
        next_body: None,
        // Numbering the page's paragraphs is not formatting.
        ids: false,
        ..style.clone()
    } == BlockStyle::default()
        && style.ranges.iter().all(|r| r.range.start < r.range.end)
}

/// `before` and then `after` it (both [`is_plain_formatting`], of the same text) as one change:
/// the later alignment and looks, and the indents together, or with `from_margins` (centred text and
/// text set to the right, whose indent is counted from the column's margins) the later indent.
/// `None` where the two can't be told as one.
pub fn merged_formatting(before: &BlockStyle, after: &BlockStyle, from_margins: bool) -> Option<BlockStyle> {
    let indent = match (before.indent, after.indent) {
        (Some(a), Some(b)) if !from_margins => Some(a + b),
        (a, b) => b.or(a),
    };
    Some(BlockStyle {
        align: after.align.or(before.align),
        indent: indent.filter(|by| by.abs() > 1e-6),
        ranges: merged_ranges(&before.ranges, &after.ranges)?,
        ..after.clone()
    })
}

fn merged_ranges(before: &[RangeStyle], after: &[RangeStyle]) -> Option<Vec<RangeStyle>> {
    let mut cuts: Vec<usize> = before.iter().chain(after).flat_map(|r| [r.range.start, r.range.end]).collect();
    cuts.sort_unstable();
    cuts.dedup();
    let within = |list: &[RangeStyle], at: usize| list.iter().find(|r| r.range.contains(&at)).cloned();
    let mut out: Vec<RangeStyle> = Vec::new();
    for pair in cuts.windows(2) {
        let [from, to] = *pair else { continue };
        let both = match (within(before, from), within(after, from)) {
            (Some(a), Some(b)) => merged_look(a, b)?,
            (Some(one), None) | (None, Some(one)) => one,
            (None, None) => continue,
        };
        push_range(&mut out, RangeStyle { range: from..to, ..both });
    }
    Some(out)
}

/// `range` after those of `out`, as one with the last where the two touch and say the same.
fn push_range(out: &mut Vec<RangeStyle>, range: RangeStyle) {
    if let Some(last) = out.last_mut()
        && last.range.end == range.range.start
        && (RangeStyle { range: range.range.clone(), ..last.clone() }) == range
    {
        last.range.end = range.range.end;
        return;
    }
    out.push(range);
}

fn merged_look(a: RangeStyle, b: RangeStyle) -> Option<RangeStyle> {
    let new_face = b.family.is_some() || b.resource.is_some();
    // Bold on top of a font chosen by its name on the page: that font's bold face is not known here.
    if !new_face && a.resource.is_some() && (b.bold.is_some() || b.italic.is_some()) {
        return None;
    }
    let old = if new_face { RangeStyle { family: None, resource: None, bold: None, italic: None, ..a } } else { a };
    let family = b.family.or(old.family.map(|(family, bold, italic)| (family, b.bold.unwrap_or(bold), b.italic.unwrap_or(italic))));
    Some(RangeStyle {
        range: b.range,
        family,
        resource: b.resource.or(old.resource),
        size: b.size.or(old.size),
        color: b.color.or(old.color),
        underline: b.underline.or(old.underline),
        strikethrough: b.strikethrough.or(old.strikethrough),
        script: b.script.or(old.script),
        render_mode: b.render_mode.or(old.render_mode),
        stroke_color: b.stroke_color.or(old.stroke_color),
        stroke_width: b.stroke_width.or(old.stroke_width),
        char_spacing: b.char_spacing.or(old.char_spacing),
        scale: b.scale.or(old.scale),
        bold: b.bold.or(old.bold),
        italic: b.italic.or(old.italic),
    })
}

/// `style`, for paragraph `block` of `page` with its text written as `text`, without what the
/// paragraph is already: the alignment it has, and looks its letters have. An indent goes no farther than it
/// may ([`super::indent_limit`]). Nothing is left of it ([`changes_formatting`]) when it gives the
/// paragraph as it is.
pub fn without_own_formatting(doc: &Document, page: usize, block: usize, text: &str, mut style: BlockStyle) -> Result<BlockStyle, EditError> {
    let lines = text_lines(doc, page)?;
    let blocks = super::page_blocks(doc, page, &lines);
    let this = blocks.get(block).ok_or_else(|| EditError::Invalid("the paragraph no longer exists".into()))?;
    let own = super::block_alignment(doc, page, block)?.or((this.rows.len() > 1 && starts_at_left(this, &lines)).then_some(Align::Left));
    if style.align == own {
        style.align = None;
    }
    if let Some(indent) = style.indent {
        let right = super::indent_limit(doc, page, block)?.map_or(f64::INFINITY, |limit| (limit - this.rect[0]).max(0.0));
        let edge = pdfcraft_model::page(doc, page).map_or(0.0, |found| found.crop(doc)[0].max(0.0));
        style.indent = Some(indent.min(right).max((edge - this.rect[0]).min(0.0))).filter(|by| by.abs() > 1e-6);
    }
    let sources = this.edited_spans(text);
    let mut ranges: Vec<RangeStyle> = Vec::new();
    for asked in &style.ranges {
        for (span, source) in &sources {
            let range = asked.range.start.max(span.start)..asked.range.end.min(span.end);
            let Some(line) = lines.get(*source).filter(|_| range.start < range.end) else { continue };
            let state = &line.origin.state;
            let k = line.origin.k;
            let near = |a: f64, b: f64, by: f64| (a - b).abs() <= by;
            let mut look = RangeStyle { range, ..asked.clone() };
            look.bold = look.bold.filter(|v| *v != line.bold);
            look.italic = look.italic.filter(|v| *v != line.italic);
            look.underline = look.underline.filter(|v| *v != line.underline);
            look.strikethrough = look.strikethrough.filter(|v| *v != line.strikethrough);
            look.script = look.script.filter(|v| *v != line.script);
            look.resource = look.resource.filter(|v| *v != line.font);
            look.size = look.size.filter(|v| !near(*v, line.size, 0.01));
            // A program's colours are often whole steps of 255.
            look.color = look.color.filter(|v| !v.iter().zip(&line.color).all(|(a, b)| near(*a, *b, 0.003)));
            look.char_spacing = look.char_spacing.filter(|v| !near(*v, state.char_spacing * k, 0.001));
            look.scale = look.scale.filter(|v| !near(*v, state.scale * 100.0, 0.01));
            // Letters that are only filled have no outline to colour.
            if look.render_mode.unwrap_or(line.render_mode) == TextRenderMode::Fill {
                look.stroke_color = None;
                look.stroke_width = None;
            }
            look.render_mode = look.render_mode.filter(|v| *v != line.render_mode);
            let bare = RangeStyle { range: look.range.clone(), ..Default::default() };
            if look != bare {
                push_range(&mut ranges, look);
            }
        }
    }
    style.ranges = ranges;
    Ok(style)
}

/// Whether a style from [`without_own_formatting`] changes the paragraph at all.
pub fn changes_formatting(style: &BlockStyle) -> bool {
    style.align.is_some() || style.indent.is_some() || !style.ranges.is_empty()
}
