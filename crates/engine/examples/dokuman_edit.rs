//! Headless stand-in for Dokuman's text editing: open a PDF, list a page's paragraphs, and edit
//! one the way Dokuman's window does (`Edit::EditTextBlock` with `push_below: true` on the
//! paragraph's `reflow_text`, then `save_bytes`).
//!
//! Usage (pages and paragraphs count from 1, as Poppler does):
//!
//! ```text
//! cargo run -j 8 -p pdfcraft-engine --example dokuman_edit -- list IN.pdf PAGE
//! cargo run -j 8 -p pdfcraft-engine --example dokuman_edit -- edit IN.pdf PAGE PARA OUT.pdf OP [--typed]
//! ```
//!
//! `OP` is one of
//! - `after=WORD=TEXT`  insert TEXT right after the first WORD (e.g. `after=düşünmeyeceksin=!`)
//! - `delete=WORD`      remove the first WORD and one space next to it
//! - `prepend=TEXT`     put TEXT at the start (`prepend=This sentence was added by the test. `)
//! - `replace=OLD=NEW`  replace the first OLD with NEW (`\\n` in either stands for a line break)
//! - `same`             apply the paragraph's own text unchanged
//!
//! Several edits can be given joined with ` && ` (applied in order).
//!
//! `--typed` types the change one character at a time as Dokuman does on each key press: undo
//! the previous draft, apply the next. Without it the final text is applied once.
//! `edit` also prints the paragraph's box and the draft's measured box (`text_edit_layout`, which
//! decides how far `push_below` moves the text below).
//! `dump IN PAGE [LAST]` prints every paragraph's whole reflow text, pages PAGE to LAST.
//! `list` prints each paragraph's number, box, font, size and the start of its text; `lines`
//! (same arguments) each text run's font, style, size, box and text.
//! `edit` prints each `font:` the edit drew missing letters with (`Document::font_substitutes`).

use std::sync::Arc;

use pdfcraft_engine::{BlockStyle, Edit, Session};

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let usage = "usage: list IN PAGE | lines IN PAGE | edit IN PAGE PARA OUT OP [--typed]";
    let cmd = args.first().ok_or(usage)?;
    let path = args.get(1).ok_or(usage)?;
    let page: usize = args.get(2).ok_or(usage)?.parse::<usize>().map_err(|e| e.to_string())?.checked_sub(1).ok_or("pages count from 1")?;
    let bytes = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    let mut session = Session::new();
    let id = session.open(path.clone(), Some(path.clone()), Arc::new(bytes), None).map_err(|e| e.to_string())?;
    let blocks = session.get(id).ok_or("gone")?.text_blocks(page);
    match cmd.as_str() {
        "list" => {
            for (i, b) in blocks.iter().enumerate() {
                let start: String = b.reflow_text.chars().take(70).collect();
                println!(
                    "{:3} [{:7.1} {:7.1} {:7.1} {:7.1}] {} {:.2}pt rows={} | {}",
                    i + 1,
                    b.rect[0],
                    b.rect[1],
                    b.rect[2],
                    b.rect[3],
                    b.base_font,
                    b.size,
                    b.rows.len(),
                    start.replace('\n', "⏎")
                );
            }
            Ok(())
        }
        "dump" => {
            // Every paragraph's whole reflow text, pages PAGE to LAST (default: PAGE), a hard
            // line end shown as ⏎: what a rewrap keeps and what it rejoins.
            let last: usize = args.get(3).map_or(Ok(page + 1), |a| a.parse::<usize>()).map_err(|e| e.to_string())?;
            let doc = session.get(id).ok_or("gone")?;
            for p in page..last.min(doc.info.pages.len()) {
                for (i, b) in doc.text_blocks(p).iter().enumerate() {
                    println!(
                        "p{} {:3} rows={} [{:.1} {:.1} {:.1} {:.1}] | {}",
                        p + 1,
                        i + 1,
                        b.rows.len(),
                        b.rect[0],
                        b.rect[1],
                        b.rect[2],
                        b.rect[3],
                        b.reflow_text.replace('\n', "⏎")
                    );
                }
            }
            Ok(())
        }
        "lines" => {
            // Each text line (run) of the page: font resource, /BaseFont, bold, italic, size, box, text.
            for (i, l) in session.get(id).ok_or("gone")?.text_lines(page).iter().enumerate() {
                println!(
                    "{i:4} {} {} b={} i={} {:.2} [{:.1} {:.1} {:.1} {:.1}] {:?}",
                    l.font, l.base_font, l.bold, l.italic, l.size, l.rect[0], l.rect[1], l.rect[2], l.rect[3], l.text
                );
            }
            Ok(())
        }
        "edit" => {
            let para: usize =
                args.get(3).ok_or(usage)?.parse::<usize>().map_err(|e| e.to_string())?.checked_sub(1).ok_or("paragraphs count from 1")?;
            let out = args.get(4).ok_or(usage)?;
            let op = args.get(5).ok_or(usage)?;
            let typed = args.iter().any(|a| a == "--typed");
            let block = blocks.get(para).ok_or("no such paragraph")?;
            let original = block.reflow_text.clone();
            let target = change(&original, op)?;
            // The drafts the key presses produce, the last one being the target.
            let drafts: Vec<String> = if typed { typing(&original, &target) } else { vec![target.clone()] };
            let layout = session.get(id).ok_or("gone")?.text_edit_layout(page, para, &target, &BlockStyle::default())?;
            eprintln!("box before {:?}, draft measured {:?}", layout.source_rect, layout.draft_rect);
            let started = std::time::Instant::now();
            let mut applied = false;
            for draft in &drafts {
                if applied {
                    session.undo(id).map_err(|e| e.to_string())?;
                }
                let style = BlockStyle { push_below: true, ..Default::default() };
                session.apply(id, Edit::EditTextBlock { page, block: para, text: draft.clone(), style }).map_err(|e| e.to_string())?;
                applied = true;
            }
            eprintln!("{} apply(s) in {:.2?}", drafts.len(), started.elapsed());
            // What the last apply said about fonts (Document::font_substitutes).
            for notice in session.get(id).ok_or("gone")?.font_substitutes() {
                println!("font: {notice:?}");
                println!("font: {notice}");
            }
            let bytes = session.save_bytes(id).map_err(|e| e.to_string())?;
            std::fs::write(out, bytes.as_slice()).map_err(|e| format!("{out}: {e}"))?;
            println!("old: {}", original.replace('\n', "⏎"));
            println!("new: {}", target.replace('\n', "⏎"));
            Ok(())
        }
        _ => Err(usage.into()),
    }
}

fn change(text: &str, op: &str) -> Result<String, String> {
    if let Some((a, b)) = op.split_once(" && ") {
        return change(&change(text, a)?, b);
    }
    if let Some(rest) = op.strip_prefix("replace=") {
        let (old, new) = rest.split_once('=').ok_or("replace=OLD=NEW")?;
        let (old, new) = (old.replace("\\n", "\n"), new.replace("\\n", "\n"));
        let at = text.find(&old).ok_or_else(|| format!("{old:?} is not in the paragraph"))?;
        return Ok(format!("{}{new}{}", &text[..at], &text[at + old.len()..]));
    }
    if op == "same" {
        return Ok(text.to_owned());
    }
    if let Some(rest) = op.strip_prefix("after=") {
        let (word, add) = rest.split_once('=').ok_or("after=WORD=TEXT")?;
        let at = text.find(word).ok_or_else(|| format!("{word:?} is not in the paragraph"))? + word.len();
        return Ok(format!("{}{add}{}", &text[..at], &text[at..]));
    }
    if let Some(word) = op.strip_prefix("delete=") {
        let at = text.find(word).ok_or_else(|| format!("{word:?} is not in the paragraph"))?;
        let mut end = at + word.len();
        let mut start = at;
        if text[end..].starts_with(' ') {
            end += 1;
        } else if text[..start].ends_with(' ') {
            start -= 1;
        }
        return Ok(format!("{}{}", &text[..start], &text[end..]));
    }
    if let Some(add) = op.strip_prefix("prepend=") {
        return Ok(format!("{add}{text}"));
    }
    Err(format!("unknown edit {op:?}"))
}

/// The drafts typing turns `from` into `to` with: one key press per character added (or one
/// Backspace per character removed), at the place where the two texts differ.
fn typing(from: &str, to: &str) -> Vec<String> {
    let prefix = from.chars().zip(to.chars()).take_while(|(a, b)| a == b).count();
    let a: Vec<char> = from.chars().collect();
    let b: Vec<char> = to.chars().collect();
    let suffix = a[prefix..].iter().rev().zip(b[prefix..].iter().rev()).take_while(|(x, y)| x == y).count();
    let (head, tail) = (&a[..prefix], &a[a.len() - suffix..]);
    let removed = a.len() - suffix - prefix;
    let added = &b[prefix..b.len() - suffix];
    let mut drafts = Vec::new();
    for k in (0..removed).rev() {
        let s: String = head.iter().chain(&a[prefix..prefix + k]).chain(tail).collect();
        drafts.push(s);
    }
    for k in 1..=added.len() {
        let s: String = head.iter().chain(&added[..k]).chain(tail).collect();
        drafts.push(s);
    }
    if drafts.is_empty() {
        drafts.push(to.to_owned());
    }
    drafts
}
