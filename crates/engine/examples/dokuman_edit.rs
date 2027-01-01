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
//! - `color=WORD=RRGGBB` colour the first WORD (hex RGB), text unchanged
//! - `bold=WORD`, `unbold=WORD`, `italic=WORD`, `unitalic=WORD`  set or clear bold/italic on it
//! - `size=WORD=+3`     its size plus (or minus) points
//!
//! Several edits can be given joined with ` && ` (applied in order); formatting OPs find their
//! WORD in the text the text OPs give, and send one `RangeStyle` each, built as Dokuman's
//! `Draft::ranges` builds them: a property is sent only for the letters whose source look
//! differs from the one asked for (bold on an already bold word sends nothing).
//!
//! With `PARAGRAPHS=1` in the environment the line ends the edit adds end paragraphs, as a line end
//! typed in Dokuman does (`paragraphs` and `list_item`).
//! With `IDS=1` the page's paragraphs are numbered and keep their settings (`ids`), as in Dokuman.
//! `--typed` types the change one character at a time as Dokuman does on each key press: undo
//! the previous draft, apply the next. Without it the final text is applied once.
//! `edit` also prints the paragraph's box and the draft's measured box (`text_edit_layout`, which
//! decides how far `push_below` moves the text below).
//! `dump IN PAGE [LAST]` prints every paragraph's whole reflow text, pages PAGE to LAST.
//! `editor IN PAGE PARA` prints one paragraph's editor and reflow text, rows and spans.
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
                    "{:3} [{:7.1} {:7.1} {:7.1} {:7.1}] {} {:.2}pt rows={}{} | {}",
                    i + 1,
                    b.rect[0],
                    b.rect[1],
                    b.rect[2],
                    b.rect[3],
                    b.base_font,
                    b.size,
                    b.rows.len(),
                    // The count in its number (`ids`), where the page has them.
                    b.id.map(|id| format!(" id={}", id & 0x7ffff)).unwrap_or_default(),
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
        "editor" => {
            // One paragraph's editor text and reflow text, quoted (`editor IN PAGE PARA`).
            let para: usize =
                args.get(3).ok_or(usage)?.parse::<usize>().map_err(|e| e.to_string())?.checked_sub(1).ok_or("paragraphs count from 1")?;
            let b = blocks.get(para).ok_or("no such paragraph")?;
            println!("editor: {:?}\nreflow: {:?}\nrows: {:?}\nspans: {:?}", b.editor_text, b.reflow_text, b.rows, b.spans);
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
            let (text_ops, format_ops): (Vec<&str>, Vec<&str>) = op.split(" && ").partition(|o| !is_format(o));
            let target = if text_ops.is_empty() { original.clone() } else { change(&original, &text_ops.join(" && "))? };
            let looks = looks(block, &session.get(id).ok_or("gone")?.text_lines(page), &original);
            let ranges = format_ranges(&original, &target, &looks, &format_ops)?;
            for r in &ranges {
                eprintln!(
                    "range {:?} {:?}: size {:?} color {:?} bold {:?} italic {:?}",
                    r.range,
                    &target[r.range.clone()],
                    r.size,
                    r.color,
                    r.bold,
                    r.italic
                );
            }
            // The drafts the key presses produce, the last one being the target.
            let drafts: Vec<String> = if typed { typing(&original, &target) } else { vec![target.clone()] };
            // With PARAGRAPHS set, the line ends typed end paragraphs, as Dokuman sends a typed
            // line end (`paragraphs` and `list_item`).
            let paragraphs = std::env::var_os("PARAGRAPHS").is_some();
            let style = |draft: &str| BlockStyle {
                push_below: true,
                ids: std::env::var_os("IDS").is_some(),
                paragraphs,
                list_item: paragraphs,
                ranges: if draft == target { ranges.clone() } else { Vec::new() },
                ..Default::default()
            };
            let layout = session.get(id).ok_or("gone")?.text_edit_layout(page, para, &target, &style(&target))?;
            eprintln!("box before {:?}, draft measured {:?}", layout.source_rect, layout.draft_rect);
            let started = std::time::Instant::now();
            let mut applied = false;
            for draft in &drafts {
                if applied {
                    session.undo(id).map_err(|e| e.to_string())?;
                }
                session.apply(id, Edit::EditTextBlock { page, block: para, text: draft.clone(), style: style(draft) }).map_err(|e| e.to_string())?;
                applied = true;
            }
            eprintln!("{} apply(s) in {:.2?}", drafts.len(), started.elapsed());
            // With FLOW set, what overflows moves on page by page as Dokuman's window moves it
            // (`push_on`), a page added after the last one when that one overflows.
            if std::env::var_os("FLOW").is_some() {
                let mut p = page;
                loop {
                    let d = session.get(id).ok_or("gone")?;
                    let last = p + 1 >= d.page_boxes().len();
                    if last && !d.page_overflows(p) {
                        break;
                    }
                    let edit = if last { Edit::PushToNextPageAuto { page: p } } else { Edit::PushToNextPage { page: p } };
                    match session.apply(id, edit) {
                        Ok(_) => eprintln!("flow: page {} moved on", p + 1),
                        Err(e) => {
                            eprintln!("flow: page {}: {e}", p + 1);
                            break;
                        }
                    }
                    p += 1;
                    if std::env::var_os("FLOW_SAVE").is_some() {
                        let bytes = session.save_bytes(id).map_err(|e| e.to_string())?;
                        std::fs::write(format!("{out}.{p}.pdf"), bytes.as_slice()).map_err(|e| format!("{out}: {e}"))?;
                    }
                }
            }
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

/// How a character of the source text looks: bold, italic, colour, size.
#[derive(Clone, Copy, PartialEq)]
struct Look {
    bold: bool,
    italic: bool,
    color: [f64; 3],
    size: f64,
}

fn is_format(op: &str) -> bool {
    ["color=", "bold=", "unbold=", "italic=", "unitalic=", "size="].iter().any(|p| op.starts_with(p))
}

/// Each character of `reflow` (the text Dokuman edits) and its source look, as Dokuman's
/// `formats_from_runs` works it out: the paragraph's runs are byte ranges of `editor_text`, and the
/// two texts are matched by their characters other than white space and soft hyphens.
fn looks(block: &pdfcraft_engine::TextBlock, lines: &[pdfcraft_engine::TextLine], reflow: &str) -> Vec<Look> {
    let counts = |c: char| !c.is_whitespace() && c != '\u{ad}';
    let runs: Vec<(std::ops::Range<usize>, Look)> = block
        .spans
        .iter()
        .filter_map(|(r, l)| {
            let l = lines.get(*l)?;
            Some((r.clone(), Look { bold: l.bold, italic: l.italic, color: l.color, size: l.size }))
        })
        .collect();
    let look = |at: usize| {
        runs.iter()
            .find(|(r, _)| r.contains(&at))
            .or_else(|| runs.iter().rev().find(|(r, _)| r.start <= at))
            .or(runs.first())
            .map(|(_, f)| *f)
            .unwrap_or(Look { bold: false, italic: false, color: [0.0; 3], size: block.size })
    };
    let mut source = block.editor_text.char_indices().filter(|&(_, c)| counts(c));
    let mut last = look(0);
    reflow
        .chars()
        .map(|c| {
            if counts(c)
                && let Some((at, _)) = source.next()
            {
                last = look(at);
            }
            last
        })
        .collect()
}

/// The ranges the formatting OPs ask for, in `target`, as Dokuman's `Draft::ranges` sends them.
/// Characters the text OPs kept keep their source look; added ones look like the one before.
fn format_ranges(original: &str, target: &str, looks: &[Look], ops: &[&str]) -> Result<Vec<pdfcraft_engine::RangeStyle>, String> {
    // Source look of each target character: the common prefix and suffix keep theirs.
    let (a, b): (Vec<char>, Vec<char>) = (original.chars().collect(), target.chars().collect());
    let prefix = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let suffix = a[prefix..].iter().rev().zip(b[prefix..].iter().rev()).take_while(|(x, y)| x == y).count();
    let fallback = Look { bold: false, italic: false, color: [0.0; 3], size: 10.0 };
    let original_look: Vec<Look> = (0..b.len())
        .map(|i| {
            let k = if i < prefix {
                i
            } else if i >= b.len() - suffix {
                a.len() - (b.len() - i)
            } else {
                prefix.saturating_sub(1)
            };
            looks.get(k).copied().unwrap_or(fallback)
        })
        .collect();
    let mut wanted = original_look.clone();
    for op in ops {
        let (kind, rest) = op.split_once('=').ok_or("format OP needs =")?;
        let (word, value) = match rest.split_once('=') {
            Some((w, v)) => (w, Some(v)),
            None => (rest, None),
        };
        let at = target.find(word).ok_or_else(|| format!("{word:?} is not in the paragraph"))?;
        let first = target[..at].chars().count();
        for w in &mut wanted[first..first + word.chars().count()] {
            match kind {
                "bold" => w.bold = true,
                "unbold" => w.bold = false,
                "italic" => w.italic = true,
                "unitalic" => w.italic = false,
                "color" => {
                    let hex = value.ok_or("color=WORD=RRGGBB")?;
                    let n = u32::from_str_radix(hex, 16).map_err(|e| e.to_string())?;
                    w.color = [((n >> 16) & 255) as f64 / 255.0, ((n >> 8) & 255) as f64 / 255.0, (n & 255) as f64 / 255.0];
                }
                "size" => w.size += value.ok_or("size=WORD=+N")?.parse::<f64>().map_err(|e| e.to_string())?,
                _ => return Err(format!("unknown format {kind:?}")),
            }
        }
    }
    let mut out: Vec<pdfcraft_engine::RangeStyle> = Vec::new();
    for (((at, c), f), o) in target.char_indices().zip(&wanted).zip(&original_look) {
        let run = pdfcraft_engine::RangeStyle {
            range: at..at + c.len_utf8(),
            bold: (f.bold != o.bold).then_some(f.bold),
            italic: (f.italic != o.italic).then_some(f.italic),
            color: (f.color != o.color).then_some(f.color),
            size: ((f.size - o.size).abs() > 0.01).then_some(f.size),
            ..Default::default()
        };
        if run.bold.is_none() && run.italic.is_none() && run.color.is_none() && run.size.is_none() {
            continue;
        }
        if let Some(last) = out.last_mut()
            && last.range.end == at
            && (last.bold, last.italic, last.color, last.size) == (run.bold, run.italic, run.color, run.size)
        {
            last.range.end = run.range.end;
            continue;
        }
        out.push(run);
    }
    Ok(out)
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
        // `@FILE` stands for the text of FILE (a long paste).
        let read;
        let add = match add.strip_prefix('@') {
            Some(file) => {
                read = std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?;
                read.as_str()
            }
            None => add,
        };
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
