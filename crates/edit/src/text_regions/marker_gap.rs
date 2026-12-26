//! The gap between a list item's bullet or number and its text (Dokuman).
//!
//! A book sets the two apart by placing them, with no space or tab in between that is as wide as
//! the gap: the paragraph's text has a space there, and a row drawn anew had only that space's
//! width, so the item's text jumped towards its bullet at the first letter typed or deleted.
use super::styled::StyledChar;
use super::{EditError, HashMap, TextBlock, TextLine};

/// A row of the source that opens with a marker: the marker, where the text after it starts from
/// the marker's end and past how many spaces, and where the marker is in the paragraph's editor
/// text (in characters).
struct Marker {
    text: String,
    gap: f64,
    spaces: usize,
    at: usize,
}

/// Whether `text` is a list marker: one sign that is no letter or digit, or up to three digits or
/// one letter with a point or a bracket after them.
fn is_marker(text: &str) -> bool {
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
    let mut runs = row.iter().filter_map(|i| Some((*i, lines.get(*i)?))).filter(|(_, l)| !l.text.trim().is_empty() || l.text.contains('\t'));
    let ((index, marker), (_, body)) = (runs.next()?, runs.next()?);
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
    let spaces = block.editor_text.chars().skip(at + text.chars().count()).take_while(|c| *c == ' ').count();
    Some(Marker { text: text.to_owned(), gap: body.visible_left() - end, spaces, at })
}

/// The gap of a draft line's marker: the spaces it is drawn with (their places in the draft) and how
/// much wider than they the source's is.
struct MarkerGap {
    spaces: std::ops::Range<usize>,
    extra: f64,
}

/// The gaps of the draft's lines that open an item, by line; see [`marker_gaps`].
#[derive(Default)]
pub(super) struct MarkerGaps(HashMap<usize, MarkerGap>);

impl MarkerGaps {
    /// How much wider than its spaces the gap of a row of `line` is: only the line's first row
    /// (`hard`) has one.
    pub(super) fn extra(&self, hard: bool, line: usize) -> f64 {
        self.0.get(&line).filter(|_| hard).map_or(0.0, |gap| gap.extra)
    }

    /// Sets the rows that wrap in as far as the text after the marker stands.
    pub(super) fn widen(&self, hangs: &mut [Option<f64>]) {
        for (line, gap) in &self.0 {
            if let Some(Some(hang)) = hangs.get_mut(*line) {
                *hang += gap.extra;
            }
        }
    }

    /// The gap in each row that opens an item: the places of its spaces in the row, and how much
    /// wider than they it is. A row holds the characters `ranges` of the draft, is of the draft's
    /// line `lines`, and is one a wrap began where `soft`.
    pub(super) fn in_rows(&self, soft: &[bool], lines: &[usize], ranges: &[std::ops::Range<usize>]) -> Vec<Option<RowGap>> {
        let rows = soft.iter().zip(lines).zip(ranges);
        rows.map(|((soft, line), range)| {
            let gap = self.0.get(line).filter(|_| !soft)?;
            let within = |at: usize| at.checked_sub(range.start);
            Some(RowGap { spaces: within(gap.spaces.start)?..within(gap.spaces.end)?, extra: gap.extra })
        })
        .collect()
    }
}

/// See [`MarkerGaps::in_rows`].
pub(super) struct RowGap {
    pub(super) spaces: std::ops::Range<usize>,
    extra: f64,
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
    let markers: Vec<Marker> = block.rows.iter().filter_map(|row| row_marker(block, row, lines)).collect();
    let mut gaps = HashMap::new();
    if markers.is_empty() {
        return Ok(MarkerGaps(gaps));
    }
    let mut start = 0;
    for (number, line) in chars.split(|c| c.0 == '\n').enumerate() {
        let from = start + line.iter().take_while(|c| c.0 == ' ').count();
        let word: String = line.iter().skip(from - start).take_while(|c| !c.0.is_whitespace()).map(|c| c.0).collect();
        let at = from + word.chars().count();
        let spaces = at..at + chars.iter().skip(at).take_while(|c| c.0 == ' ').count();
        start += line.len() + 1;
        let own = origins.get(from).copied().flatten();
        let same = || markers.iter().filter(|m| m.text == word);
        let Some(marker) = same().find(|m| Some(m.at) == own).or_else(|| same().next()) else { continue };
        // As wide as the source's spaces are here: one typed behind them moves the text on.
        let Some(space) = chars.get(at).filter(|_| !spaces.is_empty()) else { continue };
        let extra = marker.gap - measure(&vec![space.clone(); marker.spaces])?;
        // Only between two runs, where the row is drawn on from a place of its own.
        let parted = match (chars.get(at.saturating_sub(1)), chars.get(spaces.end).filter(|c| c.0 != '\n')) {
            (Some(marker), Some(text)) => (marker.1, &marker.2) != (text.1, &text.2),
            _ => false,
        };
        if parted && extra > 0.01 {
            gaps.insert(number, MarkerGap { spaces, extra });
        }
    }
    Ok(MarkerGaps(gaps))
}
