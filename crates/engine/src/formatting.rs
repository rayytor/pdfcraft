//! Changes of a paragraph's formatting, one after another (Dokuman): Increase Indent and then Decrease
//! Indent, Left and then Justify, Bold on and off. Each written over the last, the paragraph was
//! laid out from rows already laid out anew, and never came back as it was. So the session remembers the
//! page each paragraph's first change began with, and makes each later one of that page: what the
//! changes come to together, which is the very page again when they take each other back. Each is
//! still an undo step of its own.
//!
//! Text typed in between is part of it while it stays in the paragraph's lines. Any other edit
//! ends it: the next change begins with the page as it then is.

use std::sync::Arc;

use pdfcraft_cos::{Document, ReadState};
use pdfcraft_edit::text::{changes_formatting, is_plain_formatting, merged_formatting, without_own_formatting};
use pdfcraft_edit::{BlockStyle, TextBlock};

use crate::history::Editor;
use crate::{Edit, EditError, TextAlign, guard};

/// How many of the last changes are remembered: undo goes back to as many of them.
const MOST: usize = 128;

/// A paragraph after changes of its formatting.
#[derive(Clone)]
pub(crate) struct Formatted {
    /// The document after them, where the paragraph is `block` of `page` and reads `text`.
    state: ReadState,
    page: usize,
    block: usize,
    text: String,
    /// The document before the first of them, and the paragraph there.
    origin: Document,
    origin_block: usize,
    /// What they come to together.
    style: BlockStyle,
}

impl Formatted {
    /// How the paragraph is set: as was chosen, or as it was before. Not read off the page as it
    /// is now: a heading indented to the page's middle is not centred.
    pub(crate) fn alignment(&self) -> Option<TextAlign> {
        self.style.align.or_else(|| guard(|| pdfcraft_edit::block_alignment(&self.origin, self.page, self.origin_block)).ok()?.ok()?)
    }

    /// How far it has been indented.
    pub(crate) fn indent(&self) -> f64 {
        self.style.indent.unwrap_or(0.0)
    }
}

/// An edit that changes a paragraph's formatting, put together with those before it.
#[derive(Clone)]
pub(crate) struct Rework {
    page: usize,
    block: usize,
    text: String,
    origin: Document,
    origin_block: usize,
    style: BlockStyle,
    /// Whether the document is to be made of the origin (not for the first change, nor for typed
    /// text, which are applied as they are and only remembered).
    anew: bool,
}

fn from_margins(align: Option<TextAlign>) -> bool {
    matches!(align, Some(TextAlign::Center | TextAlign::Right))
}

impl Editor {
    fn formatted(&self, of: &Document, page: usize, block: usize) -> Option<&Formatted> {
        self.formatted.iter().rev().find(|f| f.page == page && f.block == block && f.state.matches(of))
    }

    /// Paragraph `block` of `page` as the last changes of its formatting left it, if any did.
    pub(crate) fn formatting(&self, page: usize, block: usize) -> Option<&Formatted> {
        self.formatted(&self.cos, page, block)
    }

    /// `edit` of the document state `base` with the formatting changes before it; `None` for an
    /// edit that is none of them and does not go on from one.
    pub(crate) fn rework(&self, base: &Document, edit: &Edit) -> Option<Rework> {
        let Edit::EditTextBlock { page, block, text, style } = edit else { return None };
        let (page, block) = (*page, *block);
        if !is_plain_formatting(style) {
            return None;
        }
        let known = self.formatted(base, page, block);
        let blocks =
            self.cached_text_blocks(base, page).map_or_else(|| guard(|| pdfcraft_edit::text_blocks(base, page)).ok()?.ok().map(Arc::new), Some)?;
        let this = blocks.get(block).filter(|b| !b.invisible)?;
        let next = |origin: &Document, origin_block: usize, style: BlockStyle, anew: bool| {
            Some(Rework { page, block, text: text.clone(), origin: origin.clone(), origin_block, style, anew })
        };
        if !reads(this, text) {
            // Typed into the paragraph as it is set: the changes before go on with the new text,
            // unless some of its letters were changed (which ones they are now is not known).
            let known = known?;
            let goes_on = known.style.ranges.is_empty()
                && style.ranges.is_empty()
                && style.align.is_none_or(|a| Some(a) == known.style.align)
                && style.width == known.style.width
                && text.matches('\n').count() == known.text.matches('\n').count()
                && !text.trim().is_empty();
            return goes_on.then(|| next(&known.origin, known.origin_block, known.style.clone(), false)).flatten();
        }
        if !changes_formatting(style) {
            return None;
        }
        let together = known.filter(|k| k.style.width == style.width && (k.text == *text || (k.style.ranges.is_empty() && style.ranges.is_empty())));
        let merged = together.and_then(|known| {
            let set = style.align.or_else(|| known.alignment());
            Some((known, merged_formatting(&known.style, style, from_margins(set))?))
        });
        match merged {
            Some((known, merged)) => next(&known.origin, known.origin_block, merged, true),
            None => next(base, block, style.clone(), false),
        }
    }

    /// Remembers what `rework` did, now that the document is `self.cos`.
    pub(crate) fn remember_formatting(&mut self, rework: Option<Rework>) {
        let Some(Rework { page, block, text, origin, origin_block, style, .. }) = rework else { return };
        let state = self.cos.read_state();
        self.formatted.push(Formatted { state, page, block, text, origin, origin_block, style });
        if self.formatted.len() > MOST {
            self.formatted.remove(0);
        }
    }
}

/// Whether `text` is what paragraph `block` reads.
fn reads(block: &TextBlock, text: &str) -> bool {
    text == block.reflow_text || text == block.editor_text || text == block.text
}

/// What `edit` makes of the document `base`: written into it by `write`, or made of the page the
/// formatting changes `rework` goes on from began with. Links go with the words they lie over.
pub(crate) fn written(
    rework: &mut Option<Rework>,
    base: Document,
    edit: &Edit,
    mut write: impl FnMut(&mut Document, &Edit) -> Result<(), EditError>,
) -> Result<Document, EditError> {
    let mut write = |doc: &mut Document, edit: &Edit| {
        let before = moves_text(edit).then(|| doc.clone());
        write(doc, edit)?;
        if let Some(before) = before {
            take_links_along(&before, doc);
        }
        Ok(())
    };
    if let Some(made) = rework.as_mut().and_then(|r| r.made(&mut write)) {
        return Ok(made);
    }
    let mut next = base.clone();
    write(&mut next, edit)?;
    if let Some(rework) = rework {
        rework.begin_anew(base, edit);
    }
    Ok(next)
}

/// Moves the links of `doc`, which was `before`, along with its text. A page whose text can't be read keeps
/// its links where they are.
pub(crate) fn take_links_along(before: &Document, doc: &mut Document) {
    let mut linked = doc.clone();
    if let Ok(Ok(true)) = guard(|| pdfcraft_edit::text::links_follow_text(before, &mut linked)) {
        *doc = linked;
    }
}

/// Whether `edit` sets text of a page anew or moves it, so that the links over it go along.
fn moves_text(edit: &Edit) -> bool {
    match edit {
        Edit::EditTextLine { .. }
        | Edit::EditTextBlock { .. }
        | Edit::CreateTextBlock { .. }
        | Edit::JoinTextBlocks { .. }
        | Edit::SplitTextBlock { .. }
        | Edit::RemoveKerning { .. }
        | Edit::WrapText { .. }
        | Edit::StraightenText { .. }
        | Edit::PullFromNextPage { .. }
        | Edit::PullFromNextPageUntil { .. }
        | Edit::PushToNextPage { .. }
        | Edit::PushToNextPageFrom { .. }
        | Edit::PushToNextPageAuto { .. }
        | Edit::PushToNextPageAutoFrom { .. }
        | Edit::SetPageMargins { .. }
        | Edit::EditPageImage { .. }
        | Edit::MoveObjects { .. }
        | Edit::DeleteObjects { .. }
        | Edit::PasteObjects { .. } => true,
        Edit::Batch { edits, .. } => edits.iter().any(moves_text),
        _ => false,
    }
}

impl Rework {
    /// The document with the changes made of the page the first began with: `write` applies an
    /// edit to a document. `None` when the edit is to be applied to the document as it is: this
    /// is the first change, or what came of it is not the paragraph where it was.
    fn made(&mut self, write: impl FnOnce(&mut Document, &Edit) -> Result<(), EditError>) -> Option<Document> {
        if !self.anew {
            return None;
        }
        let page = self.page;
        let mut next = self.origin.clone();
        let style = guard(|| without_own_formatting(&self.origin, page, self.origin_block, &self.text, self.style.clone())).ok()?.ok()?;
        // Steps past the page's edge, or past where the text has no room left, count for nothing.
        self.style.indent = style.indent;
        let was = guard(|| pdfcraft_edit::text_blocks(&self.origin, page)).ok()?.ok()?.get(self.origin_block).cloned()?;
        let typed = !reads(&was, &self.text);
        if typed || changes_formatting(&style) {
            let set_only = !typed && style.ranges.is_empty() && was.rows.len() == 1;
            let edit = Edit::EditTextBlock { page, block: self.origin_block, text: self.text.clone(), style };
            write(&mut next, &edit).ok()?;
            // Whether a lone row was set to the left cannot be told from the page, only that it is
            // where it was now that it is set so.
            let now = guard(|| pdfcraft_edit::text_blocks(&next, page)).ok()?.ok()?;
            if set_only && now.get(self.origin_block).is_some_and(|b| b.rows.len() == 1 && in_place(&b.rect, &was.rect)) {
                next = self.origin.clone();
            }
        }
        let blocks = guard(|| pdfcraft_edit::text_blocks(&next, page)).ok()?.ok()?;
        blocks.get(self.block).is_some_and(|b| reads(b, &self.text) || one_line(&b.reflow_text) == one_line(&self.text)).then_some(next)
    }

    /// The changes begin anew with the last of them, which is applied to `base` as it is.
    fn begin_anew(&mut self, base: Document, edit: &Edit) {
        if let Edit::EditTextBlock { block, style, .. } = edit
            && self.anew
        {
            self.origin = base;
            self.origin_block = *block;
            self.style = style.clone();
        }
    }
}

/// Whether two rows' boxes are the same but for how they were drawn.
fn in_place(a: &[f64; 4], b: &[f64; 4]) -> bool {
    a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.5)
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
