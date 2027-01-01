use super::interp::{Carry, interpret};
use super::lines::{content_streams, joined, page_dict, reading_lines, rewritten_contents, show_side_effects, splice, text_lines};
use super::rewrite::{LineEdit, coincident_ops, rewrite_block};
use super::{Document, EditError, HashMap, Object, Op, ParagraphSettings, TextLine, page_blocks, regions};

/// An editable text region: adjacent runs on visual rows, followed by aligned rows.
/// A region may contain several source fonts, sizes, colours and weights.
#[derive(Clone, Debug, PartialEq)]
pub struct TextBlock {
    /// The lines' text joined with spaces (lines that ended in a hyphen are joined directly).
    pub text: String,
    pub rect: [f64; 4],
    pub base_font: String,
    pub size: f64,
    pub bold: bool,
    pub italic: bool,
    /// The text fill colour as RGB, used by the visual editor and preserved when no colour
    /// override is requested.
    pub color: [f64; 3],
    /// Counterclockwise baseline angle in page user space, in degrees.
    pub rotation: f64,
    /// Indexes into [`text_lines`].
    pub lines: Vec<usize>,
    /// Visual rows; each contains indexes into [`text_lines`], including mixed-style runs.
    pub rows: Vec<Vec<usize>>,
    /// Text for the inline editor, with a newline only between visual rows.
    pub editor_text: String,
    /// What a width change reflows. A wrap rejoins with a space; a break that was typed, or a
    /// short line that still had room for the next word, stays a newline.
    pub reflow_text: String,
    /// For each byte of `reflow_text`, the byte of `editor_text` it is; `None` for a space a wrap
    /// put between two rows. Empty when not known: then `reflow_text` maps only where it is
    /// `editor_text` itself.
    pub reflow_origin: Vec<Option<usize>>,
    /// Byte ranges in `editor_text` and their source line indexes.
    pub spans: Vec<(std::ops::Range<usize>, usize)>,
    /// Every line is invisible text (rendering mode 3): an OCR layer over a scanned image, whose
    /// pixels show the words. A rewrite draws the new text visibly, on top of the page when
    /// the scan is drawn after it (see [`BlockStyle::cover`]).
    pub invisible: bool,
    /// Its last empty row (its text ends with line ends) hangs: it stands where the text of a list
    /// item does, a bullet or number's width in from the paragraph's left edge, as an item whose
    /// marker was taken away (Dokuman). See [`BlockStyle::blank_hang`].
    pub blank_hang: bool,
    /// The height of the last empty row in points, when it is taller than a row of the paragraph:
    /// [`BlockStyle::blank_gap`]; 0 when it has none of its own.
    pub blank_gap: f64,
    /// The paragraph's number, when its rows carry one (`/PCPara`, see `text/ids.rs`): it stays
    /// the same paragraph's through edits, a save and a reopening.
    pub id: Option<u64>,
    /// Its settings (alignment, edges, row step), when its rows carry them beside the number: as
    /// they were read off the page when it was numbered, or asked for since (`text/settings.rs`).
    pub settings: Option<ParagraphSettings>,
}

impl BlockStyle {
    /// How many of [`BlockStyle::rows_made`] the page does not show as empty rows at the end of
    /// `source`: the rest are in its text already, and its own room.
    pub(crate) fn rows_unseen(&self, source: &TextBlock) -> usize {
        self.rows_made.saturating_sub(source.editor_text[source.editor_text.trim_end().len()..].matches('\n').count())
    }
}

impl TextBlock {
    /// The one size a rewrite and the editor set an OCR phrase in, in place of each word's own
    /// (#3313): the block's size, which for invisible text is its words' median. `None` for
    /// visible text, whose runs keep their sizes.
    pub fn phrase_size(&self) -> Option<f64> {
        (self.invisible && self.size.is_finite() && self.size > 0.0).then_some(self.size)
    }

    /// Whether `draft` says what the paragraph says, give or take space around it. Spacing inside
    /// it has to match: a typed second space is a change.
    pub fn same_words(&self, draft: &str) -> bool {
        draft.trim() == self.editor_text.trim()
    }

    /// Preserve styles outside the changed ranges; inserted characters inherit the surrounding
    /// source run. The texts are aligned word by word, so words left untouched between two edits
    /// keep their own runs (#2198); past [`MAX_CHANGED_WORDS`] the draft counts as one change.
    /// Byte ranges are always UTF-8 boundaries. Linear time, including large edits.
    pub fn edited_spans(&self, draft: &str) -> Vec<(std::ops::Range<usize>, usize)> {
        if self.editor_text.len() > 4_000_000 || draft.len() > 4_000_000 {
            return vec![(0..draft.len(), self.lines.first().copied().unwrap_or(0))];
        }
        let editor: Vec<_> = self.editor_text.chars().collect();
        let new: Vec<_> = draft.char_indices().collect();
        let chars: Vec<_> = new.iter().map(|(_, c)| *c).collect();
        let editor_sources = self.char_sources();
        let slices = |text: &[char]| words(text).into_iter().map(|w| text.get(w).unwrap_or_default().to_vec()).collect::<Vec<_>>();
        let new_words = slices(&chars);
        // The draft is aligned with the editor text, or with the reflow text when that takes fewer
        // changes: Dokuman edits the reflow text, where every row break of the editor text (and
        // the hyphen of a word a wrap split) is gone, and a long paragraph's row breaks alone
        // passed the limit, so the whole draft took one run's style (italics lost).
        let mut candidates = vec![(editor.clone(), editor_sources.clone())];
        if let Some(reflow) = reflow_sources(&editor, &editor_sources, &self.reflow_text) {
            candidates.push(reflow);
        }
        let changes = |script: &[Step]| script.iter().filter(|s| **s != Step::Keep).count();
        let best = candidates
            .into_iter()
            .map(|(old, original)| {
                let old_words = slices(&old);
                let script = edit_script(&old_words, &new_words, MAX_CHANGED_WORDS);
                (old, original, old_words, script)
            })
            // Past the limit both texts count as one change: the one the draft shares most of its
            // beginning and end with then keeps the styles of the letters around the change (the
            // editor text, row breaks and all, shared little with a draft of rejoined rows, and
            // every word took the style of the first one).
            .min_by_key(|(old, _, _, script)| {
                let prefix = old.iter().zip(&chars).take_while(|(a, b)| a == b).count();
                let suffix = old.iter().rev().zip(chars.iter().rev()).take(old.len().min(chars.len()) - prefix).take_while(|(a, b)| a == b).count();
                (script.as_deref().map_or(usize::MAX, changes), std::cmp::Reverse(prefix + suffix))
            });
        let Some((old, original, old_words, script)) = best else { return Vec::new() };
        let mut sources = Vec::with_capacity(new.len());
        match script {
            Some(script) => {
                // `(o, n)`: where the current change starts in the old and new text; `(x, y)`: where it ends.
                let ((mut o, mut n), (mut x, mut y)) = ((0, 0), (0, 0));
                let (mut a, mut b) = (old_words.iter(), new_words.iter());
                for step in script {
                    match step {
                        Step::Keep => {
                            replaced(&original, o, old.get(o..x).unwrap_or_default(), chars.get(n..y).unwrap_or_default(), &mut sources);
                            let len = a.next().map_or(0, Vec::len);
                            b.next();
                            sources.extend(original.get(x..x.saturating_add(len)).unwrap_or_default());
                            (x, y) = (x.saturating_add(len), y.saturating_add(len));
                            (o, n) = (x, y);
                        }
                        Step::Delete => x = x.saturating_add(a.next().map_or(0, Vec::len)),
                        Step::Insert => y = y.saturating_add(b.next().map_or(0, Vec::len)),
                    }
                }
                replaced(&original, o, old.get(o..x).unwrap_or_default(), chars.get(n..y).unwrap_or_default(), &mut sources);
            }
            None => replaced(&original, 0, &old, &chars, &mut sources),
        }
        let fallback = original.first().copied().unwrap_or(0);
        let mut result: Vec<(std::ops::Range<usize>, usize)> = Vec::new();
        for (i, (byte, ch)) in new.iter().enumerate() {
            let source = sources.get(i).copied().unwrap_or(fallback);
            let end = byte.saturating_add(ch.len_utf8());
            if let Some((range, _)) = result.last_mut().filter(|(_, prev)| *prev == source) {
                range.end = end;
            } else {
                result.push((*byte..end, source));
            }
        }
        result
    }
}

/// The reflow text's characters, each with the source run of the editor text's character it is
/// (`editor`, `sources`): a wrap's line break is a space, or nothing after the space a row ends
/// in; spaces a row ends in past the first, and a hyphen a wrap split a word at, are gone. `None`
/// when `reflow` isn't `editor` read that way.
fn reflow_sources(editor: &[char], sources: &[usize], reflow: &str) -> Option<(Vec<char>, Vec<usize>)> {
    let reflow: Vec<char> = reflow.chars().collect();
    let mut out = Vec::with_capacity(reflow.len());
    let (mut i, mut j) = (0, 0);
    while let Some(&e) = editor.get(i) {
        let r = reflow.get(j).copied();
        if Some(e) == r || (e == '\n' && r == Some(' ')) {
            out.push(sources.get(i).copied().unwrap_or(0));
            (i, j) = (i + 1, j + 1);
        } else if e == '\n'
            || (e == ' ' && editor.get(i..).unwrap_or_default().iter().take_while(|c| **c != '\n').all(|c| *c == ' '))
            || crate::text::indent_space(editor, i)
        {
            i += 1;
        } else if e == '-' && editor.get(i + 1) == Some(&'\n') {
            i += 2;
        } else {
            return None;
        }
    }
    (j == reflow.len()).then_some((reflow, out))
}

/// Changed words [`TextBlock::edited_spans`] aligns before it treats the draft as one change.
/// Myers' diff costs O((N + M) · D), so bounding D keeps it linear.
const MAX_CHANGED_WORDS: usize = 64;

/// `text` split into words, each with the whitespace after it, as char ranges.
fn words(text: &[char]) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let mut start = 0;
    for (i, pair) in text.windows(2).enumerate() {
        if let [a, b] = pair
            && a.is_whitespace()
            && !b.is_whitespace()
        {
            out.push(start..i + 1);
            start = i + 1;
        }
    }
    if start < text.len() {
        out.push(start..text.len());
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    Keep,
    Delete,
    Insert,
}

/// Myers' shortest edit script from `a` to `b`, or `None` when it takes more than `max` steps.
fn edit_script<T: PartialEq>(a: &[T], b: &[T], max: usize) -> Option<Vec<Step>> {
    let (n, m) = (a.len() as isize, b.len() as isize);
    let max = max.min(a.len().saturating_add(b.len())) as isize;
    // Furthest x reached on each diagonal k = x - y, stored at k + max + 1.
    let at = |v: &[isize], k: isize| usize::try_from(k + max + 1).ok().and_then(|i| v.get(i).copied()).unwrap_or(0);
    let mut v = vec![0isize; (2 * max + 3) as usize];
    let mut trace = Vec::new();
    for d in 0..=max {
        trace.push(v.clone());
        for k in (-d..=d).step_by(2) {
            let down = k == -d || (k != d && at(&v, k - 1) < at(&v, k + 1));
            let mut x = if down { at(&v, k + 1) } else { at(&v, k - 1) + 1 };
            let mut y = x - k;
            while x < n && y < m && a.get(x as usize) == b.get(y as usize) {
                x += 1;
                y += 1;
            }
            if let Some(slot) = usize::try_from(k + max + 1).ok().and_then(|i| v.get_mut(i)) {
                *slot = x;
            }
            if x >= n && y >= m {
                return Some(backtrack(&trace, n, m, max));
            }
        }
    }
    None
}

/// For each of `old`'s words, the index in `new` of the word it stays as in the shortest edit from
/// one to the other (`None` when it goes), or `None` overall past [`MAX_CHANGED_WORDS`] changes.
pub(crate) fn kept_words<T: PartialEq>(old: &[T], new: &[T]) -> Option<Vec<Option<usize>>> {
    let mut kept = vec![None; old.len()];
    let (mut o, mut n) = (0usize, 0usize);
    for step in edit_script(old, new, MAX_CHANGED_WORDS)? {
        if step == Step::Keep
            && let Some(slot) = kept.get_mut(o)
        {
            *slot = Some(n);
        }
        o = o.saturating_add(usize::from(step != Step::Insert));
        n = n.saturating_add(usize::from(step != Step::Delete));
    }
    Some(kept)
}

/// Walk Myers' saved frontiers back from the end to the edit script.
fn backtrack(trace: &[Vec<isize>], n: isize, m: isize, max: isize) -> Vec<Step> {
    let at = |v: &[isize], k: isize| usize::try_from(k + max + 1).ok().and_then(|i| v.get(i).copied()).unwrap_or(0);
    let mut steps = Vec::new();
    let (mut x, mut y) = (n, m);
    for (d, v) in trace.iter().enumerate().rev() {
        let (d, k) = (d as isize, x - y);
        let prev_k = if k == -d || (k != d && at(v, k - 1) < at(v, k + 1)) { k + 1 } else { k - 1 };
        let prev_x = at(v, prev_k);
        let prev_y = prev_x - prev_k;
        while x > prev_x && y > prev_y {
            steps.push(Step::Keep);
            x -= 1;
            y -= 1;
        }
        if d > 0 {
            steps.push(if x == prev_x { Step::Insert } else { Step::Delete });
        }
        (x, y) = (prev_x, prev_y);
    }
    steps.reverse();
    steps
}

/// `old`, at char `at` of the source, became `new`: characters kept at either end keep their
/// runs, and the rest inherit the run just before the change (or the first one it replaces).
fn replaced(original: &[usize], at: usize, old: &[char], new: &[char], out: &mut Vec<usize>) {
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let suffix = old.iter().rev().zip(new.iter().rev()).take(old.len().min(new.len()).saturating_sub(prefix)).take_while(|(a, b)| a == b).count();
    let start = at.saturating_add(prefix);
    let inherited = start.checked_sub(1).and_then(|i| original.get(i)).or_else(|| original.get(start)).copied().unwrap_or(0);
    for i in 0..new.len() {
        let source = if i < prefix {
            original.get(at.saturating_add(i)).copied()
        } else if i >= new.len().saturating_sub(suffix) {
            original.get(at.saturating_add(old.len()).saturating_sub(new.len() - i)).copied()
        } else {
            Some(inherited)
        };
        out.push(source.unwrap_or(inherited));
    }
}

/// Byte ranges of a paragraph's text and the source run (an index into [`text_lines`]) each one
/// keeps the style of, in order ([`TextBlock::spans`], [`BlockStyle::sources`]).
pub type RunSources = Vec<(std::ops::Range<usize>, usize)>;

impl TextBlock {
    /// The source run (an index into [`text_lines`]) of each character of `editor_text`. A
    /// character no span covers (the line break between two rows, a space put between two runs)
    /// belongs to the run that follows it.
    fn char_sources(&self) -> Vec<usize> {
        let mut original = Vec::with_capacity(self.editor_text.len());
        let mut span = 0;
        for (byte, _) in self.editor_text.char_indices() {
            while self.spans.get(span).is_some_and(|(r, _)| byte >= r.end) {
                span += 1;
            }
            original.push(self.spans.get(span).or_else(|| self.spans.last()).map_or(0, |(_, i)| *i));
        }
        original
    }

    /// The paragraph's text with each of `ranges` (byte ranges in `editor_text`, where the find
    /// bar finds them, in order and not overlapping) put in `with`, and the source run each byte
    /// range of the result keeps the style of ([`BlockStyle::sources`]): every character outside
    /// the ranges its own, a replacement the run of the first character it replaces. The text is
    /// `reflow_text`, as typing changes it: a row a wrap began goes on from the row before it, so
    /// the paragraph rewraps and a justified row stays justified (only a break the paragraph had
    /// stays a line end). Spaces a replacement puts side by side become one (deleting a word
    /// leaves one space between its neighbours), while a run of spaces the paragraph already had
    /// stays, since the rewrite keeps every space typed. `None` when a range is out of order,
    /// overlaps another or does not fall on character boundaries.
    pub fn replaced(&self, ranges: &[std::ops::Range<usize>], with: &str) -> Option<(String, RunSources)> {
        let mut end = 0;
        for r in ranges {
            if r.start < end || r.start >= r.end || self.editor_text.get(r.clone()).is_none() {
                return None;
            }
            end = r.end;
        }
        match self.reflowed(ranges) {
            Some((ranges, sources)) => replace_in(&self.reflow_text, &sources, &ranges, with),
            None => replace_in(&self.editor_text, &self.char_sources(), ranges, with),
        }
    }

    /// For each of its rows, whether a wrap began it: the row goes on from the one before it in
    /// `reflow_text`. All `false` (lines of their own) where that is not known.
    pub(crate) fn wrapped_rows(&self) -> Vec<bool> {
        let mut wrapped = vec![false; self.rows.len()];
        if self.reflow_origin.len() != self.reflow_text.len() {
            return wrapped;
        }
        let kept: std::collections::HashSet<usize> = self.reflow_origin.iter().flatten().copied().collect();
        for (row, (at, _)) in self.editor_text.match_indices('\n').enumerate() {
            if let Some(flag) = wrapped.get_mut(row + 1) {
                *flag = !kept.contains(&at);
            }
        }
        wrapped
    }

    /// `ranges` of `editor_text` as ranges of `reflow_text`, and the source run of each character
    /// of `reflow_text` (a wrap's space: the run that follows it). A range that starts or ends on
    /// what the reflow left out (a row's end hyphen or spaces, a line end) takes in the spaces the
    /// wrap put there. `None` when it isn't known which bytes are which.
    fn reflowed(&self, ranges: &[std::ops::Range<usize>]) -> Option<(Vec<std::ops::Range<usize>>, Vec<usize>)> {
        let identity: Vec<Option<usize>>;
        let origin = if self.reflow_origin.len() == self.reflow_text.len() {
            &self.reflow_origin
        } else if self.reflow_text == self.editor_text {
            identity = (0..self.editor_text.len()).map(Some).collect();
            &identity
        } else {
            return None;
        };
        let editor_sources = self.char_sources();
        let editor_chars: Vec<usize> = self.editor_text.char_indices().map(|(byte, _)| byte).collect();
        let source_at = |byte: usize| editor_chars.binary_search(&byte).ok().and_then(|k| editor_sources.get(k).copied());
        let mut sources: Vec<Option<usize>> =
            self.reflow_text.char_indices().map(|(byte, _)| origin.get(byte).copied().flatten().and_then(source_at)).collect();
        let mut next = None;
        for source in sources.iter_mut().rev() {
            match source {
                Some(s) => next = Some(*s),
                None => *source = next,
            }
        }
        let last = sources.iter().rev().find_map(|s| *s).unwrap_or(0);
        let sources = sources.into_iter().map(|s| s.unwrap_or(last)).collect();
        // Where editor byte `at` is in the reflow text, if it was kept.
        let kept = |at: usize| origin.iter().position(|o| *o == Some(at));
        let mapped = ranges
            .iter()
            .map(|r| {
                let start = kept(r.start).unwrap_or_else(|| origin.iter().rposition(|o| o.is_some_and(|o| o < r.start)).map_or(0, |k| k + 1));
                let end = match r.end.checked_sub(1).and_then(kept) {
                    Some(k) => k + 1,
                    None => origin.iter().position(|o| o.is_some_and(|o| o >= r.end)).unwrap_or(self.reflow_text.len()),
                };
                start..end.max(start)
            })
            .collect::<Vec<_>>();
        let on_chars = mapped.iter().all(|r| self.reflow_text.get(r.clone()).is_some());
        let in_order = mapped.windows(2).all(|w| w[0].end <= w[1].start);
        (on_chars && in_order).then_some((mapped, sources))
    }
}

/// `text` with each of `ranges` put in `with`; `sources` gives the source run of each character
/// of `text`. See [`TextBlock::replaced`].
fn replace_in(text: &str, sources: &[usize], ranges: &[std::ops::Range<usize>], with: &str) -> Option<(String, RunSources)> {
    // One run per stretch of the result: a piece from the same run right after it joins it.
    fn extend(spans: &mut Vec<(std::ops::Range<usize>, usize)>, start: usize, len: usize, source: usize) {
        match spans.last_mut() {
            _ if len == 0 => {}
            Some((range, last)) if *last == source && range.end == start => range.end = start.saturating_add(len),
            _ => spans.push((start..start.saturating_add(len), source)),
        }
    }
    let mut draft = String::with_capacity(text.len());
    let mut spans = Vec::new();
    let mut next = ranges.iter().peekable();
    // Right after a replacement: a space here would join one the draft ends with.
    let mut joined = false;
    let spacing = |c: char| c != '\n' && c != '\r' && paragraph_separator(c);
    for ((byte, ch), source) in text.char_indices().zip(sources.iter().copied()) {
        if let Some(r) = next.peek()
            && byte >= r.start
        {
            if byte == r.start {
                extend(&mut spans, draft.len(), with.len(), source);
                draft.push_str(with);
            }
            if byte.saturating_add(ch.len_utf8()) >= r.end {
                next.next();
                joined = true;
            }
            continue;
        }
        if std::mem::take(&mut joined) && spacing(ch) && draft.chars().next_back().is_some_and(spacing) {
            continue;
        }
        extend(&mut spans, draft.len(), ch.len_utf8(), source);
        draft.push(ch);
    }
    Some((draft, spans))
}

/// How a listing of [`text_blocks`] records a paragraph so that it can be found again.
///
/// The index of a paragraph is its position in a list regrouped from geometry on every read, so
/// an edit that merges or splits paragraphs makes the same index name another one (#2516). A key
/// names the paragraph by what it says and where it is; a paragraph that no longer exists as
/// such has no match, instead of a neighbour taking its place.
#[derive(Clone, Debug, PartialEq)]
pub struct BlockKey {
    text: String,
    rect: [f64; 4],
}

impl BlockKey {
    /// Two boxes are the same box within this many points.
    const TOLERANCE: f64 = 0.01;

    pub fn of(block: &TextBlock) -> Self {
        Self { text: block.text.clone(), rect: block.rect }
    }

    /// The paragraph's box when it was recorded (user space).
    pub fn rect(&self) -> [f64; 4] {
        self.rect
    }

    /// The paragraph in `blocks` with this text and box. `hint` is tried first, so two
    /// paragraphs drawn on top of one another are told apart by their order.
    pub fn find(&self, blocks: &[TextBlock], hint: usize) -> Option<usize> {
        let matches = |b: &TextBlock| b.text == self.text && b.rect.iter().zip(&self.rect).all(|(a, b)| (a - b).abs() <= Self::TOLERANCE);
        match blocks.get(hint) {
            Some(b) if matches(b) => Some(hint),
            _ => blocks.iter().position(matches),
        }
    }
}

/// The paragraph in `blocks` whose box overlaps `rect` the most, if any overlaps it at all. An
/// edit rewrites a paragraph in place, so this is the paragraph it became.
pub fn block_overlapping(blocks: &[TextBlock], rect: [f64; 4]) -> Option<usize> {
    // `f64::min` and `max` skip a NaN, which would make a box that isn't a number overlap anything.
    let area = |b: &TextBlock| {
        if !rect.iter().chain(&b.rect).all(|v| v.is_finite()) {
            return 0.0;
        }
        let w = b.rect[2].min(rect[2]) - b.rect[0].max(rect[0]);
        let h = b.rect[3].min(rect[3]) - b.rect[1].max(rect[1]);
        if w > 0.0 && h > 0.0 { w * h } else { 0.0 }
    };
    blocks.iter().enumerate().map(|(i, b)| (i, area(b))).filter(|(_, a)| *a > 0.0).max_by(|(_, a), (_, b)| a.total_cmp(b)).map(|(i, _)| i)
}

/// The paragraph in `blocks` that holds the run the page draws last: the one just added to it.
/// `blocks` are in reading order, so it can be any of them.
pub fn last_drawn_block(blocks: &[TextBlock]) -> Option<usize> {
    blocks.iter().enumerate().max_by_key(|(_, b)| b.lines.iter().max().copied()).map(|(i, _)| i)
}

/// The paragraphs on a page (0-based).
pub fn text_blocks(doc: &Document, page: usize) -> Result<Vec<TextBlock>, EditError> {
    let lines = text_lines(doc, page)?;
    Ok(page_blocks(doc, page, &lines))
}

/// How the page sets paragraph `block` of `page` (0-based): `Center`, `Justify` or, for right-to-left
/// text, `Right`; `None` for left-aligned text and for what is not told apart. It is what a
/// rewrite keeps by itself when no alignment is asked for, so an editor can show it. A paragraph
/// that carries its settings ([`TextBlock::settings`]) is set as they say, `Right` too.
pub fn block_alignment(doc: &Document, page: usize, block: usize) -> Result<Option<crate::added::Align>, EditError> {
    use crate::added::Align;
    let lines = text_lines(doc, page)?;
    let blocks = page_blocks(doc, page, &lines);
    let Some(b) = blocks.get(block) else { return Ok(None) };
    if b.invisible || b.rotation.abs() > 0.01 {
        return Ok(None);
    }
    if let Some(known) = b.settings {
        return Ok(Some(known.align).filter(|a| *a != Align::Left));
    }
    if crate::bidi::rtl_base(&b.editor_text) {
        return Ok(Some(Align::Right));
    }
    let Some(found) = pdfcraft_model::page(doc, page) else { return Ok(None) };
    let crop = found.crop(doc);
    if super::is_centred(b, &lines, (crop[0] + crop[2]) / 2.0, b.size) {
        return Ok(Some(Align::Center));
    }
    Ok(super::justified_edge(b, &lines).map(|_| Align::Justify))
}

/// Remove a paragraph's glyphs and its underlines for a temporary editor background. Numeric TJ adjustments
/// preserve the text matrix, so unselected text positioned relative to it stays in place.
/// Call this on a clone: it is a preview operation, not a document edit.
pub fn clear_block(doc: &mut Document, page: usize, block: usize) -> Result<(), EditError> {
    let lines = text_lines(doc, page)?;
    let blocks = page_blocks(doc, page, &lines);
    let target = blocks.get(block).ok_or_else(|| EditError::Invalid("the paragraph no longer exists".into()))?;
    let targets: Vec<&TextLine> = target.lines.iter().filter_map(|i| lines.get(*i)).collect();
    targets.iter().try_for_each(|line| line.ensure_editable())?;
    let mut drops = coincident_ops(&lines, &targets);
    drops.extend(target.lines.iter().filter_map(|i| lines.get(*i)).flat_map(|l| l.ops.iter().copied()));
    let rules: std::collections::HashSet<usize> = super::decor::rules_with(&lines, &drops).into_iter().collect();
    let p = page_dict(doc, page)?;
    let res = p.dict.get(b"Resources").and_then(|r| doc.resolve(r).as_dict().cloned()).unwrap_or_default();
    let streams = content_streams(doc, &p.dict)?;
    let pieces = joined(&streams);
    let ops = super::held::ops(&pieces);
    let shown = interpret(doc, &ops, &res, &mut HashMap::new(), &mut Carry::new(), None, None)?;
    let mut patches = HashMap::new();
    for s in shown.into_iter().filter(|s| drops.contains(&s.op)) {
        if s.state.render_mode >= 4 {
            return Err(EditError::Invalid("text used as a clipping path cannot be previewed for editing".into()));
        }
        let denominator = s.state.size * s.state.scale;
        let adjustment = if denominator != 0.0 { -1000.0 * s.advance / denominator } else { 0.0 };
        if !adjustment.is_finite() || (denominator == 0.0 && s.advance != 0.0) {
            return Err(EditError::Invalid("the paragraph's text advance cannot be previewed".into()));
        }
        let mut replacement = Vec::new();
        if let Some(op) = ops.get(s.op) {
            replacement.extend(show_side_effects(op));
        }
        replacement.push(Op::new("TJ", vec![Object::Array(vec![pdfcraft_content::num(adjustment)])]));
        patches.insert(s.op, replacement);
    }
    let data = splice(&pieces, &ops, |i| patches.remove(&i).map_or((Vec::new(), !rules.contains(&i)), |v| (v, false)));
    let contents = rewritten_contents(doc, &streams, data)?;
    doc.update_dict(p.obj, |d| d.set(b"Contents".to_vec(), contents))?;
    Ok(())
}

/// The paragraphs on a page as a reader sees them, including text drawn by form XObjects
/// (Export to Word, HTML and RTF). Read-only: indexes into this list are not
/// [`text_blocks`] indexes, so they can't be passed to [`replace_block`] or [`rewrite_block`].
/// [`reading_blocks_checked`] also says whether text was left out.
pub fn reading_blocks(doc: &Document, page: usize) -> Result<Vec<TextBlock>, EditError> {
    reading_blocks_checked(doc, page).map(|r| r.blocks)
}

/// A page's paragraphs as a reader sees them ([`reading_blocks_checked`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReadingBlocks {
    /// The paragraphs, as [`reading_blocks`] returns them.
    pub blocks: Vec<TextBlock>,
    /// The page draws forms nested deeper than [`MAX_FORM_DEPTH`], more of them than
    /// [`MAX_FORM_VISITS`], or forms that run past what the page's content left of its decode
    /// budget. Reading leaves those forms out to stay bounded on hostile files, so their text
    /// is missing from `blocks`; [`crate::reading_images`] walks the same forms and misses
    /// their images too.
    pub truncated: bool,
}

/// [`reading_blocks`], saying whether the limits that bound reading left text out. A page
/// whose `/Contents` alone runs past its decode budget is an [`EditError::Invalid`], not a
/// truncated result.
pub fn reading_blocks_checked(doc: &Document, page: usize) -> Result<ReadingBlocks, EditError> {
    let (lines, truncated) = reading_lines(doc, page)?;
    Ok(ReadingBlocks { blocks: regions::group_reading_blocks(&lines), truncated })
}

// An ideographic space carries intentional Japanese spacing, including paragraph indentation.
// Keep other whitespace normalization unchanged.
pub(crate) fn paragraph_separator(c: char) -> bool {
    c.is_whitespace() && c != '\u{3000}'
}

/// Characters that end a row rather than draw a glyph: the Unicode mandatory breaks (UAX #14
/// class BK: vertical tab, form feed, U+2028 LINE SEPARATOR, U+2029 PARAGRAPH SEPARATOR), the
/// next line (U+0085), the information separators (bidi class B) and CR/LF. Text pasted from a
/// browser or Word carries these, so a rewrite moves to the next row instead of asking a font
/// for an outline no face has (#6272).
pub(crate) fn row_break(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{000B}' | '\u{000C}' | '\u{0085}' | '\u{001C}'..='\u{001E}' | '\u{2028}' | '\u{2029}')
}

/// Greedy word wrapping to `width` with `advance` giving a string's width. Each `\n` starts a
/// new line. A row may also end inside a word of Chinese or Japanese text ([`crate::linebreak`]);
/// those pieces join without a space. Every white-space character is written as one space, so
/// a run of spaces typed between, before or after words stays (#4199); only the spaces where a
/// row wraps are dropped (recorded as the third value, so a later rejoin can restore the exact
/// count instead of guessing one, #2529). The bool is true when the line continues the previous
/// one because the next word did not fit, rather than because of a newline; the number is how
/// many separator characters stood where that wrap fell (0 for a Chinese/Japanese word split,
/// which has no space of its own; meaningless when the bool is false).
#[cfg(test)]
pub(super) fn wrap(text: &str, width: f64, advance: impl Fn(&str) -> f64) -> Vec<(String, bool, usize)> {
    wrap_rows(text, width, width, f64::INFINITY, advance)
}

/// [`wrap`] with `soft_width` for the rows a wrap starts, `width` for the others, and where a word
/// wider than `limit` (the room between the page's margins) breaks at it: as many letters as fit
/// stay on the row, the rest go on to the next. A word that is only wider than `width` stays
/// whole, on a row of its own.
pub(super) fn wrap_rows(text: &str, width: f64, soft_width: f64, limit: f64, advance: impl Fn(&str) -> f64) -> Vec<(String, bool, usize)> {
    let mut out = Vec::new();
    for row in text.split('\n') {
        let mut line = String::new();
        let mut soft = false;
        // The gap consumed right before `line` started: 0 until a wrap sets it.
        let mut wrap_gap = 0usize;
        let start = out.len();
        // The separators read since the last word: each one boundary between `split` pieces.
        let mut gap = 0usize;
        for (k, word) in row.split(paragraph_separator).enumerate() {
            if k > 0 {
                gap = gap.saturating_add(1);
            }
            if word.is_empty() {
                continue;
            }
            let gap_here = std::mem::take(&mut gap);
            let spaces = " ".repeat(gap_here);
            for (i, piece) in crate::linebreak::pieces(word).into_iter().enumerate() {
                let candidate = if i == 0 { format!("{line}{spaces}{piece}") } else { format!("{line}{piece}") };
                // A row holding only the spaces that indent it doesn't wrap before its first word.
                if line.chars().any(|c| c != ' ') && advance(&candidate) > if soft { soft_width } else { width } {
                    out.push((std::mem::take(&mut line), soft, wrap_gap));
                    soft = true;
                    // A mid-word piece (i > 0) had no separator of its own; the first piece of a
                    // word had exactly the separators just taken.
                    wrap_gap = if i == 0 { gap_here } else { 0 };
                    line = piece.to_string();
                } else {
                    line = candidate;
                }
                // A row a wrap starts may begin farther left than the paragraph, and hold more than
                // the room from there.
                let limit = limit.max(if soft { soft_width } else { width });
                while limit.is_finite() && advance(&line) > limit {
                    let letters: Vec<usize> = line.char_indices().map(|(at, _)| at).skip(1).collect();
                    let opening = line.chars().take_while(|c| *c == ' ').count();
                    if letters.len() <= opening + 1 {
                        break;
                    }
                    // The most letters (at least one past the opening spaces) that fit.
                    let (mut fit, mut over) = (opening + 1, letters.len() + 1);
                    while fit + 1 < over {
                        let middle = fit + (over - fit) / 2;
                        if advance(&line[..letters[middle - 1]]) <= limit {
                            fit = middle;
                        } else {
                            over = middle;
                        }
                    }
                    let cut = letters.get(fit - 1).copied().unwrap_or(line.len());
                    let rest = line.split_off(cut);
                    out.push((std::mem::replace(&mut line, rest), soft, wrap_gap));
                    soft = true;
                    wrap_gap = 0;
                }
            }
        }
        line.push_str(&" ".repeat(gap));
        if !line.is_empty() || out.len() == start {
            out.push((line, soft, wrap_gap));
        }
    }
    out
}

/// Replace paragraph `block` (an index into [`text_blocks`]) with `text`, rewrapped to the
/// paragraph's width with its line spacing. The paragraph keeps its first line's position, font
/// (or Helvetica when the font can't show the text), size and colour.
pub fn replace_block(doc: &mut Document, page: usize, block: usize, text: &str) -> Result<LineEdit, EditError> {
    rewrite_block(doc, page, block, Some(text), &BlockStyle::default())
}

/// Baseline script position for a paragraph or styled range.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextScript {
    /// Normal baseline position (`Ts = 0`, full size).
    #[default]
    Normal,
    /// Superscript (~0.62× size, raised by ~+0.35 × base size).
    Superscript,
    /// Subscript (~0.62× size, lowered by ~−0.18 × base size).
    Subscript,
}

impl TextScript {
    /// Size scale multiplier applied to the base font size.
    pub fn size_factor(self) -> f64 {
        match self {
            Self::Normal => 1.0,
            Self::Superscript | Self::Subscript => 0.62,
        }
    }

    /// Text rise (`Ts`) as a fraction of the base font size.
    pub fn rise_factor(self) -> f64 {
        match self {
            Self::Normal => 0.0,
            Self::Superscript => 0.35,
            Self::Subscript => -0.18,
        }
    }
}

/// How glyphs are painted (PDF `Tr` operator, ISO 32000-2 §9.3.6).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextRenderMode {
    /// Fill text (`0 Tr`).
    #[default]
    Fill,
    /// Stroke text outline (`1 Tr`).
    Stroke,
    /// Fill, then stroke text outline (`2 Tr`).
    FillStroke,
}

impl TextRenderMode {
    /// How `Tr` `mode` paints glyphs, whether it also clips with them or not.
    pub(crate) fn of_pdf(mode: i64) -> Self {
        match mode {
            1 | 5 => Self::Stroke,
            2 | 6 => Self::FillStroke,
            _ => Self::Fill,
        }
    }

    /// PDF `Tr` operand value (0, 1, or 2).
    pub fn pdf_mode(self) -> i64 {
        match self {
            Self::Fill => 0,
            Self::Stroke => 1,
            Self::FillStroke => 2,
        }
    }
}

/// Formatting for a rewritten paragraph (`None` keeps the paragraph's own).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BlockStyle {
    /// Disjoint UTF-8 ranges in the replacement, each preserving unspecified source style.
    pub ranges: Vec<RangeStyle>,
    /// Explicit page font resource or bundled document-font choice from the page font inventory.
    pub resource: Option<String>,
    /// A standard font family, bold, italic.
    pub family: Option<(crate::added::Family, bool, bool)>,
    /// Override weight without choosing a different family (`None` keeps the source weight).
    pub bold: Option<bool>,
    /// Override slant/italic without choosing a different family (`None` keeps the source slant).
    pub italic: Option<bool>,
    /// Font size in points (user space).
    pub size: Option<f64>,
    /// Fill colour (RGB 0–1).
    pub color: Option<[f64; 3]>,
    pub align: Option<crate::added::Align>,
    /// Rows (the text's lines between `\n`s) aligned other than the paragraph, by index; `None`
    /// and rows past the end follow `align` ([`crate::paragraph_align`]).
    pub aligns: Vec<Option<crate::added::Align>>,
    /// Draw a line under each line of text, or (`Some(false)`) take it off. `None` keeps the line
    /// under each run that has one ([`TextLine::underline`]).
    pub underline: Option<bool>,
    /// Draw a strikethrough line across each line of text, or take it off; see `underline`.
    pub strikethrough: Option<bool>,
    /// Baseline script position (normal, superscript, subscript).
    pub script: Option<TextScript>,
    /// Glyph rendering mode (fill, stroke, fill+stroke; PDF `Tr`).
    pub render_mode: Option<TextRenderMode>,
    /// Stroke colour (RGB 0–1; PDF `RG`) for stroked/outlined text.
    pub stroke_color: Option<[f64; 3]>,
    /// Stroke line width in points (PDF `w`) for stroked/outlined text.
    pub stroke_width: Option<f64>,
    /// Line spacing as a multiple of the font size (1.2 is ordinary).
    pub line_spacing: Option<f64>,
    /// Character spacing (points), word spacing (points, PDF `Tw`), and horizontal scaling (percent).
    pub char_spacing: Option<f64>,
    pub word_spacing: Option<f64>,
    pub scale: Option<f64>,
    /// Extra vertical gap in points inserted after explicit `\n` paragraph breaks inside the block,
    /// and added to pushed-below spacing when `push_below` is set.
    pub space_after: Option<f64>,
    /// Horizontal left-indent offset in points applied to lines of the block (negative values
    /// outdent, clamped so lines stay at or right of the page's left edge >= 0).
    pub indent: Option<f64>,
    /// Counterclockwise rotation angle in degrees around the block's center/anchor.
    pub rotation: Option<f64>,
    /// Move the paragraph by `[dx, dy]` in user space (dragging its box).
    pub offset: Option<[f64; 2]>,
    /// Rewrap to this width in user space (dragging the box's edge).
    pub width: Option<f64>,
    /// For an invisible paragraph ([`TextBlock::invisible`]): fill its old area with this colour
    /// (RGB 0–1) before the new text, hiding the scanned word beneath it.
    pub cover: Option<[f64; 3]>,
    /// The source run each byte range of the new text keeps the style of (indexes into
    /// [`text_lines`], as in [`TextBlock::spans`]), covering the text in order. Empty:
    /// [`TextBlock::edited_spans`] works it out by aligning the old and new text, where a changed
    /// word takes the run before it. Find and replace sets it ([`TextBlock::replaced`]): there a
    /// replacement takes the run of the text it replaces, however many matches the paragraph has.
    /// `rewrite_joined` sets it to the runs of the paragraph joined onto this one, for its letters.
    pub sources: RunSources,
    /// The runs of the paragraph being joined onto this one, which `sources` may name too
    /// (`rewrite_joined` sets it).
    pub joined_runs: Vec<usize>,
    /// For an invisible paragraph whose formatting nobody asked to change: cover and redraw only
    /// the words the draft changes, and leave the rest as the scan shows them (#3313). The session
    /// sets this; a caller that sets it should also give `cover`.
    pub changed_words_only: bool,
    /// How far across [`BlockStyle::cover`] may reach, whatever its padding: the edges of the words
    /// on either side that stay (user space).
    pub cover_between: Option<[f64; 2]>,
    /// When the rewritten paragraph needs more height than it had, move what lies under it in
    /// its column down to make room (Dokuman; see `text/push.rs`). Not a change of formatting.
    pub push_below: bool,
    /// Give the page's paragraphs numbers of their own before the edit, where they have none
    /// (Dokuman; see `text/ids.rs`): from then on a paragraph is the rows that carry its number,
    /// whatever their places come to be, and is found again by it. Not a change of formatting.
    pub ids: bool,
    /// Each line of the text (up to a `\n`) is a paragraph of its own, as it was typed (Dokuman):
    /// it is written as one, and read back as one, so that it can be aligned or moved by itself
    /// from then on. Not a change of formatting. Without it the lines stay one paragraph.
    pub paragraphs: bool,
    /// The paragraph is a list item (Dokuman): where a line of its text opens with a bullet or a
    /// number and a point, then a space, and the source's rows do not hang already, the line's
    /// first row starts at the paragraph's left edge and its other rows under the text after the
    /// marker. Not a change of formatting.
    pub list_item: bool,
    /// Empty rows typed at the paragraph's end that already have their room under it: typed
    /// before what lay under it moved between pages, and typed again after (Dokuman). Its growth
    /// is measured past them. Not a change of formatting. Rows the paragraph's own text already
    /// ends with (it is read with the empty rows a rewrite wrote after it) are not counted again:
    /// see [`BlockStyle::rows_unseen`].
    pub rows_made: usize,
    /// Line ends at the start of the text that were typed and sent before (Dokuman: Enter with the
    /// caret before the paragraph's first letter, earlier in the same visit): the empty rows they
    /// make are there already, at the end of the paragraph above (see `typed_above` in the
    /// engine's text code); only those past them are new, and fewer take rows away again. Not a
    /// change of formatting.
    pub lead_made: usize,
    /// The last of the empty rows the paragraph's text ends with hangs, or no longer does (Dokuman;
    /// `None`: as the page has it): a list item whose bullet or number was taken away, its text
    /// to be typed in line with the other items' text. Written with the empty row (`/PCBlank`),
    /// read back as [`TextBlock::blank_hang`]. Not a change of formatting.
    pub blank_hang: Option<bool>,
    /// The height of the last of the empty rows, in points, when it is taller than a row of the
    /// paragraph (Dokuman; `None`: what the page has, dropped when that row is taken away): the
    /// room an item took, with the space above it, kept when its marker was taken away so that
    /// taking the row away gives the page its place back. Written with the empty row (`/Gap`),
    /// read back as [`TextBlock::blank_gap`]. Not a change of formatting.
    pub blank_gap: Option<f64>,
    /// The gap that goes between the paragraphs a line end typed into the paragraph makes of it,
    /// measured on the page before the edit (Dokuman; the engine sets it where it is not given, so
    /// that every step of one edit uses the same). Not a change of formatting.
    pub typed_gap: Option<f64>,
    /// A line end typed at the end of a heading (Dokuman): the paragraphs it makes are body text
    /// like the one that goes with the heading. Not a change of formatting.
    pub next_body: Option<NextBody>,
    /// The left and right edges of the column a one-row paragraph stands in, read off the
    /// paragraphs beside it (the engine sets it, for a changed text): what is typed on, or joined,
    /// wraps there, and its rows after the first start at the left edge. Not a change of
    /// formatting.
    pub neighbour_edges: Option<[f64; 2]>,
    /// Added pictures (indexes among the page's added items) the paragraph's rows flow around
    /// (Dokuman's Wrap Text Around): a row a picture reaches into takes only the room beside it,
    /// a margin away, and the text goes on below it. Not a change of formatting.
    pub flow_around: Vec<usize>,
    /// The paragraph no longer flows around a picture (Dokuman): its rows, which a picture
    /// shortened or parted, go on one under the other again, as wide as given here. Not a change
    /// of formatting.
    pub unflow: Option<Unflow>,
    /// The paragraph stays set from its left edge, as it was, in the column it stands in (the engine
    /// sets it, in place of `align` left or justified and of `indent`). Not a change of formatting.
    pub in_column: Option<InColumn>,
    /// The paragraph joined onto this one is the body text of the two, and the text is laid out as
    /// it was, in the column `unflow` gives (`rewrite_joined` sets both).
    pub joined_body: Option<JoinedBody>,
}

/// How a paragraph set to the left or justified, or indented, is laid out ([`BlockStyle::in_column`]):
/// each row from where it starts, an indented first row and a hanging indent with it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InColumn {
    /// The right edge of its column (user space), which an indent leaves where it is.
    pub right: f64,
    /// Whether its rows are stretched to that edge.
    pub justified: bool,
    /// Whether that was asked for now: then every row is, however wide its gaps come to be.
    pub asked: bool,
}

/// How the paragraph joined onto a heading was set ([`BlockStyle::joined_body`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct JoinedBody {
    /// Whether its rows were stretched to its right edge.
    pub justified: bool,
    /// Whether its rows were centred.
    pub centred: bool,
    /// The word gap it draws, in ems, for a font with no space glyph.
    pub word_gap: Option<f64>,
    /// The word spacing (`Tw`) of its last row, which no wrap stretched.
    pub word_spacing: f64,
    /// How many rows the heading's own letters take, and how far apart those are.
    pub head_rows: usize,
    pub head_step: f64,
    /// How far under the heading's last row the first row of its own is.
    pub first_step: f64,
}

/// How the paragraphs typed after a heading are set ([`BlockStyle::next_body`]): as the body
/// paragraph that goes with the heading is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NextBody {
    /// The body text's size.
    pub size: f64,
    /// How far apart the heading's row and the first row of the paragraph typed after it are
    /// (user space): as far as the page has the heading from the body paragraph under it. Not
    /// read off the page when the edit is made, as the room for the new row may be made already
    /// (0: not known; a gap of the body's size is set).
    pub pitch: f64,
    /// How far the body paragraph's first row starts from its column's left edge (user space).
    pub indent: f64,
    /// Its alignment (`None`: left).
    pub align: Option<crate::added::Align>,
}

/// Where the rows of a paragraph go that a picture stood beside ([`BlockStyle::unflow`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Unflow {
    /// Where its first row starts, and the rows after it (user space).
    pub first: f64,
    pub left: f64,
    /// The edge its rows end at.
    pub right: f64,
    /// How far apart its rows are.
    pub leading: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RangeStyle {
    pub range: std::ops::Range<usize>,
    pub family: Option<(crate::added::Family, bool, bool)>,
    pub resource: Option<String>,
    pub size: Option<f64>,
    pub color: Option<[f64; 3]>,
    pub underline: Option<bool>,
    pub strikethrough: Option<bool>,
    pub script: Option<TextScript>,
    pub render_mode: Option<TextRenderMode>,
    pub stroke_color: Option<[f64; 3]>,
    pub stroke_width: Option<f64>,
    pub char_spacing: Option<f64>,
    pub scale: Option<f64>,
    /// Bold or not, italic or not, in the text's own typeface (Dokuman): the face of that family
    /// and style the page already uses when there is one, otherwise the standard font of the
    /// nearest family. Ignored when `family` or `resource` is given.
    pub bold: Option<bool>,
    pub italic: Option<bool>,
}
