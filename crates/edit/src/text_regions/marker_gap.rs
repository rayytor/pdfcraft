//! The gap between a list item's bullet or number and its text (Dokuman).
//!
//! A book sets the two apart by placing them, with no space or tab in between that is as wide as
//! the gap: the paragraph's text has a space there, and a row drawn anew had only that space's
//! width, so the item's text jumped towards its bullet at the first letter typed or deleted.
use super::styled::StyledChar;
use super::{EditError, HashMap, TextBlock, TextLine};

/// The arrow lesson books set in a bullet's place, in a font of signs (see `bullet_sign`).
pub(super) const ARROW: char = '\u{27A1}';

/// For a paragraph that is an [`ARROW`] and nothing else (an item with no text yet), the nearest
/// item of its list: the run of its arrow and that of its text, which stand on one row. How the
/// text of an item is set, the paragraph itself no longer says.
pub(super) fn item_beside_bare_arrow(block: &TextBlock, lines: &[TextLine]) -> Option<(usize, usize)> {
    let is_arrow = |l: &TextLine| l.upright() && l.text.trim().strip_prefix(ARROW) == Some("");
    let [own] = block.lines.as_slice() else { return None };
    let bare = lines.get(*own).filter(|l| is_arrow(l))?;
    let text_of = |arrow: &TextLine| {
        let apart = |l: &TextLine| l.visible_left() - arrow.rect[2];
        let beside = |l: &&(usize, &TextLine)| {
            let level = (l.1.baseline()[1] - arrow.baseline()[1]).abs() < arrow.size * 0.5;
            level && l.1.upright() && l.1.text.chars().any(char::is_alphanumeric) && (-1.0..arrow.size * 3.0).contains(&apart(l.1))
        };
        let texts: Vec<(usize, &TextLine)> = lines.iter().enumerate().collect();
        texts.iter().filter(beside).min_by(|a, b| apart(a.1).total_cmp(&apart(b.1))).map(|(i, _)| *i)
    };
    let away = |l: &TextLine| (l.baseline()[1] - bare.baseline()[1]).abs();
    let others = lines.iter().enumerate().filter(|(i, l)| i != own && is_arrow(l) && (l.visible_left() - bare.visible_left()).abs() < 3.0);
    let mut others: Vec<(usize, &TextLine)> = others.collect();
    others.sort_by(|a, b| away(a.1).total_cmp(&away(b.1)));
    others.into_iter().find_map(|(i, l)| Some((i, text_of(l)?)))
}

/// The marker of a paragraph that is an arrow alone, with the gap the item next to it has (one
/// space of it is typed after the arrow).
fn bare_arrow_marker(block: &TextBlock, lines: &[TextLine]) -> Option<Marker> {
    let (arrow, text) = item_beside_bare_arrow(block, lines)?;
    let (arrow, text) = (lines.get(arrow)?, lines.get(text)?);
    let (start, left) = (arrow.visible_left(), text.visible_left());
    let end = block.editor_text.chars().count();
    Some(Marker { text: ARROW.to_string(), gap: left - arrow.rect[2], left, spaces: 1, start, at: 0, end, inline: false })
}

/// A row of the source that opens with a marker: the marker, where the text after it starts from
/// the marker's end and past how many spaces, and where the marker is in the paragraph's editor
/// text (in characters).
struct Marker {
    text: String,
    gap: f64,
    /// Where the text after it starts (user space).
    left: f64,
    spaces: usize,
    /// Where the marker starts (user space).
    start: f64,
    at: usize,
    /// Where the row's text ends in the editor text (in characters).
    end: usize,
    /// The marker and the text after it are one run of the source, which sets the gap inside it
    /// (Google Docs): the rewrite draws the row in two pieces there.
    inline: bool,
}

/// The word a row opens with, as a marker would be: its characters up to the first white space,
/// or up to the end of a zero-width space when it has one (Google Docs writes one after a list
/// number, and where the text stands close to a wide number no space is read after it:
/// "14.\u{200B}Checking").
fn opening_word(chars: impl Iterator<Item = char>) -> String {
    let mut word = String::new();
    for c in chars.take_while(|c| !c.is_whitespace()) {
        if word.ends_with('\u{200B}') && c != '\u{200B}' {
            break;
        }
        word.push(c);
    }
    word
}

/// Whether `text` is a list marker: one sign that is no letter or digit, or up to three digits or
/// one letter with a point or a bracket after them. Google Docs writes a zero-width space after
/// the marker ("1.\u{200B}"), which is part of it: without this the gap to the item's text, which
/// Google Docs sets by placing it, closed at the first letter typed.
fn is_marker(text: &str) -> bool {
    let text = text.trim_end_matches('\u{200B}');
    let mut chars = text.chars();
    let (first, last) = (chars.next(), chars.next_back());
    match (first, last) {
        (Some(only), None) => !only.is_alphanumeric(),
        (Some(first), Some('.' | ')')) => {
            let label = &text[..text.len() - 1];
            label.len() <= 3 && label.chars().all(|c| c.is_ascii_digit()) || label.chars().count() == 1 && first.is_alphabetic()
        }
        _ => false,
    }
}

/// The marker `row` opens with, when the text after it is on the row too; without a tab between
/// them, which keeps its width itself.
fn row_marker(block: &TextBlock, row: &[usize], lines: &[TextLine]) -> Option<Marker> {
    // A run of nothing but a zero-width space (the one after a Google Docs list number, once the
    // row was drawn anew) is no text after the marker: the gap is to the run after it.
    let blank = |text: &str| text.chars().all(|c| c.is_whitespace() || c == '\u{200B}');
    let mut runs = row.iter().filter_map(|i| Some((*i, lines.get(*i)?))).filter(|(_, l)| !blank(&l.text) || l.text.contains('\t'));
    let (index, marker) = runs.next()?;
    let Some((_, body)) = runs.next() else { return inline_marker(block, index, marker) };
    let text = marker.text.trim();
    if !marker.upright() || !body.upright() || !is_marker(text) || marker.text.contains('\t') || body.text.trim_start_matches(' ').starts_with('\t') {
        return None;
    }
    let lead = marker.text.chars().take_while(|c| c.is_whitespace()).count();
    // Where a space drawn after the marker starts, else where the marker's run ends.
    let end = Some(&marker.char_x)
        .filter(|xs| xs.len() == marker.text.chars().count())
        .and_then(|xs| xs.get(lead + text.chars().count()).copied())
        .unwrap_or(marker.rect[2]);
    let start = block.spans.iter().find(|(_, i)| *i == index)?.0.start;
    let at = block.editor_text.get(..start)?.chars().count() + lead;
    // The marker as the paragraph's text has it: with the zero-width space after it, when there is one.
    let word = opening_word(block.editor_text.chars().skip(at));
    let text = if word.trim_end_matches('\u{200B}') == text.trim_end_matches('\u{200B}') { word } else { text.to_owned() };
    let spaces = block.editor_text.chars().skip(at + text.chars().count()).take_while(|c| *c == ' ').count();
    let row_end = at + block.editor_text.chars().skip(at).take_while(|c| *c != '\n').count();
    let (start, left) = (marker.visible_left(), body.visible_left());
    Some(Marker { text, gap: left - end, left, spaces, start, at, end: row_end, inline: false })
}

/// How far past a marker, in the size of its letters, the space after it starts when the run moved
/// on between them: more than kerning does.
const MOVED_ON: f64 = 0.15;

/// The marker a row opens with when the row is one run, `line`, that sets the gap to its text by
/// moving on inside the run (Google Docs: "1.\u{200B} Mixing", the space after the zero-width space
/// starting well past it). A marker with only its space after it is none: nothing of such a row is
/// lost when it is drawn anew.
fn inline_marker(block: &TextBlock, index: usize, line: &TextLine) -> Option<Marker> {
    let chars: Vec<char> = line.text.chars().collect();
    if !line.upright() || line.text.contains('\t') || line.char_x.len() != chars.len() {
        return None;
    }
    let lead = chars.iter().take_while(|c| c.is_whitespace()).count();
    let text = opening_word(chars.iter().skip(lead).copied());
    let word = text.chars().count();
    let spaces = chars.iter().skip(lead + word).take_while(|c| **c == ' ').count();
    let body = lead + word + spaces;
    // With no space after it, the zero-width space is what parts the marker from its text.
    let parted = spaces > 0 || text.ends_with('\u{200B}');
    if !is_marker(&text) || !parted || chars.get(body).is_none_or(|c| c.is_whitespace()) {
        return None;
    }
    // The marker ends where its zero-width space stands, else where the space after it starts (a
    // space the source did not draw stands where the text does, and shows no gap).
    let shown = text.trim_end_matches('\u{200B}').chars().count();
    let (end, left) = (*line.char_x.get(lead + shown)?, *line.char_x.get(body)?);
    // Spaces that are as wide as the gap make it themselves, and keep it when the row is drawn anew
    // (an item indented with spaces): only a gap the run moved over is one to keep here.
    let moved = *line.char_x.get(lead + word)? - end;
    // On or back: a rewrite draws the space of a gap narrower than it from before the marker's end.
    if moved.abs() < line.size.abs() * MOVED_ON {
        return None;
    }
    let start = block.spans.iter().find(|(_, i)| *i == index)?.0.start;
    let at = block.editor_text.get(..start)?.chars().count() + lead;
    let row_end = at + block.editor_text.chars().skip(at).take_while(|c| *c != '\n').count();
    Some(Marker { text, gap: left - end, left, spaces, start: line.visible_left(), at, end: row_end, inline: true })
}

/// The gap of a draft line's marker: the spaces it is drawn with (their places in the draft) and how
/// much wider than they the source's is.
struct MarkerGap {
    spaces: std::ops::Range<usize>,
    extra: f64,
    /// The source had the marker and its text in one run ([`Marker::inline`]).
    inline: bool,
}

/// The gaps of the draft's lines that open an item, by line; see [`marker_gaps`].
#[derive(Default)]
pub(super) struct MarkerGaps {
    gaps: HashMap<usize, MarkerGap>,
    /// Where the rows that a wrap begins start (user space), by line.
    lefts: HashMap<usize, f64>,
    /// How far apart the rows of one item are, when the paragraph has items: its items stand
    /// farther apart, and a row a wrap begins is none.
    pitch: Option<f64>,
}

impl MarkerGaps {
    /// How much wider than its spaces the gap of a row of `line` is: only the line's first row
    /// (`hard`) has one.
    pub(super) fn extra(&self, hard: bool, line: usize) -> f64 {
        self.gaps.get(&line).filter(|_| hard).map_or(0.0, |gap| gap.extra)
    }

    /// Sets the rows that wrap in as far as the text after the marker stands.
    pub(super) fn widen(&self, hangs: &mut [Option<f64>]) {
        for (line, gap) in &self.gaps {
            if let Some(Some(hang)) = hangs.get_mut(*line) {
                *hang += gap.extra;
            }
        }
    }

    /// Where a row that a wrap began in `line` starts (user space): under its item's text, or
    /// under its first row where the edit took the item's marker or the space after it away.
    pub(super) fn wrapped_left(&self, soft: bool, line: usize) -> Option<f64> {
        self.lefts.get(&line).copied().filter(|_| soft)
    }

    /// The gap in each row that opens an item: the places of its spaces in the row, and how much
    /// wider than they it is. A row holds the characters `ranges` of the draft, is of the draft's
    /// line `lines`, and is one a wrap began where `soft`.
    pub(super) fn in_rows(&self, soft: &[bool], lines: &[usize], ranges: &[std::ops::Range<usize>]) -> Vec<Option<RowGap>> {
        let rows = soft.iter().zip(lines).zip(ranges);
        rows.map(|((soft, line), range)| {
            let gap = self.gaps.get(line).filter(|_| !soft)?;
            let within = |at: usize| at.checked_sub(range.start);
            Some(RowGap { spaces: within(gap.spaces.start)?..within(gap.spaces.end)?, extra: gap.extra, inline: gap.inline })
        })
        .collect()
    }
}

/// See [`MarkerGaps::in_rows`].
pub(super) struct RowGap {
    pub(super) spaces: std::ops::Range<usize>,
    extra: f64,
    inline: bool,
}

/// How wide each row is, with the gap after its marker.
pub(super) fn measured_rows(
    rows: &[Vec<StyledChar>],
    gaps: &[Option<RowGap>],
    measure: &impl Fn(&[StyledChar]) -> Result<f64, EditError>,
) -> Result<Vec<f64>, EditError> {
    let extra = |row: usize| gaps.get(row).and_then(Option::as_ref).map_or(0.0, |gap| gap.extra);
    rows.iter().enumerate().map(|(r, row)| Ok(measure(row)? + extra(r))).collect()
}

/// Where the run that starts at `pos` and would end at `end` ends: at the gap of a marker that the
/// source had in one run with its text, when that gap is inside the run, so that the row is drawn
/// on from a place of its own after the gap. Other markers are runs of their own already.
pub(super) fn run_end(gap: Option<&RowGap>, pos: usize, end: usize) -> usize {
    gap.filter(|gap| gap.inline).map(|gap| gap.spaces.start).filter(|at| pos < *at && *at < end).unwrap_or(end)
}

/// How far to move on before drawing the run at `pos` of a row: between a marker's run and its
/// text's, before or after the spaces, by the rest of the source's gap (once: `gap` is taken). A
/// justified row does not widen those spaces with its word gaps (`stretch` each).
pub(super) fn step_over(gap: &mut Option<&RowGap>, pos: usize, stretch: f64) -> f64 {
    gap.take_if(|gap| pos >= gap.spaces.start).map_or(0.0, |gap| gap.extra - stretch * gap.spaces.len() as f64)
}

/// The gaps of the draft's lines, by line, that open with a marker of the source and a space.
/// `origins` gives the character of the editor text each character of the draft is. A line whose
/// marker the edit put there (a new item) is set like a source row with the same marker.
pub(super) fn marker_gaps(
    block: &TextBlock,
    lines: &[TextLine],
    chars: &[StyledChar],
    origins: &[Option<usize>],
    measure: &impl Fn(&[StyledChar]) -> Result<f64, EditError>,
) -> Result<MarkerGaps, EditError> {
    let mut markers: Vec<Marker> = block.rows.iter().filter_map(|row| row_marker(block, row, lines)).collect();
    if markers.is_empty() {
        markers.extend(bare_arrow_marker(block, lines));
    }
    let mut gaps = HashMap::new();
    let mut lefts = HashMap::new();
    let Some(first) = markers.first() else { return Ok(MarkerGaps::default()) };
    let wrapped = block.wrapped_rows();
    let pitch = Some(item_pitch(block, lines, &wrapped, first.left));
    // The source's own row that a wrap began under an item's first row, when it has one.
    let under_item = |r: &usize| wrapped.get(*r) == Some(&true) && block.rows.get(r - 1).is_some_and(|row| row_marker(block, row, lines).is_some());
    let first_wrapped = (1..block.rows.len()).find(under_item).and_then(|r| block.rows.get(r));
    let hung = first_wrapped.and_then(|row| row.iter().filter_map(|i| lines.get(*i)).map(TextLine::visible_left).reduce(f64::min));
    let mut start = 0;
    for (number, line) in chars.split(|c| c.0 == '\n').enumerate() {
        let from = start + line.iter().take_while(|c| c.0 == ' ').count();
        let word = opening_word(line.iter().skip(from - start).map(|c| c.0));
        let at = from + word.chars().count();
        let spaces = at..at + chars.iter().skip(at).take_while(|c| c.0 == ' ').count();
        start += line.len() + 1;
        let own = origins.get(from).copied().flatten();
        // An item whose marker, or the space after it, the edit took away.
        let bare = |m: &Marker| {
            let marked = word.starts_with(&m.text) && own == Some(m.at);
            let width = if marked { measure(&chars[from..from + m.text.chars().count()])? } else { 0.0 };
            Ok::<f64, EditError>(m.start + width)
        };
        if let Some(m) = own.and_then(|own| markers.iter().find(|m| (m.at..m.end).contains(&own))) {
            lefts.insert(number, bare(m)?);
        }
        let same = || markers.iter().filter(|m| m.text == word);
        // A new item of a numbered list has a number no source row has ("6." typed under "5."):
        // it is set like the paragraph's other numbers.
        let numbered = |text: &str| is_marker(text) && text.starts_with(|c: char| c.is_ascii_digit());
        let kin = || markers.iter().find(|m| numbered(&m.text) && numbered(&word));
        let Some(marker) = same().find(|m| Some(m.at) == own).or_else(|| same().next()).or_else(kin) else { continue };
        // As wide as the source's spaces are here: one typed behind them moves the text on. After
        // a zero-width space there may be none (Google Docs, where the text stands close to a
        // wide number: "14.\u{200B}Checking"): the gap is then all there is between the two.
        let spaced = match chars.get(at).filter(|_| !spaces.is_empty()) {
            Some(space) => measure(&vec![space.clone(); marker.spaces])?,
            None if word.ends_with('\u{200B}') => 0.0,
            None => continue,
        };
        // A gap set inside the run may be narrower than its space (Google Docs puts the text of
        // "10." where that of "1." is): the text then starts that much before the space ends.
        let extra = marker.gap - spaced;
        let extra = if marker.inline || word.ends_with('\u{200B}') { extra } else { extra.max(0.0) };
        // Only between two runs, where the row is drawn on from a place of its own.
        let parted = match (chars.get(at.saturating_sub(1)), chars.get(spaces.end).filter(|c| c.0 != '\n')) {
            (Some(marker), Some(text)) => (marker.1, &marker.2) != (text.1, &text.2),
            _ => false,
        };
        if parted || marker.inline {
            gaps.insert(number, MarkerGap { spaces, extra, inline: marker.inline });
            lefts.insert(number, hung.unwrap_or(marker.left));
        }
    }
    Ok(MarkerGaps { gaps, lefts, pitch })
}

/// How far apart the rows of one item are: as in the paragraph's own wrapped rows, else as the
/// nearest rows of the page at the items' text's edge `left`, in its size, that follow each other
/// with no marker between them (the paragraph read from a lesson book's list has only the items'
/// first rows), else a font's usual leading.
fn item_pitch(block: &TextBlock, lines: &[TextLine], wrapped: &[bool], left: f64) -> f64 {
    let base = |row: &[usize]| row.iter().filter_map(|i| lines.get(*i)).max_by_key(|l| l.text.chars().count()).map(|l| l.baseline()[1]);
    let rows = block.rows.windows(2).zip(wrapped.iter().skip(1)).filter(|(_, wrapped)| **wrapped);
    let own = rows.filter_map(|(pair, _)| Some(base(pair.first()?)? - base(pair.get(1)?)?)).filter(|d| *d > 0.0).reduce(f64::min);
    let size = block.size.max(1.0);
    let level = |a: &TextLine, b: &TextLine| (a.baseline()[1] - b.baseline()[1]).abs() < size * 0.3;
    let at_edge = |l: &&TextLine| l.upright() && (l.visible_left() - left).abs() < 1.0 && (l.size - size).abs() < 0.1 && !l.text.trim().is_empty();
    let marked = |l: &TextLine| lines.iter().any(|m| level(m, l) && m.rect[2] < l.visible_left() + 1.0 && l.rect[0] - m.rect[2] < size * 3.0);
    let apart = || {
        let texts: Vec<&TextLine> = lines.iter().filter(at_edge).collect();
        let below = texts.iter().filter(|l| !marked(l));
        let steps = below.flat_map(|b| texts.iter().map(|a| a.baseline()[1] - b.baseline()[1]));
        steps.filter(|d| *d > size * 0.9 && *d < size * 2.0).reduce(f64::min)
    };
    own.or_else(apart).unwrap_or(size * 1.2)
}

/// The rows a rewrite draws, as its wrap made them.
pub(super) struct DraftRows<'a> {
    /// Whether a wrap began each row.
    pub(super) soft: &'a [bool],
    /// The draft's line each is of.
    pub(super) lines: &'a [usize],
    /// The source row that lines the edit left alone open with, by line.
    pub(super) own: &'a HashMap<usize, usize>,
}

impl MarkerGaps {
    /// How far each row of a paragraph with items is above the next one, and whether it is set by
    /// the row above it, not where the source's row of its number was: a row that a wrap adds to an
    /// item is a row's step under it, and the items below keep their distance from what is above
    /// them. `None` for a paragraph without items. `step` is how far a source row is above the next.
    pub(super) fn steps(&self, block: &TextBlock, rows: &DraftRows, step: impl Fn(usize) -> f64) -> Option<(Vec<f64>, Vec<bool>)> {
        let pitch = self.pitch?;
        let wrapped = block.wrapped_rows();
        let opening: Vec<usize> = (0..block.rows.len()).filter(|r| wrapped.get(*r) != Some(&true)).collect();
        // The source row each row is: the one its line opens with, or the next one a wrap began.
        let mut from: Vec<Option<usize>> = Vec::with_capacity(rows.lines.len());
        for (soft, line) in rows.soft.iter().zip(rows.lines) {
            let above = from.last().copied().flatten();
            from.push(if *soft {
                above.map(|r| r + 1).filter(|r| wrapped.get(*r) == Some(&true))
            } else {
                rows.own.get(line).or_else(|| opening.get(*line)).copied()
            });
        }
        let steps = (0..from.len()).map(|r| match (from.get(r + 1).copied().flatten(), rows.soft.get(r + 1)) {
            (Some(source), _) if source > 0 => step(source - 1),
            (None, Some(true)) => pitch,
            _ => step(r),
        });
        let mut set = false;
        let chained = from.iter().enumerate().map(|(r, source)| {
            set |= *source != Some(r);
            set
        });
        Some((steps.collect(), chained.collect()))
    }
}
