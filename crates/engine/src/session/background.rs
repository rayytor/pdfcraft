//! Content edits worked out on another thread: a text editor types a paragraph draft after
//! draft, and on a large file each one takes long enough (laying the paragraph out again,
//! writing the working file, checking it opens) to be felt when the window waits for it. The
//! work needs only a copy of the document's object graph, so [`Session::content_job`] packs it
//! up, [`ContentJob::run`] does it anywhere, and [`Session::finish_content_job`] puts the result
//! in place, which is quick. The result is the same as [`Session::apply`],
//! [`Session::replace_last`] or [`Session::undo`] would have given.

use std::sync::Arc;

use super::editing::{content_bytes, sync_script_history, take_xfa_output};
use super::{Session, sync_xfa_state};
use crate::edit::{EditCtx, check_permission, run_edit};
use crate::formatting::Rework;
use crate::history::{MAX_UNDO, Scope, scope_of, uses_scripts};
use crate::{DocId, Edit, EditError, EditNotice, Label, guard, note_warnings, scan_colours};

/// Files larger than this are edited on the session's own thread: a job holds a third copy of the
/// working file while it runs (the old one is still shown), see [`Session::release_working`].
const MAX_JOB_FILE: usize = 512 << 20;

/// What a job does to the document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum JobKind {
    /// A new edit, as [`Session::apply`].
    Apply,
    /// An edit in place of the last one, as [`Session::replace_last`].
    Replace,
    /// The last edit taken back, as [`Session::undo`].
    TakeBack,
}

/// A content edit of one document, packed to be worked out on another thread with
/// [`ContentJob::run`]. Made by [`Session::content_job`].
pub struct ContentJob {
    id: DocId,
    kind: JobKind,
    /// The document's state the job starts from, to tell when it changed meanwhile.
    generation: u64,
    depth: usize,
    /// The object graph the edit applies to (for a replacement or a taking back: the one before
    /// the last edit).
    base: pdfcraft_cos::Document,
    /// The edits to try, in order: the first that succeeds is kept.
    edits: Vec<Edit>,
    password: Option<String>,
    pages: Vec<pdfcraft_render::PageInfo>,
    now: Option<i64>,
    today: (i64, u32, u32),
    highlight: bool,
    /// The session's [`Session::fallback_font`].
    fallback_font: Option<String>,
    /// A working file to write the new one into, see [`crate::Document::spare`].
    spare: Option<Arc<Vec<u8>>>,
    /// The base's text blocks on a page, when the editor had them cached (otherwise the job
    /// works them out, and the editor caches what it found when the job is finished).
    blocks: Option<(usize, Arc<Vec<pdfcraft_edit::TextBlock>>)>,
    learned: Option<(usize, Arc<Vec<pdfcraft_edit::TextBlock>>)>,
    /// [`Session::keep_text_on`].
    text_kept_on: Vec<usize>,
    /// Each edit put together with the formatting changes before it, where it is one.
    reworks: Vec<Option<Rework>>,
}

/// What a [`ContentJob`] worked out, to hand to [`Session::finish_content_job`].
pub struct ContentWork {
    id: DocId,
    kind: JobKind,
    generation: u64,
    depth: usize,
    result: Result<Option<Worked>, EditError>,
    /// Text blocks of the base the job worked out, for the editor's cache.
    learned: Option<(pdfcraft_cos::ReadState, usize, Arc<Vec<pdfcraft_edit::TextBlock>>)>,
}

/// What a job worked out.
enum Worked {
    /// An edit.
    Edit(Box<EditWorked>),
    /// The last edit taken back: the working file of the state before it.
    TakenBack { bytes: Arc<Vec<u8>> },
}

/// An edit worked out: which of the job's edits it is, the object graph after it, the working
/// file and what to tell about it.
struct EditWorked {
    index: usize,
    label: Label,
    edit: Edit,
    next: pdfcraft_cos::Document,
    bytes: Arc<Vec<u8>>,
    notices: Vec<EditNotice>,
    rework: Option<Rework>,
}

/// What [`Session::finish_content_job`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobDone {
    /// The job's edit number `n` (from 0) was applied.
    Applied(usize),
    /// The last edit was taken back.
    TakenBack,
    /// Nothing changed: the document changed while the job ran, or the edit needs the session
    /// after all (an edit of invisible OCR text that leaves the words as they are). Apply the
    /// edit with [`Session::apply`], [`Session::replace_last`] or [`Session::undo`] instead.
    Again,
}

impl Session {
    /// Packs `edits` for document `id` to be worked out on another thread: with `replace`, the
    /// first of them that succeeds takes the place of the last edit, as [`Session::replace_last`]
    /// (and with no edits the last edit is taken back, as [`Session::undo`]); otherwise it is a
    /// new edit, as [`Session::apply`]. Only paragraph rewrites and text wrapping (alone or in a
    /// batch) of a document shown as it is (no signatures, XFA form, display copy, scripts
    /// waiting, nor a file over 512 MB) are packed; `None` for anything else, which is then
    /// applied as usual. Until the job is finished nothing changes; any other change to the
    /// document in between makes [`Session::finish_content_job`] give [`JobDone::Again`].
    pub fn content_job(&mut self, id: DocId, edits: Vec<Edit>, replace: bool) -> Option<ContentJob> {
        let now = self.now();
        let today = self.today();
        let js_off = self.js_off;
        let highlight = self.field_highlight;
        let fallback_font = self.fallback_font.clone();
        let doc = self.doc_mut(id).ok()?;
        if !Self::shows_working(doc) || doc.xfa_template.is_some() || doc.is_signed() || doc.bytes.len() > MAX_JOB_FILE {
            return None;
        }
        if doc.js_runtime.lock().ok()?.is_pending() {
            return None;
        }
        let editor = doc.editor.as_ref()?;
        for edit in &edits {
            if !packable(edit) || (!js_off && uses_scripts(edit)) {
                return None;
            }
            if let Some(p) = editor.cos.permissions()
                && check_permission(edit, &p).is_err()
            {
                return None;
            }
        }
        let (kind, base) = match (replace, edits.is_empty()) {
            (false, true) => return None,
            (false, false) => (JobKind::Apply, editor.cos.clone()),
            // An undo whose output handler differs from the opened file's refreshes in full.
            (true, true) if doc.info.encrypted != editor.cos.output_handler().is_some() => return None,
            (true, empty) => match editor.undo.last() {
                Some((_, prev, _, Scope::Content)) => (if empty { JobKind::TakeBack } else { JobKind::Replace }, prev.clone()),
                _ => return None,
            },
        };
        let reworks = edits.iter().map(|edit| editor.rework(&base, edit)).collect();
        let spare = Self::spare_for(&mut doc.spare, base.bytes());
        let blocks = edits.iter().find_map(|edit| match edit {
            Edit::EditTextBlock { page, .. } => editor.cached_text_blocks(&base, *page).map(|b| (*page, b)),
            _ => None,
        });
        Some(ContentJob {
            id,
            kind,
            generation: doc.generation,
            depth: editor.undo.len(),
            base,
            edits,
            password: doc.password.clone(),
            pages: doc.info.pages.clone(),
            now,
            today,
            highlight,
            fallback_font,
            spare,
            blocks,
            learned: None,
            text_kept_on: doc.text_kept_on.clone(),
            reworks,
        })
    }

    /// Puts what a [`ContentJob`] worked out in place, if document `id` is as it was when the job
    /// was made. An edit the job could not make is returned as the error, as by
    /// [`Session::apply`]; the document is then as it was.
    pub fn finish_content_job(&mut self, id: DocId, work: ContentWork) -> Result<JobDone, EditError> {
        let doc = self.doc_mut(id)?;
        if let (Some(editor), Some((state, page, blocks))) = (doc.editor.as_ref(), work.learned.clone())
            && work.id == id
        {
            editor.remember_text_blocks(state, page, blocks);
        }
        let unchanged = work.id == id
            && doc.generation == work.generation
            && doc.editor.as_ref().is_some_and(|e| e.undo.len() == work.depth)
            && Self::shows_working(doc);
        if !unchanged {
            return Ok(JobDone::Again);
        }
        let Some(worked) = work.result? else { return Ok(JobDone::Again) };
        let Some(editor) = doc.editor.as_mut() else { return Ok(JobDone::Again) };
        let (index, label, edit, next, bytes, notices, rework) = match worked {
            Worked::TakenBack { bytes } => {
                Self::take_back_worked(doc, bytes);
                return Ok(JobDone::TakenBack);
            }
            Worked::Edit(worked) => {
                let EditWorked { index, label, edit, next, bytes, notices, rework } = *worked;
                (index, label, edit, next, bytes, notices, rework)
            }
        };
        if work.kind == JobKind::Replace {
            // As `replace_last`: the last edit is taken back without being shown, then the new
            // one applied to what it started from.
            let Some((_, prev, keys, _)) = editor.undo.pop() else { return Ok(JobDone::Again) };
            editor.cos = prev;
            editor.keys = keys;
            editor.redo.clear();
        }
        // As `apply` from here on.
        doc.edit_notices.clear();
        let previous = std::mem::replace(&mut editor.cos, next);
        if let Some(rework) = rework {
            editor.remember_formatting(rework);
        }
        let keys = editor.keys.clone();
        editor.undo.push((label, previous, keys, Scope::Content));
        if editor.undo.len() > MAX_UNDO {
            editor.undo.remove(0);
        }
        editor.redo.clear();
        Self::adopt_keys(doc);
        Self::release_keeping_spare(doc);
        sync_xfa_state(doc);
        Self::install_content(doc, bytes, Some(&edit), true);
        doc.dirty = true;
        if let Ok(mut runtime) = doc.js_runtime.lock() {
            runtime.sync_field_ids(doc.form.iter().map(|f| crate::js::field_object_id(f.obj)));
        }
        doc.generation += 1;
        doc.edit_notices = notices;
        doc.xfa_exited.clear();
        let notes = doc.xfa_warnings.clone();
        note_warnings(&mut doc.info.warnings, &notes);
        take_xfa_output(doc, Default::default(), false);
        Ok(JobDone::Applied(index))
    }

    /// As `undo`, with the working file of the state before the last edit already written: the
    /// last edit goes to the redo list.
    fn take_back_worked(doc: &mut crate::Document, bytes: Arc<Vec<u8>>) {
        let Some(editor) = doc.editor.as_mut() else { return };
        let Some((label, prev, keys, scope)) = editor.undo.pop() else { return };
        let current = std::mem::replace(&mut editor.cos, prev);
        let current_keys = std::mem::replace(&mut editor.keys, keys);
        editor.redo.push((label, current, current_keys, scope));
        Self::adopt_keys(doc);
        Self::release_keeping_spare(doc);
        sync_xfa_state(doc);
        Self::install_content(doc, bytes, None, true);
        doc.edit_notices.clear();
        Self::sync_dirty(doc);
        if let Some(editor) = doc.editor.as_ref()
            && let Some((_, previous, _, _)) = editor.redo.last()
        {
            sync_script_history(doc, previous, &editor.cos);
        }
        doc.xfa_exited.clear();
        doc.generation += 1;
    }
}

impl ContentJob {
    /// Works the edit out: the slow part, needing nothing from the session.
    pub fn run(mut self) -> ContentWork {
        let fallback = self.fallback_font.clone();
        let result = pdfcraft_edit::with_fallback_font(fallback.as_deref(), || self.work());
        let learned = self.learned.take().map(|(page, blocks)| (self.base.read_state(), page, blocks));
        ContentWork { id: self.id, kind: self.kind, generation: self.generation, depth: self.depth, result, learned }
    }

    fn work(&mut self) -> Result<Option<Worked>, EditError> {
        if self.kind == JobKind::TakeBack {
            let bytes = guard(|| content_bytes(&self.base, self.password.as_deref(), self.pages.len(), self.spare.take()))
                .unwrap_or_else(|m| Err(EditError::Reopen(m)))?;
            return Ok(Some(Worked::TakenBack { bytes }));
        }
        let mut last = None;
        for (index, edit) in self.edits.clone().into_iter().enumerate() {
            let Some(edit) = self.prepare_ocr(edit) else { return Ok(None) };
            match self.work_one(index, edit) {
                Ok(worked) => return Ok(Some(Worked::Edit(Box::new(worked)))),
                Err(e) => last = Some(e),
            }
        }
        Err(last.unwrap_or_else(|| EditError::Invalid("no edit to apply".into())))
    }

    /// `edit`, the job's edit number `index`, applied to a copy of the base, as `apply` does it.
    fn work_one(&mut self, index: usize, edit: Edit) -> Result<EditWorked, EditError> {
        let mut cx = EditCtx::new(self.now, self.generation ^ (self.id.0 << 48));
        cx.pages = self.pages.len();
        cx.highlight = self.highlight;
        cx.today = self.today;
        let mut write = |next: &mut pdfcraft_cos::Document, edit: &Edit| {
            guard(|| run_edit(next, edit, &mut cx))
                .unwrap_or_else(|m| Err(EditError::Invalid(format!("{} failed unexpectedly ({m}); the document was not changed", edit.label()))))
        };
        let mut rework = self.reworks.get_mut(index).and_then(Option::take);
        let next = match rework.as_mut().and_then(|r| r.made(&mut write)) {
            Some(made) => made,
            None => {
                let mut next = self.base.clone();
                write(&mut next, &edit)?;
                if let Some(rework) = &mut rework {
                    rework.begin_anew(&self.base, &edit);
                }
                next
            }
        };
        super::editing::text_stays_on(&self.text_kept_on, &edit, &self.base, &next)?;
        let notices = std::mem::take(&mut cx.font_substitutes).into_iter().map(EditNotice::FontSubstitute).collect();
        let bytes = guard(|| content_bytes(&next, self.password.as_deref(), self.pages.len(), self.spare.take()))
            .unwrap_or_else(|m| Err(EditError::Reopen(m)))?;
        Ok(EditWorked { index, label: edit.label(), edit, next, bytes, notices, rework })
    }

    /// As `prepare_ocr_text_edit` on the base: a rewrite of invisible OCR text also covers the
    /// scanned words. `None` for a draft that leaves them as they are (no edit to make).
    fn prepare_ocr(&mut self, edit: Edit) -> Option<Edit> {
        Some(match edit {
            Edit::EditTextBlock { page, block, text, mut style } => {
                let plain = pdfcraft_edit::BlockStyle { push_below: false, paragraphs: false, list_item: false, ..style.clone() }
                    == pdfcraft_edit::BlockStyle::default();
                if style.cover.is_none()
                    && page < self.pages.len()
                    && let Some(b) = self.base_blocks(page).and_then(|b| b.get(block).filter(|b| b.invisible).cloned())
                    && let Some(info) = self.pages.get(page)
                    && let Some((paper, ink)) = guard(|| scan_colours::sample(&self.base, info, page, &b)).ok().flatten()
                {
                    style.cover = Some(paper);
                    style.color = style.color.or(Some(ink));
                    style.changed_words_only = plain;
                    if plain && b.same_words(&text) {
                        return None;
                    }
                }
                Edit::EditTextBlock { page, block, text, style }
            }
            other => other,
        })
    }
}

impl ContentJob {
    /// The base's text blocks on `page`: as the editor had them cached, or worked out (and kept
    /// for the editor's cache).
    fn base_blocks(&mut self, page: usize) -> Option<Arc<Vec<pdfcraft_edit::TextBlock>>> {
        for (p, blocks) in self.blocks.iter().chain(self.learned.iter()) {
            if *p == page {
                return Some(blocks.clone());
            }
        }
        let blocks = Arc::new(pdfcraft_edit::text_blocks(&self.base, page).ok()?);
        self.learned = Some((page, blocks.clone()));
        Some(blocks)
    }
}

/// Edits a job can carry: paragraphs made or rewritten and text wrapping, alone or batched.
fn packable(edit: &Edit) -> bool {
    match edit {
        Edit::EditTextBlock { .. } | Edit::CreateTextBlock { .. } | Edit::WrapText { .. } | Edit::StraightenText { .. } => {
            scope_of(edit) == Scope::Content
        }
        Edit::Batch { edits, .. } => !edits.is_empty() && edits.iter().all(packable),
        _ => false,
    }
}
