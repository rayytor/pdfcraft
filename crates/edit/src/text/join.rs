//! Paragraphs joined, or a selection over several of them deleted (Dokuman): the first one is
//! rewritten with what is left of the others, and those go.
use super::push::{Move, Shape, furniture_where, move_below};
use super::regions::source_leading;
use super::{
    BlockKey, BlockStyle, EditError, JoinedBody, LineEdit, RunSources, TextBlock, TextLine, Unflow, block_overlapping, delete_blocks, drawn_word_gap,
    is_centred, justified_edge, page_dict, rewrite_block, text_blocks, text_lines,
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

    let lines = text_lines(doc, page)?;
    if let Some((unflow, body)) = body_layout(doc, page, &before, kept, last, text, &lines)? {
        let sources = joined_sources(first, last, &lines, text, style);
        let laid = BlockStyle {
            sources,
            joined_runs: last.lines.clone(),
            unflow: Some(unflow),
            joined_body: Some(body),
            push_below: false,
            ..style.clone()
        };
        return join_as_body(doc, page, &before, gone, kept, text, &laid).map(Some);
    }

    // The rows are written over those that go and what lies under them moves once, by the rows really
    // gained or lost. Moved down by all the rows the text grew by and up again by those that went,
    // the last thing on a full page went under the page number, stayed there as a footer does, and
    // was then taken for text that overflows the page.
    let sources = joined_sources(first, last, &lines, text, style);
    let over = BlockStyle { sources, joined_runs: last.lines.clone(), push_below: false, ..style.clone() };
    if let Some((written, edit)) = join_in_place(doc, page, &before, gone, kept, text, &over)? {
        *doc = written;
        return Ok(Some(edit));
    }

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
    let shape = Shape {
        rect: moved.rect,
        row: ((moved.rect[3] - moved.rect[1]) / moved.rows.len().max(1) as f64).max(1.0),
        baseline: None,
        text: Some(moved.rect),
    };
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

/// How the text of paragraph `kept` with `last` joined onto it is set where `last` is the body text
/// of the two (it has rows under each other, and `kept` is a lone row or a heading): in the column,
/// at the row step and with the alignment of `last`, from where `kept` starts. `None` where the
/// joined text is laid out as `kept` was.
///
/// Laid out as the heading, the body took the heading's narrow centred box, or its wide row step,
/// and pushed what lay below it off the page.
fn body_layout(
    doc: &Document,
    page: usize,
    blocks: &[TextBlock],
    kept: usize,
    last: &TextBlock,
    text: &str,
    lines: &[TextLine],
) -> Result<Option<(Unflow, JoinedBody)>, EditError> {
    let Some(first) = blocks.get(kept) else { return Ok(None) };
    let p = page_dict(doc, page)?;
    let crop = p.crop(doc);
    let centred = |b: &TextBlock| is_centred(b, lines, (crop[0] + crop[2]) / 2.0, b.size);
    let heading = first.size > last.size + 0.5 || (centred(first) && !centred(last));
    // Turned and right-to-left text is not laid out in rows of a column's width.
    let visual = |b: &TextBlock| b.lines.iter().filter_map(|i| lines.get(*i)).any(|l| l.visual_order || !l.upright());
    let Some(main) = last.lines.first().and_then(|i| lines.get(*i)) else { return Ok(None) };
    let edge = justified_edge(last, lines);
    // Two rows, the second short, don't tell whether a paragraph is justified: the one joined on, in
    // the same column, does.
    let as_last = first.rows.len() > 1
        && justified_edge(first, lines).is_none()
        && edge.is_some_and(|edge| (edge - first.rect[2]).abs() < first.size * 0.2)
        && (first.rect[0] - last.rect[0]).abs() < first.size * 0.2
        && (first.size - last.size).abs() < 0.1;
    let told = heading || as_last || (first.rows.len() == 1 && last.rows.len() > 1);
    if visual(first) || visual(last) || text.chars().any(crate::bidi::is_hebrew) || !told {
        return Ok(None);
    }
    let box_of = |row: &Vec<usize>| super::regions::row_rect(row, lines);
    let starts: Vec<f64> = last.rows.iter().filter_map(box_of).map(|r| r[0]).collect();
    let Some(opening) = starts.first().copied() else { return Ok(None) };
    let left = starts.iter().skip(1).copied().reduce(f64::min).unwrap_or(opening);
    // Its rows end ragged, each short of the column they were set in: that reaches to the page's
    // margin where the paragraph fills the space between the margins, or for a lone row.
    let column = super::column(doc, &p, last.rect, last.rows.len()).map_or(last.rect[2], |[_, right]| right.max(last.rect[2]));
    let right = match edge {
        Some(edge) => edge,
        None if last.rows.len() == 1 => {
            let beside = super::rewrite::neighbour_edges(blocks, blocks.iter().position(|b| b == last).unwrap_or(kept));
            beside.map_or_else(|| column.max(crop[2] - super::side_margins(doc, &p)[1]), |[_, right]| right)
        }
        None => column,
    };
    let width = right - left;
    let body_centred = centred(last);
    // A heading stands where it stood, unless it was centred over the text or set at its right.
    let start = if centred(first) || first.rect[0] > left + width * 0.5 {
        if body_centred { left } else { opening }
    } else {
        first.rows.first().and_then(box_of).map_or(first.rect[0], |r| r[0])
    };
    let head: f64 = first.rows.iter().filter_map(box_of).map(|r| r[2] - r[0]).sum();
    let head_rows = (head / (right - start.min(left)).max(1.0)).ceil().clamp(1.0, 64.0) as usize;
    let head_main = first.lines.first().and_then(|i| lines.get(*i)).unwrap_or(main);
    let word_spacing = last.rows.last().and_then(|row| row.first()).and_then(|i| lines.get(*i)).map_or(0.0, |l| l.origin.state.word_spacing);
    let leading = source_leading(last, lines, main);
    let unflow = Unflow { first: start, left: if body_centred { left.min(opening) } else { left }, right, leading };
    let body = JoinedBody {
        justified: edge.is_some(),
        centred: body_centred,
        word_gap: drawn_word_gap(last, lines),
        word_spacing,
        head_rows,
        head_step: source_leading(first, lines, head_main),
        // As far as the larger letters over it reach down and its own reach up.
        first_step: leading.max(first.size * 0.25 + last.size * 0.95),
    };
    Ok(Some((unflow, body)))
}

/// [`rewrite_joined`] with the text laid out as the paragraph joined on was ([`body_layout`]):
/// written from the row `kept` stands on, and what lies under the paragraphs `gone` moved once, by
/// the rows really gained or lost. Refused, with nothing changed, where the text would run over
/// something beside it or anything would leave the page.
fn join_as_body(
    doc: &mut Document,
    page: usize,
    before: &[TextBlock],
    gone: &[usize],
    kept: usize,
    text: &str,
    style: &BlockStyle,
) -> Result<LineEdit, EditError> {
    let refused = |why: &str| EditError::Invalid(format!("this paragraph can't be joined to the one above it: {why}"));
    let (Some(first), Some(low)) = (before.get(kept), gone.iter().copied().min_by(|a, b| before[*a].rect[1].total_cmp(&before[*b].rect[1]))) else {
        return Err(refused("it is no longer there"));
    };
    let last = &before[low];
    let (Some(old_end), Some(row)) = (lowest_row(doc, page, last)?, Some((last.rect[3] - last.rect[1]) / last.rows.len().max(1) as f64)) else {
        return Err(refused("it is no longer there"));
    };
    let shape = Shape { rect: last.rect, row: row.max(1.0), baseline: Some(old_end), text: Some(last.rect) };
    let written = |doc: &Document, blocks: &[TextBlock]| {
        write_over(doc, page, before, blocks, gone, kept, text, style)?.ok_or_else(|| refused("its text could not be found again"))
    };
    let (mut work, mut edit, mut joined) = written(doc, before)?;
    let Some(new_end) = lowest_row_of(&work, page, first, &joined)? else { return Err(refused("its text could not be found again")) };
    let lift = new_end - old_end;
    if lift > 0.01 {
        let now = text_blocks(&work, page)?;
        move_below(&mut work, page, &now, None, &shape, Move::Up(lift))?;
    } else if lift < -0.01 {
        // Room is made before the rows are written there.
        let mut moved = doc.clone();
        move_below(&mut moved, page, before, Some(low), &shape, Move::Down(-lift))?;
        let now = text_blocks(&moved, page)?;
        (work, edit, joined) = written(&moved, &now)?;
    }

    let after = text_blocks(&work, page)?;
    let was = |b: &TextBlock| before.iter().filter(|o| o.text == b.text).min_by(|x, y| gap(x.rect, b.rect).total_cmp(&gap(y.rect, b.rect)));
    let crop = page_dict(doc, page)?.crop(doc);
    let fixed = furniture_where(doc, page, before, true);
    let floor = fixed.iter().map(|i| before[*i].rect).filter(|r| r[3] < (crop[1] + crop[3]) / 2.0).map(|r| r[3]).fold(crop[1], f64::max);
    let pushed = |now: [f64; 4], old: [f64; 4]| now[1] < old[1] - 0.5 && now[1] < floor && old[1] >= floor;
    if after.iter().any(|b| was(b).is_some_and(|o| pushed(b.rect, o.rect))) || (joined.rect[1] < floor && last.rect[1] >= floor) {
        return Err(refused("some text would no longer fit on the page"));
    }
    // What the text's rows lie on now and did not before: the words of a paragraph beside it, or a
    // picture.
    let rows = |b: &TextBlock, lines: &[TextLine]| b.rows.iter().filter_map(|r| super::regions::row_rect(r, lines)).collect::<Vec<_>>();
    let (old_lines, new_lines) = (text_lines(doc, page)?, text_lines(&work, page)?);
    let old_rows: Vec<[f64; 4]> = std::iter::once(kept).chain(gone.iter().copied()).flat_map(|i| rows(&before[i], &old_lines)).collect();
    let new_rows: Vec<[f64; 4]> =
        after.iter().filter(|b| b.text == joined.text && gap(b.rect, joined.rect) < 1.0).flat_map(|b| rows(b, &new_lines)).collect();
    let covers = |rows: &[[f64; 4]], r: [f64; 4]| {
        // Rows close together overlap a little by the reach of their letters.
        rows.iter().any(|a| {
            let (w, h) = (a[2].min(r[2]) - a[0].max(r[0]), a[3].min(r[3]) - a[1].max(r[1]));
            w > 1.0 && h > (a[3] - a[1]).min(r[3] - r[1]) * 0.35
        })
    };
    // A sign drawn beside the text (a paper clip on its card) is no words.
    let words = |b: &&TextBlock| b.text != joined.text && b.text.chars().any(char::is_alphanumeric);
    let others = after.iter().filter(words).any(|b| {
        let old = was(b).map(|o| o.rect).unwrap_or(b.rect);
        rows(b, &new_lines).into_iter().any(|r| covers(&new_rows, r)) && !covers(&old_rows, old)
    });
    let pictures =
        |doc: &Document| -> Vec<[f64; 4]> { crate::page_images(doc, page).unwrap_or_default().into_iter().filter_map(|i| i.visible_rect).collect() };
    let old_pictures: Vec<[f64; 4]> = pictures(doc).into_iter().filter(|r| covers(&old_rows, *r)).collect();
    let on_picture = pictures(&work).into_iter().filter(|r| covers(&new_rows, *r)).count() > old_pictures.len();
    if others || on_picture {
        return Err(refused(if on_picture { "the text would run over a picture" } else { "the text would run over other text" }));
    }
    *doc = work;
    Ok(edit)
}

/// The page with `text` written into paragraph `kept` where it stands, over the rows of the
/// paragraphs `gone`, and those taken off it; the edit, and the paragraph as it is read then.
/// `before`: the page's paragraphs as `kept` and `gone` number them; `blocks`: as `doc` has them now,
/// what lies under them moved. `None` where one of them is not found again.
#[allow(clippy::too_many_arguments)]
fn write_over(
    doc: &Document,
    page: usize,
    before: &[TextBlock],
    blocks: &[TextBlock],
    gone: &[usize],
    kept: usize,
    text: &str,
    style: &BlockStyle,
) -> Result<Option<(Document, LineEdit, TextBlock)>, EditError> {
    let first = &before[kept];
    let Some(at) = BlockKey::of(first).find(blocks, kept) else { return Ok(None) };
    let mut work = doc.clone();
    let edit = rewrite_block(&mut work, page, at, Some(text), style)?;
    let now = text_blocks(&work, page)?;
    let mut found = Vec::new();
    for i in gone {
        // Read among the rows written over it, a paragraph has another number.
        let near = |b: &TextBlock| (b.rect[1] - before[*i].rect[1]).abs() + (b.rect[0] - before[*i].rect[0]).abs();
        let same = now.iter().enumerate().filter(|(n, b)| b.text == before[*i].text && !found.contains(n));
        let Some((n, _)) = same.min_by(|a, b| near(a.1).total_cmp(&near(b.1))) else { return Ok(None) };
        found.push(n);
    }
    let top = [first.rect[0], first.rect[3] - first.size, first.rect[2], first.rect[3]];
    let letters = |s: &str| s.chars().filter(|c| !c.is_whitespace() && !matches!(c, '-' | '\u{ad}' | '\u{2010}')).collect::<String>();
    let stays = now.iter().enumerate().find(|(n, b)| !found.contains(n) && letters(&b.reflow_text) == letters(text) && overlap(b.rect, top));
    let Some((stays, joined)) = stays.map(|(n, b)| (n, b.clone())) else { return Ok(None) };
    super::rewrite::delete_blocks_beside(&mut work, page, &found, stays)?;
    Ok(Some((work, edit, joined)))
}

/// `text` written into paragraph `kept` as that is set, in the place of it and of the paragraphs
/// `gone` under it, what lies under them moved once by the rows the text is longer or shorter than
/// they were. `None`, for another way to join them, where they are not found again.
fn join_in_place(
    doc: &Document,
    page: usize,
    before: &[TextBlock],
    gone: &[usize],
    kept: usize,
    text: &str,
    style: &BlockStyle,
) -> Result<Option<(Document, LineEdit)>, EditError> {
    let Some(low) = gone.iter().copied().min_by(|a, b| before[*a].rect[1].total_cmp(&before[*b].rect[1])) else { return Ok(None) };
    let (first, last) = (&before[kept], &before[low]);
    // Read at its place; elsewhere what a rewrite leaves undone is found out by the other way.
    let Some((mut work, edit, joined)) = write_over(doc, page, before, before, gone, kept, text, style).unwrap_or(None) else { return Ok(None) };
    let (Some(old_end), Some(new_end)) = (lowest_row(doc, page, last)?, lowest_row_of(&work, page, first, &joined)?) else { return Ok(None) };
    let row = (last.rect[3] - last.rect[1]) / last.rows.len().max(1) as f64;
    let shape = Shape { rect: last.rect, row: row.max(1.0), baseline: Some(old_end), text: Some(last.rect) };
    let lift = new_end - old_end;
    if lift > 0.01 {
        let now = text_blocks(&work, page)?;
        move_below(&mut work, page, &now, None, &shape, Move::Up(lift))?;
    } else if lift < -0.01 {
        // Room is made before the rows are written there.
        let mut moved = doc.clone();
        move_below(&mut moved, page, before, Some(low), &shape, Move::Down(-lift))?;
        let now = text_blocks(&moved, page)?;
        let Some((written, edit, _)) = write_over(&moved, page, before, &now, gone, kept, text, style).unwrap_or(None) else { return Ok(None) };
        return Ok(Some((written, edit)));
    }
    Ok(Some((work, edit)))
}

fn overlap(a: [f64; 4], b: [f64; 4]) -> bool {
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}

/// How far apart the corners of two boxes are.
fn gap(a: [f64; 4], b: [f64; 4]) -> f64 {
    (a[0] - b[0]).abs() + (a[1] - b[1]).abs()
}

/// [`lowest_row`] of `joined`, read again from the page after what it was joined from went.
fn lowest_row_of(doc: &Document, page: usize, first: &TextBlock, joined: &TextBlock) -> Result<Option<f64>, EditError> {
    let now = text_blocks(doc, page)?;
    let near = now.iter().filter(|b| b.text == joined.text).min_by(|a, b| gap(a.rect, first.rect).total_cmp(&gap(b.rect, first.rect)));
    near.map_or(Ok(None), |b| lowest_row(doc, page, b))
}
