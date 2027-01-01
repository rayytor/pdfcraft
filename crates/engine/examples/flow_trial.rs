//! Measures how text goes on to the next page and comes back (Dokuman). On every page of each PDF
//! that has a page after it, the last paragraph of six words or more that is no page furniture
//! gets enough words at its end for about five more rows, sent as Dokuman sends typing; what
//! overflows then moves on, page after page, as Dokuman asks for it. Then the added words are
//! deleted again and what had moved on is asked back. Every trial is undone; nothing is saved.
//!
//! ```text
//! cargo run -j 8 -p pdfcraft-engine --example flow_trial -- [--all] FILE.pdf...
//! ```
//!
//! Dokuman does not let the text of a page with pictures, figures or footnotes run on, nor that of a
//! page it would run on from to such a page: it has the engine refuse an edit there that does not
//! fit. `--all` measures the engine without that rule: text runs on everywhere.
//!
//! After growing, the letters of all pages concerned are compared with those before (the words of
//! every page, in reading order, with the added ones in their place), and every row is looked at:
//! outside its page's crop box, or over another row where none was before, it counts as lost.
//!
//! `PAGE=n` (from 1) tries that page only, `DETAIL=1` prints a line for every trial, `SAVE=folder`
//! saves each trial's file with the added words (`NAME-PAGE.pdf`), `JOBS=n` sets the threads (6).
//! `PULLS=1` prints what each page answers when it is asked for its text back, `AGAIN=1` asks a page again
//! once the page after it has its own text back.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use pdfcraft_engine::{BlockStyle, DocId, Document, Edit, Session, TextBlock};

/// `len` letters and spaces of words that come once each: one, two, three, and so on.
fn words(len: usize) -> String {
    const ONES: [&str; 20] = [
        "",
        "one",
        "two",
        "three",
        "four",
        "five",
        "six",
        "seven",
        "eight",
        "nine",
        "ten",
        "eleven",
        "twelve",
        "thirteen",
        "fourteen",
        "fifteen",
        "sixteen",
        "seventeen",
        "eighteen",
        "nineteen",
    ];
    const TENS: [&str; 10] = ["", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety"];
    let below = |n: usize| if n < 20 { ONES[n].to_owned() } else { format!("{}{}", TENS[n / 10], ONES[n % 10]) };
    let mut out = String::new();
    for n in 1.. {
        if out.len() >= len {
            break;
        }
        out.push(' ');
        out.push_str(&if n < 100 { below(n) } else { format!("{}hundred{}", below(n / 100), below(n % 100)) });
    }
    out
}

/// Text is followed over this many pages after the one typed on.
const FOLLOWED: usize = 8;

/// The pages one thread takes at a time.
const CHUNK: usize = 8;

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let all = args.first().is_some_and(|a| a == "--all");
    if all {
        args.remove(0);
    }
    let number = |name: &str| std::env::var(name).ok().and_then(|p| p.parse::<usize>().ok());
    let only = number("PAGE");
    let files: Vec<(String, String, Arc<Vec<u8>>)> = args
        .iter()
        .filter_map(|path| {
            let name = std::path::Path::new(path).file_name()?.to_string_lossy().into_owned();
            Some((path.clone(), name, Arc::new(std::fs::read(path).ok()?)))
        })
        .collect();
    let mut jobs = Vec::new();
    for (f, (path, _, bytes)) in files.iter().enumerate() {
        let mut session = Session::new();
        let Ok(id) = session.open(path.clone(), Some(path.clone()), bytes.clone(), None) else { continue };
        let pages = session.get(id).map_or(0, |d| d.page_boxes().len());
        let pages: Vec<usize> = (0..pages.saturating_sub(1)).filter(|p| only.is_none_or(|o| o == p + 1)).collect();
        jobs.extend(pages.chunks(CHUNK).map(|c| (f, c.to_vec())));
    }
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<(usize, usize, Trial)>> = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..number("JOBS").unwrap_or(6) {
            std::thread::Builder::new()
                .stack_size(64 << 20)
                .spawn_scoped(scope, || {
                    while let Some((f, pages)) = jobs.get(next.fetch_add(1, Ordering::Relaxed)) {
                        let (path, name, bytes) = &files[*f];
                        let mut session = Session::new();
                        let Ok(id) = session.open(path.clone(), Some(path.clone()), bytes.clone(), None) else { continue };
                        for &page in pages {
                            if let Some(t) = trial(&mut session, id, page, all, name) {
                                results.lock().unwrap().push((*f, page, t));
                            }
                        }
                    }
                })
                .unwrap();
        }
    });
    let mut results = results.into_inner().unwrap();
    results.sort_by_key(|(f, p, _)| (*f, *p));
    let mut total = Counts::default();
    for (f, (_, name, _)) in files.iter().enumerate() {
        let mut counts = Counts::default();
        for (_, page, t) in results.iter().filter(|(g, ..)| *g == f) {
            if std::env::var_os("DETAIL").is_some() {
                println!("{name} page {}: {} | {} | {}", page + 1, t.grown, t.back.as_deref().unwrap_or("-"), t.note);
            }
            counts.add(t);
            total.add(t);
        }
        println!("== {name}");
        counts.print();
    }
    println!("== ALL");
    total.print();
}

#[derive(Default)]
struct Counts {
    grown: BTreeMap<String, usize>,
    back: BTreeMap<String, usize>,
    numbers: [usize; 4],
}

impl Counts {
    fn add(&mut self, t: &Trial) {
        *self.grown.entry(t.grown.clone()).or_default() += 1;
        if let Some(back) = &t.back {
            *self.back.entry(back.clone()).or_default() += 1;
        }
        self.numbers.iter_mut().zip(t.numbers).for_each(|(a, b)| *a += b);
    }

    fn print(&self) {
        println!("  words added: {}", self.grown.values().sum::<usize>());
        self.grown.iter().for_each(|(k, n)| println!("    {n:4}  {k}"));
        println!("  deleted again: {}", self.back.values().sum::<usize>());
        self.back.iter().for_each(|(k, n)| println!("    {n:4}  {k}"));
        let [all, numbered, moved, set] = self.numbers;
        println!(
            "  paragraphs on pages text moved to: {all}, with a number {numbered}; that came from the page before: {moved}, with stored settings {set}"
        );
    }
}

/// How one trial went.
struct Trial {
    grown: String,
    back: Option<String>,
    note: String,
    /// On the pages text went to: paragraphs, those with a number, those that opened the page, those of these with settings.
    numbers: [usize; 4],
}

/// The letters of a text as they compare: no spaces or hyphens (a wrap adds and takes them), ligatures apart.
fn letters(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '\u{fb00}' => out.push_str("ff"),
            '\u{fb01}' => out.push_str("fi"),
            '\u{fb02}' => out.push_str("fl"),
            '\u{fb03}' => out.push_str("ffi"),
            '\u{fb04}' => out.push_str("ffl"),
            '-' | '\u{ad}' | '\u{2010}' | '\u{2011}' => {}
            c if c.is_whitespace() || c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// A page's paragraphs in reading order, as their letters, the height they end at and whether the
/// page takes them for a header or footer.
type Flow = Vec<(String, f64, bool)>;

fn flow_of(doc: &Document, page: usize) -> Flow {
    let fixed = doc.page_furniture(page);
    doc.text_blocks(page).iter().enumerate().map(|(i, b)| (letters(&b.text), b.rect[1], fixed.contains(&i))).collect()
}

/// A page's runs of text from the top row down and along each row: the letters of each and the paragraph it is of.
///
/// The paragraphs of a page come one after the other, so a bold word that stands in a paragraph's row but is listed
/// as one of its own, or a table's columns, come elsewhere in the list when what is around them parts over
/// two pages, though every row reads as it did. Text that reads the same either way is in order.
fn rows_of(doc: &Document, page: usize) -> Vec<(String, Option<usize>)> {
    let (lines, blocks) = (doc.text_lines(page), doc.text_blocks(page));
    let mut runs: Vec<(usize, f64, f64)> = lines.iter().enumerate().map(|(i, l)| (i, l.baseline()[1], l.rect[0])).collect();
    runs.sort_by(|a, b| b.1.total_cmp(&a.1));
    // Runs less than half a letter's height apart stand in one row.
    let mut row = f64::INFINITY;
    for run in &mut runs {
        if row - run.1 > lines[run.0].size * 0.5 {
            row = run.1;
        }
        run.1 = row;
    }
    runs.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.2.total_cmp(&b.2)));
    runs.iter().map(|(i, ..)| (letters(&lines[*i].text), blocks.iter().position(|b| b.lines.contains(i)))).collect()
}

/// The letters of `rows` without those of the header and footer.
fn body_rows(rows: &[(String, Option<usize>)], a: &Flow, b: &Flow) -> String {
    let fixed = fixed_of(a, b);
    rows.iter().filter(|(_, block)| !block.is_some_and(|b| fixed.get(b) == Some(&true))).map(|(text, _)| text.as_str()).collect()
}

/// The letters of the pages `a` in reading order, and those of their headers and footers. What either
/// reading of a page (`a` and `b`) takes for a header or footer is one in both.
fn body_of(a: &[Flow], b: &[Flow]) -> (String, String) {
    let (mut body, mut rest) = (String::new(), String::new());
    for (a, b) in a.iter().zip(b) {
        for ((text, ..), fixed) in a.iter().zip(fixed_of(a, b)) {
            if fixed { &mut rest } else { &mut body }.push_str(text);
        }
    }
    (body, rest)
}

/// Which paragraphs of the page `a` are its header or footer, in either reading of it.
fn fixed_of(a: &Flow, b: &Flow) -> Vec<bool> {
    // A header of several rows: only its outer ones are known as such, and none of it moves.
    let highest = a.iter().map(|(_, y, _)| *y).fold(0.0, f64::max);
    let top = highest - 40.0;
    let fixed = |(text, y, _): &(String, f64, bool)| {
        a.iter().chain(b).any(|(t, at, fixed)| *fixed && t == text && (at - y).abs() < 1.0)
            || (*y > top && text.len() < 40 && b.iter().any(|(t, at, _)| t == text && (at - y).abs() < 1.0))
    };
    a.iter().map(fixed).collect()
}

fn tally(text: &str) -> BTreeMap<char, i64> {
    let mut out = BTreeMap::new();
    text.chars().for_each(|c| *out.entry(c).or_default() += 1);
    out
}

/// How many letters lie outside the crop box of `page`, and how many rows lie over another.
fn misplaced(doc: &Document, page: usize) -> (usize, usize) {
    let Some(crop) = doc.page_boxes().get(page).map(|b| b[1]) else { return (0, 0) };
    let rows: Vec<([f64; 4], usize)> =
        doc.text_lines(page).iter().map(|l| (l.rect, letters(&l.text).chars().count())).filter(|(_, n)| *n > 0).collect();
    let out = rows
        .iter()
        .filter(|(r, _)| {
            let (x, y) = ((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0);
            x < crop[0] || x > crop[2] || y < crop[1] || y > crop[3] || r[1] < crop[1] - 1.0
        })
        .map(|(_, n)| n)
        .sum();
    // Letters of two rows over each other, by the middle half of their height: rows set close
    // together touch by their descenders.
    let core = |r: &[f64; 4]| {
        let (w, h) = (r[2] - r[0], r[3] - r[1]);
        if h <= w * 4.0 { [r[0], r[1] + h * 0.25, r[2], r[3] - h * 0.25] } else { *r }
    };
    let inks: Vec<Vec<[f64; 4]>> =
        doc.text_lines(page).iter().filter(|l| !letters(&l.text).is_empty()).map(|l| l.ink.iter().map(core).collect()).collect();
    let meet = |a: &[f64; 4], b: &[f64; 4]| a[2].min(b[2]) - a[0].max(b[0]) > 1.0 && a[3].min(b[3]) - a[1].max(b[1]) > 1.0;
    let all = |ink: &Vec<[f64; 4]>| ink.iter().copied().reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]);
    let boxes: Vec<[f64; 4]> = inks.iter().map(|ink| all(ink).unwrap_or_default()).collect();
    let over = (0..inks.len())
        .flat_map(|i| (i + 1..inks.len()).map(move |j| (i, j)))
        .filter(|(i, j)| meet(&boxes[*i], &boxes[*j]) && inks[*i].iter().any(|a| inks[*j].iter().any(|b| meet(a, b))))
        .count();
    (out, over)
}

/// As Dokuman's `laid_out_with_pictures` and `goes_on_to_a_laid_out_page`.
fn stays(doc: &Document, page: usize) -> bool {
    if doc.page_margins(page).is_some() {
        return false;
    }
    let boxes = doc.page_boxes();
    let count = boxes.len();
    if (page..count.min(page + 2)).any(|p| !doc.page_images(p).is_empty()) {
        return true;
    }
    for (p, boxes) in boxes.iter().enumerate().take(page + 8).skip(page) {
        if !doc.page_images(p).is_empty() || doc.page_is_laid_out(p) {
            return true;
        }
        let height = boxes[1][3] - boxes[1][1];
        if p > page && doc.page_lowest(p).is_none_or(|low| low > height * 0.25) {
            return false;
        }
    }
    false
}

/// The paragraphs of a page with their letters and where they show: the left end of their letters, the
/// last baseline, the right end and the first baseline (a box also takes in spaces at a row's end).
fn places(doc: &Document, page: usize) -> Vec<(String, [f64; 4])> {
    let shown = |(i, b): (usize, &TextBlock)| {
        let rows = doc.paragraph_rows(page, i);
        let r = rows.iter().map(|[y, x0, x1]| [*x0, *y, *x1, *y]).reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]);
        (letters(&b.text), r.unwrap_or(b.rect))
    };
    doc.text_blocks(page).iter().enumerate().map(shown).collect()
}

/// How many paragraphs stand on the `pages` text went to, how many have a number, how many came
/// from the page before, and how many of those have stored settings.
fn numbers_moved(doc: &Document, pages: std::ops::RangeInclusive<usize>, openings: &Openings) -> [usize; 4] {
    let mut numbers = [0; 4];
    for p in pages {
        let fixed = doc.page_furniture(p);
        let opening = openings.get(&(p - 1)).cloned().flatten();
        let blocks = doc.text_blocks(p);
        let first = opening.and_then(|o| blocks.iter().position(|b| b.editor_text.trim_start().starts_with(&o))).unwrap_or(0);
        for (i, b) in blocks.iter().enumerate().filter(|(i, _)| !fixed.contains(i)) {
            numbers[0] += 1;
            numbers[1] += usize::from(b.id.is_some());
            if i < first {
                numbers[2] += 1;
                numbers[3] += usize::from(b.settings.is_some());
            }
        }
    }
    numbers
}

/// What each page opened with before text was moved on to it, by the page before.
type Openings = BTreeMap<usize, Option<String>>;

/// Brings back what was moved on, page after page, as Dokuman's `pull_back`. Gives how many steps it took.
fn pull_back(session: &mut Session, id: DocId, page: usize, openings: &Openings) -> Option<usize> {
    let mut steps = 0;
    let mut due = Some(page);
    while let Some(p) = due.take() {
        let Some(until) = openings.get(&p).cloned() else { break };
        let short = session.get(id)?.page_ends_short(p + 1);
        let edit = match &until {
            Some(until) => Edit::PullFromNextPageUntil { page: p, until: until.clone() },
            None => Edit::PullFromNextPage { page: p },
        };
        let said = session.apply(id, edit);
        let pulled = said.is_ok();
        if std::env::var_os("PULLS").is_some() {
            println!("  page {} asks for what moved on, until {until:?}: {}", p + 1, said.err().map_or("came".into(), |e| e.to_string()));
        }
        steps += usize::from(pulled);
        // With AGAIN a page whose text went on over two pages is asked again once the first of them has
        // the rest (Dokuman does not do so yet).
        if std::env::var_os("AGAIN").is_some() && pulled && p > page && session.get(id)?.text_is_away(p - 1) {
            due = Some(p - 1);
        } else if (pulled && !short) || openings.contains_key(&(p + 1)) {
            due = Some(p + 1);
        }
    }
    Some(steps)
}

/// Saves the document as it is now under `name` in the folder `SAVE` names, when it names one.
fn save(session: &mut Session, id: DocId, name: &str) {
    if let Some(folder) = std::env::var_os("SAVE")
        && let Ok(bytes) = session.save_bytes(id)
        && let Err(e) = std::fs::write(std::path::Path::new(&folder).join(name), bytes.as_slice())
    {
        eprintln!("{name}: {e}");
    }
}

fn trial(session: &mut Session, id: DocId, page: usize, all: bool, name: &str) -> Option<Trial> {
    let doc = session.get(id)?;
    let count = doc.page_boxes().len();
    let fixed = doc.page_furniture(page);
    let blocks = doc.text_blocks(page);
    let block = (0..blocks.len()).rev().find(|i| !fixed.contains(i) && blocks[*i].text.split_whitespace().count() >= 6)?;
    let source = &blocks[block];
    let draft = source.reflow_text.trim_end().to_owned();
    let per_row = source.text.chars().count() / source.rows.len().max(1);
    let added = words(5 * per_row);
    // Read before anything changes, a few pages on: the text may run through them.
    let reach = (page + FOLLOWED + 1).min(count);
    let before: Vec<Flow> = (page..reach).map(|p| flow_of(doc, p)).collect();
    let mut rows_before: Vec<Vec<(String, Option<usize>)>> = (page..reach).map(|p| rows_of(doc, p)).collect();
    let typed_at = rows_before[0].iter().rposition(|(_, of)| *of == Some(block)).map_or(0, |at| at + 1);
    rows_before[0].insert(typed_at, (letters(&added), Some(block)));
    let wrong: Vec<(usize, usize)> = (page..reach).map(|p| misplaced(doc, p)).collect();
    let was: Vec<Vec<(String, [f64; 4])>> = (page..reach).map(|p| places(doc, p)).collect();

    let mut steps = 0;
    let mut lowest: BTreeMap<usize, f64> = BTreeMap::new();
    lowest.extend(doc.page_lowest(page).map(|low| (page, low)));
    let kept = if !all && stays(doc, page) { vec![page] } else { Vec::new() };
    session.keep_text_on(id, kept);
    let style = BlockStyle { push_below: true, ids: true, ..Default::default() };
    if let Err(e) = session.apply(id, Edit::EditTextBlock { page, block, text: format!("{draft}{added}"), style: style.clone() }) {
        let said: String = e.to_string().chars().take(110).collect();
        return Some(Trial { grown: format!("refused: {said}"), back: None, note: String::new(), numbers: [0; 4] });
    }
    steps += 1;
    // The number of the paragraph typed in: the document has words of its own that end or start as
    // the added ones do ("none", "Gone").
    let typed_in = session.get(id)?.text_blocks(page).iter().find(|b| letters(&b.reflow_text).contains(&letters(&added))).and_then(|b| b.id);
    // What the typing itself drew over other text on its page, before anything moved on.
    let typed_over = misplaced(session.get(id)?, page).1.saturating_sub(wrong[0].1);

    // What overflows moves on, page after page.
    let mut openings: Openings = BTreeMap::new();
    let mut at = page;
    let mut said = String::new();
    while at < count && at < page + FOLLOWED {
        let doc = session.get(id)?;
        if !all && stays(doc, at) {
            said = "the page keeps its text".into();
            break;
        }
        let last = at + 1 >= doc.page_boxes().len();
        let (opening, low) = if last { (None, None) } else { (doc.first_band_start(at + 1), doc.page_lowest(at + 1)) };
        let edit = match (last, lowest.get(&at)) {
            (true, Some(l)) => Edit::PushToNextPageAutoFrom { page: at, lowest: *l },
            (true, None) => Edit::PushToNextPageAuto { page: at },
            (false, Some(l)) => Edit::PushToNextPageFrom { page: at, lowest: *l },
            (false, None) => Edit::PushToNextPage { page: at },
        };
        if let Err(e) = session.apply(id, edit) {
            said = e.to_string();
            break;
        }
        steps += 1;
        openings.insert(at, opening);
        lowest.extend(low.map(|l| (at + 1, l)));
        at += 1;
    }
    let end = (at + 1).max(page + 2).min(session.get(id)?.page_boxes().len());
    save(session, id, &format!("{}-{}.pdf", name.trim_end_matches(".pdf"), page + 1));

    let doc = session.get(id)?;
    // A page made for the overflow had nothing on it.
    let now: Vec<Flow> = (page..end).map(|p| flow_of(doc, p)).collect();
    let then: Vec<Flow> = (0..end - page).map(|i| before.get(i).cloned().unwrap_or_default()).collect();
    let (body, rest) = body_of(&now, &then);
    let mut typed = then.clone();
    typed[0][block].0.push_str(&letters(&added));
    let (expected, fixed_text) = body_of(&typed, &now);
    let by_rows = || {
        let was: String = rows_before.iter().zip(then.iter().zip(&now)).map(|(rows, (then, now))| body_rows(rows, then, now)).collect();
        let is: String = now.iter().zip(&then).enumerate().map(|(i, (now, then))| body_rows(&rows_of(doc, page + i), now, then)).collect();
        (is, was)
    };
    let (is, want) = (tally(&format!("{body}{rest}")), tally(&format!("{expected}{fixed_text}")));
    let missing: i64 = want.iter().map(|(c, n)| (n - is.get(c).unwrap_or(&0)).max(0)).sum();
    let extra: i64 = is.iter().map(|(c, n)| (n - want.get(c).unwrap_or(&0)).max(0)).sum();
    let sum = |rows: &mut dyn Iterator<Item = (usize, usize)>| rows.fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
    // The last page followed still has to give what overflows it.
    let settled = if at == page + FOLLOWED { at } else { end };
    let old = sum(&mut wrong.iter().copied().take(settled - page));
    let now = sum(&mut (page..settled).map(|p| misplaced(doc, p)));
    let moved = at > page;
    let tail = if moved { "moved on" } else { "stays on the page" };
    let grown = if missing > 0 || extra > 0 {
        format!("LOST: letters gone or twice ({tail})")
    } else if now.0 > old.0 {
        format!("LOST: off the page ({tail})")
    } else if now.1 > old.1 && now.1 <= old.1 + typed_over {
        format!("typed over text beside it on its page ({tail})")
    } else if now.1 > old.1 {
        format!("LOST: over other text ({tail})")
    } else if body != expected && moved && by_rows().0 != by_rows().1 {
        format!("all there, in another order ({tail})")
    } else {
        format!("good ({tail})")
    };
    let mut note = format!(
        "paragraph {}, {} pushes, then {said:?}; missing {missing} extra {extra} off {}->{} over {}->{}",
        block + 1,
        at - page,
        old.0,
        now.0,
        old.1,
        now.1
    );

    if grown.contains("another order") {
        // Where the order of the rows first differs.
        let (body, expected) = by_rows();
        let same = body.chars().zip(expected.chars()).take_while(|(a, b)| a == b).count();
        let part = |t: &str| t.chars().skip(same.saturating_sub(8)).take(40).collect::<String>();
        note.push_str(&format!("; reads {:?}, not {:?}", part(&body), part(&expected)));
    }

    let numbers = numbers_moved(session.get(id)?, page + 1..=at.min(end - 1), &openings);

    // The added words are deleted again, wherever they are now.
    let added = letters(&added);
    let mut back = None;
    'pages: for p in (page..(at + 1).min(end)).rev() {
        let blocks = session.get(id)?.text_blocks(p);
        for (i, b) in blocks.iter().enumerate().rev().filter(|(_, b)| typed_in.is_none() || b.id == typed_in) {
            let Some(left) = without(&b.reflow_text, &added) else { continue };
            if let Err(e) = session.apply(id, Edit::EditTextBlock { page: p, block: i, text: left, style: style.clone() }) {
                back = Some(format!("refused: {}", e.to_string().chars().take(110).collect::<String>()));
                break 'pages;
            }
            steps += 1;
        }
    }
    if back.is_none() {
        steps += pull_back(session, id, page, &openings)?;
        save(session, id, &format!("{}-{}-back.pdf", name.trim_end_matches(".pdf"), page + 1));
        let doc = session.get(id)?;
        let is: Vec<Vec<(String, [f64; 4])>> = (page..reach.min(end)).map(|p| places(doc, p)).collect();
        back = Some(compare(&was[..is.len()], &is, &mut note));
    }
    for _ in 0..steps {
        if session.undo(id).is_err() {
            eprintln!("{name} page {}: undo failed", page + 1);
        }
    }
    Some(Trial { grown, back, note, numbers })
}

/// `text` without the part of `added` (letters only) that it holds: all of it, or as much of its
/// start or end as `text` ends or starts with. `None` when it holds none.
fn without(text: &str, added: &str) -> Option<String> {
    const LEAST: usize = 3;
    let of = letters(text);
    let longest = |fits: &dyn Fn(usize) -> bool| (LEAST..=added.len().min(of.len())).rev().find(|n| fits(*n)).unwrap_or(0);
    let first = longest(&|n| of.is_char_boundary(of.len() - n) && of.ends_with(&added[..n]));
    let last = longest(&|n| of.is_char_boundary(n) && of.starts_with(&added[added.len() - n..]));
    let (from, len) = if let Some(at) = of.find(added) {
        (at, added.len())
    } else if of.len() >= LEAST && added.contains(&of) {
        (0, of.len())
    } else if first.max(last) == 0 {
        return None;
    } else if first > last {
        (of.len() - first, first)
    } else {
        (0, last)
    };
    // The letters are counted again in the text itself.
    let (mut seen, mut out) = (0, String::new());
    for c in text.chars() {
        let size = letters(&c.to_string()).len();
        if seen < from || seen + size > from + len || (size == 0 && seen >= from + len) {
            out.push(c);
        }
        seen += size;
    }
    Some(out.trim().to_owned())
}

/// Whether the pages are as they were.
fn compare(was: &[Vec<(String, [f64; 4])>], is: &[Vec<(String, [f64; 4])>], note: &mut String) -> String {
    let (mut texts, mut worst) = (true, 0.0f64);
    for (p, (a, b)) in was.iter().zip(is).enumerate() {
        if a.len() != b.len() {
            texts = false;
            note.push_str(&format!("; page +{p}: {} paragraphs, then {}", a.len(), b.len()));
        }
        let mut left: Vec<&(String, [f64; 4])> = b.iter().collect();
        for (text, r) in a {
            // Of several with one text, the one that stands nearest.
            let far = |s: &[f64; 4]| r.iter().zip(s).map(|(a, b)| (a - b).abs()).fold(0.0, f64::max);
            let found = (0..left.len()).filter(|i| left[*i].0 == *text).min_by(|i, j| far(&left[*i].1).total_cmp(&far(&left[*j].1)));
            let Some(found) = found else {
                texts = false;
                note.push_str(&format!("; page +{p}: changed {:?} ({} letters)", text.chars().take(30).collect::<String>(), text.chars().count()));
                continue;
            };
            let s = left.swap_remove(found).1;
            if far(&s) > 0.5 && far(&s) > worst {
                note.push_str(&format!("; page +{p}: {:?} {r:.1?} -> {s:.1?}", text.chars().take(20).collect::<String>()));
            }
            worst = worst.max(far(&s));
        }
        for (text, _) in left {
            let (start, end): (String, String) = (text.chars().take(30).collect(), text.chars().rev().take(30).collect());
            note.push_str(&format!("; page +{p}: new {start:?}..{:?} ({} letters)", end.chars().rev().collect::<String>(), text.chars().count()));
        }
    }
    match (texts, worst) {
        (false, _) => "other paragraphs".into(),
        (true, w) if w <= 0.5 => "as it was".into(),
        (true, w) if w <= 3.0 => "same paragraphs, up to 3 points off".into(),
        _ => "same paragraphs, elsewhere".into(),
    }
}
