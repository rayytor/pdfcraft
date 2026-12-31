//! What tells one row's typography from the next one's, whatever inline styles are inside each.

use super::TextLine;

fn family(line: &TextLine) -> String {
    const SUFFIXES: [&str; 16] = [
        "bolditalic",
        "boldoblique",
        "semibold",
        "demibold",
        "regular",
        "boldit",
        "italic",
        "oblique",
        "medium",
        "light",
        "bold",
        "roman",
        "psmt",
        "mt",
        "ps",
        "it",
    ];
    let mut key = pdfcraft_fonts::embedding::face_key(&line.base_font);
    // Weight and style suffixes stack (TimesNewRomanPS-BoldMT), so strip until none is left.
    while let Some(base) = SUFFIXES.iter().find_map(|suffix| key.strip_suffix(suffix)).filter(|base| !base.is_empty()) {
        key = base.to_owned();
    }
    key
}

/// Whether the widest runs of two rows are of about one size: neither under 0.65 of the other.
pub(super) fn sizes_agree(previous: &[usize], next: &[usize], lines: &[TextLine]) -> bool {
    let widest = |row: &[usize]| {
        row.iter().filter_map(|index| lines.get(*index)).max_by(|a, b| (a.rect[2] - a.rect[0]).total_cmp(&(b.rect[2] - b.rect[0]))).map(|l| l.size)
    };
    widest(previous).zip(widest(next)).is_some_and(|(a, b)| a.min(b) >= a.max(b) * 0.65)
}

/// Whether two rows have a font family in common, in any of their runs: a row opening with a bold
/// word goes on in the family of the row's rest. A row in one of the generated stand-in faces holds
/// letters the paragraph's own font lacks; the edit chose that face, so it is no change of family.
pub(super) fn share_family(previous: &[usize], next: &[usize], lines: &[TextLine]) -> bool {
    let runs = |row: &[usize]| row.iter().filter_map(|index| lines.get(*index)).filter(|l| !l.text.trim().is_empty()).collect::<Vec<_>>();
    let (above, below) = (runs(previous), runs(next));
    let same = |a: &TextLine, b: &TextLine| a.base_font == b.base_font || family(a) == family(b);
    above.iter().chain(&below).any(|l| l.face.is_some()) || above.iter().any(|a| below.iter().any(|b| same(a, b)))
}
