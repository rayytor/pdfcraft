//! Paragraphs joined, or a selection over several of them deleted (Dokuman): the first one is
//! rewritten with what is left of the others, and those go.
use super::push::{Move, Shape, move_below};
use super::{
    BlockStyle, EditError, LineEdit, RunSources, TextBlock, TextLine, block_overlapping, delete_blocks, rewrite_block, text_blocks, text_lines,
};
use pdfcraft_cos::Document;
use std::collections::HashSet;
use std::ops::Range;

/// Rewrites paragraph `kept` of `page` with `text`, takes the paragraphs `gone` under it off the
/// page and moves what lies under them so that it stands as far below the text as it stood below
/// the last of them. `None`, with nothing changed, where the paragraphs do not stand under each
/// other in one column: then each is to be edited by itself.
///
/// Edited by themselves, the others emptied first, the gap came out wrong (the row given up is not
/// as high as the one the text grows by), and text could be lost: with no paragraph between them,
/// the one that stays and what lies under the emptied ones can read as one paragraph (the items of
/// a list, evenly far apart), and the rewrite wrote over it.
pub fn rewrite_joined(
    doc: &mut Document,
    page: usize,
    gone: &[usize],
    kept: usize,
    text: &str,
    style: &BlockStyle,
) -> Result<Option<LineEdit>, EditError> {
    let before = text_blocks(doc, page)?;
    let Some(first) = before.get(kept) else { return Ok(None) };
    let Some(others) = gone.iter().map(|i| before.get(*i)).collect::<Option<Vec<_>>>() else { return Ok(None) };
    let Some(last) = others.iter().copied().min_by(|a, b| a.rect[1].total_cmp(&b.rect[1])) else { return Ok(None) };
    let upright = |b: &TextBlock| b.rotation.abs() < 0.01 && !b.invisible;
    let under = |b: &TextBlock| b.rect[3] < first.rect[1] + first.size * 0.5 && b.rect[0] < first.rect[2] && b.rect[2] > first.rect[0];
    let plain = style.push_below && style.flow_around.is_empty() && style.unflow.is_none();
    if !plain || text.trim().is_empty() || !upright(first) || !others.iter().all(|b| upright(b) && under(b)) {
        return Ok(None);
    }
    let Some(old_end) = lowest_row(doc, page, last)? else { return Ok(None) };

    // Written first, the paragraph that stays is marked as one and stays apart from what is below.
    let mut work = doc.clone();
    let sources = joined_sources(first, last, &text_lines(doc, page)?, text, style);
    let edit = rewrite_block(&mut work, page, kept, Some(text), &BlockStyle { sources, joined_runs: last.lines.clone(), ..style.clone() })?;
    let now = text_blocks(&work, page)?;
    let mut found = Vec::new();
    for other in &others {
        // It moved with all that lies under the paragraph that stays.
        let far = |b: &TextBlock| (b.rect[1] - other.rect[1]).abs();
        let same = |b: &TextBlock| b.editor_text == other.editor_text && (b.rect[0] - other.rect[0]).abs() < 0.1;
        let at = now.iter().enumerate().filter(|(i, b)| same(b) && !found.contains(i)).min_by(|a, b| far(a.1).total_cmp(&far(b.1)));
        let Some((at, _)) = at else { return Ok(None) };
        found.push(at);
    }
    let Some(moved) = now.iter().enumerate().filter(|(i, _)| found.contains(i)).map(|(_, b)| b).min_by(|a, b| a.rect[1].total_cmp(&b.rect[1])) else {
        return Ok(None);
    };
    let shape = Shape { rect: moved.rect, row: ((moved.rect[3] - moved.rect[1]) / moved.rows.len().max(1) as f64).max(1.0), baseline: None };
    let gone_end = old_end + (moved.rect[1] - last.rect[1]);
    delete_blocks(&mut work, page, &found)?;

    let now = text_blocks(&work, page)?;
    let top = [first.rect[0], first.rect[3] - first.size, first.rect[2], first.rect[3]];
    let Some(stays) = block_overlapping(&now, top).and_then(|i| now.get(i)) else { return Ok(None) };
    let Some(new_end) = lowest_row(&work, page, stays)? else { return Ok(None) };
    // The last row of what went is where the text's own last row is now to be.
    let lift = new_end - gone_end;
    let change = if lift > 0.01 { Move::Up(lift) } else { Move::Down(-lift) };
    if lift.abs() > 0.01 {
        move_below(&mut work, page, &now, None, &shape, change)?;
    }
    *doc = work;
    Ok(Some(edit))
}

/// The run each part of `text` is styled from, `text` being what is left of `first`, anything typed,
/// and what is left of `last`: the letters of `last` that look different from `first` (they have a
/// style range) keep the runs they were drawn in. Styled from `first`, a book's italic body joined
/// onto its heading asked for an italic of the heading's font, which the page does not have, and
/// came from another installed font. Empty (the edit's own runs) where `last` is in the font of
/// `first`, or no letter of it is told apart.
fn joined_sources(first: &TextBlock, last: &TextBlock, lines: &[TextLine], text: &str, style: &BlockStyle) -> RunSources {
    let face = |b: &TextBlock| b.lines.iter().filter_map(|i| lines.get(*i)).map(|l| l.base_font.clone()).collect::<HashSet<_>>();
    if !style.sources.is_empty() || face(first) == face(last) {
        return Vec::new();
    }
    // Where the letters of `last` can start: after all of `first`, or else where the two texts'
    // common end does. Letters typed where they meet look like `first` and have no range.
    let prefix: usize = text.chars().zip(first.reflow_text.chars()).take_while(|(a, b)| a == b).map(|(a, _)| a.len_utf8()).sum();
    let suffix: usize = text[prefix..].chars().rev().zip(last.reflow_text.chars().rev()).take_while(|(a, b)| a == b).map(|(a, _)| a.len_utf8()).sum();
    let whole = first.reflow_text.trim_end();
    let split = if prefix >= whole.len() && suffix < last.reflow_text.len() { prefix } else { text.len() - suffix };
    let other = last.edited_spans(&text[split..]);
    let mut out: RunSources = Vec::new();
    let mut push = |range: Range<usize>, source: usize| match out.last_mut() {
        _ if range.is_empty() => {}
        Some((before, same)) if *same == source => before.end = range.end,
        _ => out.push((range, source)),
    };
    let mut foreign = false;
    for (own, source) in first.edited_spans(text) {
        let mut at = own.start;
        while at < own.end {
            let ranged = style.ranges.iter().filter(|r| r.range.end > at.max(split)).min_by_key(|r| r.range.start.max(at));
            let next = ranged.map_or(own.end, |r| r.range.start.max(split).max(at).min(own.end));
            push(at..next, source);
            at = next;
            let Some(range) = ranged.filter(|_| at < own.end) else { continue };
            let end = range.range.end.min(own.end);
            for (span, run) in &other {
                let (from, to) = ((span.start + split).max(at), (span.end + split).min(end));
                if from < to {
                    push(from..to, *run);
                    foreign = true;
                }
            }
            at = end;
        }
    }
    if foreign { out } else { Vec::new() }
}

/// The baseline of the lowest row of `block` with letters in it.
fn lowest_row(doc: &Document, page: usize, block: &TextBlock) -> Result<Option<f64>, EditError> {
    let lines = text_lines(doc, page)?;
    let own = block.lines.iter().filter_map(|i| lines.get(*i)).filter(|l| !l.text.trim().is_empty());
    Ok(own.map(|l| l.baseline()[1]).reduce(f64::min))
}
