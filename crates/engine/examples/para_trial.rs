//! Counts how often an edit of one paragraph is refused, or regroups the other paragraphs of its
//! page (Dokuman): on every page of each PDF, up to four paragraphs get words added at their end
//! (the paragraph grows and what lies below it moves) and a line end typed in their middle, each
//! edit undone again. Nothing is saved.
//!
//! ```text
//! cargo run -j 8 --release -p pdfcraft-engine --example para_trial -- [--ids] FILE.pdf...
//! ```
//!
//! `--ids` sends the edits with [`BlockStyle::ids`], as Dokuman does. Prints one line for each
//! refusal or regrouping and the totals at the end.
//!
//! `--settings` (after `--ids`) measures something else: whether the paragraphs keep their settings
//! (`Document::paragraph_settings`) when only their text is edited. Each trial paragraph is shortened
//! to its first five words, gets its text back, loses its last word and gets two words at its
//! end, one edit after the other; all four are then undone. After each edit every setting that is no
//! longer what it was on the untouched page is counted, and after the second whether its rows
//! are where they were. `DETAIL=1` prints each change.

use std::collections::BTreeMap;
use std::sync::Arc;

use pdfcraft_engine::{BlockStyle, Edit, Session, TextAlign};

const ADDED: &str = " These words were added by the trial so that the paragraph needs another row or two on its page.";

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let ids = args.first().is_some_and(|a| a == "--ids");
    if ids {
        args.remove(0);
    }
    if args.first().is_some_and(|a| a == "--settings") {
        args.remove(0);
        return settings_trial(&args, ids);
    }
    let (mut trials, mut regrouped, mut unsplit) = (0usize, 0usize, 0usize);
    let mut refusals: BTreeMap<String, usize> = BTreeMap::new();
    for path in &args {
        let name = std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let Ok(bytes) = std::fs::read(path) else {
            eprintln!("{path}: can't be read");
            continue;
        };
        let mut session = Session::new();
        let Ok(id) = session.open(path.clone(), Some(path.clone()), Arc::new(bytes), None) else {
            eprintln!("{path}: can't be opened");
            continue;
        };
        let pages = session.get(id).map_or(0, |d| d.page_boxes().len());
        // `PAGE=n` (from 1) tries that page only.
        let only = std::env::var("PAGE").ok().and_then(|p| p.parse::<usize>().ok());
        for page in (0..pages).filter(|p| only.is_none_or(|o| o == p + 1)) {
            let before: Vec<String> = session.get(id).map(|d| d.text_blocks(page).iter().map(|b| b.text.clone()).collect()).unwrap_or_default();
            let wordy: Vec<usize> = before.iter().enumerate().filter(|(_, t)| t.split_whitespace().count() >= 6).map(|(i, _)| i).collect();
            // `ALL=1` tries every paragraph: which four are tried goes by the reading order, so two versions
            // that read a page in another order are compared only this way.
            let step = if std::env::var_os("ALL").is_some() { 1 } else { wordy.len().div_ceil(4).max(1) };
            for &block in wordy.iter().step_by(step) {
                let Some(reflow) = session.get(id).and_then(|d| d.text_blocks(page).get(block).map(|b| b.reflow_text.clone())) else { continue };
                let middle = reflow.char_indices().filter(|(_, c)| *c == ' ').map(|(i, _)| i).nth(reflow.matches(' ').count() / 2);
                let drafts = [
                    (format!("{reflow}{ADDED}"), false),
                    (middle.map_or_else(|| reflow.clone(), |at| format!("{}\n{}", &reflow[..at], &reflow[at + 1..])), true),
                ];
                if std::env::var_os("ALL").is_some() {
                    println!("tried: {name} page {} paragraph {}: {:?}", page + 1, block + 1, before[block]);
                }
                for (draft, paragraphs) in drafts {
                    trials += 1;
                    let style = BlockStyle { push_below: true, paragraphs, list_item: paragraphs, ids, ..Default::default() };
                    match session.apply(id, Edit::EditTextBlock { page, block, text: draft, style }) {
                        Ok(_) => {
                            let after: Vec<String> =
                                session.get(id).map(|d| d.text_blocks(page).iter().map(|b| b.text.clone()).collect()).unwrap_or_default();
                            // Every other paragraph is still there as it was, each as often.
                            if std::env::var_os("DETAIL").is_some() {
                                for t in before.iter().filter(|t| !after.contains(t)) {
                                    println!("  was: {t:?}");
                                }
                                for t in after.iter().filter(|t| !before.contains(t)) {
                                    println!("  now: {t:?}");
                                }
                            }
                            // A line end typed in a paragraph makes one more.
                            if paragraphs && after.len() != before.len() + 1 {
                                unsplit += 1;
                                println!(
                                    "enter: {name} page {} paragraph {}: {} paragraphs, then {}",
                                    page + 1,
                                    block + 1,
                                    before.len(),
                                    after.len()
                                );
                            }
                            let mut left = after;
                            let lost: Vec<&String> = before
                                .iter()
                                .enumerate()
                                .filter(|(i, _)| *i != block)
                                .filter(|(_, t)| match left.iter().position(|a| a == *t) {
                                    Some(at) => {
                                        left.swap_remove(at);
                                        false
                                    }
                                    None => true,
                                })
                                .map(|(_, t)| t)
                                .collect();
                            if !lost.is_empty() {
                                regrouped += 1;
                                let start: String = lost[0].chars().take(40).collect();
                                println!(
                                    "regrouped: {name} page {} paragraph {} ({}): {} other(s), first {start:?}",
                                    page + 1,
                                    block + 1,
                                    if paragraphs { "enter" } else { "grow" },
                                    lost.len()
                                );
                            }
                            if session.undo(id).is_err() {
                                eprintln!("{name} page {}: undo failed", page + 1);
                            }
                        }
                        Err(e) => {
                            let said = e.to_string();
                            println!("refused: {name} page {} paragraph {}: {said}", page + 1, block + 1);
                            let kind: String = said.chars().take_while(|c| *c != ':' && *c != '(').take(70).collect();
                            *refusals.entry(kind).or_default() += 1;
                        }
                    }
                }
            }
        }
    }
    println!("trials: {trials}");
    println!("regrouped: {regrouped}");
    println!("line ends that made no paragraph, or several: {unsplit}");
    println!("refused: {}", refusals.values().sum::<usize>());
    for (kind, n) in &refusals {
        println!("  {n} x {kind}");
    }
}

/// What the edits of [`settings_trial`] are called, in their order.
const STEPS: [&str; 4] = ["five words", "text back", "last word gone", "two words more"];

/// The measurement `--settings` asks for.
fn settings_trial(paths: &[String], ids: bool) {
    let detail = std::env::var_os("DETAIL").is_some();
    let only = std::env::var("PAGE").ok().and_then(|p| p.parse::<usize>().ok());
    let mut counts: BTreeMap<(usize, &str), usize> = BTreeMap::new();
    let (mut paragraphs, mut lost, mut refused) = (0usize, 0usize, 0usize);
    let (mut restored, mut other_rows, mut lines_moved, mut starts_moved, mut ends_moved) = (0usize, 0usize, 0usize, 0usize, 0usize);
    for path in paths {
        let name = std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let Ok(bytes) = std::fs::read(path) else { continue };
        let mut session = Session::new();
        let Ok(id) = session.open(path.clone(), Some(path.clone()), Arc::new(bytes), None) else { continue };
        let pages = session.get(id).map_or(0, |d| d.page_boxes().len());
        for page in (0..pages).filter(|p| only.is_none_or(|o| o == p + 1)) {
            let blocks = session.get(id).map(|d| d.text_blocks(page)).unwrap_or_default();
            let wordy: Vec<usize> = blocks.iter().enumerate().filter(|(_, b)| b.text.split_whitespace().count() >= 6).map(|(i, _)| i).collect();
            for &block in wordy.iter().step_by(wordy.len().div_ceil(4).max(1)) {
                let Some(doc) = session.get(id) else { continue };
                let Some(before) = doc.paragraph_settings(page, block) else { continue };
                let rows = doc.paragraph_rows(page, block);
                let whole = blocks[block].reflow_text.clone();
                let drafts = [first_words(&whole, 5), whole.clone(), without_last_word(&whole), format!("{} and more", without_last_word(&whole))];
                paragraphs += 1;
                let (mut at, mut number, mut applied) = (block, None, 0);
                for (step, draft) in drafts.iter().enumerate() {
                    let style = BlockStyle { push_below: true, ids, ..Default::default() };
                    if let Err(e) = session.apply(id, Edit::EditTextBlock { page, block: at, text: draft.clone(), style }) {
                        refused += 1;
                        if detail {
                            println!("{name} page {} paragraph {} {}: refused: {e}", page + 1, block + 1, STEPS[step]);
                        }
                        break;
                    }
                    applied += 1;
                    let Some(doc) = session.get(id) else { break };
                    let now = doc.text_blocks(page);
                    let letters = |t: &str| t.chars().filter(|c| !c.is_whitespace() && *c != '-').collect::<String>();
                    let found = match number {
                        Some(_) => now.iter().position(|b| b.id == number),
                        None => Some(at),
                    };
                    let Some(found) = found.filter(|i| now.get(*i).is_some_and(|b| letters(&b.reflow_text) == letters(draft))) else {
                        lost += 1;
                        if detail {
                            println!("{name} page {} paragraph {} {}: not found again", page + 1, block + 1, STEPS[step]);
                        }
                        break;
                    };
                    (at, number) = (found, now[found].id);
                    let places = doc.paragraph_rows(page, at);
                    if let Some(after) = doc.paragraph_settings(page, at) {
                        let mut note = |what: &'static str, was: String, is: String| {
                            *counts.entry((step, what)).or_default() += 1;
                            if detail {
                                println!("{name} page {} paragraph {} {}: {what} {was} -> {is}", page + 1, block + 1, STEPS[step]);
                            }
                        };
                        let far = |a: f64, b: f64| (a - b).abs() > 0.5;
                        let edge = |s: &pdfcraft_engine::ParagraphSettings| s.first.min(s.rest);
                        let show = |v: f64| format!("{v:.1}");
                        if after.align != before.align {
                            note("alignment", format!("{:?}", before.align), format!("{:?}", after.align));
                        }
                        if matches!(before.align, TextAlign::Left | TextAlign::Justify) {
                            if far(edge(&before), edge(&after)) {
                                note("left edge", show(edge(&before)), show(edge(&after)));
                            }
                            if far(before.first - before.rest, after.first - after.rest) {
                                note("first-row offset", show(before.first - before.rest), show(after.first - after.rest));
                            }
                        }
                        let width = |s: &pdfcraft_engine::ParagraphSettings| s.right - edge(s);
                        if far(width(&before), width(&after)) {
                            note("wrap width", show(width(&before)), show(width(&after)));
                        }
                        if (before.step - after.step).abs() > 0.1 {
                            note("row step", show(before.step), show(after.step));
                        }
                    }
                    if step == 1 {
                        let apart = |of: usize| rows.iter().zip(&places).position(|(a, b)| (a[of] - b[of]).abs() > 0.5);
                        let elsewhere = |count: &mut usize, what: &str, r: usize| {
                            *count += 1;
                            if detail {
                                println!(
                                    "{name} page {} paragraph {} round trip: {what} {:.1?} -> {:.1?}",
                                    page + 1,
                                    block + 1,
                                    rows.get(r),
                                    places.get(r)
                                );
                            }
                        };
                        // Counted once each, by the worst that is wrong with it.
                        if rows.len() != places.len() {
                            elsewhere(
                                &mut other_rows,
                                &format!("{} rows, then {}: last", rows.len(), places.len()),
                                rows.len().min(places.len()) - 1,
                            );
                        } else if let Some(r) = apart(0) {
                            elsewhere(&mut lines_moved, "baseline", r);
                        } else if let Some(r) = apart(1) {
                            elsewhere(&mut starts_moved, "row start", r);
                        } else if let Some(r) = apart(2) {
                            elsewhere(&mut ends_moved, "row end", r);
                        } else {
                            restored += 1;
                        }
                    }
                }
                for _ in 0..applied {
                    if session.undo(id).is_err() {
                        eprintln!("{name} page {}: undo failed", page + 1);
                    }
                }
            }
        }
    }
    println!("paragraphs: {paragraphs}");
    for what in ["alignment", "left edge", "first-row offset", "wrap width", "row step"] {
        let of = |step: usize| counts.get(&(step, what)).copied().unwrap_or(0);
        println!("changed {what}: {} {} {} {}", of(0), of(1), of(2), of(3));
    }
    println!("round trip restored: {restored}");
    println!("round trip with other rows: {other_rows}");
    println!("round trip with rows higher or lower: {lines_moved}");
    println!("round trip with rows that start elsewhere: {starts_moved}");
    println!("round trip with only row ends elsewhere: {ends_moved}");
    println!("sequences refused: {refused}");
    println!("paragraphs not found again: {lost}");
}

/// The first `n` words of `text`, spaced as they are.
fn first_words(text: &str, n: usize) -> String {
    let (mut words, mut inside) = (0, false);
    for (at, c) in text.char_indices() {
        if c.is_whitespace() {
            if inside && words == n {
                return text[..at].to_owned();
            }
            inside = false;
        } else if !inside {
            (words, inside) = (words + 1, true);
        }
    }
    text.to_owned()
}

fn without_last_word(text: &str) -> String {
    let text = text.trim_end();
    text[..text.rfind(char::is_whitespace).unwrap_or(text.len())].trim_end().to_owned()
}
