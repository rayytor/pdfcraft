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

use std::collections::BTreeMap;
use std::sync::Arc;

use pdfcraft_engine::{BlockStyle, Edit, Session};

const ADDED: &str = " These words were added by the trial so that the paragraph needs another row or two on its page.";

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let ids = args.first().is_some_and(|a| a == "--ids");
    if ids {
        args.remove(0);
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
            let step = wordy.len().div_ceil(4).max(1);
            for &block in wordy.iter().step_by(step) {
                let Some(reflow) = session.get(id).and_then(|d| d.text_blocks(page).get(block).map(|b| b.reflow_text.clone())) else { continue };
                let middle = reflow.char_indices().filter(|(_, c)| *c == ' ').map(|(i, _)| i).nth(reflow.matches(' ').count() / 2);
                let drafts = [
                    (format!("{reflow}{ADDED}"), false),
                    (middle.map_or_else(|| reflow.clone(), |at| format!("{}\n{}", &reflow[..at], &reflow[at + 1..])), true),
                ];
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
