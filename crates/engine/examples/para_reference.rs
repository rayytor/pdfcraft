//! Writes down the paragraphs guessed on every page of some PDFs, and checks later that they are
//! still guessed the same (Dokuman): a change to a grouping threshold shows which pages of which
//! files group differently. The PDFs are only read.
//!
//! ```text
//! cargo run -j 8 -p pdfcraft-engine --example para_reference -- write DIR FILE.pdf...
//! cargo run -j 8 -p pdfcraft-engine --example para_reference -- check DIR FILE.pdf...
//! ```
//!
//! `write` makes `DIR/<file name>.txt` for each PDF: a line `== page <n>` per page, then one line
//! per paragraph (its box, rows, size, length and first 60 characters). `check` compares with
//! those files, prints each page that differs and the totals, and exits with status 1 if a page
//! differs or a file has no reference.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use pdfcraft_engine::Session;

/// How many differing paragraph lines `check` shows for one page.
const SHOWN: usize = 3;

/// A number with one decimal, never `-0.0`.
fn number(value: f64) -> String {
    let text = format!("{value:.1}");
    if text == "-0.0" { "0.0".to_string() } else { text }
}

/// The reference text of one PDF, or `not opened`.
fn describe(path: &str) -> String {
    let not_opened = "not opened\n".to_string();
    let Ok(bytes) = std::fs::read(path) else { return not_opened };
    let mut session = Session::new();
    let Ok(id) = session.open(path.to_string(), Some(path.to_string()), Arc::new(bytes), None) else {
        return not_opened;
    };
    let Some(document) = session.get(id) else { return not_opened };
    let mut out = String::new();
    for page in 0..document.page_boxes().len() {
        out.push_str(&format!("== page {}\n", page + 1));
        for block in document.text_blocks(page) {
            let [x0, y0, x1, y1] = block.rect.map(number);
            let start: String = block.text.chars().take(60).map(|c| if matches!(c, '\n' | '\r' | '\t') { ' ' } else { c }).collect();
            out.push_str(&format!(
                "{x0} {y0} {x1} {y1} rows={} size={} chars={} | {start}\n",
                block.rows.len(),
                number(block.size),
                block.text.chars().count(),
            ));
        }
    }
    out
}

/// The paragraph lines of each page of a reference text, in page order.
fn pages(text: &str) -> Vec<Vec<&str>> {
    let mut pages: Vec<Vec<&str>> = Vec::new();
    for line in text.lines() {
        if line.starts_with("== page ") {
            pages.push(Vec::new());
        } else if let Some(page) = pages.last_mut() {
            page.push(line);
        }
    }
    pages
}

/// Prints each page of `name` that differs between `was` and `now`; returns how many do.
fn compare(name: &str, was: &str, now: &str) -> usize {
    // A file that stops or starts being openable has no pages on one side.
    if was != now && (was.starts_with("not opened") || now.starts_with("not opened")) {
        let state = if now.starts_with("not opened") { "is not opened, was opened" } else { "is opened, was not opened" };
        println!("differs: {name} {state}");
    }
    let (was, now) = (pages(was), pages(now));
    let mut differing = 0;
    for page in 0..was.len().max(now.len()) {
        let (old, new) = (was.get(page), now.get(page));
        if old == new {
            continue;
        }
        differing += 1;
        let (old, new) = (old.map_or(&[][..], Vec::as_slice), new.map_or(&[][..], Vec::as_slice));
        println!("differs: {name} page {}: {} paragraphs, was {}", page + 1, new.len(), old.len());
        let changed = (0..old.len().max(new.len())).filter(|&i| old.get(i) != new.get(i));
        for i in changed.take(SHOWN) {
            println!("  old: {}", old.get(i).unwrap_or(&"(none)"));
            println!("  new: {}", new.get(i).unwrap_or(&"(none)"));
        }
    }
    differing
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (write, dir, files) = match args.as_slice() {
        [mode, dir, files @ ..] if (mode == "write" || mode == "check") && !files.is_empty() => (mode == "write", PathBuf::from(dir), files),
        _ => {
            eprintln!("usage: para_reference write|check DIR FILE.pdf...");
            return ExitCode::from(2);
        }
    };
    if write {
        if let Err(e) = std::fs::create_dir_all(&dir) {
            eprintln!("{}: {e}", dir.display());
            return ExitCode::FAILURE;
        }
        // The reference never goes into a folder that holds one of the PDFs.
        let real = |p: &Path| std::fs::canonicalize(p).ok();
        let target = real(&dir);
        if files.iter().any(|f| Path::new(f).parent().map(|p| if p.as_os_str().is_empty() { Path::new(".") } else { p }).and_then(real) == target) {
            eprintln!("{}: holds a PDF; choose another folder", dir.display());
            return ExitCode::FAILURE;
        }
    }
    let (mut total, mut differing, mut missing, mut failed) = (0usize, 0usize, 0usize, false);
    for path in files {
        let Some(name) = Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()) else {
            eprintln!("{path}: not a file");
            failed = true;
            continue;
        };
        let reference = dir.join(format!("{name}.txt"));
        let now = describe(path);
        total += pages(&now).len();
        if write {
            if let Err(e) = std::fs::write(&reference, &now) {
                eprintln!("{}: {e}", reference.display());
                failed = true;
            }
        } else if let Ok(was) = std::fs::read_to_string(&reference) {
            differing += compare(&name, &was, &now);
            failed |= was != now;
        } else {
            missing += 1;
            println!("missing reference: {name}");
        }
    }
    println!("pages: {total}");
    if !write {
        println!("pages that differ: {differing}");
    }
    if failed || missing > 0 { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}
