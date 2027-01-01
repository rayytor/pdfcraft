use super::reading::{self, Joint, Part};
use super::{BlockStyle, HashMap, Matrix, TextBlock, TextLine, paragraph_separator, same_base_font, same_font, strip_subset_tag, union};

/// Whether both are marked as one paragraph, by the file or by a rewrite: then neither a panel
/// behind part of it nor another font tells them apart (a paragraph typed on past its panel, a row
/// of letters only a stand-in font has).
fn one_marked(a: &TextLine, b: &TextLine) -> bool {
    a.scope.is_some() && a.scope == b.scope
}

fn same_plane(a: &TextLine, b: &TextLine) -> bool {
    on_one_panel(a, b) && same_layer(a, b)
}

/// Whether `a` and `b` stand on the same filled panels, or are marked as one paragraph.
fn on_one_panel(a: &TextLine, b: &TextLine) -> bool {
    one_marked(a, b) || a.containers == b.containers
}

/// [`same_plane`] whatever panels the two stand on.
pub(super) fn same_layer(a: &TextLine, b: &TextLine) -> bool {
    a.scope == b.scope && a.paint.joins(a.rect, &b.paint, b.rect) && same_turn(a, b)
}

/// Whether the file itself sets `b` as the next line of `a`'s text: in the same text object, down
/// by the leading it states (`TL`). A paragraph that runs out of the bottom of its card is one.
fn next_line_of(a: &TextLine, b: &TextLine) -> bool {
    let step = a.frame_origin().1 - b.frame_origin().1;
    a.origin.bt_op == b.origin.bt_op && a.origin.state.leading > 0.0 && (step - a.wrap_leading()).abs() < a.size * 0.05
}

/// How high a row stands: the baseline of its widest run. Its first can be a fraction's lower half.
fn line_at(row: &[usize], lines: &[TextLine]) -> Option<f64> {
    let width = |l: &TextLine| l.frame_rect()[2] - l.frame_rect()[0];
    row.iter().filter_map(|i| lines.get(*i)).max_by(|a, b| width(a).total_cmp(&width(b))).map(|l| l.frame_origin().1)
}

/// Whether `row` can be the wrap of `above`: its first word had no room left there, by the column
/// the page's other rows from the same left edge show. With no such row nothing says so.
fn wrap_of(above: &[usize], row: &[usize], lines: &[TextLine]) -> bool {
    let (Some(pr), Some(frame)) = (frame_row_rect(above, lines), frame_row_rect(row, lines)) else { return false };
    let size = above.iter().filter_map(|i| lines.get(*i)).map(|l| l.size).fold(1.0, f64::max);
    let from_same_edge = |left: f64| (left - pr[0]).abs() < size || (left - frame[0]).abs() < size;
    let column = lines
        .iter()
        .enumerate()
        .filter(|(i, _)| !above.contains(i) && !row.contains(i))
        .map(|(_, l)| l.frame_rect())
        .filter(|r| from_same_edge(r[0]))
        .map(|r| r[2])
        .fold(f64::NEG_INFINITY, f64::max);
    let word = first_word_width(row.iter().filter_map(|i| lines.get(*i)), size).unwrap_or(frame[2] - frame[0]);
    column.is_finite() && pr[2] + size * 0.25 + word > column
}

/// Whether `a` and `b` run the same way on the page, whatever paragraph or layer they are in.
fn same_turn(a: &TextLine, b: &TextLine) -> bool {
    let at = Matrix(a.origin.tm).then(&Matrix(a.origin.ctm));
    let bt = Matrix(b.origin.tm).then(&Matrix(b.origin.ctm));
    [0, 2].iter().all(|axis| {
        let ax = at.0.get(*axis).copied().unwrap_or(0.0);
        let ay = at.0.get(axis + 1).copied().unwrap_or(0.0);
        let bx = bt.0.get(*axis).copied().unwrap_or(0.0);
        let by = bt.0.get(axis + 1).copied().unwrap_or(0.0);
        let al = ax.hypot(ay);
        let bl = bx.hypot(by);
        al > 0.0 && bl > 0.0 && (ax / al - bx / bl).abs() < 0.001 && (ay / al - by / bl).abs() < 0.001
    })
}

pub(crate) fn row_rect(row: &[usize], lines: &[TextLine]) -> Option<[f64; 4]> {
    row.iter().filter_map(|i| lines.get(*i)).map(|l| l.rect).reduce(union)
}

/// Where a row's letters start: its leftmost line's [`TextLine::visible_left`], past the spaces
/// an indent was drawn with.
pub(crate) fn row_visible_left(row: &[usize], lines: &[TextLine]) -> Option<f64> {
    row.iter().filter_map(|i| lines.get(*i)).map(TextLine::visible_left).reduce(f64::min)
}

/// [`row_rect`] in its text's own frame ([`TextLine::frame_rect`]), so rows of turned text
/// compare along and across their baselines.
fn frame_row_rect(row: &[usize], lines: &[TextLine]) -> Option<[f64; 4]> {
    row.iter().filter_map(|i| lines.get(*i)).map(TextLine::frame_rect).reduce(union)
}

/// The left edge the rest of the page's text sits on, ignoring the rows of `block`. A single row
/// that does not share it is not merely an indented or full-width left-aligned line, so its own
/// centre is the only remaining explanation for where it sits.
fn neighbour_left(lines: &[TextLine], block: &TextBlock) -> Option<f64> {
    let mut edges: HashMap<i64, usize> = HashMap::new();
    for (i, line) in lines.iter().enumerate() {
        if block.lines.contains(&i) {
            continue;
        }
        // Quarter-point buckets: equal edges found through different runs still agree.
        *edges.entry((line.rect[0] * 4.0).round() as i64).or_insert(0) += 1;
    }
    // Of edges as common as each other, the leftmost: the map's order differs from run to run,
    // and with it whether a title read as centred (the "IRREGULAR VERBS LIST" of a lesson book).
    let (best, _) = edges.into_iter().max_by_key(|(edge, count)| (*count, std::cmp::Reverse(*edge)))?;
    Some(best as f64 / 4.0)
}

/// Where an alignment picked for a one-row paragraph is measured, as `[left, right]`: the column of
/// text it sits in (an overlapping paragraph's left edge, to the furthest right its rows reach)
/// when that column holds it, otherwise its own box. Of the columns that hold it, the narrowest is
/// its own, the nearest on a tie: a heading across the whole page, even one closer than the body,
/// is wider than the column the title sits in, and gives it no frame while a narrower one does. A lone row's own box is no frame
/// to align in: left-aligning a title centred on the page left it where it was, and since a single
/// row grows to the page's margin, centring it again moved it right each time. `None` when no
/// alignment is asked for, when the paragraph is several rows, turned, or given a width or a move of
/// its own, or when its `draft` text changes and no column holds it. A paragraph that reads as
/// centred on the page (`page_centre`) is no column.
pub(crate) fn alignment_frame(
    lines: &[TextLine],
    blocks: &[TextBlock],
    block: &TextBlock,
    style: &BlockStyle,
    draft: &str,
    page_centre: f64,
) -> Option<[f64; 2]> {
    // Every row of the draft is aligned, by its own alignment or the paragraph's: moving the
    // paragraph to its column's edge would move a row that has none. Entries past the draft's
    // rows name no row.
    let asked = (0..crate::paragraph_align::count(draft)).all(|row| style.aligns.get(row).copied().flatten().or(style.align).is_some());
    if !asked || style.width.is_some() || style.offset.is_some() || block.rows.len() != 1 || block.rotation.abs() > 0.01 {
        return None;
    }
    let own = [block.rect[0], block.rect[2]];
    let tolerance = block.size.max(1.0) * 0.5;
    let gap = |other: &TextBlock| (other.rect[1] - block.rect[3]).max(block.rect[1] - other.rect[3]).max(0.0);
    // The column an overlapping paragraph makes, when it holds the row.
    let column = |other: &TextBlock| -> Option<[f64; 2]> {
        let left = other.rect[0];
        // Whole rows, not their runs: a row of several styles reaches its last run's right edge.
        let right = other
            .rows
            .iter()
            .filter_map(|row| row_rect(row, lines))
            .filter(|row| (row[0] - left).abs() < tolerance)
            .map(|row| row[2])
            .fold(f64::NEG_INFINITY, f64::max);
        (right.is_finite() && right - left > own[1] - own[0] && own[0] >= left - tolerance && own[1] <= right + tolerance).then_some([left, right])
    };
    let columns: Vec<([f64; 2], f64)> = blocks
        .iter()
        .filter(|other| other.lines.iter().all(|i| !block.lines.contains(i)) && other.rect[2] > own[0] && other.rect[0] < own[1])
        // A centred title is no column: its box is only as wide as its words.
        .filter(|other| other.rows.len() > 1 && !is_centred(other, lines, page_centre, other.size))
        .filter_map(|other| column(other).map(|frame| (frame, gap(other))))
        .collect();
    let narrowest = columns
        .iter()
        .min_by(|(a, near_a), (b, near_b)| (a[1] - a[0]).total_cmp(&(b[1] - b[0])).then(near_a.total_cmp(near_b)))
        .map(|(frame, _)| *frame);
    // The right edge of a ragged paragraph is only where its longest row happens to end: the
    // paragraphs that start at the same left edge and reach a little farther (a justified one
    // beside it) say where the text column ends. Not a column twice as wide (a heading across two).
    let frame = narrowest.map(|[left, right]| {
        let reach = columns
            .iter()
            .map(|(f, _)| f)
            .filter(|f| (f[0] - left).abs() < tolerance && f[1] > right && f[1] - right <= (right - left) * 0.1)
            .map(|f| f[1])
            .fold(right, f64::max);
        [left, reach]
    });
    // The row's own box, with no column to align in, is no width for new text to wrap at: edited,
    // the row keeps the width it would have had without the alignment.
    match frame {
        Some(frame) => Some(frame),
        None if draft != block.editor_text => None,
        None => Some(own),
    }
}

/// Whether a block reads as centred, and so must keep its centre when it grows or wraps.
///
/// Several rows whose centres agree, with a row standing in from both edges about equally, are
/// centred, unless the paragraph is justified. A one row
/// block cannot say that: all of its left edges are the same, so the ragged test never fires and a
/// centred title would be taken for left-aligned and grow to the right (#2581). Fall back to the
/// page instead — a lone row sitting on the page's own centre, and not on the edge the rest of the
/// text uses nor on one any other row starts at, is a centred title. A full-width left-aligned line
/// still lines up with such an edge, so it is not mistaken for one.
///
/// A paragraph that carries its settings is what they say.
pub(crate) fn is_centred(block: &TextBlock, lines: &[TextLine], page_centre: f64, size: f64) -> bool {
    if let Some(known) = block.settings {
        return known.align == crate::added::Align::Center;
    }
    let centre = (block.rect[0] + block.rect[2]) / 2.0;
    let lefts: Vec<_> = block.rows.iter().filter_map(|r| row_rect(r, lines).map(|r| r[0])).collect();
    // Another row of the page starting where this one does is an edge text is set on (the labels
    // of a list's other items, where the commonest edge is the items' text): a row from that edge
    // to the right one is a full-width item with its middle near the page's, no centred title.
    let shared = |left: f64| lines.iter().enumerate().any(|(i, l)| !block.lines.contains(&i) && (l.rect[0] - left).abs() < 0.5);
    let edge = neighbour_left(lines, block);
    let own_edge = |left: f64| !shared(left) && edge.is_none_or(|edge| (left - edge).abs() > size * 0.5);
    if block.rows.len() > 1 {
        // Both edges ragged about one axis: some row stands in from the left and from the right
        // edge by about as much. An indented first row that reaches the right edge, and a short
        // last row starting at the left one, are each ragged on one side only: a justified or
        // left-aligned paragraph whose rows happen to centre near its middle is not centred.
        let rects: Vec<[f64; 4]> = block.rows.iter().filter_map(|row| row_rect(row, lines)).collect();
        let left = rects.iter().map(|r| r[0]).fold(f64::INFINITY, f64::min);
        let right = rects.iter().map(|r| r[2]).fold(f64::NEG_INFINITY, f64::max);
        let inset = |r: &[f64; 4]| (r[0] - left > size * 0.5 && right - r[2] > size * 0.5).then_some(((r[0] - left) - (right - r[2])).abs());
        // Rows after the first that all start at one x are a left-aligned paragraph's, its first
        // row opening with a label or an outdent (a list item "a ⇥ Think of …").
        let rest: Vec<f64> = rects.iter().skip(1).map(|r| r[0]).collect();
        let one_left = rest.len() >= 2 && rest.iter().all(|l| (l - rest[0]).abs() < 0.5);
        // Rows of about one width stand in from the edges by less than that: like a lone row,
        // they are a title when each sits on the page's centre, on an edge of its own, and a row
        // stands in from both edges about equally. A centred title a rewrite wrapped in its own
        // box ("Opinion of the / Supreme Court") was taken for left-aligned, and the next edit set
        // its first row at the left of that box.
        let slight = |r: &[f64; 4]| (r[0] - left > 0.5 && right - r[2] > 0.5).then_some(((r[0] - left) - (right - r[2])).abs());
        let on_page_centre = rects.iter().all(|r| ((r[0] + r[2]) / 2.0 - page_centre).abs() < size && own_edge(r[0]))
            && rects.iter().filter_map(slight).any(|asymmetry| asymmetry < size * 0.5);
        return rects.len() == block.rows.len()
            && !one_left
            && (rects.iter().filter_map(inset).any(|asymmetry| asymmetry < size) || on_page_centre)
            && rects.iter().all(|r| ((r[0] + r[2]) / 2.0 - centre).abs() < size)
            && justified_edge(block, lines).is_none();
    }
    lefts.first().is_some_and(|left| (centre - page_centre).abs() < size && own_edge(*left))
}

/// How much (in em) even the narrowest word gap of the one wrapped row of a paragraph must be wider
/// than the gaps of its last row, to say the row was stretched with no word spacing set: a
/// left-aligned paragraph's rows differ by a few hundredths of an em at most, and a row with a tab
/// in it has the tab's wide gap among the natural ones.
const LONE_ROW_SPREAD: f64 = 0.1;

/// Where the rows of a justified paragraph end (user space, upright text): `None` when the
/// paragraph is not justified. It is when every row a wrap ends (not the last, nor one before a
/// kept line break) reaches one right edge, and its word gaps show the stretch: they differ from
/// row to row, or a row is set with word spacing (`Tw`). Ragged rows ending together by chance
/// have the gaps of the font's own space. The edge is the median of those rows' ends. A paragraph
/// that carries its settings has the edge they say.
pub(crate) fn justified_edge(block: &TextBlock, lines: &[TextLine]) -> Option<f64> {
    if let Some(known) = block.settings {
        return (known.align == crate::added::Align::Justify).then_some(known.right);
    }
    if block.rows.len() < 2 || block.invisible || block.rotation.abs() > 0.01 {
        return None;
    }
    let size = block.size.max(1.0);
    // Each row's words (boxes that touch joined, see `first_word_width`) and right end.
    let words = |row: &[usize]| -> Vec<[f64; 2]> {
        let mut boxes: Vec<[f64; 2]> = row.iter().filter_map(|i| lines.get(*i)).flat_map(|l| l.ink.iter().map(|b| [b[0], b[2]])).collect();
        boxes.sort_by(|a, b| a[0].total_cmp(&b[0]));
        let mut out: Vec<[f64; 2]> = Vec::new();
        for b in boxes {
            match out.last_mut() {
                Some(last) if b[0] - last[1] <= size * 0.1 => last[1] = last[1].max(b[1]),
                _ => out.push(b),
            }
        }
        out
    };
    // A row's typical word gap: the median, so a tab after a list number (a gap several words
    // wide) doesn't make a ragged row look stretched.
    let mean_gap = |w: &[[f64; 2]]| {
        let mut gaps: Vec<f64> = w.windows(2).map(|p| p[1][0] - p[0][1]).collect();
        gaps.sort_by(f64::total_cmp);
        gaps.get(gaps.len() / 2).copied()
    };
    let mut ends = Vec::new();
    let mut gaps = Vec::new();
    let mut spaced = false;
    // The narrowest word gap of the wrapped rows.
    let mut least_wrapped_gap: Option<f64> = None;
    for (index, row) in block.rows.iter().enumerate() {
        let w = words(row);
        let wrapped = index + 1 < block.rows.len() && break_gap(block, lines, index + 1, None, true).is_some();
        if let Some(gap) = mean_gap(&w) {
            gaps.push(gap);
        }
        if !wrapped {
            continue;
        }
        // A row of one word has nothing to stretch: it says nothing about the edge.
        if w.len() < 2 {
            continue;
        }
        ends.push(w.last().map_or(f64::NAN, |b| b[1]));
        let least = w.windows(2).map(|p| p[1][0] - p[0][1]).fold(f64::INFINITY, f64::min);
        least_wrapped_gap = Some(least_wrapped_gap.map_or(least, |l| l.min(least)));
        spaced |= row.iter().filter_map(|i| lines.get(*i)).any(|l| {
            let state = &l.origin.state;
            state.word_spacing * state.scale * across(l) > size * 0.02
        });
    }
    if ends.is_empty() || ends.iter().any(|e| !e.is_finite()) {
        return None;
    }
    ends.sort_by(f64::total_cmp);
    let edge = *ends.get(ends.len() / 2)?;
    let tolerance = size * 0.12;
    let reaching = ends.iter().filter(|e| (**e - edge).abs() <= tolerance).count();
    // A row or two may hang punctuation out or stop short; most reach the edge.
    if reaching * 4 < ends.len() * 3 {
        return None;
    }
    let spread = gaps.iter().copied().fold(f64::NEG_INFINITY, f64::max) - gaps.iter().copied().fold(f64::INFINITY, f64::min);
    let stretched = spaced || (gaps.len() >= 2 && spread > size * 0.03);
    // One wrapped row alone could end anywhere; only its spacing says it was stretched: word
    // spacing, or gaps much wider (or narrower) than those of the paragraph's last row.
    let wide = match (ends.len(), least_wrapped_gap, gaps.last()) {
        (1, Some(least), Some(last)) if gaps.len() >= 2 => least - last > size * LONE_ROW_SPREAD,
        _ => false,
    };
    (stretched && (ends.len() >= 2 || spaced || wide)).then_some(edge)
}

/// The paragraphs `lines` make, on a page that also draws pictures and shapes: `drawn` gives their boxes in
/// user space. It is asked for at most once, and only when a row ends early enough that the next
/// row's first word would have fitted after it: something beside the row may be why it ended
/// (see [`row_limits`]).
pub(crate) fn group_blocks_around(lines: &[TextLine], drawn: &dyn Fn() -> Vec<[f64; 4]>) -> Vec<TextBlock> {
    let mut blocks = group_in_reading_order(lines);
    let boxes = std::cell::OnceCell::new();
    for block in &mut blocks {
        if block.rows.len() > 1 && block.rotation.abs() < 0.01 && block.reflow_text.contains('\n') {
            let limits = row_limits(block, lines, boxes.get_or_init(drawn));
            if limits.iter().any(Option::is_some) {
                (block.reflow_text, block.reflow_origin) = reflow_text(block, lines, &limits);
            }
        }
    }
    for block in &mut blocks {
        end_with_blank_rows(block, lines);
    }
    blocks
}

/// The paragraphs of a page as a reader comes to them, whatever order it draws its text in
/// ([`reading`]). A page drawn in reading order is grouped as its runs come.
fn group_in_reading_order(lines: &[TextLine]) -> Vec<TextBlock> {
    let drawn: Vec<usize> = (0..lines.len()).collect();
    let mut rows = rows_of(lines, &drawn, &[], true);
    if let Some((order, follows)) = reading::seated(&rows, lines) {
        rows = rows_of(lines, &order, &follows, true);
    }
    let blocks = blocks_of(lines, &rows, &|_| Joint::Ask, true);
    let Some(ordered) = reading::ordered(&blocks, lines) else { return blocks };
    let mut blocks: Vec<Option<TextBlock>> = blocks.into_iter().map(Some).collect();
    let mut out = Vec::with_capacity(blocks.len());
    for part in ordered {
        match part {
            Part::Whole(at) => out.extend(blocks.get_mut(at).and_then(Option::take)),
            Part::Rows(rows) => {
                let (rows, joints): (Vec<Vec<usize>>, Vec<Joint>) = rows.into_iter().unzip();
                out.extend(blocks_of(lines, &rows, &|row| joints.get(row).copied().unwrap_or(Joint::Ask), true));
            }
        }
    }
    out
}

/// The empty rows a rewrite wrote after the paragraph's last row (`/PCBlank`, [`TextLine::blank_after`])
/// are its last rows: its texts end with their line ends, so a caret can stand on each and text
/// typed there goes there. Only rows written for that count; a gap between two paragraphs of
/// an ordinary page is no empty row.
fn end_with_blank_rows(block: &mut TextBlock, lines: &[TextLine]) {
    let blank: usize = block.rows.last().into_iter().flatten().filter_map(|i| lines.get(*i)).map(|l| l.blank_after).sum();
    let blank = blank.min(MAX_BLANK_ROWS);
    let editor_end = block.editor_text.len();
    block.editor_text.push_str(&"\n".repeat(blank));
    block.reflow_text.push_str(&"\n".repeat(blank));
    block.reflow_origin.extend((editor_end..block.editor_text.len()).map(Some));
    block.blank_hang = blank > 0 && block.rows.last().into_iter().flatten().filter_map(|i| lines.get(*i)).any(|l| l.blank_hang);
    block.blank_gap =
        if blank > 0 { block.rows.last().into_iter().flatten().filter_map(|i| lines.get(*i)).map(|l| l.blank_gap).fold(0.0, f64::max) } else { 0.0 };
}

/// Most empty rows after a paragraph that a read gives it.
const MAX_BLANK_ROWS: usize = 1000;

/// How far a thing may stand above or below a row, in the row's size, and still be beside it:
/// layout programs keep text a little away from what it wraps around (InDesign's text wrap
/// offset), so a row is shortened by a picture whose edge is just above or below its letters.
const BESIDE_REACH: f64 = 0.5;

/// For each row of an upright `block`, the left edge of the nearest thing standing beside it on
/// the right, inside the paragraph's width: a picture or drawn shape (`drawn`), or text that is
/// not the paragraph's. A row of a paragraph that flows around a picture ends early there, and a
/// rewrite of that row has only the room up to it (Dokuman). `None` where nothing is.
pub(crate) fn row_limits(block: &TextBlock, lines: &[TextLine], drawn: &[[f64; 4]]) -> Vec<Option<f64>> {
    if block.rotation.abs() >= 0.01 {
        return vec![None; block.rows.len()];
    }
    let own: std::collections::HashSet<usize> = block.lines.iter().copied().collect();
    // Text is beside a row only where their heights overlap: a row of text just above or below is
    // the next row of something else, not what the paragraph wraps around.
    // A picture or shape only just above or below a row (a wrap's offset away) is beside it when
    // it stands in the paragraph's column: one reaching on past its right edge is a band or a
    // frame around something else.
    let text =
        lines.iter().enumerate().filter(|(i, l)| !own.contains(i) && l.origin.state.render_mode != 3 && l.upright()).map(|(_, l)| (l.rect, false));
    let things: Vec<([f64; 4], bool)> = drawn
        .iter()
        .map(|r| (*r, true))
        .chain(text)
        .filter(|(r, _)| r.iter().all(|v| v.is_finite()) && r[2] - r[0] > 0.0 && r[3] - r[1] > 0.0)
        .collect();
    block
        .rows
        .iter()
        .map(|row| {
            let r = row_rect(row, lines)?;
            let size = row.first().and_then(|i| lines.get(*i)).map_or(1.0, |l| l.size.max(1.0));
            // It starts after the row's end and at least an em inside the paragraph's right edge.
            let overlap = |o: &[f64; 4]| o[3].min(r[3]) - o[1].max(r[1]);
            let reach = size * BESIDE_REACH;
            things
                .iter()
                .filter(|(o, drawn)| {
                    // A mark smaller than a letter (a minus sign drawn as a stroke) is no picture
                    // the text wraps around.
                    let mark = *drawn && (o[2] - o[0]).max(o[3] - o[1]) < size;
                    let near = *drawn && o[2] <= block.rect[2] + size * 2.0 && o[1] < r[3] + reach && o[3] > r[1] - reach;
                    if mark {
                        return false;
                    }
                    o[0] >= r[2] - size * 0.25 && o[0] < block.rect[2] - size && (overlap(o) > (r[3] - r[1]) * 0.25 || near)
                })
                .map(|(o, _)| o[0])
                .reduce(f64::min)
        })
        .collect()
}

/// The right edge a row with something beside it (`limit`, from [`row_limits`]) may reach: half
/// an em before it, as the room a wrap around it left; never short of where the source row
/// ended (`end`), nor past the paragraph's own right edge (`right`).
pub(crate) fn beside_edge(limit: f64, end: f64, right: f64, size: f64) -> f64 {
    (limit - size * BESIDE_REACH).max(end).min(right)
}

/// Exporters currently represent a block with one style. Keep their style boundaries until
/// they support rich runs, while edit selection may encompass the complete visual region.
/// Dotted-leader entries stay on one row and use the title run's style.
pub(crate) fn group_reading_blocks(lines: &[TextLine]) -> Vec<TextBlock> {
    let mut blocks = Vec::new();
    let mut start = 0;
    let mut offset = 0;
    for row in lines.chunk_by(|a, b| same_plane(a, b) && (a.origin.baseline - b.origin.baseline).abs() < a.size.min(b.size) * 0.2) {
        let mut text = String::new();
        for (i, line) in row.iter().enumerate() {
            if !text.ends_with(char::is_whitespace)
                && !line.text.starts_with(char::is_whitespace)
                && i.checked_sub(1).and_then(|i| row.get(i)).is_some_and(|prev| line.rect[0] - prev.rect[2] > line.size * 0.12)
            {
                text.push(' ');
            }
            text.push_str(&line.text);
        }
        if leader_entry(&text)
            && let Some(first) = row.first()
        {
            // Tab leaders are a single reading row, even when the title, dots and page
            // number are separate text objects far apart. Do not merge neighbouring entries.
            blocks.extend(group_layout(lines.get(start..offset).unwrap_or_default(), false));
            let mut line = first.clone();
            line.text = text;
            line.rect = row.iter().map(|line| line.rect).reduce(union).unwrap_or(first.rect);
            blocks.extend(group_layout(std::slice::from_ref(&line), false));
            start = offset + row.len();
        }
        offset += row.len();
    }
    blocks.extend(group_layout(lines.get(start..).unwrap_or_default(), false));
    blocks
}

/// Dotted leaders end in a page number, with a title before the dots. A dot in an article
/// number, or an ellipsis in ordinary prose, is not enough to make a contents entry.
fn leader_entry(text: &str) -> bool {
    let text = text.trim_end();
    let prefix = text.trim_end_matches(|c: char| {
        c.is_ascii_digit() || matches!(c, 'i' | 'v' | 'x' | 'l' | 'c' | 'd' | 'm' | 'I' | 'V' | 'X' | 'L' | 'C' | 'D' | 'M')
    });
    if prefix.len() == text.len() {
        return false;
    }
    let title = prefix.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '.' | '…'));
    let dots = prefix
        .get(title.len()..)
        .unwrap_or_default()
        .chars()
        .map(|c| match c {
            '.' => 1,
            '…' => 3,
            _ => 0,
        })
        .sum::<usize>();
    dots >= 3 && title.chars().any(char::is_alphabetic)
}

/// Text-space units → user space along the baseline. It is the vertical scale ([`Origin::k`])
/// unless the text matrix stretches the glyphs, as an OCR layer fitting each word to the scan does.
pub(super) fn across(line: &TextLine) -> f64 {
    let m = Matrix(line.origin.tm).then(&Matrix(line.origin.ctm)).0;
    let h = m[0].hypot(m[1]);
    if h.is_finite() && h > 1e-9 { h } else { line.origin.k }
}

/// Invisible text (rendering mode 3), as in an OCR layer over a scanned image.
pub(super) fn invisible(line: &TextLine) -> bool {
    line.origin.state.render_mode == 3
}

fn same_style(a: &TextLine, b: &TextLine) -> bool {
    same_font(a, b.font.as_bytes(), &b.base_font, b.face.as_deref(), &b.letters)
        // With no `/BaseFont` (or only a subset tag) there is no name to compare: the resource or
        // fallback face `same_font` matched is the whole identity, so keep the lines together.
        && (same_base_font(&a.base_font, &b.base_font)
            || (strip_subset_tag(&a.base_font).is_empty() && strip_subset_tag(&b.base_font).is_empty()))
        && a.bold == b.bold
        && a.italic == b.italic
        && a.color == b.color
        && (a.rotation() - b.rotation()).abs() < 0.01
        && (a.size - b.size).abs() < 0.01
}

/// Does a row open with a list marker? A bullet or a dash, or an ordered marker — digits (or a
/// single letter) followed by `.` or `)` and then a space or the row's end, so prose such as
/// `1.5` or `Dr. Smith` is left alone.
fn opens_with_marker(text: &str) -> bool {
    let Some(first) = text.chars().next() else { return false };
    if matches!(first, '•' | '➡' | '◦' | '▪' | '‣' | '⁃' | '*' | '-' | '–' | '—') {
        return true;
    }
    if !first.is_ascii_digit() && !first.is_ascii_alphabetic() {
        return false;
    }
    let digits = text.chars().take_while(char::is_ascii_digit).count();
    let letters = text.chars().take_while(char::is_ascii_alphabetic).count();
    // Both runs are ASCII characters, so their length in characters is their length in bytes:
    // the slice below starts on a character boundary.
    let rest = if digits > 0 {
        &text[digits..]
    } else if letters == 1 {
        &text[1..]
    } else {
        return false;
    };
    let mut after = rest.chars();
    matches!(after.next(), Some('.' | ')')) && after.next().is_none_or(char::is_whitespace)
}

/// A row that opens with a list marker opens its own item: joining it to the row above is what
/// let an edit of one paragraph delete every item after it (#2564). The other error, splitting
/// an ordinary paragraph, costs one more paragraph to click and never any text — so err this way.
fn starts_list_item(row: &[usize], lines: &[TextLine]) -> bool {
    row.iter().filter_map(|i| lines.get(*i)).map(|l| l.text.trim_start()).find(|t| !t.is_empty()).is_some_and(opens_with_marker)
}

/// A hyphen alone: what ends a row whose last word a wrap split.
/// Whether `row` is only a list's number or letter (`1`, `12.`, `a)`) and `next`, the row after
/// it, stands level with it on its right: on the same baseline, starting past its end.
fn numbers_the_row_beside(row: &[usize], next: Option<&Vec<usize>>, lines: &[TextLine]) -> bool {
    let text: String = row.iter().filter_map(|i| lines.get(*i)).map(|l| l.text.as_str()).collect();
    let text = text.trim();
    let digits = text.chars().take_while(char::is_ascii_digit).count();
    let lead = if digits > 0 { digits } else { text.chars().take_while(char::is_ascii_alphabetic).count() };
    let number = (digits > 0 && digits <= 3 || digits == 0 && lead == 1)
        // ASCII digits or letter: `lead` counts bytes as well as characters.
        && matches!(&text[lead..], "" | "." | ")");
    if !number {
        return false;
    }
    let (Some(first), Some(frame)) = (row.first().and_then(|i| lines.get(*i)), frame_row_rect(row, lines)) else { return false };
    let Some(next) = next else { return false };
    let (Some(nfirst), Some(nframe)) = (next.first().and_then(|i| lines.get(*i)), frame_row_rect(next, lines)) else { return false };
    same_plane(first, nfirst) && (first.frame_origin().1 - nfirst.frame_origin().1).abs() < first.size.min(nfirst.size) * 0.2 && nframe[0] > frame[2]
}

fn is_hyphen(text: &str) -> bool {
    matches!(text.trim_end(), "-" | "\u{2010}" | "\u{2011}" | "\u{00AD}")
}

/// Whether `mark` is a mark drawn over the last letter of `base`: one glyph, distinctly smaller,
/// put by its own position above that letter and within its width, where no run that follows a
/// letter starts. InDesign draws the arrow of a vector that way over its symbol (Dokuman: a
/// physics book), each in a text object of its own.
///
/// Such a mark is part of the letter's row, and a rewrite keeps it over the letter
/// ([`over_marks`]). Read as a run of its own it cut the paragraph in three: it starts before
/// the letter ends, so it opened a row, and the text after it another.
fn rides_over(base: &TextLine, mark: &TextLine) -> bool {
    let mut glyphs = mark.text.chars();
    let one = glyphs.next().is_some_and(|c| !c.is_whitespace()) && glyphs.next().is_none();
    let (b, m) = (base.frame_rect(), mark.frame_rect());
    // Where the base's last letter starts and ends: spaces may follow it in its run (InDesign
    // sets a symbol and a space in a frame, and the mark after them). A line of several
    // characters tells where each starts only when upright.
    let count = base.text.chars().count();
    let Some(last) = base.text.chars().rev().position(|c| !c.is_whitespace()).map(|back| count - 1 - back) else { return false };
    let placed = base.upright() && base.char_x.len() == count;
    let (start, end) = match (count, base.char_x.get(last)) {
        (1, _) => (b[0], b[2]),
        (_, Some(start)) if placed => (*start, base.char_x.get(last + 1).copied().unwrap_or(b[2])),
        _ => return false,
    };
    let up = mark.frame_origin().1 - base.frame_origin().1;
    let slack = mark.size * 0.25;
    one && same_plane(base, mark)
        && mark.size < base.size * 0.9
        && up > base.size * 0.3
        && up < base.size * 1.2
        && m[0] >= start - slack
        && m[2] <= end + slack
        && (m[0] + m[2]) / 2.0 < end
}

/// The lines of `rows` that are marks drawn over a letter ([`rides_over`]): for each, the line
/// whose last letter it is over, and where it starts from that line's end, along the row (less
/// than nothing: it starts before the letter ends).
pub(crate) fn over_marks(rows: &[Vec<usize>], lines: &[TextLine]) -> HashMap<usize, (usize, f64)> {
    let mut out = HashMap::new();
    for row in rows {
        let mut base: Option<(usize, &TextLine)> = None;
        for &i in row {
            let Some(line) = lines.get(i) else { continue };
            match base {
                Some((b, letter)) if rides_over(letter, line) => {
                    out.insert(i, (b, line.frame_rect()[0] - letter.frame_rect()[2]));
                }
                _ => base = Some((i, line)),
            }
        }
    }
    out
}

/// Whether two runs are alike in what [`same_style`] leaves out: their lines and their outlines.
fn same_marks(a: &TextLine, b: &TextLine) -> bool {
    (a.underline, a.strikethrough, a.script, a.render_mode) == (b.underline, b.strikethrough, b.script, b.render_mode)
}

fn group_layout(lines: &[TextLine], mixed: bool) -> Vec<TextBlock> {
    let order: Vec<usize> = (0..lines.len()).collect();
    blocks_of(lines, &rows_of(lines, &order, &[], mixed), &|_| Joint::Ask, mixed)
}

/// The rows the runs of `lines` make, taken in `order`. Those of `follows` stand in the line of the
/// run before them in that order, though they were not drawn after it ([`reading::seated`]).
fn rows_of(lines: &[TextLine], order: &[usize], follows: &[usize], mixed: bool) -> Vec<Vec<usize>> {
    let mut rows: Vec<Vec<usize>> = Vec::new();
    // For each row, its last line that is no mark over a letter: what comes next follows that.
    let mut bases: Vec<usize> = Vec::new();
    for &i in order {
        let Some(line) = lines.get(i) else { continue };
        let before = bases.last().and_then(|i| lines.get(*i));
        if mixed
            && before.is_some_and(|base| rides_over(base, line))
            && let Some(row) = rows.last_mut()
        {
            row.push(i);
            continue;
        }
        // A mark over the row's last letter stands between that letter and this line.
        let marked = rows.last().and_then(|r| r.last()) != bases.last();
        let joins = before.is_some_and(|prev| {
            let gap = line.frame_rect()[0] - prev.frame_rect()[2];
            // OCR words (invisible text over a scan) join only across a word space: a wider gap
            // is a table cell or a tab stop, which a rewrite would close up.
            let scanned = !mixed || (invisible(prev) == invisible(line) && (!invisible(line) || gap < prev.size.max(line.size) * 0.6));
            // Once the page is numbered, a paragraph that has come to stand beside another is its own.
            let numbered_apart = mixed && prev.para.is_some() && line.para.is_some() && prev.para != line.para;
            scanned
                && !numbered_apart
                && (mixed || same_style(prev, line))
                && same_plane(prev, line)
                // A superscript or subscript run (a footnote marker, say) sits on the same visual
                // row as the text around it, raised or lowered by `Ts` from the body baseline
                // (#3252). That shift is typically up to half the body size, not the marker's own
                // smaller size — but the wider tolerance only applies between a run and a
                // distinctly smaller or larger one, with no horizontal overlap:
                // two equal-size runs can land within it too, at a baseline shift tight columns
                // or compressed text (`Tz`) can produce between genuinely separate rows, and the
                // original 20% tolerance is what keeps those apart. A hair of overlap is none: a
                // run's box ends with its letter spacing, and a subscript starts where the
                // letter itself ends (InDesign), or a rounding before it.
                && ((prev.frame_origin().1 - line.frame_origin().1).abs() < prev.size.min(line.size) * 0.2
                    || (gap >= -prev.size.min(line.size) * 0.1
                        && prev.size.min(line.size) < prev.size.max(line.size) * 0.9
                        && (prev.frame_origin().1 - line.frame_origin().1).abs() < prev.size.max(line.size) * 0.5))
                && gap >= -prev.size.min(line.size) * 0.2
                && gap < prev.size.max(line.size) * 1.5
                // Separate same-style text objects that merely touch or overlap, with no space
                // between them, are separate labels (for example a paragraph dragged against
                // another, #594). Style runs and words separated by a space or gap still join, and
                // so does a hyphen drawn in a text object of its own after the word a row wrap
                // splits (InDesign), which is no label. Nor is a word whose letters come from two
                // font objects of one face (two subsets, or a face added for letters a subset
                // lacks), each in a text object of its own as a rewrite writes them.
                // Nor is what follows a letter with a mark over it: the mark is of this row.
                // Nor is the rest of a word that is partly underlined, struck through or outlined.
                // Nor is anything inside one marked paragraph: a rewrite writes the two halves of a
                // word a wrap had split apart when their source rows were drawn at slightly
                // different widths (`Tz`, pdfTeX).
                && (prev.origin.bt_op == line.origin.bt_op
                    || (line.scope.is_some() && prev.scope == line.scope)
                    // Nor are two runs of one numbered paragraph (`/PCPara`): moved down the
                    // page, each run of a row is a text object of its own.
                    || (line.para.is_some() && prev.para == line.para)
                    || marked
                    || follows.contains(&i)
                    || gap > prev.size.min(line.size) * 0.01
                    || !same_style(prev, line)
                    || !same_marks(prev, line)
                    || prev.font != line.font
                    || prev.text.ends_with(char::is_whitespace)
                    || line.text.starts_with(char::is_whitespace)
                    || is_hyphen(&line.text))
        });
        if joins
            && let Some(row) = rows.last_mut()
            && let Some(base) = bases.last_mut()
        {
            row.push(i);
            *base = i;
        } else {
            rows.push(vec![i]);
            bases.push(i);
        }
    }
    rows
}

/// The paragraphs `rows` make, one after the other; `joint` says what is known of each row (by
/// its place in `rows`) and the one before it.
fn blocks_of(lines: &[TextLine], rows: &[Vec<usize>], joint: &dyn Fn(usize) -> Joint, mixed: bool) -> Vec<TextBlock> {
    let mut blocks: Vec<TextBlock> = Vec::new();
    for row_at in 0..rows.len() {
        let Some(row) = rows.get(row_at) else { continue };
        let Some(first) = row.first().and_then(|i| lines.get(*i)) else { continue };
        let (Some(rect), Some(frame)) = (row_rect(row, lines), frame_row_rect(row, lines)) else { continue };
        // The paragraph the row says it is of (`/PCPara`): the number one of its runs carries.
        let row_id = row.iter().filter_map(|i| lines.get(*i)).find_map(|l| l.para);
        let joins = blocks.last().is_some_and(|block| {
            match joint(row_at) {
                Joint::Ask => {}
                Joint::Same => return true,
                Joint::Apart => return false,
            }
            // Numbered paragraphs are told apart by their numbers, not by where their rows have
            // come to stand: the same number goes on, another one starts a paragraph. Not across
            // two marked paragraphs: a line end typed in a numbered paragraph parts it in two,
            // each in a `/P` of its own, before the second has a number of its own.
            // Rows an edit has just written have their paragraph's number only lent to them
            // ([`ADOPTED`]): they join no other paragraph.
            if let (Some(of_block), Some(of_row)) = (block.id, row_id) {
                use crate::text::ids::ADOPTED;
                if of_block & !ADOPTED != of_row & !ADOPTED {
                    return false;
                }
                let last = block.lines.last().and_then(|i| lines.get(*i));
                if (of_block | of_row) & ADOPTED == 0 {
                    return last.is_none_or(|l| l.scope.is_none() || first.scope.is_none() || l.scope == first.scope);
                }
                // What the edit wrote says itself where a paragraph ends: each is a marked
                // paragraph of its own. Only beside a row the edit left as it was is it guessed.
                // A row may have runs in it that the edit kept (a bold word), outside of that one.
                let scope = |row: &[usize]| row.iter().filter_map(|i| lines.get(*i)).find_map(|l| l.scope);
                if let Some((was, now)) = block.rows.last().and_then(|row| scope(row)).zip(scope(row)) {
                    return was == now;
                }
            }
            // A bullet of its own opens a list item (#2564): such a row is a new paragraph, and
            // letting it join is what made an edit of the row above delete this item and the ones
            // after it.
            // Unless a rewrite marked it as the wrap of the row before it (`/PCSoft`): a wrap that
            // happens to start a row with a dash (" – that") is no item.
            let wrapped = first.soft_break && block.lines.last().and_then(|i| lines.get(*i)).is_some_and(|l| same_plane(l, first));
            if starts_list_item(row, lines) && !wrapped {
                return false;
            }
            // A lone number (or letter) with the next row level with it on its right is that row's
            // number, an item of a list ("1", a blank to fill in, then the item's text), however
            // well it lines up with the row above: it read as the last row of the line asking for
            // the list, and Backspace at the start of the first item joined the item to that line.
            if numbers_the_row_beside(row, rows.get(row_at.saturating_add(1)), lines) {
                return false;
            }
            let Some(prev_row) = block.rows.last() else { return false };
            let Some(prev) = prev_row.first().and_then(|i| lines.get(*i)) else { return false };
            let Some(pr) = frame_row_rect(prev_row, lines) else { return false };
            // A row a rewrite marked as the wrap of the row before it (`/PCSoft`), inside the same
            // marked paragraph, goes on with it however the two sit: a paragraph flowing around a
            // picture (Dokuman) has rows beside it on one line, or below it past an empty stretch.
            let last = block.lines.last().and_then(|i| lines.get(*i));
            if first.soft_break && first.scope.is_some() && last.is_some_and(|l| l.scope == first.scope && same_plane(l, first)) {
                return true;
            }
            // So does a row a rewrite began with a line end (`/PCHard`) inside the paragraph it
            // marked as one, when the row before is one a wrap began that hung under the text of
            // its line ([`tab_hang`]) and this one opens the next line, a name and a tab, at the
            // paragraph's edge, left of it (a dialogue's next turn).
            let hung_before = prev_row.first().and_then(|i| lines.get(*i)).is_some_and(|l| l.soft_break);
            if first.hard_break
                && hung_before
                && first.text.contains('\t')
                && first.scope.is_some()
                && last.is_some_and(|l| l.scope == first.scope && same_plane(l, first))
                && frame[0] < pr[0] - first.size.max(1.0) * 0.5
            {
                return true;
            }
            let gap = prev.frame_origin().1 - first.frame_origin().1;
            let tol = prev.size.max(first.size).max(1.0);
            // The block opens with a list marker and this row sits further right: the item's text
            // is at a hanging indent, so the row it wrapped onto continues it (#2564). A row at
            // the block's own left edge is already covered by the match on `pr[0]`. Both boxes are
            // in the frame, as the rest of this comparison is, so turned text matches too.
            let hanging = frame[0] > pr[0]
                && frame[0] - pr[0] <= tol * 3.0
                && block.lines.first().and_then(|&i| lines.get(i)).is_some_and(|l| opens_with_marker(l.text.trim_start()));
            // A page number right under (or over) a row of body text is no row of its paragraph.
            let row_text = |r: &[usize]| r.iter().filter_map(|i| lines.get(*i)).map(|l| l.text.as_str()).collect::<String>();
            if page_number_by(&row_text(row), frame, pr, tol) || (block.rows.len() == 1 && page_number_by(&row_text(prev_row), pr, frame, tol)) {
                return false;
            }
            let aligned = (pr[0] - frame[0]).abs() < tol
                || ((pr[0] + pr[2] - frame[0] - frame[2]) / 2.0).abs() < tol
                || (pr[2] - frame[2]).abs() < tol
                || hanging
                || (block.rows.len() == 1 && under_the_text_after_a_tab(prev_row, row, lines))
                || (block.rows.len() == 1 && indented_opening(pr, prev_row, frame, first, lines, tol));
            // Once a paragraph has two rows, its own leading is the measured baseline gap. A
            // blank line is about twice that, so a wider gap is the next paragraph (#2517). A
            // single row uses the text object's TL when it has one: a gap equal to that TL
            // joins, and a gap of twice the TL does not. `Td` does not set TL (`TD` does). A
            // step that repeats on the following row is that leading; one large gap, with no
            // second step to compare, stays a break. The old cap of 2.5 × the size joined the
            // blank line too.
            let above_row = block.rows.len().checked_sub(2).and_then(|i| block.rows.get(i));
            let above_first = above_row.and_then(|row| row.first()).and_then(|i| lines.get(*i));
            let own_leading = above_first.map(|line| (line.frame_origin().1 - prev.frame_origin().1).abs());
            // A producer can write each body paragraph as a separate multi-line text object.
            // A little extra space at that boundary is significant even below the blank-line
            // threshold. Inside an object, the same step can be intentional paragraph spacing
            // applied to rows that the editor must still be able to restyle together.
            if first.scope.is_none()
                && first.origin.bt_op != prev.origin.bt_op
                && let Some(above_first) = above_first
                && above_first.origin.bt_op == prev.origin.bt_op
                && let Some([above, last, next]) = above_row.and_then(|above| Some([line_at(above, lines)?, line_at(prev_row, lines)?, line_at(row, lines)?]))
                && above - last > tol * 0.8
            {
                if last - next > (above - last) * 1.15 {
                    return false;
                }
                // With ordinary leading, require evidence of justification on both sides: the
                // two stretched rows reach the same margin, while the natural final row ends short.
                if above_first.origin.state.word_spacing.abs() > 0.0
                    && first.origin.state.word_spacing.abs() > 0.0
                    && prev.origin.state.word_spacing == 0.0
                    && let Some(full) = above_row.and_then(|row| frame_row_rect(row, lines))
                    && (full[2] - frame[2]).abs() < tol
                    && full[2].min(frame[2]) - pr[2] > tol
                    && (full[0] - frame[0]).abs() < tol
                    && (pr[0] - frame[0]).abs() < tol
                {
                    return false;
                }
            }
            // The next row is not in this block yet. Its gap is only a leading when it matches
            // this one: a blank line is a single wider gap and has no matching step after it.
            let repeated = rows.get(row_at.saturating_add(1)).and_then(|next| {
                let nfirst = next.first().and_then(|i| lines.get(*i))?;
                let nframe = frame_row_rect(next, lines)?;
                let ngap = first.frame_origin().1 - nfirst.frame_origin().1;
                let same = same_plane(first, nfirst)
                    && (mixed || same_style(first, nfirst))
                    && first.size.min(nfirst.size) >= first.size.max(nfirst.size) * 0.4
                    && (nframe[0] - frame[0]).abs() < tol;
                let scale = gap.abs().max(ngap.abs());
                if same && ngap > tol * 0.8 && scale < tol * 4.0 && (ngap - gap).abs() <= scale * 0.08 + 0.5 { Some(gap) } else { None }
            });
            // A lone row with none of those: the step to the row after it is the leading of the
            // paragraph it opens, and the gap above it is a heading's or a blank line's when it
            // is much wider (#3577).
            let following = rows.get(row_at.saturating_add(1)).and_then(|next| {
                let nfirst = next.first().and_then(|i| lines.get(*i))?;
                let ngap = first.frame_origin().1 - nfirst.frame_origin().1;
                (same_plane(first, nfirst) && ngap > tol * 0.8 && ngap < tol * 2.05).then_some(ngap)
            });
            // The text object's TL is the leading only if the rows go on at that step: a `TD` that
            // moved to the next paragraph sets it to that paragraph gap (a pdfTeX letter), and a
            // single row opened by such a move would join the indented row of the next paragraph.
            let stated = (prev.origin.state.leading > 0.0)
                .then(|| prev.wrap_leading())
                .filter(|lead| lead.is_finite() && *lead > tol * 0.4)
                .filter(|lead| following.is_none_or(|step| *lead <= step * 1.4));
            let max_gap = own_leading
                .filter(|lead| *lead > tol * 0.4)
                .or(stated)
                .or(repeated)
                .map_or_else(|| following.map_or(tol * 2.05, |lead| (lead * 1.35).min(tol * 2.05)), |lead| lead * 1.5);
            // A heading over its paragraph: the row above shares no style with this one and is
            // larger or bolder, and it stands further above than the paragraph's rows stand apart,
            // or it opens with a section number (`3.5.`). A paragraph opening with a bold run-in
            // word has that word's style and its own in one row, so it stays one.
            let row_lines = |r: &[usize]| r.iter().filter_map(|i| lines.get(*i)).filter(|l| !l.text.trim().is_empty()).collect::<Vec<_>>();
            let (above, here) = (row_lines(prev_row), row_lines(row));
            let disjoint = !above.is_empty() && !here.is_empty() && above.iter().all(|a| here.iter().all(|h| !same_style(a, h)));
            // A bold word further on in the row (the `MUST` of a standard) makes it no heading.
            let stronger = prev.size > first.size * 1.05 || (above.iter().all(|a| a.bold) && !here.first().is_some_and(|h| h.bold));
            // The step is measured to the next row whatever paragraph that row is marked as: a
            // rewrite marks the paragraph under a lone row as one of its own, and the heading
            // over that lone row then read as one paragraph with it (Dokuman: "Host:" over the
            // first row of a podcast panel in a lesson book, after a letter typed in the panel).
            let step = rows.get(row_at.saturating_add(1)).and_then(|next| {
                let nfirst = next.first().and_then(|i| lines.get(*i))?;
                let ngap = first.frame_origin().1 - nfirst.frame_origin().1;
                (same_turn(first, nfirst) && ngap > tol * 0.5).then_some(ngap)
            });
            let spaced = step.or(own_leading).is_some_and(|lead| gap > lead * 1.15 + 0.5);
            let numbered = block.rows.len() <= 2 && block.text.split_whitespace().next().is_some_and(|w| opens_item(w) || opens_with_marker(w));
            let heading_above = disjoint && stronger && (spaced || numbered);
            // An item standing further in (or out) than the item the block opens with is of another
            // list: the first question under its instruction, the next question under an answer.
            let block_edge = block.rows.first().and_then(|r| frame_row_rect(r, lines)).map_or(pr[0], |r| r[0]);
            let other_list = (frame[0] - block_edge).abs() > 3.0
                && opens_with_number_and_tab(row, lines)
                && block.rows.first().is_some_and(|r| opens_with_number_and_tab(r, lines));
            // OCR lines stay apart: the scan fixes where each one is, so they never rewrap together.
            !heading_above
                && !other_list
                && (!mixed || !(invisible(prev) || invisible(first)))
                && (mixed || same_style(prev, first))
                && same_layer(prev, first)
                && (on_one_panel(prev, first) || next_line_of(prev, first))
                // The rewrite sets every row in the first one's horizontal scale. A rewrite of
                // its own sets each run a little narrower or wider (`Tz` 98.78, 99.77: a subset whose
                // `/Widths` differ from its program's advances) to keep the width its source run
                // had; rows that differ by that little (2 %) are one paragraph.
                && (prev.origin.state.scale - first.origin.state.scale).abs() <= prev.origin.state.scale.abs().max(first.origin.state.scale.abs()) * 0.02
                && aligned
                // A row starting where the row above ends, or further right, doesn't continue it:
                // it is something beside it a little lower (a formula's letter after the words
                // that name it), which the right-edge match would otherwise take in.
                && frame[0] < pr[2]
                && first.size.min(prev.size) >= first.size.max(prev.size) * 0.4
                && (one_marked(prev, first)
                    || (super::super::row_style::sizes_agree(prev_row, row, lines)
                        && (super::super::row_style::share_family(prev_row, row, lines) || wrap_of(prev_row, row, lines))))
                && gap > first.size.min(prev.size) * 0.8
                && gap < max_gap
        });
        if !joins {
            blocks.push(TextBlock {
                id: None,
                settings: None,
                blank_hang: false,
                blank_gap: 0.0,
                text: String::new(),
                editor_text: String::new(),
                reflow_text: String::new(),
                reflow_origin: Vec::new(),
                spans: Vec::new(),
                rect,
                base_font: first.base_font.clone(),
                size: first.size,
                bold: first.bold,
                italic: first.italic,
                color: first.color,
                rotation: first.rotation(),
                lines: Vec::new(),
                rows: Vec::new(),
                invisible: true,
            });
        }
        let Some(block) = blocks.last_mut() else { continue };
        block.id = block.id.or(row_id);
        block.settings = block.settings.or_else(|| row.iter().filter_map(|i| lines.get(*i)).find_map(|l| l.settings));
        let mut row_text = String::new();
        if !block.rows.is_empty() {
            block.editor_text.push('\n');
        }
        // The run placed before this one in the row, tracked rather than searched for: rows
        // don't share runs, so it is the last one this loop pushed.
        let mut prev_in_row: Option<&TextLine> = None;
        for &index in row {
            let Some(line) = lines.get(index) else { continue };
            // A mark over a letter stands in no gap: what follows it is as far from that letter.
            let riding = prev_in_row.is_some_and(|base| rides_over(base, line));
            // Some producers position separate words without encoding a space.
            if let Some(prev) = prev_in_row
                && !riding
                && !row_text.ends_with(char::is_whitespace)
                && !line.text.starts_with(char::is_whitespace)
                && line.frame_rect()[0] - prev.frame_rect()[2] > line.size * 0.12
            {
                row_text.push(' ');
                block.editor_text.push(' ');
            }
            let start = block.editor_text.len();
            block.editor_text.push_str(&line.text);
            block.spans.push((start..block.editor_text.len(), index));
            row_text.push_str(&line.text);
            block.invisible &= line.origin.state.render_mode == 3;
            block.lines.push(index);
            if !riding {
                prev_in_row = Some(line);
            }
        }
        if !block.text.is_empty() {
            if block.text.ends_with('-') {
                block.text.pop();
            } else {
                block.text.push(' ');
            }
        }
        block.text.push_str(row_text.trim_matches(paragraph_separator));
        block.rect = union(block.rect, rect);
        block.rows.push(row.clone());
    }
    for block in &mut blocks {
        block.settings = block.settings.and_then(|settings| crate::text::settings_in_place(settings, block, lines));
        (block.reflow_text, block.reflow_origin) = reflow_text(block, lines, &[]);
    }
    for block in blocks.iter_mut().filter(|block| block.invisible && block.lines.len() > 1) {
        // Each word counts once: neighbouring words OCR sized alike share a run.
        let words = block
            .lines
            .iter()
            .filter_map(|i| lines.get(*i))
            .flat_map(|line| std::iter::repeat_n(line.size, line.text.split_whitespace().count().max(1)));
        if let Some(size) = median_size(words) {
            block.size = size;
        }
    }
    blocks
}

/// Whether a row reading `text`, its box `narrow`, is a page number standing centred under or over
/// `wide`, a row of body text set in `size`: a lone number (digits, or a roman one) of a few
/// letters, far narrower than that row, its edges meeting neither of the row's. Text pushed down
/// the page (Enter pressed again and again, Dokuman) comes to stand a row's step over the page
/// number, and the number read as the last row of its paragraph: it was no longer the page's
/// furniture, moved down with the text and ended in the middle of the next page.
fn page_number_by(text: &str, narrow: [f64; 4], wide: [f64; 4], size: f64) -> bool {
    let t = text.trim();
    let number = !t.is_empty() && t.len() <= 6 && (t.chars().all(|c| c.is_ascii_digit()) || t.chars().all(|c| "ivxlcIVXLC".contains(c)));
    let width = wide[2] - wide[0];
    number
        && width >= size * 20.0
        && (narrow[2] - narrow[0]) * 8.0 < width
        && (narrow[0] - wide[0]).abs() >= size
        && (narrow[2] - wide[2]).abs() >= size
}

/// The text a width change should reflow. A `/PCSoft` line is a wrap and rejoins. A `/PCHard`
/// line, or a short line that is not marked, keeps its newline. An unmarked line that reaches
/// the paragraph's right edge and is wide enough to be a measure rejoins too: that is how a
/// file written elsewhere wraps a body line.
/// `limits` gives, by row, the left edge of what stands beside it ([`row_limits`]; empty: none).
/// With it, for each of its bytes, the byte of `editor_text` it is ([`TextBlock::reflow_origin`]).
fn reflow_text(block: &TextBlock, lines: &[TextLine], limits: &[Option<f64>]) -> (String, Vec<Option<usize>>) {
    let reflow = reflow_rows(block, lines, limits);
    (reflow.text, reflow.origin)
}

/// Whether `row` opens with an item's number or letter and a tab ("2⇥This person", "A⇥is / can").
fn opens_with_number_and_tab(row: &[usize], lines: &[TextLine]) -> bool {
    let text: String = row.iter().filter_map(|i| lines.get(*i)).map(|l| l.text.as_str()).collect();
    let Some((head, _)) = text.split_once('\t') else { return false };
    let head = head.trim().trim_end_matches(['.', ')']);
    let count = head.chars().count();
    (1..=3).contains(&count) && head.chars().all(|c| c.is_ascii_digit()) || count == 1 && head.chars().all(char::is_alphabetic)
}

/// Whether `row` starts right under the text after the number and tab the row `above` opens with
/// ("2⇥This person relaxes by" over "after school."): that item goes on in it. A row that opens
/// with a number or letter and a tab itself (an answer under its question) is an item of its own.
fn under_the_text_after_a_tab(above: &[usize], row: &[usize], lines: &[TextLine]) -> bool {
    let word = |row: &[usize], n: usize| {
        row.iter().filter_map(|i| lines.get(*i)).filter(|l| l.upright()).flat_map(|l| l.ink.iter()).nth(n).map(|word| word[0])
    };
    opens_with_number_and_tab(above, lines)
        && !opens_with_number_and_tab(row, lines)
        && word(above, 1).zip(word(row, 0)).is_some_and(|(text, first)| (text - first).abs() < 1.0)
}

/// How far in the rows a wrap began start when the source drew them with a tab to a hanging
/// indent: a dialogue's turns, "Lata:⇥Hi, Eric. …", each wrapped row of which opens with a tab
/// that takes it under the text after the speaker's name. `None` when no wrapped row opens with
/// a tab, or those that do start at different places.
pub(crate) fn tab_hang(block: &TextBlock, lines: &[TextLine]) -> Option<f64> {
    let soft = reflow_rows(block, lines, &[]).soft;
    let mut hangs = block.rows.iter().zip(&soft).skip(1).filter(|(_, soft)| **soft).filter_map(|(row, _)| {
        let first = row.first().and_then(|i| lines.get(*i))?;
        first.text.trim_start_matches(' ').starts_with('\t').then(|| tab_led_left(row, lines)).flatten()
    });
    let hang = hangs.next()? - block.rect[0];
    (hang > 0.5 && hangs.all(|left| (left - block.rect[0] - hang).abs() < 1.0)).then_some(hang)
}

/// Where the letters of a row that opens with tabs start: its first word's ink.
fn tab_led_left(row: &[usize], lines: &[TextLine]) -> Option<f64> {
    row.iter().filter_map(|i| lines.get(*i)).find_map(|line| line.ink.first().map(|word| word[0]))
}

/// [`reflow_text`] as it is built from `editor_text`: the text, for each row whether a wrap began
/// it (it goes on the line of the row before it), and for each byte of the text the byte of
/// `editor_text` it is (`None`: a space the wrap put there).
struct Reflow {
    text: String,
    soft: Vec<bool>,
    origin: Vec<Option<usize>>,
}

impl Reflow {
    /// `part`, which starts at byte `from` of `editor_text`.
    fn push(&mut self, part: &str, from: usize) {
        self.text.push_str(part);
        self.origin.extend((from..from + part.len()).map(Some));
    }

    /// Spaces of no row's own: a wrap's word gap.
    fn push_gap(&mut self, gap: &str) {
        self.text.push_str(gap);
        self.origin.extend(gap.bytes().map(|_| None));
    }

    fn truncate(&mut self, len: usize) {
        self.text.truncate(len);
        self.origin.truncate(len);
    }
}

fn reflow_rows(block: &TextBlock, lines: &[TextLine], limits: &[Option<f64>]) -> Reflow {
    let parts: Vec<&str> = block.editor_text.split('\n').collect();
    let mut out = Reflow { text: String::new(), soft: vec![false; parts.len()], origin: Vec::new() };
    if parts.len() != block.rows.len() {
        out.push(&block.editor_text, 0);
        return out;
    }
    // Lines of verse (and a caption's or an address's lines): (nearly) every row opens with a
    // capital, in a paragraph that is not justified. Those rows end where the poet ended them,
    // however much of the width they fill; prose has a capital at a row's start only now and then.
    let capital = |index: usize| parts.get(index).and_then(|p| p.trim_start().chars().next()).is_some_and(char::is_uppercase);
    let capitals = (1..parts.len()).filter(|i| capital(*i)).count();
    let unjustified = || justified_edge(block, lines).is_none();
    let verse = parts.len() >= 4 && capitals * 4 >= (parts.len() - 1) * 3 && unjustified();
    // Three rows that all open with a capital may be lines too: only a plain wrap joins them.
    let lines_of_three = parts.len() == 3 && capitals == 2 && unjustified();
    // In verse a row that goes on in lower case may still be a long line's wrap; any other ends a line.
    let continues = |index: usize| parts.get(index).and_then(|p| p.trim_start().chars().next()).is_some_and(char::is_lowercase);
    let mut from = 0;
    for (index, part) in parts.iter().enumerate() {
        let start = from;
        from += part.len() + 1;
        if index > 0 {
            let marked = block.rows.get(index).and_then(|row| row.first()).and_then(|i| lines.get(*i)).is_some_and(|l| l.soft_break || l.hard_break);
            let beside = limits.get(index - 1).copied().flatten();
            let gap = match (verse || lines_of_three) && !continues(index) && !marked {
                true if verse => None,
                true => break_gap(block, lines, index, beside, false),
                false => break_gap(block, lines, index, beside, true),
            };
            let hyphenated = gap.is_some() && out.text.ends_with('-');
            match gap {
                Some(_) if hyphenated => out.truncate(out.text.len() - 1),
                // `gap` is the exact number of separator characters the wrap consumed (0 for a
                // Chinese/Japanese word split, which has no space of its own) when the marker or
                // the source recorded it; a line already ending in whitespace is left alone so a
                // row whose own text kept a trailing space isn't doubled.
                Some(gap) if !out.text.ends_with(char::is_whitespace) => out.push_gap(&" ".repeat(gap)),
                // Spaces a row ends in are one word gap when the text rejoins: a row drawn with
                // two after its last word showed them in the middle of a row once re-wrapped.
                Some(gap) if out.text.ends_with("  ") => {
                    out.truncate(out.text.trim_end_matches(' ').len());
                    out.push_gap(&" ".repeat(gap.max(1)));
                }
                Some(_) => {}
                None => out.push("\n", start - 1),
            }
            // The spaces a wrapped row opens with set its indent, not a word gap: the rejoined
            // text has the one gap of the wrap (and a rewrite starts the row where its letters do).
            if !out.text.ends_with('\n') {
                if let Some(flag) = out.soft.get_mut(index) {
                    *flag = true;
                }
                // So do the tabs a wrapped row opens with, and those the row before ends in: they
                // take the row to a hanging indent ([`tab_hang`]), which the rewrite sets itself.
                let rest = part.trim_start_matches(' ');
                if rest.starts_with('\t') {
                    out.truncate(out.text.trim_end_matches([' ', '\t']).len());
                    if !hyphenated {
                        out.push_gap(&" ".repeat(gap.unwrap_or(1).max(1)));
                    }
                    let letters = rest.trim_start_matches([' ', '\t']);
                    out.push(letters, start + part.len() - letters.len());
                    continue;
                }
                out.push(rest, start + part.len() - rest.len());
                continue;
            }
        }
        out.push(part, start);
    }
    out
}

/// `None`: a hard break, kept as a newline. `Some(gap)`: a soft wrap, rejoined with exactly `gap`
/// spaces — the count a `/PCSoft` marker recorded ([`TextLine::soft_gap`]), or, for a line this
/// app did not mark (a file written elsewhere, or an older save), a single space when the
/// geometry looks like an ordinary wrapped body line (`#2529`). `beside` is the left edge of what
/// stands beside the row before ([`row_limits`]): the room for the next word ends there, and a
/// row shortened by it may be shorter (Dokuman: text flowing around a picture).
/// `loose`: also the looser tests below, besides the plain one (the next word didn't fit).
fn break_gap(block: &TextBlock, lines: &[TextLine], row_index: usize, beside: Option<f64>, loose: bool) -> Option<usize> {
    let line = block.rows.get(row_index).and_then(|row| row.first()).and_then(|i| lines.get(*i))?;
    if line.hard_break {
        return None;
    }
    if line.soft_break {
        return Some(line.soft_gap);
    }
    // A row with no font of the row before, and of quite another size, is a line of its own: a
    // heading over its byline is no wrap, however full the heading's row (Dokuman: typing in a
    // report's heading moved its last word down beside the italic line under it).
    let faces = |index: usize| -> (Vec<&str>, f64) {
        let row = || block.rows.get(index).into_iter().flatten().filter_map(|i| lines.get(*i)).filter(|l| !l.text.trim().is_empty());
        (row().map(|l| l.base_font.as_str()).collect(), row().map(|l| l.size).fold(0.0, f64::max))
    };
    let ((fonts_before, size_before), (fonts_here, size_here)) = (faces(row_index.wrapping_sub(1)), faces(row_index));
    if size_before > 0.0
        && size_here > 0.0
        && size_before.max(size_here) > size_before.min(size_here) * 1.2
        && !fonts_before.iter().any(|font| fonts_here.contains(font))
    {
        return None;
    }
    let prev = block.rows.get(row_index.wrapping_sub(1)).and_then(|row| row_rect(row, lines))?;
    let next = block.rows.get(row_index).and_then(|row| row_rect(row, lines))?;
    // Rows that each open with the next number of a count are the lines of a numbered listing,
    // whatever their length: a line that fills its box is no wrap before the next line's number.
    let leading = |index: usize| -> Option<u64> {
        let text: String = block.rows.get(index)?.iter().filter_map(|i| lines.get(*i)).map(|l| l.text.as_str()).collect();
        text.split_whitespace().next()?.parse().ok()
    };
    if leading(row_index.wrapping_sub(1)).zip(leading(row_index)).is_some_and(|(before, after)| after == before + 1) {
        return None;
    }
    let size = line.size.max(1.0);
    let width = prev[2] - prev[0];
    // A wrap moved the next row's first word down because it did not fit in the room left on
    // this one: a ragged-right line may stop well short of the edge and still be a wrap (#Dokuman).
    // Short rows define the right edge by their own letters.
    let next_row = || block.rows.get(row_index).into_iter().flatten().filter_map(|i| lines.get(*i));
    let first_word = first_word_width(next_row(), size).unwrap_or(next[2] - next[0]);
    if width >= size * 8.0 && first_word + size * 0.25 > block.rect[2] - prev[2] {
        return Some(1);
    }
    // Looser, for a row that opens no list item: a composer that evens out a ragged paragraph's
    // rows (InDesign's paragraph composer) also wraps a word that would just have fitted, with up
    // to about half an em to spare besides its word space (Dokuman: "She" in a lesson book's
    // reading passage); and a row with something beside it (a picture the text flows around) has
    // room only up to that, so it may be shorter too.
    if !loose || next_row().map(|l| l.text.trim_start()).find(|t| !t.is_empty()).is_some_and(opens_item) {
        return None;
    }
    let (edge, shortest) = match beside {
        Some(limit) => ((limit - size * BESIDE_REACH).min(block.rect[2]), size * 4.0),
        None => (block.rect[2], size * 8.0),
    };
    (width >= shortest && first_word + size * (0.25 + COMPOSER_SPARE) > edge - prev[2]).then_some(1)
}

/// Whether a row's `text` opens a list item: a list marker ([`opens_with_marker`]), a numbered
/// heading or entry (`4.2.`, `3.1.4`), or a number or letter in brackets (`(2)`, `(b)`).
fn opens_item(text: &str) -> bool {
    if opens_with_marker(text) {
        return true;
    }
    let word = text.split_whitespace().next().unwrap_or_default();
    let inner = word.strip_prefix('(').and_then(|w| w.strip_suffix(')'));
    if let Some(inner) = inner {
        return !inner.is_empty() && (inner.chars().all(|c| c.is_ascii_digit()) || inner.chars().count() == 1);
    }
    let numbered = word.trim_end_matches(['.', ')']);
    numbered.contains('.') && numbered.split('.').all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()))
}

/// How much room, in ems, a row's wrap may have left beside the word space and the next word.
const COMPOSER_SPARE: f64 = 0.5;

/// Whether a lone row `pr` is the indented first row of a paragraph whose next row, `frame`, is
/// also its last (Dokuman): `frame` starts a little further left, at the left edge other rows of
/// the page share, and `pr` reaches the right edge those rows end at, so its last word wrapped.
/// Two rows of a paragraph whose rows but the first and last meet the edge are matched by the
/// right edges already; without a row between, only the column says so.
fn indented_opening(pr: [f64; 4], prev_row: &[usize], frame: [f64; 4], first: &TextLine, lines: &[TextLine], tol: f64) -> bool {
    let indent = pr[0] - frame[0];
    if !(indent > tol * 0.5 && indent <= tol * 5.0 && frame[2] < pr[2]) {
        return false;
    }
    // Where a line's letters end: upright, its last word's end, without the spaces after it (a
    // justified row drawn with a trailing space reaches a space further than its letters, and a
    // row a rewrite wrote has none); turned, its box's.
    let letters_end = |l: &TextLine| match l.ink.iter().map(|r| r[2]).reduce(f64::max) {
        Some(end) if l.upright() => end,
        _ => l.frame_rect()[2],
    };
    // The right edge of the column: where the page's other rows that start at this row's left
    // edge end. Rows of any paragraph count, also those a rewrite marked as paragraphs of their
    // own: a row rewritten alone is the only row of its marked paragraph, and without the others
    // it had no column to reach, and was taken for a paragraph of its own.
    let edge = lines
        .iter()
        .filter(|l| {
            l.paint.joins(l.rect, &first.paint, first.rect)
                && same_turn(l, first)
                && (l.frame_rect()[0] - frame[0]).abs() < tol * 0.5
                && (l.frame_origin().1 - first.frame_origin().1).abs() > tol * 0.5
        })
        .map(letters_end)
        .fold(f64::NEG_INFINITY, f64::max);
    let reach = prev_row.iter().filter_map(|i| lines.get(*i)).map(letters_end).fold(f64::NEG_INFINITY, f64::max);
    let reach = if reach.is_finite() { reach } else { pr[2] };
    edge.is_finite() && edge - frame[0] > indent * 4.0 && (reach - edge).abs() < tol
}

/// How wide the first word of a row is drawn: from its leftmost word box to the end of the boxes
/// that touch it. A word drawn in pieces (a letter from another subset of the font, as InDesign
/// writes Turkish `ş` or `ı`) is several word boxes with no gap between them.
pub(super) fn first_word_width<'a>(lines: impl Iterator<Item = &'a TextLine>, size: f64) -> Option<f64> {
    let mut boxes: Vec<[f64; 4]> = lines.flat_map(|l| l.ink.iter().copied()).collect();
    boxes.sort_by(|a, b| a[0].total_cmp(&b[0]));
    let first = *boxes.first()?;
    let mut end = first[2];
    for b in boxes.iter().skip(1) {
        // A word space is about a quarter of an em; kerning and subset joins are far less.
        if b[0] - end > size * 0.1 {
            break;
        }
        end = end.max(b[2]);
    }
    Some(end - first[0])
}

/// The size an OCR phrase is set in. Recognize text sizes each word from its own box and a guess
/// at how much of the em its letters fill, so one phrase's words come out several points apart
/// (#3313); a rewrite draws the phrase at this one size. `None` when no size is usable.
fn median_size(sizes: impl Iterator<Item = f64>) -> Option<f64> {
    let mut sizes: Vec<f64> = sizes.filter(|size| size.is_finite() && *size > 0.0).collect();
    sizes.sort_by(f64::total_cmp);
    let middle = sizes.len() / 2;
    let upper = sizes.get(middle).copied()?;
    if sizes.len().is_multiple_of(2) { sizes.get(middle.saturating_sub(1)).map(|lower| (lower + upper) / 2.0) } else { Some(upper) }
}
