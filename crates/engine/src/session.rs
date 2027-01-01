//! The session: the open documents and the operations on them.

use std::sync::{Arc, OnceLock};

use pdfcraft_cos::{SaveOptions, write_full, write_incremental};
use pdfcraft_render::{LayerOp, OpenError, ReadingColors, RenderConfig, RenderPool, inspect};

#[cfg(test)]
use crate::check_refresh_panic;
use crate::edit::{EditCtx, check_permission, run_edit};
use crate::history::{Keys, MAX_UNDO, Scope, keys_after, scope_of, uses_scripts};
use crate::{
    BookmarkPage, BookmarkRow, CombineSource, Combined, DataFormat, DocId, Document, Edit, EditError, Hairlines, HairlinesFixed, Hidden,
    ImageResolution, LOW_RESOLUTION_PRINT_DPI, Label, ObjectKind, OptimizeReport, RecoverySnapshot, SignOptions, SourceKind, SplitPart,
    StatusCaptions, SummarySort, TrustStore, XFA_REMOVED_PREFIX, XFA_SCRIPTS_OFF, apply_layer_state, carry_verdict_marks, comment_list,
    comment_summary, decode_text, display_bytes, display_config, guard, info_fields, js, local_utc_offset, note_warnings, office_to_pdf, open_source,
    open_source_with, optimize, outline_rows, parse_ymd, print, print_layer_states, print_raster, render_threads, scan_colours,
    set_default_layer_state, shown_under_redactions, signatures_of, source_kind, sync_xfa_state, undrawn_notices, use_layer_choices, writable, xfa,
    xfa_sync_datasets,
};

mod background;
pub(crate) mod editing;
mod files;
mod save;
mod view;

pub use background::{ContentJob, ContentWork, JobDone};

#[derive(Default)]
pub struct Session {
    pub(crate) docs: Vec<Document>,
    pub(crate) next_id: u64,
    /// Seconds since the Unix epoch, injected so saves are deterministic in tests.
    clock: Option<fn() -> i64>,
    /// Seconds to add to UTC for local time, read from whoever knows the zone (a browser, say).
    /// Separate from `clock` on purpose: `clock` alone is the test shortcut that takes the
    /// injected time AS local time and zeroes the zone, so injecting only it leaves either the
    /// local dates or the UTC ones wrong by the zone's offset.
    utc_offset: Option<fn() -> i64>,
    /// Certificates trusted for signing (Acrobat: Trusted Certificates).
    pub(crate) trust: Arc<TrustStore>,
    /// The words signature status layers are drawn with, in the interface language.
    pub(crate) captions: Arc<StatusCaptions>,
    /// Preferences ▸ JavaScript ▸ Enable Acrobat JavaScript, inverted (on by default).
    pub(crate) js_off: bool,
    /// Preferences ▸ Date format, when not the default (see [`dates`]).
    pub(crate) date_format: Option<String>,
    /// Preferences ▸ Date format ▸ Language, when not following the interface language.
    pub(crate) date_language: Option<String>,
    /// Highlight fields, as the viewer shows it: what forms' scripts read as
    /// `app.runtimeHighlight` (off by default, as in a session without a viewer).
    pub(crate) field_highlight: bool,
    /// What the XFA scripts' time limits are multiplied by (`None`: 1); see
    /// [`Session::with_xfa_time_scale`].
    pub(crate) xfa_time_scale: Option<u32>,
    /// Preferred installed font family tried first when an embedded font subset lacks glyphs
    /// during text editing (`None` restores automatic family/class matching).
    pub(crate) fallback_font: Option<String>,
}

impl Session {
    /// Sets the preferred installed font family to try first when a document's embedded font
    /// subset lacks glyphs during text editing (`None` or blank restores automatic matching).
    pub fn set_fallback_font(&mut self, family: Option<String>) {
        self.fallback_font = family.and_then(|f| {
            let trimmed = f.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        });
    }

    /// Text edits that would push text of one of these `pages` of `id` under the page's foot are
    /// refused from now on (Dokuman: a page laid out around its pictures, whose text does not move on
    /// to the next page). There the text shows nowhere, in the saved file either. By default none:
    /// such an edit is made, and says so ([`Document::cut_off`]).
    ///
    /// Who calls this moves what overflows the other pages on to the next ([`Edit::PushToNextPage`]):
    /// from now on an edit that numbers paragraphs ([`BlockStyle::ids`](crate::BlockStyle::ids)) is
    /// refused there too when its text can't go on, and the refusal says why.
    pub fn keep_text_on(&mut self, id: DocId, pages: Vec<usize>) {
        if let Ok(doc) = self.doc_mut(id) {
            doc.text_kept_on = Some(pages);
        }
    }

    /// The preferred fallback font family configured via [`Self::set_fallback_font`].
    pub fn fallback_font(&self) -> Option<&str> {
        self.fallback_font.as_deref()
    }
}
