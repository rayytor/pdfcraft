//! Measures how far the paragraphs guessed on every page of some PDFs follow the order a person
//! reads in, and how often the order the page draws its text in spoils them (Dokuman). The PDFs
//! are only read.
//!
//! ```text
//! cargo run -j 8 -p pdfcraft-engine --example reading_order -- FILE.pdf...
//! ```
//!
//! For each page it counts:
//! - `order`: pairs of paragraphs listed the wrong way round: the later one lies wholly above the
//!   earlier one in the same column, or left of it in the same band.
//! - `split`: paragraphs in two pieces with other text drawn between them: both pieces start at one
//!   left edge, in one font and size, and the step from one to the other is the step inside them.
//!   `full` counts those whose upper piece also ends in a row the next word had no room on, so that
//!   its last row is a wrap.
//! - `torn`: rows that stand on the line of another paragraph's row, at most a word space from a word
//!   of it and in the same size, though the two were not drawn one after the other: a link in the
//!   middle of a sentence, drawn after the text around it.
//! - `gutter`: rows joined across a gutter: a white strip that also runs through the four rows above
//!   and the four rows below, with text of some width on both sides of it in each.
//!
//! Only upright, visible text counts. `DETAIL=1` prints each case, `PAGE=n` (from 1) takes one page.

use std::sync::Arc;

use pdfcraft_edit::{TextBlock, TextLine};

/// A row of a paragraph: its box, and the boxes of its words from left to right.
struct Row {
    /// Its first and last run, as indexes into the page's runs.
    runs: [usize; 2],
    rect: [f64; 4],
    words: Vec<[f64; 2]>,
    size: f64,
}

fn overlap(a: [f64; 2], b: [f64; 2]) -> f64 {
    a[1].min(b[1]) - a[0].max(b[0])
}

fn across(r: &[f64; 4]) -> [f64; 2] {
    [r[0], r[2]]
}

fn upward(r: &[f64; 4]) -> [f64; 2] {
    [r[1], r[3]]
}

/// Whether a reader comes to `b` before `a`.
fn reads_before(b: &[f64; 4], a: &[f64; 4]) -> bool {
    let (wide, high) = (overlap(across(a), across(b)), overlap(upward(a), upward(b)));
    let (width, height) = ((a[2] - a[0]).min(b[2] - b[0]), (a[3] - a[1]).min(b[3] - b[1]));
    let above = b[1] >= a[3] - height * 0.1 && wide > width * 0.5;
    let left = b[2] <= a[0] + 0.5 && high > height * 0.5;
    above || left
}

fn rows_of(block: &TextBlock, lines: &[TextLine]) -> Vec<Row> {
    let row = |row: &Vec<usize>| {
        let of: Vec<&TextLine> = row.iter().filter_map(|i| lines.get(*i)).collect();
        let rect = of.iter().map(|l| l.rect).reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])])?;
        let mut words: Vec<[f64; 2]> = of.iter().flat_map(|l| l.ink.iter().map(across)).collect();
        words.sort_by(|a, b| a[0].total_cmp(&b[0]));
        Some(Row { runs: [*row.iter().min()?, *row.iter().max()?], rect, words, size: of.iter().map(|l| l.size).fold(1.0, f64::max) })
    };
    block.rows.iter().filter_map(row).collect()
}

/// Whether `row` stands in `of`'s line, a word space at most from one of its words.
fn torn_from(row: &Row, of: &Row) -> bool {
    let (Some(first), Some(last)) = (row.words.first(), row.words.last()) else { return false };
    let space = row.size * 0.6;
    let apart = row.runs[0] > of.runs[1] + 1 || of.runs[0] > row.runs[1] + 1 || (of.runs[0] < row.runs[0] && row.runs[1] < of.runs[1]);
    let free = of.words.iter().all(|w| overlap(*w, [first[0], last[1]]) < row.size * 0.15);
    let near = of.words.iter().any(|w| (first[0] - w[1]).abs() < space || (w[0] - last[1]).abs() < space);
    (row.rect[1] - of.rect[1]).abs() < row.size * 0.1 && (row.size - of.size).abs() < 0.1 && apart && free && near
}

/// The step between the rows of a paragraph, when they are all about as far apart.
fn step(rows: &[Row]) -> Option<f64> {
    let steps: Vec<f64> = rows.windows(2).map(|w| w[0].rect[1] - w[1].rect[1]).collect();
    let first = *steps.first()?;
    steps.iter().all(|s| (s - first).abs() < 0.5).then_some(first)
}

fn start(block: &TextBlock) -> String {
    block.text.chars().take(40).collect()
}

/// Whether `row` has text on both sides of the strip and none in it, each side `least` wide.
fn parted(rows: &[&Row], strip: [f64; 2], least: f64) -> bool {
    let words = || rows.iter().flat_map(|r| r.words.iter());
    let left = words().filter(|w| w[1] <= strip[0] + 0.1).map(|w| w[1] - w[0]).sum::<f64>();
    let right = words().filter(|w| w[0] >= strip[1] - 0.1).map(|w| w[1] - w[0]).sum::<f64>();
    words().all(|w| overlap(*w, strip) <= 0.1) && left >= least && right >= least
}

fn main() {
    let detail = std::env::var_os("DETAIL").is_some();
    let only = std::env::var("PAGE").ok().and_then(|p| p.parse::<usize>().ok());
    let mut totals = [0usize; 10];
    let line = |c: &[usize; 10]| format!("{} | {} {} | {} {} {} | {} {} | {} {}", c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7], c[8], c[9]);
    let mut worst: Vec<(usize, String)> = Vec::new();
    println!(
        "file: pages | pages out of order, pairs | pages with splits, splits, full | pages with rows across a gutter, rows | pages with torn rows, rows"
    );
    for path in std::env::args().skip(1) {
        let name = std::path::Path::new(&path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let Some(doc) = std::fs::read(&path).ok().and_then(|bytes| pdfcraft_cos::Document::open(Arc::new(bytes)).ok()) else {
            println!("{name}: not opened");
            continue;
        };
        let pages = pdfcraft_model::pages(&doc).len();
        let mut counts = [0usize; 10];
        counts[0] = pages;
        for page in (0..pages).filter(|p| only.is_none_or(|o| o == p + 1)) {
            let (Ok(lines), Ok(blocks)) = (pdfcraft_edit::text_lines(&doc, page), pdfcraft_edit::text_blocks(&doc, page)) else { continue };
            let blocks: Vec<&TextBlock> = blocks
                .iter()
                .filter(|b| b.rotation.abs() < 0.01 && !b.invisible && !b.text.trim().is_empty() && b.rect.iter().all(|v| v.is_finite()))
                .collect();
            let rows: Vec<Vec<Row>> = blocks.iter().map(|b| rows_of(b, &lines)).collect();
            let say = |kind: &str, a: &TextBlock, b: &TextBlock| {
                if detail {
                    println!("  {kind}: {name} page {}: {:?} {:.0?} / {:?} {:.0?}", page + 1, start(a), a.rect, start(b), b.rect);
                }
            };
            let (mut order, mut split, mut full, mut gutter, mut torn) = (0, 0, 0, 0, 0);
            for (i, a) in blocks.iter().enumerate() {
                for (j, b) in blocks.iter().enumerate().skip(i + 1) {
                    if reads_before(&b.rect, &a.rect) {
                        order += 1;
                        say("order", a, b);
                    }
                    for (up, down) in [(i, j), (j, i)] {
                        let (u, d) = (blocks[up], blocks[down]);
                        let (Some(last), Some(first)) = (rows[up].last(), rows[down].first()) else { continue };
                        // Text drawn between the two that stands beside neither of their rows at the joint.
                        let drawn = last.runs[1].min(first.runs[1])..last.runs[0].max(first.runs[0]);
                        let level = |l: &TextLine, r: &Row| (l.rect[1] - r.rect[1]).abs() < r.size * 0.2 && l.rect[0] - r.rect[2] < r.size;
                        let between = drawn.filter_map(|i| lines.get(i)).skip(1).any(|l| !level(l, last) && !level(l, first));
                        let own = (step(&rows[up]), step(&rows[down]));
                        let apart = last.rect[1] - first.rect[1];
                        let agrees = [own.0, own.1].into_iter().flatten().all(|s| (s - apart).abs() < 0.3);
                        if between
                            && own != (None, None)
                            && agrees
                            && (u.rect[0] - d.rect[0]).abs() < 1.0
                            && u.base_font == d.base_font
                            && (u.size - d.size).abs() < 0.01
                        {
                            split += 1;
                            let room = u.rect[2].max(d.rect[2]) - last.rect[2];
                            let word = first.words.first().map_or(0.0, |w| w[1] - w[0]);
                            full += usize::from(word + u.size * 0.25 > room);
                            say(if word + u.size * 0.25 > room { "split, full" } else { "split" }, u, d);
                        }
                    }
                }
            }
            for (i, b) in blocks.iter().enumerate() {
                for row in &rows[i] {
                    let of = (0..blocks.len()).filter(|j| *j != i).find(|j| {
                        // Of two such pieces the shorter is the torn one.
                        rows[*j].iter().any(|of| of.rect[2] - of.rect[0] >= row.rect[2] - row.rect[0] && torn_from(row, of))
                    });
                    if let Some(a) = of {
                        torn += 1;
                        say("torn", blocks[a], b);
                    }
                }
            }
            // The page's rows by height, those at one height together.
            let mut all: Vec<&Row> = rows.iter().flatten().collect();
            all.sort_by(|a, b| b.rect[1].total_cmp(&a.rect[1]));
            let mut bands: Vec<Vec<&Row>> = Vec::new();
            for row in all {
                match bands.last_mut() {
                    Some(band) if band.first().is_some_and(|f| f.rect[1] - row.rect[1] < f.size * 0.4) => band.push(row),
                    _ => bands.push(vec![row]),
                }
            }
            for (i, block) in blocks.iter().enumerate() {
                for row in &rows[i] {
                    let strips = row.words.windows(2).map(|w| [w[0][1], w[1][0]]).filter(|s| s[1] - s[0] > row.size * 0.7);
                    let at = bands.iter().position(|band| band.iter().any(|r| std::ptr::eq(*r, row)));
                    let Some(at) = at.filter(|at| *at >= 4 && at + 4 < bands.len()) else { continue };
                    let least = row.size * 5.0;
                    let crossed = |s: [f64; 2]| parted(&[row], s, least) && bands[at - 4..=at + 4].iter().all(|band| parted(band, s, least));
                    if let Some(s) = strips.into_iter().find(|s| crossed(*s)) {
                        gutter += 1;
                        if detail {
                            println!("  gutter: {name} page {}: {:?} row {:.0?} strip {s:.0?}", page + 1, start(block), row.rect);
                        }
                    }
                }
            }
            for (at, n) in [order, split, gutter, torn].into_iter().enumerate() {
                let (pages_at, sum_at) = [(1, 2), (3, 4), (6, 7), (8, 9)][at];
                counts[pages_at] += usize::from(n > 0);
                counts[sum_at] += n;
            }
            counts[5] += full;
            if order + split + gutter + torn > 0 {
                worst.push((
                    order + split * 3 + gutter * 3 + torn * 3,
                    format!("{name} page {}: order {order}, split {split} ({full} full), gutter {gutter}, torn {torn}", page + 1),
                ));
            }
        }
        println!("{name}: {}", line(&counts));
        totals.iter_mut().zip(counts).for_each(|(t, c)| *t += c);
    }
    println!("total: {}", line(&totals));
    worst.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    println!("worst pages:");
    for (_, page) in worst.iter().take(40) {
        println!("  {page}");
    }
}
