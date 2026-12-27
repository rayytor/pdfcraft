//! Links go with the words they lie over (Dokuman). A link annotation is a box on the page that
//! knows nothing of the text under it (ISO 32000-2 §12.5.6.5), so an edit that sets a paragraph
//! anew, pushes the ones below down or on to the next page leaves it behind, over other words.
//! [`links_follow_text`] compares the pages an edit rewrote with what they were: it finds each
//! letter of the old text in the new one and puts every link back over the letters it lay over,
//! one box for each row they are on. A link whose words are all gone goes with them.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};

use pdfcraft_cos::{Dict, Document, ObjRef, Object};

use super::{TextLine, page_blocks, text_lines};
use crate::EditError;

/// Pieces of text at least this long (letters, spaces not counted) are looked for anywhere on
/// the pages; shorter ones only between two pieces already found.
const PIECE: usize = 6;

/// A piece that opens the same way at more places than this (a table of contents' dots) is not
/// looked for from there, but found by going on from the letters beside it.
const MOST_PLACES: usize = 200;

/// Most letter pairs compared between two found pieces.
const MOST_PAIRS: usize = 4_000_000;

/// Farthest a cut is moved to fall between two words.
const MOST_SLIDE: usize = 200;

/// Letters moved less than this, in points, have not moved.
const STILL: f64 = 0.02;

/// A letter drawn on a page.
#[derive(Clone, Debug)]
struct Letter {
    ch: char,
    /// Whether a word starts with it.
    starts: bool,
    /// Its row, counted over all pages read.
    row: usize,
    /// Its page (0-based).
    page: usize,
    rect: [f64; 4],
}

/// Puts the links of the pages that read differently in `after` than in `before` over the words
/// they lay over in `before`: moved, resized, one box for each row, on the page the words are on
/// now; a link whose words are all gone is taken off. Links over no text, over text that is where
/// it was, and links that are not the same in both documents stay as they are. Gives whether
/// any link changed.
pub fn links_follow_text(before: &Document, after: &mut Document) -> Result<bool, EditError> {
    let old_pages = pdfcraft_model::pages(before);
    let new_pages = pdfcraft_model::pages(after);
    let new_place: HashMap<ObjRef, usize> = new_pages.iter().enumerate().map(|(i, p)| (p.obj, i)).collect();
    // The pages drawn otherwise now, by their numbers before and after.
    let mut old_changed = Vec::new();
    let mut new_changed = Vec::new();
    let mut kept = HashSet::new();
    for (i, page) in old_pages.iter().enumerate() {
        let Some(&at) = new_place.get(&page.obj) else { continue };
        kept.insert(page.obj);
        if new_pages.get(at).is_some_and(|now| !drawn_alike(before, &page.dict, after, &now.dict)) {
            old_changed.push(i);
            new_changed.push(at);
        }
    }
    let links: Vec<(usize, Vec<Link>)> =
        old_changed.iter().filter_map(|&i| old_pages.get(i).map(|p| (i, links_of(before, p.obj)))).filter(|(_, links)| !links.is_empty()).collect();
    if links.is_empty() {
        return Ok(false);
    }
    new_changed.extend(new_pages.iter().enumerate().filter(|(_, p)| !kept.contains(&p.obj)).map(|(i, _)| i));
    new_changed.sort_unstable();
    let old = letters(before, &old_changed)?;
    let new = letters(after, &new_changed)?;
    let found = matched(&old, &new);
    let mut taken = vec![false; new.len()];
    for at in found.iter().flatten() {
        if let Some(t) = taken.get_mut(*at) {
            *t = true;
        }
    }

    let mut changed = false;
    let mut seen = HashSet::new();
    for (page, links) in links {
        let Some(old_page) = old_pages.get(page) else { continue };
        let Some(&home) = new_place.get(&old_page.obj) else { continue };
        for link in links {
            if link.entry.as_ref().is_some_and(|r| !seen.insert(r)) {
                continue;
            }
            // Only a link the edit itself left alone.
            let Some(slot) = entries(after, old_page.obj).iter().position(|e| *e == link.entry) else { continue };
            if after.resolve(&link.entry).as_dict() != Some(&link.dict) {
                continue;
            }
            let placed = new_boxes(&link, page, home, &old, &new, &found, &taken);
            if matches!(placed, Placed::Same) {
                continue;
            }
            changed = true;
            put_link(after, &new_pages, (home, slot), &link, placed)?;
        }
    }
    Ok(changed)
}

/// Puts `link`, entry `slot` of the `/Annots` of page `home`, where `placed` says.
fn put_link(doc: &mut Document, pages: &[pdfcraft_model::Page], (home, slot): (usize, usize), link: &Link, placed: Placed) -> Result<(), EditError> {
    let Some(page) = pages.get(home).map(|p| p.obj) else { return Ok(()) };
    let mut list = entries(doc, page);
    let mut boxes = match placed {
        Placed::Same => return Ok(()),
        Placed::Moved(dx, dy) => {
            let mut d = link.dict.clone();
            d.set(b"Rect".to_vec(), numbers(&moved(&link.rect, dx, dy)));
            if !link.quads.is_empty() {
                d.set(b"QuadPoints".to_vec(), numbers(&moved(&link.quads, dx, dy)));
            }
            put(doc, &link.entry, &mut list, slot, d);
            return write_list(doc, page, list);
        }
        Placed::Boxes(boxes) => boxes.into_iter(),
    };
    let first = boxes.next();
    match first {
        Some((to, rect)) if to == home => put(doc, &link.entry, &mut list, slot, with_rect(&link.dict, rect)),
        // On another page now, or gone.
        _ => {
            list.remove(slot);
        }
    }
    write_list(doc, page, list)?;
    if let Some((to, rect)) = first.filter(|(to, _)| *to != home)
        && let Some(target) = pages.get(to)
    {
        let mut d = with_rect(&link.dict, rect);
        if d.get(b"P").is_some() {
            d.set(b"P".to_vec(), Object::Ref(target.obj));
        }
        let entry = match link.entry.as_ref() {
            Some(r) => {
                doc.set(r, Object::Dict(d));
                link.entry.clone()
            }
            None => Object::Dict(d),
        };
        append(doc, target.obj, entry)?;
    }
    for (to, rect) in boxes {
        let Some(target) = pages.get(to) else { continue };
        let mut d = with_rect(&link.dict, rect);
        // What names this one annotation: its place in the structure tree, its name.
        for own in [&b"StructParent"[..], b"NM", b"AP"] {
            d.remove(own);
        }
        d.set(b"P".to_vec(), Object::Ref(target.obj));
        let entry = Object::Ref(doc.add(Object::Dict(d)));
        append(doc, target.obj, entry)?;
    }
    Ok(())
}

fn append(doc: &mut Document, page: ObjRef, entry: Object) -> Result<(), EditError> {
    let mut list = entries(doc, page);
    list.push(entry);
    write_list(doc, page, list)
}

/// Whether two versions of a page have the same content streams and resources.
fn drawn_alike(before: &Document, was: &Dict, after: &Document, now: &Dict) -> bool {
    let same = |a: Option<&Object>, b: Option<&Object>| match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            a == b && {
                let (x, y) = (before.resolve(a), after.resolve(b));
                std::sync::Arc::ptr_eq(&x, &y)
                    || (*x == *y
                        && x.as_array().is_none_or(|parts| {
                            parts.iter().all(|part| {
                                let (x, y) = (before.resolve(part), after.resolve(part));
                                std::sync::Arc::ptr_eq(&x, &y) || *x == *y
                            })
                        }))
            }
        }
        _ => false,
    };
    same(was.get(b"Contents"), now.get(b"Contents")) && same(was.get(b"Resources"), now.get(b"Resources"))
}

/// A link annotation of a page.
struct Link {
    /// Its entry in the page's `/Annots`: a reference, or the dictionary itself.
    entry: Object,
    dict: Dict,
    rect: [f64; 4],
    /// Its `/QuadPoints`, eight numbers for each box it has; empty without.
    quads: Vec<f64>,
}

impl Link {
    /// The boxes it is pressed in.
    fn areas(&self) -> Vec<[f64; 4]> {
        if self.quads.is_empty() {
            return vec![self.rect];
        }
        self.quads
            .as_chunks::<8>()
            .0
            .iter()
            .map(|q| {
                let along = |from: usize| q.iter().skip(from).step_by(2).copied();
                [
                    along(0).fold(f64::MAX, f64::min),
                    along(1).fold(f64::MAX, f64::min),
                    along(0).fold(f64::MIN, f64::max),
                    along(1).fold(f64::MIN, f64::max),
                ]
            })
            .collect()
    }
}

fn entries(doc: &Document, page: ObjRef) -> Vec<Object> {
    let page = doc.get(page);
    page.as_dict().and_then(|d| d.get(b"Annots")).and_then(|a| doc.resolve(a).as_array().cloned()).unwrap_or_default()
}

fn write_list(doc: &mut Document, page: ObjRef, list: Vec<Object>) -> Result<(), EditError> {
    if entries(doc, page) != list {
        pdfcraft_annot::set_annots(doc, page, list)?;
    }
    Ok(())
}

/// Writes link `d` where `entry`, number `slot` of `list`, is.
fn put(doc: &mut Document, entry: &Object, list: &mut [Object], slot: usize, d: Dict) {
    match entry.as_ref() {
        Some(r) => doc.set(r, Object::Dict(d)),
        None => {
            if let Some(e) = list.get_mut(slot) {
                *e = Object::Dict(d);
            }
        }
    }
}

fn numbers(values: &[f64]) -> Object {
    Object::Array(values.iter().map(|v| Object::Real(*v)).collect())
}

fn moved(values: &[f64], dx: f64, dy: f64) -> Vec<f64> {
    values.iter().enumerate().map(|(i, v)| v + if i % 2 == 0 { dx } else { dy }).collect()
}

fn with_rect(link: &Dict, rect: [f64; 4]) -> Dict {
    let mut d = link.clone();
    d.set(b"Rect".to_vec(), numbers(&rect));
    d.remove(b"QuadPoints");
    d
}

fn links_of(doc: &Document, page: ObjRef) -> Vec<Link> {
    let floats = |d: &Dict, key: &[u8]| -> Vec<f64> {
        let list = d.get(key).map(|o| doc.resolve(o));
        list.as_deref().and_then(Object::as_array).map(|a| a.iter().filter_map(|v| doc.resolve(v).as_f64()).collect()).unwrap_or_default()
    };
    entries(doc, page)
        .into_iter()
        .filter_map(|entry| {
            let dict = doc.resolve(&entry).as_dict().filter(|d| d.name(b"Subtype") == Some(b"Link")).cloned()?;
            let [a, b, c, d] = floats(&dict, b"Rect")[..] else { return None };
            let mut quads = floats(&dict, b"QuadPoints");
            if quads.len() % 8 != 0 {
                quads.clear();
            }
            let finite = [a, b, c, d].iter().chain(&quads).all(|v| v.is_finite());
            finite.then(|| Link { entry, dict, rect: [a.min(c), b.min(d), a.max(c), b.max(d)], quads })
        })
        .collect()
}

/// Where a link goes.
enum Placed {
    Same,
    /// As it is, this far across and up.
    Moved(f64, f64),
    /// Into these boxes, each with its page (none: its words are gone).
    Boxes(Vec<(usize, [f64; 4])>),
}

/// Where `link` of page `page` (`home` now) goes, now that the letters `old` are at the places
/// `found` of `new`, of which `taken` were there before.
fn new_boxes(link: &Link, page: usize, home: usize, old: &[Letter], new: &[Letter], found: &[Option<usize>], taken: &[bool]) -> Placed {
    let areas = link.areas();
    let under = |l: &Letter| {
        let (x, y) = ((l.rect[0] + l.rect[2]) / 2.0, (l.rect[1] + l.rect[3]) / 2.0);
        l.page == page && areas.iter().any(|a| a[0] <= x && x <= a[2] && a[1] <= y && y <= a[3])
    };
    let covered: Vec<usize> = old.iter().enumerate().filter(|(_, l)| under(l)).map(|(i, _)| i).collect();
    let Some(text) = around(covered.iter().filter_map(|&i| old.get(i))) else { return Placed::Same };
    // A link over a picture or a drawn button that has a few words on it is not theirs.
    let area = |r: [f64; 4]| (r[2] - r[0]).max(0.0) * (r[3] - r[1]).max(0.0);
    if area(text) < area(link.rect) * 0.25 {
        return Placed::Same;
    }
    let pairs: Vec<(&Letter, Option<(usize, &Letter)>)> = covered
        .iter()
        .filter_map(|&i| {
            let to = found.get(i).copied().flatten();
            Some((old.get(i)?, to.and_then(|to| Some((to, new.get(to)?)))))
        })
        .collect();

    // All of it moved by the same way.
    let step = |(was, now): &(&Letter, Option<(usize, &Letter)>)| {
        now.filter(|(_, now)| now.page == home).map(|(_, now)| [0, 1, 2, 3].map(|k| now.rect[k] - was.rect[k]))
    };
    if let Some([dx, dy, ..]) = pairs.first().and_then(step)
        && pairs.iter().all(|p| step(p).is_some_and(|s| [(s[0], dx), (s[1], dy), (s[2], dx), (s[3], dy)].iter().all(|(a, b)| (a - b).abs() < STILL)))
    {
        return if dx.abs() < STILL && dy.abs() < STILL { Placed::Same } else { Placed::Moved(dx, dy) };
    }

    let mut at: Vec<usize> = pairs.iter().filter_map(|(_, now)| now.map(|(to, _)| to)).collect();
    at.sort_unstable();
    let fresh = |k: usize| taken.get(k) == Some(&false);
    // Letters typed between two of the link's are part of it.
    let between: Vec<usize> = at.windows(2).flat_map(|w| (w[0] + 1..w[1]).filter(|_| (w[0] + 1..w[1]).all(fresh))).collect();
    // The first or last word's lost edge was typed anew ("teh" to "the"): the whole word.
    if let (Some(&first), Some(&last)) = (at.first(), at.last()) {
        let lost = |p: Option<&(&Letter, Option<(usize, &Letter)>)>| p.is_some_and(|(_, now)| now.is_none());
        if lost(pairs.first()) {
            let mut k = first;
            while k > 0 && fresh(k - 1) && new.get(k).is_some_and(|l| !l.starts) {
                k -= 1;
                at.push(k);
            }
        }
        if lost(pairs.last()) {
            let mut k = last + 1;
            while fresh(k) && new.get(k).is_some_and(|l| !l.starts) {
                at.push(k);
                k += 1;
            }
        }
    }
    at.extend(between);
    at.sort_unstable();
    let mut rows: Vec<(usize, Vec<&Letter>)> = Vec::new();
    for letter in at.iter().filter_map(|&k| new.get(k)) {
        match rows.last_mut() {
            Some((row, letters)) if *row == letter.row => letters.push(letter),
            _ => rows.push((letter.row, vec![letter])),
        }
    }
    // As far around the words as it was.
    let edge = |k: usize| if k < 2 { text[k] - link.rect[k] } else { link.rect[k] - text[k] }.clamp(-2.0, 4.0);
    let boxes = rows.iter().filter_map(|(_, letters)| {
        let r = around(letters.iter().copied())?;
        Some((letters.first()?.page, [r[0] - edge(0), r[1] - edge(1), r[2] + edge(2), r[3] + edge(3)]))
    });
    Placed::Boxes(boxes.collect())
}

/// The box around `letters`.
fn around<'a>(letters: impl Iterator<Item = &'a Letter>) -> Option<[f64; 4]> {
    letters.map(|l| l.rect).reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])])
}

/// The letters of `pages`, paragraph by paragraph, without spaces.
fn letters(doc: &Document, pages: &[usize]) -> Result<Vec<Letter>, EditError> {
    let mut out = Vec::new();
    let mut row = 0;
    for &page in pages {
        let lines = text_lines(doc, page)?;
        let blocks = page_blocks(doc, page, &lines);
        let mut listed = vec![false; lines.len()];
        let mut rows: Vec<Vec<usize>> = blocks.iter().flat_map(|b| b.rows.iter().cloned()).collect();
        for i in rows.iter().flatten() {
            if let Some(l) = listed.get_mut(*i) {
                *l = true;
            }
        }
        rows.extend(listed.iter().enumerate().filter(|(_, l)| !**l).map(|(i, _)| vec![i]));
        for sources in rows {
            let mut before: Option<&TextLine> = None;
            for line in sources.iter().filter_map(|&i| lines.get(i)) {
                let apart = before.is_none_or(|b| b.text.ends_with(char::is_whitespace) || line.rect[0] - b.rect[2] > line.size * 0.15);
                line_letters(line, apart, |ch, starts, rect| out.push(Letter { ch, starts, row, page, rect }));
                before = Some(line);
            }
            row += 1;
        }
    }
    Ok(out)
}

/// Whether a script writes its words without spaces: each letter counts as a word.
fn is_word_alone(ch: char) -> bool {
    matches!(u32::from(ch), 0x2E80..=0xD7FF | 0xF900..=0xFAFF | 0xFF66..=0xFF9F | 0x20000..=0x3FFFF)
}

/// Gives each letter of `line` with whether a word starts there (its first does if `apart`) and
/// its box.
fn line_letters(line: &TextLine, apart: bool, mut give: impl FnMut(char, bool, [f64; 4])) {
    let text: Vec<char> = line.text.chars().collect();
    let words = line.text.split_whitespace().count();
    let ink = |word: usize| {
        let word = if crate::bidi::rtl_base(&line.text) { words.checked_sub(word + 1)? } else { word };
        line.ink.get(word).filter(|_| line.ink.len() == words).copied()
    };
    let placed = line.char_x.len() == text.len();
    let r = line.rect;
    let mut word = 0;
    let mut starts = apart;
    let mut any = false;
    for (i, &ch) in text.iter().enumerate() {
        if ch.is_whitespace() {
            word += usize::from(any && !starts);
            starts = true;
            continue;
        }
        any = true;
        let last = text.get(i + 1).is_none_or(|c| c.is_whitespace());
        let rect = if placed {
            let from = line.char_x.get(i).copied().unwrap_or(r[0]);
            let next = line.char_x.get(i + 1).copied().unwrap_or(r[2]);
            let to = if last { ink(word).map_or(next, |w| w[2]) } else { next };
            [from.min(to), r[1], from.max(to), r[3]]
        } else {
            ink(word).unwrap_or_else(|| {
                let part = |k: usize| k as f64 / text.len() as f64;
                if r[2] - r[0] >= r[3] - r[1] {
                    let w = r[2] - r[0];
                    [r[0] + w * part(i), r[1], r[0] + w * part(i + 1), r[3]]
                } else {
                    let h = r[3] - r[1];
                    [r[0], r[1] + h * part(i), r[2], r[1] + h * part(i + 1)]
                }
            })
        };
        // A font can draw two letters with one glyph; written anew they may be two.
        let ligature = match ch {
            '\u{FB00}' => "ff",
            '\u{FB01}' => "fi",
            '\u{FB02}' => "fl",
            '\u{FB03}' => "ffi",
            '\u{FB04}' => "ffl",
            _ => "",
        };
        if ligature.is_empty() {
            give(ch, starts || is_word_alone(ch), rect);
        }
        for (k, ch) in ligature.chars().enumerate() {
            give(ch, starts && k == 0, rect);
        }
        starts = false;
    }
}

/// Where each letter of `old` is in `new`: the longest pieces the two have in common first
/// (a paragraph can have moved past others, on to the next page), then what is left between them.
fn matched(old: &[Letter], new: &[Letter]) -> Vec<Option<usize>> {
    let mut to = vec![None; old.len()];
    let mut from: Vec<Option<usize>> = vec![None; new.len()];
    let same = |i: usize, j: usize| old.get(i).zip(new.get(j)).is_some_and(|(a, b)| a.ch == b.ch);

    let mut places: HashMap<[char; PIECE], Vec<usize>> = HashMap::new();
    let opening = |text: &[Letter], at: usize| -> Option<[char; PIECE]> {
        let mut piece = ['\0'; PIECE];
        for (c, l) in piece.iter_mut().zip(text.get(at..at + PIECE)?) {
            *c = l.ch;
        }
        Some(piece)
    };
    for j in 0..new.len() {
        if let Some(piece) = opening(new, j) {
            places.entry(piece).or_default().push(j);
        }
    }
    let far = |i: usize, j: usize| {
        old.get(i).zip(new.get(j)).map_or(u64::MAX, |(a, b)| {
            let off = (a.rect[0] - b.rect[0]).abs() + (a.rect[1] - b.rect[1]).abs();
            (a.page.abs_diff(b.page) as u64).saturating_mul(100_000).saturating_add(off as u64)
        })
    };
    // The end, in `old`, of the last piece found on each diagonal: a place inside it is no new piece.
    let mut reached: HashMap<usize, usize> = HashMap::new();
    let mut pieces = BinaryHeap::new();
    for i in 0..old.len() {
        let Some(starts) = opening(old, i).and_then(|piece| places.get(&piece)).filter(|p| p.len() <= MOST_PLACES) else { continue };
        for &j in starts {
            let diagonal = j + old.len() - i;
            if reached.get(&diagonal).is_some_and(|end| *end > i) {
                continue;
            }
            let back = (1..=i.min(j)).take_while(|k| same(i - k, j - k)).count();
            let on = (0..).take_while(|k| same(i + k, j + k)).count();
            reached.insert(diagonal, i + on);
            pieces.push((back + on, Reverse(far(i, j)), Reverse(i - back), Reverse(j - back)));
        }
    }
    while let Some((len, _, Reverse(i), Reverse(j))) = pieces.pop() {
        let free = |k: &usize| to.get(i + k) == Some(&None) && from.get(j + k) == Some(&None);
        let Some(start) = (0..len).find(|k| free(k)) else { continue };
        let count = (start..len).take_while(|k| free(k)).count();
        if count < len {
            for (at, count) in [(start, count), (start + count, len - start - count)] {
                if count >= PIECE {
                    pieces.push((count, Reverse(far(i + at, j + at)), Reverse(i + at), Reverse(j + at)));
                }
            }
            continue;
        }
        pair(&mut to, &mut from, i, j, len);
    }

    split_between_words(old, new, &mut to, &mut from);
    fill_gaps(old, new, &mut to, &mut from);
    slide(old, &mut to, new);
    from = turned(&to, new.len());
    slide(new, &mut from, old);
    to = turned(&from, old.len());
    drop_chance_letters(old, &mut to);
    to
}

fn pair(to: &mut [Option<usize>], from: &mut [Option<usize>], i: usize, j: usize, len: usize) {
    for k in 0..len {
        if let (Some(a), Some(b)) = (to.get_mut(i + k), from.get_mut(j + k)) {
            *a = Some(j + k);
            *b = Some(i + k);
        }
    }
}

/// The map the other way round, for a text of `len` letters.
fn turned(map: &[Option<usize>], len: usize) -> Vec<Option<usize>> {
    let mut out = vec![None; len];
    for (i, j) in map.iter().enumerate() {
        if let Some(slot) = j.and_then(|j| out.get_mut(j)) {
            *slot = Some(i);
        }
    }
    out
}

/// Moves the end of a piece that has gone apart from the one after it to between two words, where
/// the letters allow it: a paragraph on the next page now starts with the letter the page number
/// after it here starts with, and that one letter was taken for the page number's.
fn split_between_words(old: &[Letter], new: &[Letter], to: &mut [Option<usize>], from: &mut [Option<usize>]) {
    let opens = |at: usize| old.get(at).is_none_or(|l| l.starts);
    for cut in 1..old.len() {
        let place = |to: &[Option<usize>], at: usize| to.get(at).copied().flatten();
        let (Some(a), Some(b)) = (place(to, cut - 1), place(to, cut)) else { continue };
        if b == a + 1 || opens(cut) {
            continue;
        }
        let free = |i: usize, j: usize| from.get(j) == Some(&None) && old.get(i).zip(new.get(j)).is_some_and(|(p, q)| p.ch == q.ch);
        let back = (1..=MOST_SLIDE.min(cut).min(b)).take_while(|&k| free(cut - k, b - k)).find(|&k| opens(cut - k));
        let on = (1..=MOST_SLIDE).take_while(|&k| free(cut + k - 1, a + k)).find(|&k| opens(cut + k));
        let (first, place, count) = match (back, on) {
            (Some(back), on) if on.is_none_or(|on| back <= on) => (cut - back, b - back, back),
            (_, Some(on)) => (cut, a + 1, on),
            _ => continue,
        };
        for was in to.get(first..first + count).into_iter().flatten().flatten() {
            if let Some(slot) = from.get_mut(*was) {
                *slot = None;
            }
        }
        pair(to, from, first, place, count);
    }
    // The letters a neighbour had taken go to their own piece.
    let same = |i: usize, j: usize| old.get(i).zip(new.get(j)).is_some_and(|(p, q)| p.ch == q.ch);
    for i in (1..old.len()).rev() {
        if let Some(j) = to.get(i).copied().flatten().and_then(|j| j.checked_sub(1))
            && to.get(i - 1) == Some(&None)
            && from.get(j) == Some(&None)
            && same(i - 1, j)
        {
            pair(to, from, i - 1, j, 1);
        }
    }
    for i in 1..old.len() {
        if let Some(j) = to.get(i - 1).copied().flatten().map(|j| j + 1)
            && to.get(i) == Some(&None)
            && from.get(j) == Some(&None)
            && same(i, j)
        {
            pair(to, from, i, j, 1);
        }
    }
}

/// Pairs what is left between two found pieces: runs of three letters, and whole words.
fn fill_gaps(old: &[Letter], new: &[Letter], to: &mut [Option<usize>], from: &mut [Option<usize>]) {
    let mut i = 0;
    while i < old.len() {
        if to.get(i).is_none_or(Option::is_some) {
            i += 1;
            continue;
        }
        let end = (i..old.len()).find(|&k| to.get(k).is_none_or(Option::is_some)).unwrap_or(old.len());
        // The letters of `new` after what comes before, or before what comes after.
        let left = i.checked_sub(1).and_then(|k| to.get(k).copied().flatten()).map(|j| j + 1);
        let right = to.get(end).copied().flatten();
        let onward = |start: usize| start..(start..new.len()).find(|&k| from.get(k).is_none_or(Option::is_some)).unwrap_or(new.len());
        let place = match (left.map(onward), right) {
            (Some(place), _) if !place.is_empty() => place,
            (_, Some(right)) => (0..right).rev().take_while(|&k| from.get(k) == Some(&None)).last().unwrap_or(right)..right,
            // A page's only text, all of it changed a little.
            (None, None) if from.iter().all(Option::is_none) => 0..new.len(),
            _ => 0..0,
        };
        let mut todo = vec![(i..end, place)];
        while let Some((a, b)) = todo.pop() {
            let Some((x, y, len)) = longest_common(old, new, &a, &b) else { continue };
            pair(to, from, x, y, len);
            todo.push((a.start..x, b.start..y));
            todo.push((x + len..a.end, y + len..b.end));
        }
        i = end;
    }
}

/// The longest run `old[a]` and `new[b]` have in common, of three letters or of whole words.
fn longest_common(old: &[Letter], new: &[Letter], a: &std::ops::Range<usize>, b: &std::ops::Range<usize>) -> Option<(usize, usize, usize)> {
    if a.is_empty() || b.is_empty() || a.len().saturating_mul(b.len()) > MOST_PAIRS {
        return None;
    }
    let opens = |text: &[Letter], at: usize| text.get(at).is_none_or(|l| l.starts);
    let (old_part, new_part) = (old.get(a.clone())?, new.get(b.clone())?);
    let mut best: Option<(usize, usize, usize)> = None;
    let mut above = vec![0_usize; new_part.len() + 1];
    for (x, p) in old_part.iter().enumerate() {
        let mut row = vec![0_usize; new_part.len() + 1];
        for (y, q) in new_part.iter().enumerate() {
            if p.ch != q.ch {
                continue;
            }
            let len = above.get(y).copied().unwrap_or(0) + 1;
            if let Some(cell) = row.get_mut(y + 1) {
                *cell = len;
            }
            let (i, j) = (a.start + x + 1 - len, b.start + y + 1 - len);
            let words = || opens(old, i) && opens(new, j) && opens(old, i + len) && opens(new, j + len);
            if best.is_none_or(|(.., most)| len > most) && (len >= 3 || words()) {
                best = Some((i, j, len));
            }
        }
        above = row;
    }
    best
}

/// Moves each cut in `text` (letters without a pair between two that follow one another in the
/// `other` text) to fall between two words where it can: of "our partner people" with "partner"
/// taken out, the p left is the one of "people".
fn slide(text: &[Letter], map: &mut [Option<usize>], other: &[Letter]) {
    let opens = |text: &[Letter], at: usize| usize::from(text.get(at).is_none_or(|l| l.starts));
    let ch = |at: usize| text.get(at).map(|l| l.ch);
    let mut i = 1;
    while i < text.len() {
        if map.get(i).is_none_or(Option::is_some) {
            i += 1;
            continue;
        }
        let end = (i..text.len()).find(|&k| map.get(k).is_none_or(Option::is_some)).unwrap_or(text.len());
        let start = std::mem::replace(&mut i, end + 1);
        let place = |k: usize| map.get(k).copied().flatten();
        let (Some(before), Some(after)) = (place(start - 1), place(end)) else { continue };
        if after != before + 1 {
            continue;
        }
        // Where the other text has no cut counts twice: its words are whole there.
        let whole = |from: usize, to: usize, at: usize| opens(text, from) + opens(text, to) + 2 * opens(other, at);
        let back = (1..=MOST_SLIDE.min(start).min(after))
            .take_while(|&k| ch(start - k) == ch(end - k) && place(start - k) == Some(after - k))
            .map(|k| (whole(start - k, end - k, after - k), Reverse(k), true));
        let on = (1..=MOST_SLIDE)
            .take_while(|&k| ch(end + k - 1).is_some() && ch(start + k - 1) == ch(end + k - 1) && place(end + k - 1) == Some(before + k))
            .map(|k| (whole(start + k, end + k, after + k), Reverse(k), false));
        let here = (whole(start, end, after), Reverse(0), false);
        let Some((_, Reverse(count), backward)) = back.chain(on).chain([here]).max() else { continue };
        for k in 0..count {
            let (from, to) = if backward { (start - 1 - k, end - 1 - k) } else { (end + k, start + k) };
            let moved = map.get_mut(from).and_then(Option::take);
            if let Some(slot) = map.get_mut(to) {
                *slot = moved;
            }
        }
    }
}

/// A word of which only a letter or two are left was replaced: what they were paired with is
/// another word that has the same letter there.
fn drop_chance_letters(old: &[Letter], to: &mut [Option<usize>]) {
    let mut start = 0;
    while start < old.len() {
        let end = (start + 1..old.len()).find(|&k| old.get(k).is_some_and(|l| l.starts)).unwrap_or(old.len());
        if let Some(word) = to.get_mut(start..end) {
            let left = word.iter().flatten().count();
            if left < 3 && left * 3 < word.len() {
                word.fill(None);
            }
        }
        start = end;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str) -> Vec<Letter> {
        let mut out = Vec::new();
        let mut starts = true;
        for (i, ch) in s.chars().enumerate() {
            if ch != ' ' {
                out.push(Letter { ch, starts, row: 0, page: 0, rect: [i as f64, 0.0, i as f64 + 1.0, 1.0] });
            }
            starts = ch == ' ';
        }
        out
    }

    /// What is left in `after` of the word at `word` of `before`.
    fn left(before: &str, word: &str, after: &str) -> String {
        let (old, new) = (text(before), text(after));
        let to = matched(&old, &new);
        let at = before[..before.find(word).unwrap()].chars().filter(|c| *c != ' ').count();
        let count = word.chars().filter(|c| *c != ' ').count();
        let mut places: Vec<usize> = to[at..at + count].iter().flatten().copied().collect();
        places.sort_unstable();
        places.iter().map(|&k| new[k].ch).collect::<String>() + &format!("@{}", places.first().map_or(0.0, |&k| new[k].rect[0]))
    }

    #[test]
    fn words_are_found_again_after_an_edit() {
        let line = "Charlie and I thank our partner people for the trust they have placed in us";
        assert_eq!(left(line, "partner", &format!("Indeed {line}")), "partner@31");
        assert_eq!(left(line, "partner", &line.replace("partner ", "")), "@0", "the word is gone; the p of people is not it");
        assert_eq!(left(line, "people", &line.replace("partner ", "")), "people@24");
        assert_eq!(left(line, "partner", &line.replace("our ", "our people ")), "partner@31");
        assert_eq!(left(line, "partner", &line.replace("partner", "partXner")), "partner@24");
        assert_eq!(left(line, "partner", &line.replace("partner", "associate")), "@0");
        assert_eq!(left(line, "partner", &line.replace("partner", "person")), "@0", "another word with the same first letter");
        assert_eq!(left(line, "I", &line.replace("Charlie and", "We").replace("thank", "are")), "I@3", "all around it changed, but I is a word");
        // While "on " is being typed before "To": the n of Verification is its own.
        let (head, typed) =
            ("4.3.4. https Certificate Verification To establish", "4.3.4. https Certificate Verification push the others onTo establish");
        assert_eq!(left(head, "Verification", typed), "Verification@25");
        // The paragraph goes on past the page number; both start with a P.
        let (page, next) = (
            "some words are here. People go on to read all of it. Page 30 of this",
            "some words are here. Page 30 of this People go on to read all of it.",
        );
        assert_eq!(left(page, "People", next), "People@37");
        assert_eq!(left(page, "Page", next), "Page@21");
        // Paragraphs that changed places.
        assert_eq!(left("One paragraph of words. Another one with more.", "words", "Another one with more. One paragraph of words."), "words@40");
        // The first of two alike goes; the link was over the second.
        assert_eq!(left("item 1 same words here item 2 same words here", "2 same", "item 2 same words here"), "2same@5");
    }

    #[test]
    fn a_line_of_dots_costs_no_time() {
        let dots = format!("Chapter One {} 12 ", ".".repeat(200)).repeat(60);
        let now = format!("New {dots}");
        let started = std::time::Instant::now();
        assert_eq!(left(&dots, "Chapter", &now), "Chapter@4");
        assert!(started.elapsed().as_secs_f64() < 5.0, "{:?}", started.elapsed());
    }
}
