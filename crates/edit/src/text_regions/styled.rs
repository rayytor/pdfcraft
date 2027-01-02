use super::super::TextScript;
use super::super::decor::{STRIKETHROUGH, UNDERLINE, WEIGHT, highlight_ops, mark_script, rule_ops, rules_with};
use super::super::fallback::{empty_glyph, is_zero_width_space, letter_widths, other_weight};
use super::super::interp::TextState;
use super::flow::{Flow, FlowShape, Slot};
use super::grouping::{across, is_centred, justified_edge, row_rect, row_visible_left, tab_hang};
use super::marker_gap::{ARROW, DraftRows, MarkerGaps, RowGap, item_beside_bare_arrow, marker_gaps, measured_rows, run_end, step_over};
use super::{
    BlockStyle, CraftFont, Dict, Document, EditError, FontSubstitute, HashMap, LineEdit, MAX_TYPE3_GLYPHS, Matrix, Metrics, Object, Op, PdfString,
    Pieces, RangeStyle, SubstituteKind, TextBlock, TextLine, Type3Glyph, builtin_thai_choice, bullet_sign, coincident_ops, content_streams,
    fallback_face, installed_fonts, japanese_glyph_from, needs_type3, no_fallback_font, no_glyph_for, note_substitute, page_dict, reveal_ops,
    rewritten_contents, row_break, set_standard_font, source_encodes, source_family, source_program, source_show, source_space, source_width, splice,
    strip_subset_tag, type3_faces, type3_glyph, write_type3_glyphs,
};
use pdfcraft_fonts::installed::{FontClass, InstalledFace, InstalledFonts, Match};

// The draft is capped at 4 MiB; also bound the outline data prepared across all fallback faces.
// A glyph budget worth 64 full batches (15,360 glyphs with the production batch size).
// Lowering the internal batch size for tests lowers the budget by the same ratio.
const MAX_STYLED_FALLBACK_BATCHES: usize = 64;

struct FallbackGroup {
    face: &'static CraftFont,
    seen: std::collections::HashSet<char>,
    glyphs: Vec<Type3Glyph>,
    positions: Vec<usize>,
}

struct FallbackBuilder {
    groups: Vec<FallbackGroup>,
    names: std::collections::BTreeMap<(String, bool, char), usize>,
    glyphs: usize,
    per_font: usize,
    budget: usize,
}

struct FontResolver<'a> {
    doc: &'a mut Document,
    fonts: &'a mut Dict,
    metrics: &'a mut std::collections::BTreeMap<String, Metrics>,
    full_faces: HashMap<String, String>,
    programs: HashMap<String, Option<std::sync::Arc<Vec<u8>>>>,
    /// The fonts installed on this computer, read when a letter is first missing.
    installed: Option<std::sync::Arc<InstalledFonts>>,
    /// The installed faces that may stand in for a source font (its `/BaseFont`, bold, italic).
    candidates: HashMap<(String, bool, bool), Vec<(InstalledFace, Match)>>,
    /// The resources of embedded installed faces: the face's name and whether it is the same font.
    installed_resources: HashMap<String, (String, Match)>,
    /// What stood in for which font.
    substitutes: Vec<FontSubstitute>,
}

impl FontResolver<'_> {
    fn encodable_font(&mut self, source: &TextLine, text: &str, requested: Option<&str>) -> Result<Option<String>, EditError> {
        if let Some(resource) = requested {
            if !self.metrics.get(resource).is_some_and(|metrics| source_encodes(metrics, text)) {
                return Err(EditError::Invalid(format!(
                    "the selected font resource {resource} cannot show U+{:04X}",
                    text.chars().next().map_or(0, u32::from)
                )));
            }
            return Ok(Some(resource.to_owned()));
        }
        if let Some(resource) = installed_face(&source.font) {
            // A standard font's bold or italic is a standard font too: Helvetica's bold is
            // Helvetica-Bold, which every reader draws without a program in the file. Bold in a
            // new document's Helvetica was drawn with an installed Liberation Sans Bold instead.
            if standard_resource(self.doc, self.fonts, resource) {
                let name = self.substitute_font(source);
                if self.metrics.get(&name).is_some_and(|metrics| source_encodes(metrics, text)) {
                    return Ok(Some(name));
                }
            }
            // The file has no such face: an installed one is embedded for it (`installed_font`).
            return Ok(None);
        }
        if self.metrics.get(&source.font).is_some_and(|metrics| source_encodes(metrics, text)) {
            return Ok(Some(source.font.clone()));
        }
        if let Some((name, _)) = self.metrics.iter().find(|(_, metrics)| {
            pdfcraft_fonts::embedding::face_key(&metrics.base_font) == pdfcraft_fonts::embedding::face_key(&source.base_font)
                && source_encodes(metrics, text)
                && !other_weight(&letter_widths(metrics), &source.letters)
        }) {
            return Ok(Some(name.clone()));
        }
        if let Some(face) =
            pdfcraft_fonts::embedding::matching_faces(&source.base_font).into_iter().find(|face| pdfcraft_fonts::embedding::covers(face.bytes, text))
        {
            return self.embed_face(face.name(), face.bytes, face.family, "the full source font could not be loaded").map(Some);
        }
        let Some(bytes) = self
            .programs
            .entry(source.font.clone())
            .or_insert_with(|| source_program(self.doc, self.fonts, &source.font).map(std::sync::Arc::new))
            .clone()
            .filter(|bytes| pdfcraft_fonts::embedding::covers(bytes, text))
        else {
            return Ok(None);
        };
        let key = format!("source {}", source.font);
        if let Some(name) = self.full_faces.get(&key) {
            return Ok(Some(name.clone()));
        }
        let family = pdfcraft_fonts::embedding::names(&bytes).map_or_else(|_| source.base_font.clone(), |(family, _)| family);
        self.embed_face(key, &bytes, &family, "the source font could not be loaded").map(Some)
    }

    fn embed_face(&mut self, key: String, bytes: &[u8], family: &str, missing_message: &str) -> Result<String, EditError> {
        if let Some(name) = self.full_faces.get(&key) {
            return Ok(name.clone());
        }
        let name = pdfcraft_fonts::embedding::embed(self.doc, self.fonts, bytes, family).map_err(EditError::Invalid)?;
        let font =
            self.fonts.get(name.as_bytes()).and_then(|resource| self.doc.dict(resource)).ok_or_else(|| EditError::Invalid(missing_message.into()))?;
        self.metrics.insert(name.clone(), Metrics::from_dict(self.doc, &font));
        self.full_faces.insert(key, name.clone());
        Ok(name)
    }

    /// An installed font for `ch` (`text`), which `source`'s font and the file's other fonts of
    /// that face can't show: the same font installed on this computer, else the closest installed
    /// font of the same kind. It is embedded whole, once per edit (and reused from the page when
    /// the file has it already), and what stood in is noted.
    fn installed_font(&mut self, source: &TextLine, ch: char, text: &str) -> Result<Option<String>, EditError> {
        let installed = self.installed.get_or_insert_with(installed_fonts).clone();
        if installed.is_empty() {
            return Ok(None);
        }
        let key = (source.base_font.clone(), source.bold, source.italic);
        if !self.candidates.contains_key(&key) {
            let class = self.class_of(source);
            let preferred = crate::text::preferred_fallback_font();
            let found = installed
                .candidates_with_fallback(&source.base_font, source.bold, source.italic, class, preferred.as_deref())
                .into_iter()
                .map(|(f, m)| (f.clone(), m))
                .collect();
            self.candidates.insert(key.clone(), found);
        }
        let candidates = self.candidates.get(&key).cloned().unwrap_or_default();
        for (face, matched) in candidates {
            let Some(bytes) = face.bytes() else { continue };
            if !pdfcraft_fonts::embedding::covers(&bytes, text) {
                continue;
            }
            // A face the engine won't embed is passed over for the next one.
            let Ok(name) =
                self.embed_face(format!("installed {}", face.path.display()), &bytes, &face.postscript, "the installed font could not be loaded")
            else {
                continue;
            };
            let kind = if matched == Match::Same { SubstituteKind::SameFontInstalled } else { SubstituteKind::OtherInstalledFont };
            note_substitute(&mut self.substitutes, &source.base_font, &face.postscript, kind, ch);
            self.installed_resources.insert(name.clone(), (face.postscript.clone(), matched));
            return Ok(Some(name));
        }
        Ok(None)
    }

    /// The kind of letters `source`'s font has ([`source_class`]); the placeholder font of a scan's
    /// recognised text has none, so it is replaced by a sans-serif, whatever its descriptor claims.
    fn class_of(&self, source: &TextLine) -> FontClass {
        let resource = installed_face(&source.font).unwrap_or(&source.font);
        if self.metrics.get(resource).is_some_and(Metrics::is_glyphless) { FontClass::Sans } else { source_class(self.doc, self.fonts, source) }
    }

    /// The standard font standing in for `source`'s: of its kind (a serif for a serif).
    fn standard_face(&self, source: &TextLine) -> &'static str {
        let family = match self.class_of(source) {
            FontClass::Serif => crate::added::Family::Times,
            FontClass::Mono => crate::added::Family::Courier,
            _ => source_family(&source.base_font),
        };
        family.base_font(source.bold, source.italic)
    }

    fn substitute_font(&mut self, source: &TextLine) -> String {
        let base = self.standard_face(source);
        let name = format!("PCEd{}", base.replace('-', ""));
        let mut font = Dict::new();
        font.set(b"Type".to_vec(), Object::name("Font"));
        font.set(b"Subtype".to_vec(), Object::name("Type1"));
        font.set(b"BaseFont".to_vec(), Object::name(base));
        font.set(b"Encoding".to_vec(), Object::name("WinAnsiEncoding"));
        self.metrics.entry(name.clone()).or_insert_with(|| Metrics::from_dict(self.doc, &font));
        set_standard_font(self.doc, self.fonts, &name, font);
        name
    }
}

/// Whether resource `resource` is one of the standard 14 fonts with no program of its own in the
/// file (a simple font whose descriptor, if any, embeds nothing).
fn standard_resource(doc: &Document, fonts: &Dict, resource: &str) -> bool {
    let Some(font) = fonts.get(resource.as_bytes()).and_then(|f| doc.dict(f)) else { return false };
    let standard = font.name(b"BaseFont").is_some_and(|b| pdfcraft_fonts::Std14::from_base_font(&String::from_utf8_lossy(b)).is_some());
    let simple = font.name(b"Subtype").is_some_and(|s| s == b"Type1" || s == b"TrueType");
    let embedded = font
        .get(b"FontDescriptor")
        .and_then(|d| doc.dict(d))
        .is_some_and(|d| [b"FontFile".as_slice(), b"FontFile2", b"FontFile3"].iter().any(|k| d.get(k).is_some()));
    standard && simple && !embedded
}

/// The kind of letters `source`'s font has, for choosing an installed stand-in of that kind:
/// from its name when the name says (`Times`, `Arial`, `Courier`), else from its font
/// descriptor's flags (fixed pitch, serif), else sans-serif.
fn source_class(doc: &Document, fonts: &Dict, source: &TextLine) -> FontClass {
    // The family part only: `Roman` after the dash is a weight (`FrutigerLT-Roman`), not a serif.
    let family = strip_subset_tag(&source.base_font).split([',', '-']).next().unwrap_or_default();
    let name = family.to_ascii_lowercase();
    match source_family(family) {
        crate::added::Family::Courier => return FontClass::Mono,
        crate::added::Family::Times => return FontClass::Serif,
        _ if ["sans", "arial", "helvetica", "gothic", "verdana", "tahoma", "calibri", "segoe"].iter().any(|w| name.contains(w)) => {
            return FontClass::Sans;
        }
        _ => {}
    }
    let resource = installed_face(&source.font).unwrap_or(&source.font);
    let font = fonts.get(resource.as_bytes()).and_then(|f| doc.dict(f));
    let descriptor = font.as_ref().and_then(|f| {
        f.get(b"FontDescriptor").and_then(|d| doc.dict(d)).or_else(|| {
            let descendant = doc.resolve(f.get(b"DescendantFonts")?).as_array()?.first()?.clone();
            doc.dict(&descendant)?.get(b"FontDescriptor").and_then(|d| doc.dict(d))
        })
    });
    let flags = descriptor.and_then(|d| d.get(b"Flags").and_then(|f| doc.resolve(f).as_int())).unwrap_or(0);
    if flags & 1 != 0 {
        FontClass::Mono
    } else if flags & 2 != 0 {
        FontClass::Serif
    } else {
        FontClass::Sans
    }
}

struct LegacyFace {
    /// Shared by every resource name of one font object: its program is decoded and kept once.
    glyphs: Option<std::rc::Rc<pdfcraft_fonts::pdf::LegacyThaiFont>>,
    metrics: Metrics,
    /// Weight and slant ([`FontStyle::of`]).
    style: FontStyle,
    /// The font object the resource names, when it is given by reference.
    object: Option<pdfcraft_cos::ObjRef>,
    /// Its text-space fallback ([`source_space`]), in ems.
    space: f64,
}

/// What one edit may decode of its THSarabunPSK subsets' font data: their programs (each at most
/// 16 MiB), which it keeps, and the streams of the metrics read to measure them and to adapt their
/// programs' cmaps: their CMaps and glyph maps, and a subset's program again, for which of its
/// glyphs have outlines. A page may name many of them. The metrics read to find the subsets among
/// the page's fonts aren't charged to it.
const MAX_THAI_PROGRAMS: usize = 64 << 20;

struct PreparedCharacters {
    values: Vec<StyledChar>,
    substituted: Option<String>,
    fonts: Vec<FontSubstitute>,
    thai: ThaiShaping,
}

/// How the Thai spans of an edit are shaped, by the font name their characters carry.
#[derive(Default)]
struct ThaiShaping {
    /// Draft-only names drawn with the bundled Thai outlines.
    outlined: std::collections::HashSet<String>,
    /// Source faces shaped in their existing codes, by resource name.
    legacy: HashMap<String, LegacyFace>,
    /// Draft-only names whose rows, Latin ones included, are shaped and embedded with the
    /// complete program of this same-face resource: a span its subsets can't show in place.
    program: HashMap<String, String>,
}

/// How a Thai span keeps its source face ([`legacy_thai_font`]).
enum ThaiSpan {
    /// In this resource's existing codes.
    InPlace(String),
    /// Shaped by this same-face resource's complete program with its own layout.
    Program(String),
}

struct CharacterPreparation<'a> {
    doc: &'a mut Document,
    first: &'a TextLine,
    lines: &'a [TextLine],
    draft: &'a str,
    spans: Vec<(std::ops::Range<usize>, usize)>,
    style: &'a BlockStyle,
    overrides: &'a HashMap<usize, &'a RangeStyle>,
    fonts: &'a mut Dict,
    metrics: &'a mut std::collections::BTreeMap<String, Metrics>,
    max_glyphs: usize,
    /// For each character of the draft the edit left alone, the source line and the code the
    /// page drew it with ([`source_glyphs`]). A letter drawn with the glyph of its other case (a
    /// small capital drawn with the capital, InDesign) keeps that glyph in its own font, and a
    /// letter typed among such takes one too: asked letter by letter, the font would seem to
    /// lack them and another would be brought in.
    glyphs: Vec<Option<(usize, u32)>>,
}

/// The glyphs of another case among a draft's letters: see [`CharacterPreparation::glyphs`].
struct CasedGlyphs {
    /// Where each character of the draft starts, in bytes.
    starts: Vec<usize>,
    /// The run each character is styled as.
    run_of: Vec<Option<usize>>,
    /// For each small letter the edit left alone: whether the page drew it as a small capital.
    small: Vec<Option<bool>>,
    glyphs: Vec<Option<(usize, u32)>>,
}

impl CasedGlyphs {
    fn new(
        draft: &str,
        spans: &[(std::ops::Range<usize>, usize)],
        lines: &[TextLine],
        metrics: &std::collections::BTreeMap<String, Metrics>,
        glyphs: Vec<Option<(usize, u32)>>,
    ) -> Self {
        let starts: Vec<usize> = draft.char_indices().map(|(at, _)| at).collect();
        let mut run_of: Vec<Option<usize>> = vec![None; starts.len()];
        for (range, index) in spans {
            let from = starts.partition_point(|at| *at < range.start);
            let to = starts.partition_point(|at| *at < range.end);
            for slot in run_of.get_mut(from..to).into_iter().flatten() {
                *slot = Some(*index);
            }
        }
        let small = draft
            .chars()
            .enumerate()
            .map(|(at, c)| {
                let (line, code) = glyphs.get(at).copied().flatten()?;
                let source = lines.get(run_of.get(at).copied().flatten()?)?;
                (c.is_lowercase() && lines.get(line).is_some_and(|drawn| drawn.font == source.font))
                    .then(|| metrics.get(&source.font).is_some_and(|m| m.small_capital(code, c)))
            })
            .collect();
        Self { starts, run_of, small, glyphs }
    }

    /// The stand-in to write `ch` with (the draft's character at byte `at`, styled as `source`)
    /// in its source's font: for a letter the edit left alone, the glyph of its other case the
    /// page drew it with; for a typed one, [`Metrics::typed_stand_in`]. `None`: as any other letter.
    fn stand_in(
        &self,
        lines: &[TextLine],
        source: &TextLine,
        ch: char,
        at: usize,
        metrics: &mut std::collections::BTreeMap<String, Metrics>,
    ) -> Option<char> {
        let at = self.starts.binary_search(&at).ok()?;
        let m = metrics.get_mut(&source.font)?;
        match self.glyphs.get(at).copied().flatten() {
            Some((line, code)) => lines
                .get(line)
                .filter(|drawn| drawn.font == source.font)
                .and_then(|_| m.stand_in(code, ch))
                .filter(|stand_in| m.told(*stand_in).is_some()),
            None => m.typed_stand_in(ch, among_small_capitals(&self.small, at, |other| self.run_of.get(other) == self.run_of.get(at))),
        }
    }
}

impl CharacterPreparation<'_> {
    fn prepare(self) -> Result<PreparedCharacters, EditError> {
        let Self { doc, first, lines, draft, spans, style, overrides, fonts, metrics, max_glyphs, glyphs } = self;
        let cased = CasedGlyphs::new(draft, &spans, lines, metrics, glyphs);
        let thai_choice = builtin_thai_choice(fonts);
        let mut thai = ThaiShaping::default();
        let mut thai_programs = pdfcraft_cos::DecodeBudget::new(MAX_THAI_PROGRAMS, 0);
        let mut chars = Vec::new();
        let mut substituted = None;
        let mut fallback = FallbackBuilder::new(max_glyphs);
        // Each character drawn with the built-in outlines: its source font, itself, its position.
        let mut builtin: Vec<(String, char, usize)> = Vec::new();
        let mut resolver = FontResolver {
            doc,
            fonts,
            metrics,
            full_faces: HashMap::new(),
            programs: HashMap::new(),
            installed: None,
            candidates: HashMap::new(),
            installed_resources: HashMap::new(),
            substitutes: Vec::new(),
        };
        for (range, index) in spans {
            let source = lines.get(index).unwrap_or(first);
            let span = draft.get(range.clone()).unwrap_or_default();
            // Keep the exact source face. A different Thai face requires an explicit choice.
            // Interface fallback fonts never enter a PDF.
            let selected_resource = overrides.get(&index).and_then(|r| r.resource.as_deref()).or(style.resource.as_deref());
            let use_thai_outlines = if selected_resource == Some(thai_choice.as_str()) {
                let face = pdfcraft_fonts::document_thai_font().ok_or_else(|| {
                    EditError::Invalid(format!(
                        "the bundled Thai font ({thai_choice}) is not in this build, which has no craft-fonts Thai face; load a complete Thai font or choose one the page lists"
                    ))
                })?;
                if !covers_rows(face.bytes, span) {
                    let missing = span.chars().find(|&c| !row_break(c) && !pdfcraft_fonts::embedding::covers(face.bytes, c.encode_utf8(&mut [0; 4])));
                    return Err(EditError::Invalid(match missing {
                        Some(c) => format!("{} has no glyph for {c} (U+{:04X}); choose a font that covers the text", face.family, u32::from(c)),
                        None => format!("{} cannot show every character in this selection; choose a font that covers the text", face.family),
                    }));
                }
                substituted = Some(face.family.to_owned());
                true
            } else {
                selected_resource.is_none() && matching_thai_outline(resolver.doc, resolver.fonts, source, span)
            };
            if use_thai_outlines {
                substituted = pdfcraft_fonts::document_thai_font().map(|f| f.family.to_owned());
            }
            let existing_thai = if !use_thai_outlines {
                let chosen = match selected_resource {
                    None => Some(source.clone()),
                    Some(resource) => resolver.fonts.get(resource.as_bytes()).and_then(|f| resolver.doc.dict(f)).map(|font| {
                        let mut chosen = source.clone();
                        chosen.font = resource.to_owned();
                        chosen.base_font = Metrics::from_dict(resolver.doc, &font).base_font;
                        chosen
                    }),
                };
                match chosen {
                    Some(chosen) => legacy_thai_font(resolver.doc, resolver.fonts, &chosen, span, &mut thai.legacy, &mut thai_programs)?,
                    None => None,
                }
            } else {
                None
            };
            let outline_name = if use_thai_outlines {
                // A draft-only name prevents this choice from affecting another style span that
                // explicitly selects the original resource. It is never saved into the PDF.
                let mut name = format!("PCOutlineThai{index}");
                while resolver.metrics.contains_key(&name) {
                    name.push('_');
                }
                if let Some(m) = resolver
                    .metrics
                    .get(&source.font)
                    .or_else(|| source.origin.state.font.as_ref().and_then(|(name, _)| resolver.metrics.get(name)))
                    .cloned()
                {
                    resolver.metrics.insert(name.clone(), m);
                }
                thai.outlined.insert(name.clone());
                Some(name)
            } else {
                None
            };
            let (existing_thai, program_name) = match existing_thai {
                Some(ThaiSpan::InPlace(name)) => (Some(name), None),
                Some(ThaiSpan::Program(resource)) => {
                    // Draft-only too: another span may still show this resource's existing codes.
                    let mut name = format!("PCProgramThai{index}");
                    while resolver.metrics.contains_key(&name) {
                        name.push('_');
                    }
                    if let Some(m) = resolver.metrics.get(&source.font).cloned() {
                        resolver.metrics.insert(name.clone(), m);
                    }
                    thai.program.insert(name.clone(), resource);
                    (None, Some(name))
                }
                None => (None, None),
            };
            let start = range.start;
            for (offset, ch) in draft.get(range).unwrap_or_default().char_indices() {
                // A row break moves to the next row instead of asking a font for a glyph. The CR
                // of a CRLF stays a `\r` the rows skip, so the pair is one break; every other break
                // is written as `\n`. Either way it keeps its place among the draft's characters,
                // which rows are counted in.
                if row_break(ch) {
                    let crlf = ch == '\r'
                        && start.checked_add(offset).and_then(|at| draft.get(at.saturating_add(1)..)).is_some_and(|rest| rest.starts_with('\n'));
                    chars.push((if crlf { '\r' } else { '\n' }, index, source.font.clone()));
                    continue;
                }
                let text = ch.to_string();
                let requested = overrides.get(&index).and_then(|range| range.resource.as_deref()).or(style.resource.as_deref());
                // A tab is a gap up to the next text, not a glyph: one the font can't show stays in
                // the source font and is drawn as that gap (see [`SourceRun::show`]), where a
                // substitute font couldn't show it either.
                let tab_font = requested.unwrap_or(&source.font);
                if ch == '\t' && resolver.metrics.get(tab_font).is_some_and(|m| !source_encodes(m, &text)) {
                    chars.push((ch, index, tab_font.to_owned()));
                    continue;
                }
                // A letter the page drew with a glyph of its other case, or one typed among such.
                if requested.is_none()
                    && outline_name.is_none()
                    && program_name.is_none()
                    && existing_thai.is_none()
                    && let Some(stand_in) = cased.stand_in(lines, source, ch, start.saturating_add(offset), resolver.metrics)
                {
                    chars.push((stand_in, index, source.font.clone()));
                    continue;
                }
                let name = if let Some(name) = outline_name.as_ref().or(program_name.as_ref()) {
                    name.clone()
                } else if let Some(name) = &existing_thai {
                    name.clone()
                } else if let Some(name) = resolver.encodable_font(source, &text, requested)? {
                    // A face embedded earlier in this edit for a letter the source lacked, found
                    // again as a font of the page: it still stands in for the source.
                    if let Some((used, matched)) = resolver.installed_resources.get(&name).filter(|_| name != source.font).cloned() {
                        let kind = if matched == Match::Same { SubstituteKind::SameFontInstalled } else { SubstituteKind::OtherInstalledFont };
                        note_substitute(&mut resolver.substitutes, &source.base_font, &used, kind, ch);
                    }
                    name
                } else if let Some(name) = if is_zero_width_space(ch) { None } else { resolver.installed_font(source, ch, &text)? } {
                    substituted = resolver.substitutes.last().map(|s| s.used.clone());
                    name
                } else if needs_type3(&text) {
                    builtin.push((source.base_font.clone(), ch, chars.len()));
                    fallback.prepare(source, ch, &text, chars.len())?
                } else {
                    let name = resolver.substitute_font(source);
                    let used = resolver.standard_face(source).to_owned();
                    note_substitute(&mut resolver.substitutes, &source.base_font, &used, SubstituteKind::BuiltIn, ch);
                    substituted = Some(used);
                    name
                };
                chars.push((ch, index, name));
            }
        }
        let mut substitutes = std::mem::take(&mut resolver.substitutes);
        drop(resolver);
        // The letters drawn with the built-in outlines, by the face that drew each.
        let mut outlined: HashMap<usize, (String, char)> = builtin.into_iter().map(|(base, ch, at)| (at, (base, ch))).collect();
        for group in fallback.groups {
            let written = write_type3_glyphs(doc, fonts, group.face, false, group.glyphs, fallback.per_font);
            for name in &written.names {
                let font = fonts
                    .get(name.as_bytes())
                    .and_then(|resource| doc.dict(resource))
                    .ok_or_else(|| EditError::Invalid("the fallback font could not be loaded".into()))?;
                metrics.insert(name.clone(), Metrics::from_dict(doc, &font));
            }
            for position in group.positions {
                if let Some((base, ch)) = outlined.remove(&position) {
                    note_substitute(&mut substitutes, &base, written.family, SubstituteKind::BuiltIn, ch);
                }
                let item = chars.get_mut(position).ok_or_else(|| EditError::Invalid("the fallback character is missing".into()))?;
                let (font, _) = written.codes.get(&item.0).ok_or_else(|| EditError::Invalid("the fallback glyph is missing".into()))?;
                item.2 = written.names.get(*font).cloned().ok_or_else(|| EditError::Invalid("the fallback font is missing".into()))?;
            }
            substituted = Some(written.family.to_owned());
        }
        Ok(PreparedCharacters { values: chars, substituted, fonts: substitutes, thai })
    }
}

impl FallbackBuilder {
    fn new(max_glyphs: usize) -> Self {
        let per_font = max_glyphs.clamp(1, MAX_TYPE3_GLYPHS);
        Self {
            groups: Vec::new(),
            names: std::collections::BTreeMap::new(),
            glyphs: 0,
            per_font,
            budget: per_font.saturating_mul(MAX_STYLED_FALLBACK_BATCHES),
        }
    }

    fn prepare(&mut self, source: &TextLine, ch: char, text: &str, position: usize) -> Result<String, EditError> {
        let key = (source.base_font.clone(), source.bold, ch);
        let group_index = if let Some(index) = self.names.get(&key) {
            *index
        } else {
            let (faces, _) = type3_faces(text, source_family(&source.base_font), source.bold)?;
            // A zero-width space has an outline in no face: the first one holds its empty glyph.
            let face = if is_zero_width_space(ch) {
                faces.first().copied()
            } else {
                fallback_face(&faces, &[ch], |face, ch| japanese_glyph_from(face, ch).is_ok())
            }
            .ok_or_else(|| no_fallback_font(text))?;
            let index = self.groups.iter().position(|group| std::ptr::eq(group.face, face)).unwrap_or_else(|| {
                let index = self.groups.len();
                self.groups.push(FallbackGroup { face, seen: Default::default(), glyphs: Vec::new(), positions: Vec::new() });
                index
            });
            self.names.insert(key, index);
            index
        };
        let group = self.groups.get_mut(group_index).ok_or_else(|| EditError::Invalid("the fallback face is missing".into()))?;
        if group.seen.insert(ch) {
            if self.glyphs >= self.budget {
                return Err(EditError::Invalid(format!(
                    "the replacement needs more than {} fallback glyphs; edit a smaller paragraph or load a complete font",
                    self.budget
                )));
            }
            let (path, width) =
                if is_zero_width_space(ch) { empty_glyph() } else { type3_glyph(group.face, ch)?.ok_or_else(|| no_glyph_for(group.face, ch))? };
            let code = u8::try_from((group.glyphs.len() % self.per_font).saturating_add(1))
                .map_err(|_| EditError::Invalid("replacement text has too many unique characters".into()))?;
            group.glyphs.push(Type3Glyph { code, ch, path, width });
            self.glyphs = self.glyphs.saturating_add(1);
        }
        group.positions.push(position);
        Ok(String::new())
    }
}

struct StyledLines<'a> {
    lines: Vec<TextLine>,
    spans: Vec<(std::ops::Range<usize>, usize)>,
    underlines: HashMap<usize, bool>,
    strikethroughs: HashMap<usize, bool>,
    overrides: HashMap<usize, &'a RangeStyle>,
    /// For each line a range's style added to `lines`: the source line it is a restyled copy of.
    parents: HashMap<usize, usize>,
}

pub(super) type StyledChar = (char, usize, String);

/// End of a contiguous run sharing both its style and font resource.
fn styled_run_end(items: &[StyledChar], start: usize) -> usize {
    let Some(first) = items.get(start) else { return start };
    let mut end = start + 1;
    while items.get(end).is_some_and(|next| next.1 == first.1 && next.2 == first.2) {
        end += 1;
    }
    end
}

type StyledRows = Vec<Vec<StyledChar>>;
type RowRanges = Vec<std::ops::Range<usize>>;
enum ShapedFont {
    Existing(Vec<(String, Vec<u8>)>),
    Program { bytes: Vec<u8>, family: String },
    ThaiOutlines,
}
struct ShapedText {
    run: pdfcraft_fonts::source_shaping::ShapedRun,
    font: ShapedFont,
}
type ShapedRunCache = HashMap<(usize, usize), ShapedText>;

struct ShapedRows {
    runs: ShapedRunCache,
    advances: HashMap<(usize, usize), f64>,
    char_advances: HashMap<(usize, usize), Vec<f64>>,
}

fn prepare_shaped_rows(
    doc: &Document,
    fonts: &Dict,
    thai: &ThaiShaping,
    rows: &[Vec<StyledChar>],
    kept: &[bool],
    advance: impl Fn(&StyledChar) -> f64,
) -> Result<ShapedRows, EditError> {
    let mut runs = HashMap::new();
    let mut advances = HashMap::new();
    let mut char_advances = HashMap::new();
    for (row_index, row) in rows.iter().enumerate().filter(|(index, _)| !kept.get(*index).copied().unwrap_or(false)) {
        let mut at = 0;
        while let Some(item) = row.get(at) {
            let end = styled_run_end(row, at);
            let segment = row.get(at..end).unwrap_or_default();
            let widths: Vec<f64> = segment.iter().map(&advance).collect();
            advances.insert((row_index, at), widths.iter().copied().sum());
            char_advances.insert((row_index, at), widths);
            let text: String = segment.iter().map(|character| character.0).collect();
            if let Some(shaped) = shape_source(doc, fonts, thai, &item.2, &text)? {
                runs.insert((row_index, at), shaped);
            }
            at = end;
        }
    }
    Ok(ShapedRows { runs, advances, char_advances })
}

type ShapedResources = HashMap<(usize, usize), Vec<(String, Vec<u8>)>>;

fn embed_shaped_resources(doc: &mut Document, fonts: &mut Dict, runs: &ShapedRunCache) -> Result<ShapedResources, EditError> {
    let mut resources = HashMap::new();
    for (key, shaped) in runs {
        let glyphs = match &shaped.font {
            ShapedFont::Existing(codes) => codes.clone(),
            ShapedFont::ThaiOutlines => crate::added::thai_glyph_resources(doc, fonts, &shaped.run)?,
            ShapedFont::Program { bytes, family } => {
                let mappings: Vec<_> = shaped.run.glyphs.iter().map(|glyph| (glyph.text.clone(), glyph.id)).collect();
                let resource = pdfcraft_fonts::embedding::embed_mapping(doc, fonts, bytes, family, &mappings).map_err(EditError::Invalid)?;
                (0..shaped.run.glyphs.len())
                    .map(|i| {
                        let code = u16::try_from(i.saturating_add(1)).map_err(|_| EditError::Invalid("shaped glyph limit".into()))?;
                        Ok((resource.clone(), code.to_be_bytes().to_vec()))
                    })
                    .collect::<Result<Vec<_>, EditError>>()?
            }
        };
        resources.insert(*key, glyphs);
    }
    Ok(resources)
}

/// A positioned glyph run, kept in one text object across Type 3 font shards.
struct ShapedRunDrawing<'a> {
    doc: &'a Document,
    fonts: &'a Dict,
    shaped: &'a pdfcraft_fonts::source_shaping::ShapedRun,
    resources: &'a [(String, Vec<u8>)],
    text: &'a str,
    matrix: [f64; 6],
    size: f64,
    thai: bool,
}

impl ShapedRunDrawing<'_> {
    /// Draw and return the run's advance in text space, including cluster-safe spacing.
    fn draw(&self, block_ops: &mut Vec<Op>, state: &mut TextState) -> Result<f64, EditError> {
        let Self { doc, fonts, shaped, resources, text, matrix: tm, size, thai } = *self;
        let n = pdfcraft_content::num;
        let (resource, _) = self.resources.first().ok_or_else(|| EditError::Invalid("shaped run has no glyphs".into()))?;
        let mut properties = Dict::new();
        properties.set(b"ActualText".to_vec(), Object::String(PdfString::text(text)));
        block_ops.push(Op::new("BDC", vec![Object::name("Span"), Object::Dict(properties)]));
        state.font = Some((resource.clone(), size));
        // One text object for the run: each glyph is placed where shaping put it by a TJ
        // adjustment from where the glyph before it ends (its advance in the embedded
        // font's widths), and raised by the text rise for a mark set above or below
        // (ISO 32000-1 §9.4.3, §9.3.7). Font-program codes are separate from Unicode;
        // ToUnicode and ActualText keep the logical text.
        let per_unit = 1000.0 / size;
        if !per_unit.is_finite() {
            return Err(EditError::Invalid("the shaped text has no size".into()));
        }
        let mut shown_fonts = HashMap::new();
        for (name, _) in resources {
            if !shown_fonts.contains_key(name) {
                let font = fonts.get(name.as_bytes()).and_then(|f| doc.dict(f)).ok_or_else(|| EditError::Invalid("shaped font is missing".into()))?;
                shown_fonts.insert(name.clone(), Metrics::from_dict(doc, &font));
            }
        }
        // Keep the original text settings. TJ compensates for the automatic PDF advance
        // after each glyph, while shaping keeps marks attached to their cluster.
        let (char_spacing, word_spacing, rise) = (state.char_spacing, state.word_spacing, state.rise);
        block_ops.push(Op::new("BT", vec![]));
        block_ops.extend(state.ops());
        block_ops.push(Op::new("Tm", tm.iter().map(|v| n(*v)).collect()));
        // `pen`: where the next glyph would start, in thousandths of the font size.
        let (mut pen, mut extra, mut raised) = (0.0, 0.0, rise);
        let mut shown_glyphs: Vec<Object> = Vec::new();
        let mut cluster_spacing = 0.0;
        let mut current_resource = resource.as_str();
        for (i, glyph) in shaped.glyphs.iter().enumerate() {
            let (name, code) = resources.get(i).ok_or_else(|| EditError::Invalid("shaped glyph resource is missing".into()))?;
            let shown = shown_fonts.get(name).ok_or_else(|| EditError::Invalid("shaped font is missing".into()))?;
            if name != current_resource {
                if !shown_glyphs.is_empty() {
                    block_ops.push(Op::new("TJ", vec![Object::Array(std::mem::take(&mut shown_glyphs))]));
                }
                block_ops.push(Op::new("Tf", vec![Object::name(name), n(size)]));
                current_resource = name;
            }
            if thai && !glyph.text.is_empty() {
                // Apply spacing only after a whole cluster, keeping marks on their base.
                extra += cluster_spacing;
                cluster_spacing = char_spacing * glyph.text.chars().count() as f64 + word_spacing * glyph.text.matches(' ').count() as f64;
            }
            let target = (glyph.position[0] * size + extra) * per_unit;
            let glyph_rise = rise + glyph.position[1] * size;
            if (glyph_rise - raised).abs() > 1e-9 || shown_glyphs.len() >= 4096 {
                if !shown_glyphs.is_empty() {
                    block_ops.push(Op::new("TJ", vec![Object::Array(std::mem::take(&mut shown_glyphs))]));
                }
                if (glyph_rise - raised).abs() > 1e-9 {
                    block_ops.push(Op::new("Ts", vec![n(glyph_rise)]));
                    raised = glyph_rise;
                }
            }
            if (target - pen).abs() > 1e-6 {
                shown_glyphs.push(n(pen - target));
            }
            shown_glyphs.push(Object::String(PdfString::literal(code.clone())));
            let cid = code.iter().fold(0_u32, |value, byte| value.saturating_mul(256).saturating_add(u32::from(*byte)));
            pen = target
                + if code.is_empty() {
                    0.0
                } else {
                    shown.width(cid) * 1000.0 + (char_spacing + if shown.is_space(cid, code.len()) { word_spacing } else { 0.0 }) * per_unit
                };
            if !thai {
                extra += char_spacing * glyph.text.chars().count() as f64 + word_spacing * glyph.text.matches(' ').count() as f64;
            }
        }
        let end = (shaped.advance * size + extra + cluster_spacing) * per_unit;
        if (end - pen).abs() > 1e-6 {
            shown_glyphs.push(n(pen - end));
        }
        if !shown_glyphs.is_empty() {
            block_ops.push(Op::new("TJ", vec![Object::Array(shown_glyphs)]));
        }
        if (raised - rise).abs() > 1e-9 {
            block_ops.push(Op::new("Ts", vec![n(rise)]));
        }
        block_ops.push(Op::new("ET", vec![]));
        (state.char_spacing, state.word_spacing) = (char_spacing, word_spacing);
        extra += cluster_spacing;
        block_ops.push(Op::new("EMC", vec![]));
        Ok(shaped.advance * size + extra)
    }
}

fn validate_contextual_rows(rows: &[Vec<StyledChar>], kept: &[bool]) -> Result<(), EditError> {
    for (row, _) in rows.iter().zip(kept).filter(|(_, retained)| !**retained) {
        let text: String = row.iter().map(|character| character.0).collect();
        if pdfcraft_fonts::source_shaping::required(&text)
            && row.first().is_some_and(|first| row.iter().any(|character| character.1 != first.1 || character.2 != first.2))
        {
            return Err(EditError::Invalid(
                "contextual/bidi text across font or style boundaries needs a uniform full-face row; mixed contextual runs are not yet supported"
                    .into(),
            ));
        }
    }
    Ok(())
}

/// [`justified_edge`] of the paragraph, and when it is justified, every line laid out with the
/// word spacing of its last row, which no wrap stretched: a row's own `Tw` was its old stretch,
/// and the rows are stretched again where they wrap now.
fn keep_justification(block: &TextBlock, lines: &[TextLine], styled: &mut [TextLine]) -> Option<f64> {
    let edge = justified_edge(block, lines)?;
    let base = block.rows.last().and_then(|row| row.first()).and_then(|i| lines.get(*i)).map_or(0.0, |l| l.origin.state.word_spacing);
    for line in styled {
        line.origin.state.word_spacing = base;
    }
    Some(edge)
}

/// [`keep_justification`], and for a paragraph that flows around a picture (`flowing`) and does
/// so already, whose rows beside the picture end short of its right edge, from the rows that
/// reach that edge only.
fn keep_flow_justification(block: &TextBlock, lines: &[TextLine], styled: &mut [TextLine], flowing: bool) -> Option<f64> {
    if let Some(edge) = keep_justification(block, lines, styled) {
        return Some(edge);
    }
    if !flowing {
        return None;
    }
    let size = block.size.max(1.0);
    let rows: Vec<Vec<usize>> = block.rows.iter().filter(|row| row_rect(row, lines).is_some_and(|r| r[2] >= block.rect[2] - size)).cloned().collect();
    let reaching = TextBlock { rows, settings: None, ..block.clone() };
    keep_justification(&reaching, lines, styled)
}

/// The indent that takes a paragraph starting at `left` no farther than the page's edge, and what
/// it leaves of its `width`.
fn indented(style: &BlockStyle, left: f64, width: f64, crop: [f64; 4]) -> (f64, f64) {
    let Some(indent) = style.indent else { return (0.0, width) };
    let indent = indent.max(crop[0].max(0.0) - left);
    (indent, (width - indent).clamp(1.0, 14_400.0))
}

/// Whether the rewritten rows are centred: as the paragraph reads ([`is_centred`]), or as the body
/// text joined onto it does.
fn set_centred(block: &TextBlock, lines: &[TextLine], style: &BlockStyle, page_centre: f64, size: f64) -> bool {
    style.joined_body.map_or_else(|| is_centred(block, lines, page_centre, size), |body| body.centred)
}

/// The right edge the rows of a justified paragraph that `style` leaves justified are stretched to,
/// and `styled` set to be. A heading that body text was joined onto has that of the body text.
fn kept_justification(
    block: &TextBlock,
    lines: &[TextLine],
    styled: &mut [TextLine],
    style: &BlockStyle,
    centered: bool,
    around: &[[f64; 4]],
) -> Option<f64> {
    if let Some(body) = style.joined_body {
        for line in styled {
            line.origin.state.word_spacing = body.word_spacing;
        }
        return style.unflow.filter(|_| body.justified).map(|to| to.right);
    }
    if let Some(column) = style.in_column {
        keep_justification(block, lines, styled);
        return column.justified.then(|| column.right - style.offset.map_or(0.0, |[dx, _]| dx));
    }
    let left_alone = style.width.is_none()
        && style.align.is_none()
        && style.aligns.is_empty()
        && style.word_spacing.is_none()
        && style.indent.is_none()
        && style.rotation.is_none()
        && !centered;
    left_alone.then(|| keep_flow_justification(block, lines, styled, !around.is_empty() || style.unflow.is_some())).flatten()
}

/// The word gap a font with no space glyph is rewritten with ([`drawn_word_gap`]): the paragraph's
/// own, or in the fonts of a text joined onto it ([`BlockStyle::joined_body`]) that text's.
struct WordGaps {
    own: Option<f64>,
    joined: HashMap<String, Option<f64>>,
}

impl WordGaps {
    fn of(own: Option<f64>, style: &BlockStyle, lines: &[TextLine]) -> Self {
        let runs = style.joined_runs.iter().filter_map(|i| lines.get(*i));
        let joined = style.joined_body.map(|body| runs.map(|l| (l.font.clone(), body.word_gap)).collect());
        Self { own, joined: joined.unwrap_or_default() }
    }

    fn in_font(&self, name: &str) -> Option<f64> {
        self.joined.get(name).copied().unwrap_or(self.own)
    }
}

/// What each space of `row` widens by to stretch it `extra` further (user space): the spaces of
/// runs drawn from their font's own codes share it (`shaped(at)`: a shaped run keeps its positions).
/// Not the spaces the row opens with, nor those after its marker (`gap`): they are no gap between
/// two words.
fn row_stretch(row: &[StyledChar], gap: Option<&RowGap>, shaped: impl Fn(usize) -> bool, extra: f64) -> f64 {
    let lead = gap.map_or_else(|| row.iter().take_while(|c| c.0 == ' ').count(), |gap| gap.spaces.end);
    let mut spaces = 0usize;
    let mut at = 0;
    while at < row.len() {
        let end = styled_run_end(row, at);
        if !shaped(at) {
            spaces += row.get(at.max(lead)..end).unwrap_or_default().iter().filter(|c| c.0 == ' ').count();
        }
        at = end;
    }
    if spaces > 0 && extra.is_finite() { extra / spaces as f64 } else { 0.0 }
}

/// How far a justified row's word gaps may stretch beyond the font's space, in ems: a row the
/// source's wraps hold to, whose next word would have fitted, that would need more (a word the
/// source split with a hyphen now whole on the next row) is left a little short of the edge rather
/// than gappy. A row that ends because its next word did not fit is stretched all the way.
pub(crate) const MAX_GAP_STRETCH: f64 = 0.25;
/// A justified row that a stretch of up to this much per word gap (in ems) brings to the edge is
/// stretched all the way, past [`MAX_GAP_STRETCH`]: a loose row reads as justified text, a short
/// one in the middle of a paragraph as a mistake. A row the source's wraps hold to that needs more
/// stays short, stretched by [`GapStretch::most`] at most.
pub(crate) const LOOSE_GAP_STRETCH: f64 = 0.6;

/// How far each word gap of a justified row is widened when `needed` (per gap, user space) brings
/// it to the edge: all of it up to `loose` ems of `em` ([`GapStretch::loose`]), else at most `most`.
pub(crate) fn gap_widening(needed: f64, most: f64, em: f64, loose: f64) -> f64 {
    if needed <= loose * em { needed } else { needed.min(most) }
}

/// How far they may shrink, in ems: a row the source set tighter than its spaces (TeX shrinks
/// word gaps to fit a row) still reaches no further than the edge.
const MAX_GAP_SHRINK: f64 = 0.12;
/// How far a justified row's word gaps may shrink to keep a word in the row that is a little too
/// wide for it, in ems: a quarter of a usual space.
const WORD_KEEPING_SHRINK: f64 = 0.0625;
/// The least a shrunk word gap keeps, in ems: a little over what text extraction reads as a space
/// (`WORD_GAP`, 0.15 em).
const MIN_GAP: f64 = 0.17;

/// `text`'s letters without its spaces: a row and a source row show the same words when these match
/// (a source row's lines may meet without a space, or with one, around a change of font).
pub(crate) fn words_of(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

/// The word gaps of a source row, in ems of its size, from its letters' boxes (touching ones
/// joined into words). A gap of more than three ems is a tab stop or a column gap, no word gap.
fn row_gaps(row: &[usize], lines: &[TextLine]) -> Vec<f64> {
    let Some(first) = row.first().and_then(|i| lines.get(*i)) else { return Vec::new() };
    let size = first.size.abs();
    if size <= 0.0 || !size.is_finite() {
        return Vec::new();
    }
    let mut boxes: Vec<[f64; 4]> = row.iter().filter_map(|i| lines.get(*i)).flat_map(|l| l.ink.iter().copied()).collect();
    boxes.sort_by(|a, b| a[0].total_cmp(&b[0]));
    let mut words: Vec<[f64; 2]> = Vec::new();
    for b in boxes {
        match words.last_mut() {
            Some(last) if b[0] - last[1] <= size * 0.1 => last[1] = last[1].max(b[2]),
            _ => words.push([b[0], b[2]]),
        }
    }
    words.windows(2).map(|w| (w[1][0] - w[0][1]) / size).filter(|g| *g > 0.1 && *g < 3.0).collect()
}

fn median(mut v: Vec<f64>) -> Option<f64> {
    v.sort_by(f64::total_cmp);
    v.get(v.len() / 2).copied()
}

/// The word gap the paragraph's source draws, in ems of its size: the median gap between the words
/// of its last row (no wrap stretched it), else the narrowest of its rows' median gaps (the least
/// stretched). A font with no space glyph (TeX's Type 1 fonts: a space is only a move) is
/// rewritten with this gap, not a guessed one.
/// None when a space is drawn by a glyph (a run of spaces, say in another font: that font's space,
/// not the paragraph's gap) or two spaces stand together (a gap then is not one space).
pub(crate) fn drawn_word_gap(block: &TextBlock, lines: &[TextLine]) -> Option<f64> {
    let rows: Vec<&TextLine> = block.rows.iter().flatten().filter_map(|i| lines.get(*i)).collect();
    if rows
        .iter()
        .any(|l| l.text.trim().is_empty() || l.text.trim().contains("  ") || l.runs.iter().any(|r| !r.0.is_empty() && r.0.trim().is_empty()))
    {
        return None;
    }
    let last = block.rows.last().map(|row| row_gaps(row, lines)).unwrap_or_default();
    if !last.is_empty() {
        return median(last);
    }
    block.rows.iter().filter_map(|row| median(row_gaps(row, lines))).reduce(f64::min)
}

/// How far each word gap of a justified paragraph's rewritten rows may stretch, in ems, row by
/// row: [`MAX_GAP_STRETCH`], or as far as the source row in that place was stretched past the
/// paragraph's own gap ([`drawn_word_gap`]) when that is more, and without a limit for a row of
/// the very words of a source row ([`words_of`]). Typing in a widely stretched row keeps it
/// reaching the edge; a row an edit leaves far short of it is not drawn with gaps several spaces wide.
pub(crate) struct GapStretch {
    rows: Vec<f64>,
    /// The widest gap of each source row, past the paragraph's own, in ems.
    widest: Vec<f64>,
    words: std::collections::HashSet<String>,
}

impl GapStretch {
    pub(crate) fn of(block: &TextBlock, lines: &[TextLine]) -> Self {
        let own = drawn_word_gap(block, lines).unwrap_or(0.0);
        let rows = block.rows.iter().map(|row| median(row_gaps(row, lines)).map_or(0.0, |gap| gap - own)).collect();
        let widest = block.rows.iter().map(|row| row_gaps(row, lines).into_iter().fold(0.0, f64::max) - own).collect();
        let words = block.rows.iter().map(|row| row.iter().filter_map(|i| lines.get(*i)).map(|l| words_of(&l.text)).collect()).collect();
        GapStretch { rows, widest, words }
    }

    /// The most row `index`, showing `text`, may stretch each gap, in ems.
    pub(crate) fn most(&self, index: usize, text: &str) -> f64 {
        if self.words.contains(&words_of(text)) {
            return f64::INFINITY;
        }
        // A little over the source row's own, which its ends measured.
        self.rows.get(index).map_or(MAX_GAP_STRETCH, |s| (s + 0.05).max(MAX_GAP_STRETCH))
    }

    /// How far any row may stretch each gap to reach the edge, in ems: [`LOOSE_GAP_STRETCH`], or
    /// as wide as the widest word gap the source itself drew in a row stretched to the edge (its
    /// last row aside), so no row is looser than the paragraph's own loose rows and none is left
    /// short among them.
    pub(crate) fn loose(&self) -> f64 {
        let rows = self.widest.len().saturating_sub(1);
        self.widest.iter().take(rows).fold(LOOSE_GAP_STRETCH, |most, s| most.max(*s))
    }
}

/// A run of a rewritten row shown in a font of the page.
struct SourceRun<'a> {
    metrics: &'a Metrics,
    text: &'a str,
    size: f64,
    space: f64,
    matrix: [f64; 6],
    /// How far a tab the font can't show advances, in unscaled text space.
    tab: f64,
}

impl SourceRun<'_> {
    /// Its text object, each space widened by `extra` (unscaled text space) for justification.
    /// Word spacing reaches only single-byte code 32 (ISO 32000-1 §9.3.3); other spaces are each
    /// followed by a TJ adjustment.
    fn show(&self, state: &mut TextState, extra: f64) -> Result<Vec<Op>, EditError> {
        let n = pdfcraft_content::num;
        let m = self.metrics;
        let word_spacing_reaches = m.encode(" ").is_some_and(|b| m.codes(&b).iter().all(|(c, len)| m.is_space(*c, *len)));
        if extra != 0.0 && word_spacing_reaches {
            state.word_spacing += extra;
        }
        let mut ops = vec![Op::new("BT", vec![])];
        ops.extend(state.ops());
        ops.push(Op::new("Tm", self.matrix.iter().map(|v| n(*v)).collect()));
        let pieces: Vec<&str> = if source_encodes(m, "\t") { vec![self.text] } else { self.text.split('\t').collect() };
        for (index, text) in pieces.into_iter().enumerate() {
            if index > 0 {
                ops.extend(self.show_tab(state)?);
            }
            if text.is_empty() {
                continue;
            }
            if extra != 0.0 && m.encode(" ").is_none() {
                // A font with no space code draws each space as a move, inside the word's
                // `/ActualText`: the stretch goes into that move, not a second one after it, which
                // text extraction (Poppler) reads as a second space.
                for piece in text.split_inclusive(' ') {
                    ops.extend(source_show(m, piece, self.size, self.space, state.char_spacing, state.word_spacing + extra)?);
                }
            } else if extra != 0.0 && !word_spacing_reaches {
                for piece in text.split_inclusive(' ') {
                    ops.extend(source_show(m, piece, self.size, self.space, state.char_spacing, state.word_spacing)?);
                    if piece.ends_with(' ') {
                        ops.push(Op::new("TJ", vec![Object::Array(vec![n(-1000.0 * extra / self.size)])]));
                    }
                }
            } else {
                ops.extend(source_show(m, text, self.size, self.space, state.char_spacing, state.word_spacing)?);
            }
        }
        ops.push(Op::new("ET", vec![]));
        Ok(ops)
    }

    /// A tab the font can't show, as InDesign draws one: the font's space (when it has one) in an
    /// `/ActualText` of U+0009, so the text still reads a tab, then the rest of the gap.
    fn show_tab(&self, state: &TextState) -> Result<Vec<Op>, EditError> {
        let m = self.metrics;
        let mut properties = Dict::new();
        properties.set(b"ActualText".to_vec(), Object::String(PdfString::text("\t")));
        let mut ops = vec![Op::new("BDC", vec![Object::name("Span"), Object::Dict(properties)])];
        let mut drawn = 0.0;
        if let Some(bytes) = m.encode(" ") {
            drawn = source_width(m, " ", self.size, self.space, state.char_spacing, state.word_spacing);
            ops.push(Op::new("Tj", vec![Object::String(PdfString::literal(bytes))]));
        }
        let rest = -1000.0 * (self.tab - drawn) / self.size;
        if !rest.is_finite() {
            return Err(EditError::Invalid("the tab's advance is invalid".into()));
        }
        if rest.abs() > 1e-6 {
            ops.push(Op::new("TJ", vec![Object::Array(vec![pdfcraft_content::num(rest)])]));
        }
        ops.push(Op::new("EMC", vec![]));
        Ok(ops)
    }
}

/// For each line of `block` with a tab the reading could place: the gap it spans in user space,
/// from where the tab starts (else the end of the word before it) to the start of the text after it on the same row (in the
/// line, or the line that follows it on the row: InDesign draws a tab in a text object of its own
/// and the text after it in another, at the tab stop). Upright text only.
fn tab_gaps(block: &TextBlock, lines: &[TextLine]) -> HashMap<usize, f64> {
    let mut gaps = HashMap::new();
    for &index in &block.lines {
        let Some(line) = lines.get(index) else { continue };
        let Some(at) = line.text.find('\t') else { continue };
        let m = Matrix(line.origin.tm).then(&Matrix(line.origin.ctm)).0;
        if m[0] <= 0.0 || m[1].abs() > 1e-6 * m[0] || m[2].abs() > 1e-6 * m[0] || line.ink.len() != line.text.split_whitespace().count() {
            continue;
        }
        let before = line.text.get(..at).unwrap_or_default().split_whitespace().count();
        // From where the tab starts, when the reading told: spaces between the word and the tab
        // are drawn as spaces again (a list label's 'a  ⇥' moved its text right by them).
        let tab_x = (line.char_x.len() == line.text.chars().count()).then(|| line.char_x.get(line.text[..at].chars().count()).copied()).flatten();
        let start = tab_x.unwrap_or_else(|| before.checked_sub(1).and_then(|w| line.ink.get(w)).map_or(line.rect[0], |b| b[2]));
        let baseline = line.baseline()[1];
        let end = line.ink.get(before).map(|b| b[0]).or_else(|| {
            block
                .lines
                .iter()
                .filter_map(|other| lines.get(*other))
                .filter(|other| (other.baseline()[1] - baseline).abs() < 0.3 * line.size.max(1.0) * m[3].abs().max(1e-6))
                .filter_map(|other| other.ink.first().map(|b| b[0]))
                .filter(|x| *x > start)
                .min_by(f64::total_cmp)
        });
        // Tabs one after another ('3.⇥⇥') share the gap: each was given all of it.
        let tabs = line.text[at..].chars().take_while(|c| c.is_whitespace()).filter(|c| *c == '\t').count().max(1);
        if let Some(end) = end {
            gaps.insert(index, (end - start) / tabs as f64);
        }
    }
    gaps
}

fn calibration_factors(
    lines: &[TextLine],
    metrics: &std::collections::BTreeMap<String, Metrics>,
    style: &BlockStyle,
    overrides: &HashMap<usize, &RangeStyle>,
    space_of: impl Fn(&str, &Metrics) -> f64,
) -> HashMap<usize, f64> {
    let mut calibration = HashMap::new();
    for (index, source) in lines.iter().enumerate() {
        if let Some(metrics) = metrics.get(&source.font) {
            // What the line's own glyphs and text state lay out, when the reading could tell: a
            // line joined from runs of several subsets (or several spacings) is not measured right
            // in its first run's font and state, and a wrong measure here stretches every letter of
            // the rewrite (Dokuman). Otherwise its text in its font.
            let nominal = source.natural.filter(|w| *w > 0.0).unwrap_or_else(|| {
                source_width(
                    metrics,
                    &source.text,
                    source.origin.state.font.as_ref().map_or(1.0, |(_, size)| *size),
                    space_of(&source.font, metrics),
                    source.origin.state.char_spacing,
                    source.origin.state.word_spacing,
                ) * source.origin.state.scale
                    * across(source)
            });
            let changed_face =
                style.resource.is_some() || overrides.get(&index).is_some_and(|range| range.family.is_some() || range.resource.is_some());
            // A tab the font can't show measures nothing in it, but the source drew a gap.
            let tabbed = source.natural.is_none() && source.text.contains('\t');
            let factor = if nominal > 0.0 && !changed_face && !tabbed { ((source.rect[2] - source.rect[0]) / nominal).clamp(0.5, 2.0) } else { 1.0 };
            calibration.insert(index, factor);
        }
    }
    calibration
}

/// The calibration factors fit each word to its box at its own size (its `Tf` in its text space,
/// which a range's size doesn't change). An OCR phrase drawn at one size needs the inverse ratio
/// too, so every word still spans the box the scan shows it in. The ratio is not clamped again:
/// a word OCR sized at three times the phrase's needs three times the calibration.
fn fit_to_phrase(calibration: &mut HashMap<usize, f64>, lines: &[TextLine], phrase: Option<f64>) {
    let Some(phrase) = phrase else { return };
    for (index, factor) in calibration.iter_mut() {
        let own = lines.get(*index).and_then(|source| Some(source.origin.state.font.as_ref()?.1 * source.origin.k));
        if let Some(own) = own.filter(|own| own.is_finite() && *own > 0.0) {
            let fitted = *factor * own / phrase;
            if fitted.is_finite() {
                *factor = fitted;
            }
        }
    }
}

fn validated_ranges<'a>(draft: &str, style: &'a BlockStyle) -> Result<Vec<&'a RangeStyle>, EditError> {
    let mut ranges: Vec<_> = style.ranges.iter().collect();
    ranges.sort_by_key(|range| range.range.start);
    let invalid_range = ranges.iter().any(|range| {
        range.range.start >= range.range.end
            || draft.get(range.range.clone()).is_none()
            || [range.size, range.char_spacing, range.scale, range.stroke_width].iter().flatten().any(|value| !value.is_finite())
            || range.size.is_some_and(|value| value <= 0.0 || value > 14_400.0)
            || range.stroke_width.is_some_and(|value| !(0.0..=14_400.0).contains(&value))
            || range.color.is_some_and(|color| color.iter().any(|value| !value.is_finite() || !(0.0..=1.0).contains(value)))
            || range.stroke_color.is_some_and(|color| color.iter().any(|value| !value.is_finite() || !(0.0..=1.0).contains(value)))
    });
    if ranges.len() > 1024 || invalid_range || ranges.windows(2).any(|pair| pair[0].range.end > pair[1].range.start) {
        return Err(EditError::Invalid("text style ranges must be disjoint UTF-8 boundaries with finite formatting (at most 1024 ranges)".into()));
    }
    Ok(ranges)
}

fn replacement_text<'a>(block: &'a TextBlock, text: Option<&'a str>, style: &BlockStyle) -> Result<&'a str, EditError> {
    // Dokuman: when only the formatting changes, the paragraph's wraps stay wraps. Taken as line
    // breaks, they became typed ones: a row with a coloured word was no longer stretched to the
    // edge, words typed later did not flow past it, and a word set larger that no longer fit its
    // row stood on a row of its own. (Where no letter's width changes the source's wraps are kept
    // anyway, see [`SourceWraps`].)
    // The ranges are byte offsets of `text`: another text is used in its place only where every
    // offset stays valid, a space and a line break swapped at most. (The reflow text may differ
    // from the editor text in more: a wrapped row's indent spaces left out, a split word's hyphen.)
    // Flowing around a picture, the paragraph's own text has its wraps rejoined: its rows break anew.
    let flowing = (!style.flow_around.is_empty() || style.unflow.is_some()) && text.is_none_or(|t| t == block.reflow_text || t == block.text);
    let draft = match text {
        _ if flowing => &block.reflow_text,
        // Set to the left, justified or indented as it is: a wrap is no line end.
        None if style.in_column.is_some() => &block.text,
        Some(text) if text != block.text => text,
        Some(text) if same_offsets(&block.reflow_text, text) => &block.reflow_text,
        Some(text) if !same_offsets(&block.editor_text, text) => text,
        _ => &block.editor_text,
    };
    if draft.len() > 4_000_000 {
        return Err(EditError::Invalid("the replacement text is too large".into()));
    }
    Ok(draft)
}

/// Whether `a` and `b` differ at most where one has a space and the other a line break, so a byte
/// offset of one is the same character's in the other.
fn same_offsets(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).all(|(x, y)| x == y || matches!((x, y), (b' ', b'\n') | (b'\n', b' ')))
}

fn has_no_effective_style_change(block: &TextBlock, draft: &str, style: &BlockStyle) -> bool {
    draft == block.editor_text
        && BlockStyle { push_below: false, ids: false, paragraphs: false, list_item: false, ..style.clone() } == BlockStyle::default()
}

fn page_font_metrics(
    doc: &Document,
    resource_dict: &Dict,
    block: &TextBlock,
    lines: &[TextLine],
) -> (Dict, std::collections::BTreeMap<String, Metrics>) {
    let mut fonts = resource_dict.get(b"Font").and_then(|resource| doc.resolve(resource).as_dict().cloned()).unwrap_or_default();
    for line in lines.iter().filter(|line| line.font.starts_with("PCRange")) {
        let mut font = Dict::new();
        font.set(b"Type".to_vec(), Object::name("Font"));
        font.set(b"Subtype".to_vec(), Object::name("Type1"));
        font.set(b"BaseFont".to_vec(), Object::name(&line.base_font));
        font.set(b"Encoding".to_vec(), Object::name("WinAnsiEncoding"));
        fonts.set(line.font.as_bytes().to_vec(), Object::Dict(font));
    }
    let mut metrics = std::collections::BTreeMap::new();
    for (name, object) in fonts.iter().take(256) {
        if let Some(font) = doc.resolve(object).as_dict() {
            metrics.insert(String::from_utf8_lossy(name).into_owned(), Metrics::from_dict(doc, font));
        }
    }
    for index in &block.lines {
        if let Some(line) = lines.get(*index)
            && !metrics.contains_key(&line.font)
            && let Some(font) = fonts.get(line.font.as_bytes()).and_then(|resource| doc.resolve(resource).as_dict().cloned())
        {
            metrics.insert(line.font.clone(), Metrics::from_dict(doc, &font));
        }
    }
    (fonts, metrics)
}

fn paragraph_geometry(
    doc: &Document,
    page: &pdfcraft_model::Page,
    block: &TextBlock,
    style: &BlockStyle,
    centred: bool,
) -> Result<(f64, f64, f64), EditError> {
    if [
        style.size,
        style.line_spacing,
        style.char_spacing,
        style.word_spacing,
        style.scale,
        style.width,
        style.space_after,
        style.indent,
        style.rotation,
        style.stroke_width,
    ]
    .iter()
    .flatten()
    .any(|value| !value.is_finite())
        || style.color.is_some_and(|color| color.iter().any(|value| !value.is_finite() || !(0.0..=1.0).contains(value)))
        || style.stroke_color.is_some_and(|color| color.iter().any(|value| !value.is_finite() || !(0.0..=1.0).contains(value)))
        || style.space_after.is_some_and(|value| !(0.0..=14_400.0).contains(&value))
        || style.stroke_width.is_some_and(|value| !(0.0..=14_400.0).contains(&value))
    {
        return Err(EditError::Invalid("the paragraph's formatting must use finite numbers".into()));
    }
    let [dx, dy] = style.offset.unwrap_or([0.0, 0.0]);
    if !dx.is_finite() || !dy.is_finite() || style.width.is_some_and(|width| !width.is_finite()) {
        return Err(EditError::Invalid("the paragraph's position and width must be finite".into()));
    }
    let known = block.settings.filter(|_| style.in_column.is_none());
    let natural = if let Some(known) = known.filter(|_| centred) {
        (known.right - known.first).max(block.rect[2] - block.rect[0])
    } else if let Some(known) = known.filter(|_| style.neighbour_edges.is_none()) {
        (known.right - (block.rect[0] + dx)).max(block.rect[2] - block.rect[0])
    } else if block.invisible || block.rows.len() == 1 {
        // A row among the paragraphs beside it goes to the right edge of their column.
        let edge = match style.neighbour_edges.filter(|_| !centred) {
            Some([_, right]) => right,
            None => page.crop(doc)[2] - crate::text::side_margins(doc, page)[1],
        };
        (edge - (block.rect[0] + dx)).max(block.rect[2] - block.rect[0])
    } else if let Some(column) = style.in_column {
        column.right - dx - block.rect[0]
    } else {
        // Its box ends with its widest row: typed on, it has the room up to the page's margin.
        let own = style.neighbour_edges.filter(|_| !centred).map_or(block.rect[2], |[_, right]| right - dx);
        let edge = crate::text::column(doc, page, block.rect, block.rows.len()).filter(|_| !centred).map_or(own, |[_, edge]| edge - dx);
        edge.max(block.rect[2]) - block.rect[0]
    };
    Ok((dx, dy, style.width.unwrap_or(natural).clamp(1.0, 14_400.0)))
}

/// How far below a row of `size` the next one is written: the source's leading unless a size
/// or line spacing is chosen.
///
/// `grown` is how many times larger than the source the row's letters are made by ranges (a size
/// chosen for some letters): the step between rows grows with them, in the paragraph's own
/// proportion of its leading to its size, as a word processor's rows do.
fn row_step(style: &BlockStyle, size: f64, source_leading: f64, grown: f64) -> f64 {
    if style.line_spacing.is_none() && style.size.is_none() {
        source_leading * grown
    } else {
        style.line_spacing.unwrap_or(1.5).clamp(0.5, 5.0) * style.size.unwrap_or(size * grown)
    }
}

/// How much larger than the source the letters of each row are made by ranges that give a size:
/// the most over the row's letters, 1 for a row with no letter resized. A row's height follows
/// its largest letter, so a word made larger in one row makes that row a larger step from its
/// neighbours and leaves the others as they are.
fn row_growths(rows: &StyledRows, lines: &[TextLine], parents: &HashMap<usize, usize>, overrides: &HashMap<usize, &RangeStyle>) -> Vec<f64> {
    let grown_of = |index: usize| {
        // A range's letters are a clone of their source line with the size the range asks for.
        let parent = parents.get(&index).copied().filter(|_| overrides.get(&index).is_some_and(|r| r.size.is_some()));
        match (lines.get(index), parent.and_then(|p| lines.get(p))) {
            (Some(clone), Some(source)) if source.size > 0.1 => (clone.size / source.size).clamp(0.1, 10.0),
            _ => 1.0,
        }
    };
    rows.iter()
        .map(|row| {
            let most = row.iter().map(|c| grown_of(c.1)).fold(f64::NAN, f64::max);
            if most.is_finite() { most } else { 1.0 }
        })
        .collect()
}

/// The size of the largest letter of each row.
fn row_sizes(rows: &StyledRows, lines: &[TextLine]) -> Vec<f64> {
    rows.iter().map(|row| row.iter().filter_map(|c| lines.get(c.1)).map(|l| l.size).fold(0.0, f64::max)).collect()
}

/// The depth of a row's descenders, in ems.
const BELOW: f64 = 0.2;
/// The height of a row's capitals, in ems.
const ABOVE: f64 = 0.9;

/// How far down the first row's baseline goes when its letters are made `new` points high where
/// they were `old` (negative: up). Its capitals' top stays where it was, as a word processor keeps
/// a paragraph's top and lets a larger font take room below it: the rows above are not run into
/// (a row made 24 pt under a 12 pt one overlapped it), and what lies below moves down by as much.
fn first_row_drop(old: f64, new: f64) -> f64 {
    if old > 0.1 && new > 0.1 && (new - old).abs() > 0.01 { ABOVE * (new - old) } else { 0.0 }
}

/// How many times the source's leading the step from row `row` to the one below is. Between rows
/// made equally larger it is as many times larger. Between rows of different sizes it is as large
/// as the larger letters need, the room below the upper row's baseline and above the lower one's,
/// and no smaller than the rows were (a word made a little larger in a row leaves the rows around
/// it where they are, while one made much larger moves the rows below it down).
fn step_growth(growths: &[f64], sizes: &[f64], leading: f64, row: usize) -> f64 {
    let here = growths.get(row).copied().unwrap_or(1.0);
    let Some(below) = growths.get(row + 1).copied() else { return here };
    if (here - below).abs() < 0.01 {
        return here;
    }
    let (upper, lower) = (sizes.get(row).copied().unwrap_or(0.0), sizes.get(row + 1).copied().unwrap_or(0.0));
    let needed = if leading > 0.1 { (BELOW * upper + ABOVE * lower) / leading } else { 0.0 };
    here.min(below).max(needed)
}

/// The rows, the draft's range of each, the draft line each is of, whether each starts at a wrap
/// (not at a line end of the draft), how many separators that wrap trimmed, and whether each ends
/// because the next word did not fit in it.
type WrappedStyledRows = (StyledRows, RowRanges, Vec<usize>, Vec<bool>, Vec<usize>, Vec<bool>);

/// For each of `chars`, whether a row may end just before it inside a run of non-space characters
/// (Chinese, Japanese and Thai), worked out once per run: Thai words need the whole run, not just
/// two neighbours.
fn styled_break_before(chars: &[StyledChar]) -> Vec<bool> {
    let mut break_before = vec![false; chars.len()];
    let mut run_start = 0;
    while run_start < chars.len() {
        let mut run_end = run_start;
        while chars.get(run_end).is_some_and(|c| !c.0.is_whitespace()) {
            run_end += 1;
        }
        let run: String = chars.get(run_start..run_end).unwrap_or_default().iter().map(|c| c.0).collect();
        for (i, cut) in crate::linebreak::breaks_before_chars(&run).into_iter().enumerate() {
            if let Some(slot) = break_before.get_mut(run_start.saturating_add(i)) {
                *slot = cut;
            }
        }
        run_start = run_end.max(run_start.saturating_add(1));
    }
    break_before
}

/// `width` gives the room for each row by its number (Dokuman: an indented first row has less).
/// Text the edit didn't reach wraps where the source's did (`source`): the rows before the edit's
/// row, and from where a row after it starts where a source row did, the rest. So they keep the
/// source's rows, a word the source split with a hyphen too (drawn with `hyphen`'s font, if one), where
/// measuring would wrap them differently.
/// Wraps `chars` into rows; rows flowing around pictures take the room `flowed` gives them, and
/// a part of a line too narrow for its word is left empty and the rows wrapped again.
fn wrap_flowing(
    chars: &[StyledChar],
    flow: &mut Option<Flow>,
    flowed: impl Fn(&Option<Flow>, usize) -> Option<(Slot, f64)>,
    unflowed_width: impl Fn(usize, bool, usize) -> f64,
    measure: impl Fn(&[StyledChar]) -> Result<f64, EditError>,
    source: &SourceWraps,
    glyphs: WrapGlyphs<impl Fn(&StyledChar) -> Option<String>, impl Fn(&StyledChar) -> bool>,
) -> Result<WrappedStyledRows, EditError> {
    let mut tries = 0;
    loop {
        let row_width =
            |row: usize, hard: bool, line: usize| flowed(flow, row).map_or_else(|| unflowed_width(row, hard, line), |(s, start)| s.right - start);
        let wrapped = wrap_styled_rows(chars, row_width, &measure, source, &glyphs)?;
        // A word wider than the room beside a picture: that room takes no text, and the rows are
        // laid out again.
        let mut over = None;
        for (row, items) in wrapped.0.iter().enumerate() {
            if let Some((s, start)) = flowed(flow, row).filter(|(s, _)| !s.free)
                && measure(items)? > s.right - start + 0.5
            {
                over = Some(row);
                break;
            }
        }
        match (over, flow.as_mut()) {
            (Some(row), Some(f)) if tries < MAX_FLOW_TRIES => {
                f.block(row);
                tries += 1;
            }
            (Some(_), Some(_)) => return Err(EditError::Invalid("a word is too wide for the room beside the picture".into())),
            _ => return Ok(wrapped),
        }
    }
}

/// What wrapping asks of a character besides its width: `hyphen`, the font that draws a hyphen
/// after it, if one can; `rides`, whether it is a mark drawn over the letter before it
/// ([`super::grouping::over_marks`]), which no wrap parts from that letter.
struct WrapGlyphs<H, R> {
    hyphen: H,
    rides: R,
    /// The room between the page's margins: a word wider than that breaks at the margin.
    limit: f64,
    /// How much narrower each word gap of a row may be drawn to keep a word in it that is only a
    /// little too wide for the row (a justified paragraph; user space). 0 when gaps keep their width.
    squeeze: f64,
}

/// Where the word that holds `chars[end - 1]` goes on to when a mark over its last letter
/// follows: past the spaces drawn between the two (InDesign sets the letter and a space in one
/// run, and the mark after them) and the mark. `end` when none does.
fn past_mark(chars: &[StyledChar], end: usize, rides: impl Fn(&StyledChar) -> bool) -> usize {
    let mark = end + chars.get(end..).unwrap_or_default().iter().take_while(|c| c.0 == ' ').count();
    if chars.get(mark).is_some_and(rides) { mark + 1 } else { end }
}

fn wrap_styled_rows(
    chars: &[StyledChar],
    width: impl Fn(usize, bool, usize) -> f64,
    measure: impl Fn(&[StyledChar]) -> Result<f64, EditError>,
    source: &SourceWraps,
    glyphs: &WrapGlyphs<impl Fn(&StyledChar) -> Option<String>, impl Fn(&StyledChar) -> bool>,
) -> Result<WrappedStyledRows, EditError> {
    let WrapGlyphs { hyphen, rides, limit, squeeze } = glyphs;
    let (limit, squeeze) = (*limit, *squeeze);
    let break_before = styled_break_before(chars);
    // The last source row start before the edit: until there, rows break only where the source's did.
    // Also one at the edit when the draft adds nothing there (it left out only the line break
    // before a row opening with a tab, which the wrap would otherwise trim off).
    let locked = if source.after <= source.before { source.starts.range(..=source.before) } else { source.starts.range(..source.before) }
        .next_back()
        .map_or(0, |(j, _)| *j);
    // Set once a row after the edit starts where a source row did.
    let mut following = false;
    let source_break = |at: usize, following: bool| (at <= locked || following) && source.starts.contains_key(&at);
    let mut rows: Vec<Vec<StyledChar>> = Vec::new();
    let mut row_ranges = Vec::new();
    // True when this row starts because the previous word did not fit, not because of a newline.
    let mut row_soft = Vec::new();
    let mut next_soft = false;
    // How many separator characters a wrap trimmed off the row that just ended, for the row
    // about to start (0 for a Chinese, Japanese or Thai word split, which trims none; meaningless unless
    // the row it belongs to is soft). Mirrors `next_soft`.
    let mut row_gap = Vec::new();
    let mut next_gap = 0usize;
    // Logical draft rows drive per-paragraph alignment independently of soft wraps.
    let mut row_lines: Vec<usize> = Vec::new();
    // Whether the row ends because the next word did not fit in it (a justified row that a wrap
    // ends this way is stretched all the way to the edge, as a word processor does).
    let mut row_full: Vec<bool> = Vec::new();
    let mut draft_line = 0usize;
    let mut row_start = 0;
    let mut row = Vec::new();
    let mut row_width = 0.0;
    let mut at = 0;
    while at < chars.len() {
        let Some(item) = chars.get(at) else { break };
        if item.0 == '\r' {
            at += 1;
            continue;
        }
        if item.0 == '\n' {
            row_soft.push(next_soft);
            next_soft = false;
            row_gap.push(next_gap);
            next_gap = 0;
            row_ranges.push(row_start..row_start + row.len());
            row_lines.push(draft_line);
            row_full.push(false);
            draft_line = draft_line.saturating_add(1);
            rows.push(std::mem::take(&mut row));
            row_width = 0.0;
            at += 1;
            row_start = at;
            following |= row_start >= source.after && source.starts.contains_key(&row_start);
            continue;
        }
        let mut end = at + 1;
        if !item.0.is_whitespace() {
            // A word ends at a space, where Chinese, Japanese or Thai text may break inside it, or
            // where the source split it.
            // Nor does it end before a mark over its last letter, whatever stands between them.
            loop {
                while chars.get(end).is_some_and(|c| !c.0.is_whitespace())
                    && !break_before.get(end).copied().unwrap_or(false)
                    && !source_break(end, following)
                {
                    end += 1;
                }
                let on = past_mark(chars, end, rides);
                if on == end {
                    break;
                }
                end = on;
            }
        }
        let word = chars.get(at..end).unwrap_or_default();
        let word_width = measure(word)?;
        let kept_wrap = source_break(at, following);
        // Text before the edit, on the row the edit starts in, is the source's own row: it fit
        // there however its widths measure now (a bullet's symbol font measured wider).
        // A word that is too wide by no more than the row's word gaps can give stays in the row
        // (as a word processor squeezes the spaces of a justified row a little).
        let gaps = if squeeze > 0.0 { row.iter().skip_while(|c| c.0 == ' ').filter(|c| c.0 == ' ').count() } else { 0 };
        let overflows = row_width + word_width > width(rows.len(), !next_soft, draft_line) + 0.5 + squeeze * gaps as f64;
        let too_wide = at >= locked && end > source.before && !following && overflows;
        // A source row may open with spaces (an indent drawn with them): its wrap is kept there.
        let kept_wrap = kept_wrap && row.iter().any(|c: &StyledChar| !c.0.is_whitespace());
        if !row.is_empty() && (kept_wrap || (too_wide && !item.0.is_whitespace())) {
            let mut trimmed = 0usize;
            while row.last().is_some_and(|c: &StyledChar| c.0.is_whitespace()) {
                row.pop();
                trimmed += 1;
            }
            row_soft.push(next_soft);
            next_soft = true;
            row_gap.push(next_gap);
            next_gap = trimmed;
            row_ranges.push(row_start..row_start + row.len());
            row_lines.push(draft_line);
            row_full.push(overflows);
            if kept_wrap
                && source.starts.get(&at) == Some(&true)
                && let Some(last) = row.last()
                && let Some(font) = hyphen(last)
            {
                row.push(('-', last.1, font));
            }
            rows.push(std::mem::take(&mut row));
            row_width = 0.0;
            row_start = at;
            following |= row_start >= source.after && source.starts.contains_key(&row_start);
        }
        // A word wider than a whole row, which no other row would hold either, breaks at the
        // margin: as many of its letters as fit stay, and the rest go on to the next row.
        if row.is_empty()
            && !item.0.is_whitespace()
            && word.len() > 1
            && at >= locked
            && end > source.before
            && !following
            && word_width > limit.max(width(rows.len(), !next_soft, draft_line)) + 0.5
        {
            // (A row that begins farther left than the paragraph has more room than that from there.)
            let room = width(rows.len(), !next_soft, draft_line);
            let (mut fit, mut over) = (1, word.len());
            while fit + 1 < over {
                let middle = fit + (over - fit) / 2;
                if measure(word.get(..middle).unwrap_or(word))? <= room + 0.5 {
                    fit = middle;
                } else {
                    over = middle;
                }
            }
            row.extend_from_slice(word.get(..fit).unwrap_or(word));
            row_soft.push(next_soft);
            next_soft = true;
            row_gap.push(next_gap);
            next_gap = 0;
            row_ranges.push(row_start..row_start + row.len());
            row_lines.push(draft_line);
            row_full.push(true);
            rows.push(std::mem::take(&mut row));
            row_width = 0.0;
            at += fit;
            row_start = at;
            following |= row_start >= source.after && source.starts.contains_key(&row_start);
            continue;
        }
        row.extend_from_slice(word);
        row_width += word_width;
        at = end;
    }
    if !row.is_empty() {
        row_soft.push(next_soft);
        row_gap.push(next_gap);
        row_ranges.push(row_start..row_start + row.len());
        row_lines.push(draft_line);
        row_full.push(false);
        rows.push(row);
    }
    Ok((rows, row_ranges, row_lines, row_soft, row_gap, row_full))
}

fn apply_range_styles<'a>(
    first: &TextLine,
    lines: &[TextLine],
    sources: Vec<(std::ops::Range<usize>, usize)>,
    ranges: &[&'a RangeStyle],
    style: &BlockStyle,
) -> StyledLines<'a> {
    let mut styled_lines = lines.to_vec();
    let mut styled_spans = Vec::new();
    let mut underlines = HashMap::new();
    let mut strikethroughs = HashMap::new();
    let mut overrides = HashMap::new();
    let mut parents = HashMap::new();
    for (span, source) in sources {
        let mut edges = vec![span.start, span.end];
        for range in ranges {
            for edge in [range.range.start, range.range.end] {
                if span.contains(&edge) {
                    edges.push(edge);
                }
            }
        }
        edges.sort_unstable();
        edges.dedup();
        for bounds in edges.windows(2) {
            let (Some(start), Some(end)) = (bounds.first().copied(), bounds.get(1).copied()) else { continue };
            let selected = ranges.iter().find(|range| range.range.contains(&start)).copied();
            let mut index = source;
            if selected.is_some() || style.family.is_some() || style.bold.is_some() || style.italic.is_some() {
                let default_range = RangeStyle { range: start..end, ..RangeStyle::default() };
                let range = selected.unwrap_or(&default_range);
                let mut line = lines.get(source).unwrap_or(first).clone();
                if let Some((family, bold, italic)) = range.family.or(style.family).or_else(|| {
                    (style.bold.is_some() || style.italic.is_some()).then(|| {
                        (
                            source_family(&line.base_font),
                            range.bold.or(style.bold).unwrap_or(line.bold),
                            range.italic.or(style.italic).unwrap_or(line.italic),
                        )
                    })
                }) {
                    let base = family.base_font(bold, italic);
                    line.font = format!("PCRange{}", base.replace('-', ""));
                    line.base_font = base.to_owned();
                    line.bold = bold;
                    line.italic = italic;
                } else if range.bold.is_some() || range.italic.is_some() {
                    restyle_face(&mut line, lines, range.bold, range.italic);
                }
                if let Some(resource) = &range.resource {
                    line.font = resource.clone();
                }
                if let Some(size) = range.size {
                    line.size = size;
                }
                if let Some(color) = range.color {
                    line.color = color;
                    line.origin.state.fill = vec![Op::new("rg", color.map(Object::Real).to_vec())];
                }
                if let Some(spacing) = range.char_spacing {
                    line.origin.state.char_spacing = spacing / line.origin.k.max(1e-6);
                }
                if let Some(scale) = range.scale {
                    line.origin.state.scale = (scale / 100.0).clamp(0.1, 10.0);
                }
                index = styled_lines.len();
                parents.insert(index, source);
                styled_lines.push(line);
                if let Some(range) = selected {
                    overrides.insert(index, range);
                }
                if let Some(underline) = range.underline {
                    underlines.insert(index, underline);
                }
                if let Some(strikethrough) = range.strikethrough {
                    strikethroughs.insert(index, strikethrough);
                }
            }
            styled_spans.push((start..end, index));
        }
    }
    StyledLines { lines: styled_lines, spans: styled_spans, underlines, strikethroughs, overrides, parents }
}

/// Makes `line` bold or not and italic or not in its own typeface (Dokuman): the page's face of
/// the same family in that style, when one of the page's lines uses it; otherwise that face
/// installed on this computer, or the closest installed font of the same kind in that style
/// ([`FontResolver::installed_font`], noted as a stand-in), and failing that the standard font of
/// that kind ([`FontResolver::substitute_font`]).
fn restyle_face(line: &mut TextLine, page_lines: &[TextLine], bold: Option<bool>, italic: Option<bool>) {
    let bold = bold.unwrap_or(line.bold);
    let italic = italic.unwrap_or(line.italic);
    if (bold, italic) == (line.bold, line.italic) {
        return;
    }
    let family = family_key(&line.base_font);
    if let Some(face) = page_lines.iter().find(|l| l.bold == bold && l.italic == italic && family_key(&l.base_font) == family) {
        line.font = face.font.clone();
        line.base_font = face.base_font.clone();
    } else {
        // No such face in the file: the letters go to an installed one (see [`installed_face`]).
        let style = match (bold, italic) {
            (true, true) => "BoldItalic",
            (true, false) => "Bold",
            (false, true) => "Italic",
            (false, false) => "Regular",
        };
        let family = strip_subset_tag(&line.base_font).split([',', '-']).next().unwrap_or_default().to_owned();
        line.font = format!("{FACE_PREFIX}{style}_{}", line.font);
        line.base_font = format!("{family}-{style}");
    }
    line.bold = bold;
    line.italic = italic;
}

/// The resource name prefix of a line restyled into a face the file lacks: `PCFaceBold_F1` is
/// resource `F1`'s typeface in bold, drawn with an installed font.
const FACE_PREFIX: &str = "PCFace";

/// The resource a restyled line's face was made from (`F1` of `PCFaceBold_F1`), if it is one.
fn installed_face(font: &str) -> Option<&str> {
    font.strip_prefix(FACE_PREFIX).and_then(|rest| rest.split_once('_')).map(|(_, resource)| resource)
}

/// A face's name without its subset tag and style words: "ZPCESP+TimesNewRomanPS-BoldMT" and
/// "TimesNewRomanPSMT" are the same family (URW's "NimbusRomNo9L-Medi" and "-Regu" too).
fn family_key(base_font: &str) -> String {
    let mut key = pdfcraft_fonts::embedding::face_key(base_font);
    for word in ["bold", "italic", "oblique", "regular", "roman", "ital", "medi", "regu"] {
        key = key.replace(word, "");
    }
    key
}

/// Select one existing subset of the exact source face for a Thai span. Never replace its
/// family/weight to make an edit succeed; missing glyphs need an explicit font choice. The
/// subsets' programs are read within `budget`, shared by the edit's spans.
fn legacy_thai_font(
    doc: &Document,
    fonts: &Dict,
    source: &TextLine,
    span: &str,
    cache: &mut HashMap<String, LegacyFace>,
    budget: &mut pdfcraft_cos::DecodeBudget,
) -> Result<Option<ThaiSpan>, EditError> {
    if !source.base_font.rsplit('+').next().unwrap_or(&source.base_font).starts_with("THSarabunPSK")
        || !span.chars().any(|c| matches!(u32::from(c), 0x0e00..=0x0e7f))
    {
        return Ok(None);
    }
    let family = pdfcraft_fonts::embedding::face_key(&source.base_font);
    let mut candidates = vec![source.font.clone()];
    // Every name on the page is read here for its face name alone, aliases of one font and other
    // faces' fonts too, with no total, as before: charged to the edit's allowance, each alias would
    // pay again and other faces would spend what the face's subsets need.
    candidates.extend(fonts.iter().filter_map(|(name, font)| {
        let font = doc.dict(font)?;
        (pdfcraft_fonts::embedding::face_key(&Metrics::from_dict(doc, &font).base_font) == family).then(|| String::from_utf8_lossy(name).into_owned())
    }));
    for name in candidates.into_iter().take(128) {
        if cache.contains_key(&name) {
            continue;
        }
        let Some(resource) = fonts.get(name.as_bytes()) else { continue };
        let Some(font) = doc.dict(resource) else { continue };
        let object = resource.as_ref();
        let face = match object.and_then(|o| cache.values().find(|face| face.object == Some(o))) {
            Some(alias) => LegacyFace { glyphs: alias.glyphs.clone(), metrics: alias.metrics.clone(), object, ..*alias },
            None => {
                // Read within the edit's allowance; past it the subset goes unread, and the edit is
                // refused below.
                let metrics = Metrics::from_dict_within(doc, &font, budget);
                let (space, glyphs) = if metrics.past_allowance {
                    (0.0, None)
                } else {
                    let space = source_space(doc, fonts, &metrics);
                    (space, pdfcraft_fonts::pdf::LegacyThaiFont::from_pdf(doc, &font, space, budget).ok().flatten().map(std::rc::Rc::new))
                };
                let style = FontStyle::of(doc, &font, &metrics);
                LegacyFace { glyphs, metrics, style, object, space }
            }
        };
        cache.insert(name, face);
    }
    // A subset left unread would count as unusable, silently changing which subset draws the text.
    // A read refused for want of the allowance is what refuses the edit: reads that spent it to the
    // byte refused nothing.
    if budget.refused() > 0 {
        return Err(EditError::Invalid(format!(
            "the page's {} subsets need more than {} MiB of font data for one edit; choose a replacement font for this text",
            source.base_font.rsplit('+').next().unwrap_or(&source.base_font),
            MAX_THAI_PROGRAMS >> 20
        )));
    }
    // A face none of whose subsets can be shaped in place (no Thai, or neither positioned nor in
    // the legacy glyph order) is shaped like any other source font (`shape_source`).
    if !has_thai_source_face(cache, &family) {
        return Ok(None);
    }
    let rows = || span.split(row_break).filter(|row| !row.is_empty());
    for row in rows() {
        if let Err(error) = shape_existing_thai(cache, &source.font, row) {
            // Not in the face's existing codes. A complete program of the face that shapes every
            // row with its own layout (one Load font added as CFF, or whose contextual glyphs it
            // gave no code yet) takes the whole span, so no cluster is split between fonts.
            let Some(source_font) = fonts.get(source.font.as_bytes()).and_then(|f| doc.dict(f)) else { return Err(error) };
            let complete = program_candidates(doc, fonts, &source.font, source_font, &source.base_font)
                .into_iter()
                .find(|(_, font)| rows().all(|row| shape_with_program(doc, font, row).is_some()));
            return match complete {
                Some((name, _)) => Ok(Some(ThaiSpan::Program(name))),
                None => Err(error),
            };
        }
    }
    Ok(Some(ThaiSpan::InPlace(source.font.clone())))
}

/// Whether a subset of the face `family` (a [`face_key`](pdfcraft_fonts::embedding::face_key))
/// in `cache` can be shaped in place: a THSarabunPSK program with its own Thai mark positioning,
/// or a verified legacy positional one.
fn has_thai_source_face(cache: &HashMap<String, LegacyFace>, family: &str) -> bool {
    cache.values().any(|face| face.glyphs.is_some() && pdfcraft_fonts::embedding::face_key(&face.metrics.base_font) == family)
}

/// A visual row may use several subsets of the same exact face (often a separate subset for
/// punctuation). Shape Thai clusters intact, and retain each glyph's original PDF font/code.
fn shape_existing_thai(cache: &HashMap<String, LegacyFace>, primary: &str, text: &str) -> Result<ShapedText, EditError> {
    if text.len() > 262_144 {
        return Err(EditError::Invalid("the Thai source row exceeds its shaping budget".into()));
    }
    let first = cache.get(primary).ok_or_else(|| EditError::Invalid("the Thai source face is missing".into()))?;
    let family = pdfcraft_fonts::embedding::face_key(&first.metrics.base_font);
    let mut candidates = vec![(primary, first)];
    candidates.extend(
        cache
            .iter()
            .filter(|(name, face)| {
                name.as_str() != primary && face.style == first.style && pdfcraft_fonts::embedding::face_key(&face.metrics.base_font) == family
            })
            .map(|(name, face)| (name.as_str(), face)),
    );
    // Stable source-first choice, then resource name; never depend on hash iteration order.
    if let Some(tail) = candidates.get_mut(1..) {
        tail.sort_by_key(|(name, _)| *name);
    }
    let thai = |c: char| matches!(u32::from(c), 0x0e01..=0x0e5b | 0xf700..=0xf71a);
    let mut run = pdfcraft_fonts::source_shaping::ShapedRun { glyphs: Vec::new(), advance: 0.0 };
    let mut resources = Vec::new();
    let mut chars = text.char_indices().peekable();
    while let Some((at, ch)) = chars.next() {
        if thai(ch) {
            let mut end = at + ch.len_utf8();
            while let Some(&(next, c)) = chars.peek() {
                if !thai(c) {
                    break;
                }
                chars.next();
                end = next + c.len_utf8();
            }
            let segment = text.get(at..end).ok_or_else(|| EditError::Invalid("invalid Thai character boundary".into()))?;
            let unshaped = |why: String| {
                EditError::Invalid(format!(
                    "{} cannot keep this edit in the original face: {}; load the complete original font or explicitly choose a replacement",
                    first.metrics.base_font,
                    if why.is_empty() { "its source glyph program is incomplete" } else { &why }
                ))
            };
            // The whole run in one subset keeps any kerning between its clusters. A subsetter may
            // instead have split the run's glyphs across subsets of the face: then each cluster
            // (a base and the marks on it, which shape together) comes from a subset that has it.
            let pieces = match shape_in_one_subset(&candidates, segment) {
                Ok(whole) => vec![whole],
                Err(_) => thai_clusters(segment)
                    .into_iter()
                    .map(|cluster| shape_in_one_subset(&candidates, cluster).map_err(unshaped))
                    .collect::<Result<Vec<_>, _>>()?,
            };
            for (name, shaped) in pieces {
                for (mut glyph, code) in shaped.shaped.glyphs.into_iter().zip(shaped.codes) {
                    glyph.position[0] += run.advance;
                    resources.push((name.to_owned(), code));
                    run.glyphs.push(glyph);
                }
                run.advance += shaped.shaped.advance;
            }
        } else {
            let logical = ch.to_string();
            let found = candidates.iter().find_map(|(name, face)| {
                let code = face.metrics.encode(&logical)?;
                let first = face.metrics.codes(&code).first()?.0;
                // `encode` accepts a CID the subset emptied (#1443): drawing it would show nothing.
                // Try the next subset; a space then falls back to its measured gap below.
                if face.metrics.has_outline(first) == Some(false) {
                    return None;
                }
                Some((*name, code, face.metrics.width(first)))
            });
            let (name, code, width) = if let Some(found) = found {
                found
            } else if ch == ' ' {
                // The source subset may omit spaces. Use a gap measured from a matching
                // document subset, then the face's existing text-space fallback.
                let width = candidates
                    .iter()
                    .find_map(|(_, f)| {
                        let code = f.metrics.encode(" ")?;
                        Some(f.metrics.width(f.metrics.codes(&code).first()?.0))
                    })
                    .unwrap_or(first.space);
                (primary, Vec::new(), width)
            } else {
                return Err(EditError::Invalid(format!(
                    "{} has no source glyph for {ch} (U+{:04X}); load the complete original face or explicitly select a replacement",
                    first.metrics.base_font,
                    u32::from(ch)
                )));
            };
            run.glyphs.push(pdfcraft_fonts::source_shaping::ShapedGlyph { id: Default::default(), position: [run.advance, 0.0], text: logical });
            resources.push((name.to_owned(), code));
            run.advance += width;
        }
        if run.glyphs.len() > 65_534 || !run.advance.is_finite() {
            return Err(EditError::Invalid("the Thai source row exceeds its shaping budget".into()));
        }
    }
    Ok(ShapedText { run, font: ShapedFont::Existing(resources) })
}

/// Shape `text` in the first candidate subset that has every glyph it needs, and name it. The
/// error is the first subset's reason (empty when no candidate has a usable glyph program).
fn shape_in_one_subset<'a>(candidates: &[(&'a str, &LegacyFace)], text: &str) -> Result<(&'a str, pdfcraft_fonts::pdf::ExistingThaiRun), String> {
    let mut why = String::new();
    for (name, face) in candidates {
        let Some(font) = &face.glyphs else { continue };
        match font.shape(text) {
            Ok(shaped) => return Ok((name, shaped)),
            Err(e) if why.is_empty() => why = e,
            Err(_) => {}
        }
    }
    Err(why)
}

/// `text` (a run of Thai characters) cut before each character that doesn't attach to the one
/// before it: a cluster is a base or leading vowel with the vowels and tone marks above and below
/// it, and Sara Am, whose Nikhahit sits on the base. Legacy presentation forms (U+F700–U+F71A)
/// are kept with what precedes them.
fn thai_clusters(text: &str) -> Vec<&str> {
    let attaches = |c: char| matches!(u32::from(c), 0x0e31 | 0x0e33..=0x0e3a | 0x0e47..=0x0e4e | 0xf700..=0xf71a);
    let mut starts: Vec<usize> = text.char_indices().filter(|(at, c)| *at == 0 || !attaches(*c)).map(|(at, _)| at).collect();
    starts.push(text.len());
    // Each boundary is a `char_indices` position or the end, strictly increasing: every `get`
    // succeeds and no cluster is empty.
    starts.windows(2).filter_map(|w| text.get(*w.first()?..*w.get(1)?)).collect()
}

/// Whether the approved Thai face can replace this source, whose embedded subset cannot
/// shape the replacement. A usable complete source program always takes precedence.
fn matching_thai_outline(doc: &Document, fonts: &Dict, source: &TextLine, span: &str) -> bool {
    let Some(face) = pdfcraft_fonts::document_thai_font() else { return false };
    // The bundled face is Regular and upright. A source its descriptor or name marks bold or
    // italic keeps that style, so completing it with these outlines would be a silent change:
    // it needs an explicit choice instead. (Variable-font instances often keep the family name.)
    let style = fonts
        .get(source.font.as_bytes())
        .and_then(|f| doc.dict(f))
        .map_or(FontStyle { bold: source.bold, italic: source.italic }, |f| FontStyle::of(doc, &f, &Metrics::from_dict(doc, &f)));
    if style.bold || style.italic {
        return false;
    }
    if !span.chars().any(|c| matches!(u32::from(c), 0x0e00..=0x0e7f))
        || !pdfcraft_fonts::embedding::matching_faces(&source.base_font).iter().any(|f| std::ptr::eq(*f, face))
        || !covers_rows(face.bytes, span)
    {
        return false;
    }
    // A registered complete matching program also completes the source subset.
    // Do not replace it with bundled outlines merely because the original resource is a subset.
    // Only one in the source's style does (`program_candidates`), so only that one counts here.
    let family = pdfcraft_fonts::embedding::face_key(&source.base_font);
    !fonts.iter().filter_map(|(_, font)| doc.dict(font)).any(|font| {
        let metrics = Metrics::from_dict(doc, &font);
        pdfcraft_fonts::embedding::face_key(&metrics.base_font) == family
            && FontStyle::of(doc, &font, &metrics) == style
            && pdfcraft_fonts::pdf::embedded_sfnt(doc, &font).is_some_and(|bytes| {
                pdfcraft_fonts::embedding::validate(&bytes).is_ok()
                    && pdfcraft_fonts::source_shaping::has_thai_layout(&bytes)
                    && covers_rows(&bytes, span)
                    && span.split(row_break).all(|row| pdfcraft_fonts::source_shaping::shape(&bytes, row).is_ok())
            })
    })
}

/// Whether a complete program draws every row of `span`. [`row_break`] characters move to the next
/// row and are never drawn, so they need no glyph (#6272); `embedding::covers` exempts only CR and LF.
fn covers_rows(bytes: &[u8], span: &str) -> bool {
    span.split(row_break).all(|row| pdfcraft_fonts::embedding::covers(bytes, row))
}

/// Use the same Thai script selection and mark/cluster positioning as Add Text, including
/// rows beginning with Latin or digits (guessing from their first character would select Latin).
fn shape_thai_row(text: &str) -> Result<pdfcraft_fonts::source_shaping::ShapedRun, EditError> {
    if text.len() > 262_144 || text.contains(row_break) {
        return Err(EditError::Invalid("shape one bounded text row at a time".into()));
    }
    let clusters =
        pdfcraft_fonts::shape_thai(text).map_err(|e| EditError::Invalid(format!("the matching Thai font cannot shape this text ({e:?})")))?;
    let mut glyphs = Vec::new();
    let mut advance = 0.0;
    for cluster in clusters {
        for (i, (id, [x, y])) in cluster.glyphs.into_iter().enumerate() {
            if glyphs.len() >= 65_534 {
                return Err(EditError::Invalid("shaped row exceeds its geometry budget".into()));
            }
            glyphs.push(pdfcraft_fonts::source_shaping::ShapedGlyph {
                id: id.into(),
                position: [advance + x, y],
                text: if i == 0 { cluster.text.clone() } else { String::new() },
            });
        }
        advance += cluster.advance;
    }
    if !advance.is_finite() {
        return Err(EditError::Invalid("shaped row exceeds its geometry budget".into()));
    }
    Ok(pdfcraft_fonts::source_shaping::ShapedRun { glyphs, advance })
}

/// The resources whose complete program may shape text in the face of `base_font`: `source`
/// (the resource `name`) first, then the page's other fonts of that face (at most 128).
fn program_candidates(doc: &Document, fonts: &Dict, name: &str, source: Dict, base_font: &str) -> Vec<(String, Dict)> {
    let key = pdfcraft_fonts::embedding::face_key(base_font);
    let style = FontStyle::of(doc, &source, &Metrics::from_dict(doc, &source));
    let mut candidates = vec![(name.to_owned(), source)];
    candidates.extend(
        fonts
            .iter()
            .filter_map(|(n, f)| Some((String::from_utf8_lossy(n).into_owned(), doc.dict(f)?)))
            .filter(|(_, f)| {
                let m = Metrics::from_dict(doc, f);
                pdfcraft_fonts::embedding::face_key(&m.base_font) == key && FontStyle::of(doc, f, &m) == style
            })
            .take(128),
    );
    candidates
}

/// A font's weight and slant, for matching subsets and complete programs of one face: a Regular
/// program never completes text that a descriptor marks bold, say.
#[derive(Clone, Copy, Debug, PartialEq)]
struct FontStyle {
    bold: bool,
    italic: bool,
}

impl FontStyle {
    /// Bold from the name or the descriptor's weight ([`Metrics`]); italic from the name or a
    /// non-zero `/ItalicAngle`. The descriptor's Italic flag alone isn't trusted: exporters set
    /// it on upright faces (a THSarabunPSK subset with `/Flags 96` and `/ItalicAngle 0`).
    fn of(doc: &Document, font: &Dict, metrics: &Metrics) -> Self {
        let descendant =
            font.get(b"DescendantFonts").and_then(|d| doc.resolve(d).as_array().and_then(|a| a.first()).cloned()).and_then(|d| doc.dict(&d));
        let descriptor = descendant.as_ref().unwrap_or(font).get(b"FontDescriptor").and_then(|d| doc.dict(d));
        let angle = descriptor.as_ref().and_then(|d| d.get(b"ItalicAngle")).and_then(|a| doc.resolve(a).as_f64()).unwrap_or(0.0);
        let name = metrics.base_font.to_ascii_lowercase();
        Self { bold: metrics.bold, italic: name.contains("italic") || name.contains("oblique") || (angle.is_finite() && angle.abs() > 0.1) }
    }
}

/// `text` shaped by `font`'s embedded program with its own layout, when the program covers it and
/// may be embedded again (`embed_mapping` refuses one that may not, so a later program is tried).
fn shape_with_program(doc: &Document, font: &Dict, text: &str) -> Option<(Vec<u8>, pdfcraft_fonts::source_shaping::ShapedRun)> {
    let bytes = pdfcraft_fonts::pdf::embedded_sfnt(doc, font)?;
    if pdfcraft_fonts::embedding::validate(&bytes).is_err() || !pdfcraft_fonts::embedding::covers(&bytes, text) {
        return None;
    }
    let shaped = pdfcraft_fonts::source_shaping::shape(&bytes, text).ok()?;
    Some((bytes, shaped))
}

/// Shape in the source or an explicitly registered matching full face. Never use interface fonts.
fn shape_source(doc: &Document, fonts: &Dict, thai: &ThaiShaping, name: &str, text: &str) -> Result<Option<ShapedText>, EditError> {
    if thai.outlined.contains(name) {
        let shaped = shape_thai_row(text)?;
        return Ok(Some(ShapedText { run: shaped, font: ShapedFont::ThaiOutlines }));
    }
    if let Some(resource) = thai.program.get(name) {
        let font = fonts
            .get(resource.as_bytes())
            .and_then(|f| doc.dict(f))
            .ok_or_else(|| EditError::Invalid("the complete font resource is missing".into()))?;
        let family = Metrics::from_dict(doc, &font).base_font;
        let (bytes, shaped) = shape_with_program(doc, &font, text)
            .ok_or_else(|| EditError::Invalid(format!("{family} cannot shape this text with its own layout; choose a font that covers it")))?;
        return Ok(Some(ShapedText { run: shaped, font: ShapedFont::Program { bytes, family } }));
    }
    if !pdfcraft_fonts::source_shaping::required(text) {
        return Ok(None);
    }
    let source =
        fonts.get(name.as_bytes()).and_then(|f| doc.dict(f)).ok_or_else(|| EditError::Invalid("the shaped text has no font resource".into()))?;
    let family = Metrics::from_dict(doc, &source).base_font;
    // In the face's existing codes first; what they can't show, a complete program of the face
    // may (`legacy_thai_font` already gave the span to one that can).
    let in_place = (family.rsplit('+').next().unwrap_or(&family).starts_with("THSarabunPSK")
        && text.chars().any(|c| matches!(u32::from(c), 0x0e00..=0x0e7f))
        && has_thai_source_face(&thai.legacy, &pdfcraft_fonts::embedding::face_key(&family)))
    .then(|| shape_existing_thai(&thai.legacy, name, text));
    let in_place = match in_place {
        Some(Ok(shaped)) => return Ok(Some(shaped)),
        Some(Err(error)) => Some(error),
        None => None,
    };
    for (_, font) in program_candidates(doc, fonts, name, source, &family) {
        if let Some((bytes, shaped)) = shape_with_program(doc, &font, text) {
            return Ok(Some(ShapedText { run: shaped, font: ShapedFont::Program { bytes, family } }));
        }
    }
    if let Some(error) = in_place {
        return Err(error);
    }
    let fallback = pdfcraft_fonts::document_thai_font()
        .filter(|_| text.chars().any(|c| matches!(u32::from(c), 0x0e00..=0x0e7f)))
        .map(|face| format!("; or select {} in the document-font menu to replace it", face.family))
        .unwrap_or_default();
    Err(EditError::Invalid(format!(
        "complex text in {} needs its complete source TrueType/OpenType font; use Load font to keep it{fallback}",
        family.rsplit('+').next().unwrap_or(&family)
    )))
}

/// For each output row (a range of the draft's characters), whether it is exactly the source row
/// at the same position: the same characters, none of them inserted or changed by the edit.
/// For each character of `draft`, the character of the paragraph's editor text it is, if the edit
/// left it alone (see [`untouched_rows`]), and where the edit starts and ends in the draft (the
/// characters before the first and from the second are the source's).
fn draft_origins(block: &TextBlock, draft: &str) -> (Vec<Option<usize>>, usize, usize) {
    let old: Vec<char> = block.editor_text.chars().collect();
    let new: Vec<char> = draft.chars().collect();
    // The source character a draft character is, if the edit left it alone: the same characters
    // from the start and from the end. The draft may be the paragraph's reflow text, where a
    // wrap is one space instead of the editor text's newline (after the space the row ended in,
    // if it showed one), and a hyphen a wrap split a word at is gone (Dokuman sends that text).
    let (old_len, new_len) = (old.len(), new.len());
    let mut map: Vec<Option<usize>> = vec![None; new_len];
    let (mut i, mut j) = (0, 0);
    while let (Some(&a), Some(&b)) = (old.get(i), new.get(j)) {
        if a == b || (a == '\n' && b == ' ') {
            map[j] = Some(i);
            (i, j) = (i + 1, j + 1);
        } else if let Some(n) = spelled_out(a).filter(|l| new.get(j..).is_some_and(|rest| rest.starts_with(l))).map(<[char]>::len) {
            map[j] = Some(i);
            (i, j) = (i + 1, j + n);
        } else if a == '\n' && i > 0 && old.get(i - 1) == Some(&' ') {
            i += 1;
        } else if crate::text::indent_space(&old, i) {
            // The spaces a row opens with (an indent), which the reflow text leaves out.
            i += 1;
        } else if a == ' ' && i > 0 && old.get(i - 1) == Some(&' ') && ends_row(&old, i) {
            // More spaces than one at the end of a row, which the reflow text has as one.
            i += 1;
        } else if a == '-' && old.get(i + 1) == Some(&'\n') {
            i += 2;
        } else {
            break;
        }
    }
    let (front_old, front_new) = (i, j);
    let (mut i, mut j) = (old_len, new_len);
    while i > front_old && j > front_new {
        let (Some(&a), Some(&b)) = (old.get(i - 1), new.get(j - 1)) else { break };
        if crate::text::indent_space(&old, i - 1) && !keeps_indent(&old, i - 1, &new, j) {
            // One of the spaces a row opens with, which the draft hasn't got (see `indent_space`).
            i -= 1;
        } else if a == b {
            map[j - 1] = Some(i - 1);
            (i, j) = (i - 1, j - 1);
        } else if let Some(n) = spelled_out(a).filter(|l| new.get(front_new..j).is_some_and(|rest| rest.ends_with(l))).map(<[char]>::len) {
            map[j - n] = Some(i - 1);
            (i, j) = (i - 1, j - n);
        } else if (a == '\n' && i >= 2 && old.get(i - 2) == Some(&' ')) || (a == ' ' && old.get(i) == Some(&' ') && ends_row(&old, i - 1)) {
            // A wrap's newline after a space, or one of the spaces a row ends in past the first.
            i -= 1;
        } else if a == '\n' && i >= 2 && old.get(i - 2) == Some(&'-') && i - 2 >= front_old {
            i -= 2;
        } else if a == '\n' && b == ' ' {
            map[j - 1] = Some(i - 1);
            (i, j) = (i - 1, j - 1);
        } else {
            break;
        }
    }
    (map, front_new, j)
}

/// The letters a joined sign such as "\u{FB01}" stands for, as a draft may spell it (Dokuman does);
/// `None` for any other character.
fn spelled_out(ligature: char) -> Option<&'static [char]> {
    Some(match ligature {
        '\u{FB00}' => &['f', 'f'],
        '\u{FB01}' => &['f', 'i'],
        '\u{FB02}' => &['f', 'l'],
        '\u{FB03}' => &['f', 'f', 'i'],
        '\u{FB04}' => &['f', 'f', 'l'],
        '\u{FB05}' | '\u{FB06}' => &['s', 't'],
        _ => return None,
    })
}

/// Whether the draft, before `j`, has the newline and spaces the source row opening at `old[at]`'s
/// indent has (the newline maybe as a space): a draft that kept the indent.
fn keeps_indent(old: &[char], at: usize, new: &[char], j: usize) -> bool {
    let Some(newline) = old.get(..=at).and_then(|o| o.iter().rposition(|c| *c == '\n')) else { return false };
    let n = at + 1 - newline;
    j >= n
        && new
            .get(j - n..j)
            .is_some_and(|seg| seg.iter().zip(old.get(newline..=at).unwrap_or_default()).all(|(b, a)| a == b || (*a == '\n' && *b == ' ')))
}

/// Whether `text` from `at` on is spaces up to a row's end.
fn ends_row(text: &[char], at: usize) -> bool {
    text.get(at..).unwrap_or_default().iter().take_while(|c| **c != '\n').all(|c| *c == ' ')
}

/// For each of the paragraph's rows, how many of the spaces it opens with are text: the
/// paragraph's reflow text has them (typed after a line break), unlike an indent drawn with spaces,
/// which it leaves out.
fn typed_openings(block: &TextBlock) -> Vec<usize> {
    let Some(rows) = source_rows(block) else { return Vec::new() };
    let old: Vec<char> = block.editor_text.chars().collect();
    let (map, _, _) = draft_origins(block, &block.reflow_text);
    let told: std::collections::HashSet<usize> = map.into_iter().flatten().collect();
    // The paragraph's first row opens it: its spaces are an indent, or a gap with something in it.
    rows.iter()
        .enumerate()
        .map(|(r, row)| if r == 0 { 0 } else { row.clone().take_while(|i| old.get(*i) == Some(&' ') && told.contains(i)).count() })
        .collect()
}

/// How source row `row` opens: how many spaces it opens with, and whether they are text (`typed`,
/// see [`typed_openings`]) drawn as spaces.
fn source_opening(block: &TextBlock, lines: &[TextLine], row: &[usize], typed: &[usize]) -> (usize, bool) {
    let text: String = row.iter().filter_map(|i| lines.get(*i)).map(|l| l.text.as_str()).collect();
    let spaces = text.chars().take_while(|c| *c == ' ').count();
    let index = block.rows.iter().position(|r| std::ptr::eq(r.as_slice(), row));
    let is_text = index.and_then(|i| typed.get(i)).is_some_and(|n| *n > 0);
    let first = row.iter().filter_map(|i| lines.get(*i)).min_by(|a, b| a.rect[0].total_cmp(&b.rect[0]));
    // Not spaces drawn as a wide gap (more than an em each): something may stand in it.
    let narrow = |l: &&TextLine| match (l.char_x.first(), l.char_x.get(spaces)) {
        (Some(from), Some(to)) => to - from <= spaces as f64 * l.size.abs(),
        _ => false,
    };
    (spaces, first.filter(|l| is_text && l.text.starts_with(' ') && l.upright()).filter(narrow).is_some())
}

/// Where a rewritten row starts that takes source row `source`'s place and opens with
/// `opening.0` spaces, `opening.1` wide: where the source row's letters start, less the spaces it
/// opened with (each `space` wide) when they are text, else less as many of the new row's opening
/// spaces as the source row had.
fn row_start(block: &TextBlock, lines: &[TextLine], source: &[usize], typed: &[usize], opening: (usize, f64), space: f64) -> Option<f64> {
    let (lead, width) = opening;
    let letters = row_visible_left(source, lines)?;
    Some(match source_opening(block, lines, source, typed) {
        (spaces, true) => letters - spaces as f64 * space,
        (spaces, false) => letters - width * (spaces.min(lead) as f64 / lead.max(1) as f64),
    })
}

/// How much wider stretching each space by `stretch` makes the `lead` spaces a row opens with;
/// nothing for a row kept at its source's places (`kept`) or one whose first run is shaped.
fn opening_stretch(lead: usize, stretch: f64, kept: bool, shaped: bool) -> f64 {
    if kept || shaped { 0.0 } else { lead as f64 * stretch }
}

/// How much narrower each word gap of a row may be drawn to keep a word in it (user space, for
/// letters `em` high): up to `shrink` ems, and [`WORD_KEEPING_SHRINK`], in a paragraph that is
/// justified or asked to be; nothing where a run is shaped, whose spaces keep their places, nor
/// where the text flows around a picture, whose rows have just the room the picture leaves them.
/// `(kept, flows, alone)`: the paragraph is justified already, it flows beside a picture, nothing
/// stands in its way.
fn word_keeping_squeeze((kept, flows, alone): (bool, bool, bool), style: &BlockStyle, draft: &str, em: f64, shrink: f64) -> f64 {
    let justifies = kept || style.align == Some(crate::added::Align::Justify);
    let flowing = flows || !alone || style.unflow.is_some();
    if justifies && !flowing && !pdfcraft_fonts::source_shaping::required(draft) { em * shrink.min(WORD_KEEPING_SHRINK) } else { 0.0 }
}

/// Whether a row that ends at `end` kept a word by squeezing its gaps (`squeeze`, see
/// [`word_keeping_squeeze`]) and so reaches past `edge`.
fn squeezed_past(squeeze: f64, edge: f64, end: f64) -> bool {
    squeeze > 0.0 && end > edge + 0.5
}

/// The source's rows as ranges of the paragraph's editor text, if they are the block's rows.
fn source_rows(block: &TextBlock) -> Option<Vec<std::ops::Range<usize>>> {
    // Not the empty rows it ends with (typed ones, read back): the block has no row of letters there.
    let old: Vec<char> = block.editor_text.trim_end_matches('\n').chars().collect();
    let mut source_rows = Vec::new();
    let mut start = 0;
    for (i, ch) in old.iter().enumerate() {
        if *ch == '\n' {
            source_rows.push(start..i);
            start = i + 1;
        }
    }
    source_rows.push(start..old.len());
    // A line break inside a source run would pair editor rows with the wrong visual rows.
    (source_rows.len() == block.rows.len()).then_some(source_rows)
}

/// A letter or digit of a script whose words are set apart by spaces (not Thai, Chinese, Japanese
/// or Korean, whose rows may break between any two letters).
fn spaced_letter(c: char) -> bool {
    c.is_alphanumeric() && (c as u32) < 0x0E00
}

/// Where the draft must wrap to keep the source's rows: each draft position whose character starts
/// a source row (and whether the source row before it ends in a hyphen the draft hasn't got, a word
/// the source split), and the part of the draft before the edit and after it.
struct SourceWraps {
    starts: std::collections::BTreeMap<usize, bool>,
    /// The draft's characters before this are the source's.
    before: usize,
    /// The draft's characters from this on are the source's.
    after: usize,
    /// The first draft position where a source row started that the draft glued onto the row
    /// before it (a line end taken away): rows wrapped anew after it are set at the paragraph's
    /// step, not where the source's rows of their numbers were.
    glued: Option<usize>,
}

impl SourceWraps {
    fn of(block: &TextBlock, draft: &str) -> Self {
        let mut starts = std::collections::BTreeMap::new();
        let mut glued_at = None;
        let (map, before, after) = draft_origins(block, draft);
        if source_rows(block).is_some() {
            let old: Vec<char> = block.editor_text.chars().collect();
            let new: Vec<char> = draft.chars().collect();
            // The first draft character of each source row after the first: the one after its
            // newline, or its first letter when the draft left out the spaces it opens with.
            let wrapped = block.wrapped_rows();
            // Before an item's bullet there was a line end, never a wrap: taken away, the item goes
            // on in the row above, its bullet with it.
            let row_of = |newline: usize| old.get(..=newline).unwrap_or_default().iter().filter(|c| **c == '\n').count();
            let opens_item = |c: char, row: usize| !c.is_alphanumeric() && (c as u32) < 0x3000 && wrapped.get(row) == Some(&false);
            let mut last_row = None;
            for (j, origin) in map.iter().enumerate() {
                let Some(s) = *origin else { continue };
                let opening = old.get(..s).unwrap_or_default().iter().rposition(|c| *c != ' ').filter(|n| old.get(*n) == Some(&'\n'));
                let Some(newline) = opening else { continue };
                if j > 0 && last_row != Some(newline) {
                    last_row = Some(newline);
                    let hyphen = newline >= 1 && old.get(newline - 1) == Some(&'-') && new.get(j - 1) != Some(&'-') && new.get(j - 1) != Some(&'\n');
                    // A row that started a word (after the space the wrap swallowed) no longer does
                    // when the draft took that space away: the word is whole again and wraps as
                    // one, not at the old place in the middle of it (Backspace at a row's start).
                    // So with a mark before it ("below." and "All", the line end between them
                    // taken away): the two are one word now, and the next line goes on in the row.
                    let glued = !hyphen
                        && matches!((new.get(j - 1), new.get(j)), (Some(a), Some(b))
                            if !a.is_whitespace() && (spaced_letter(*a) || spaced_letter(*b) || opens_item(*b, row_of(newline))));
                    if !glued {
                        starts.insert(j, hyphen);
                    } else if glued_at.is_none() {
                        glued_at = Some(j);
                    }
                }
            }
        }
        Self { starts, before, after, glued: glued_at }
    }

    /// The wraps a rewrite of `block` as `draft` in `style` keeps: all the source's where every
    /// character keeps its width; with a word set bold or larger (which changes the widths from
    /// its row on), those before it and, past the changed words, a row that starts where a source
    /// row did takes up its wraps again; none for other changes.
    fn around(block: &TextBlock, draft: &str, style: &BlockStyle, same_widths: bool) -> Self {
        if same_widths {
            return Self::of(block, draft);
        }
        let widens = |r: &&RangeStyle| {
            r.size.is_some()
                || r.family.is_some()
                || r.resource.is_some()
                || r.char_spacing.is_some()
                || r.scale.is_some()
                || r.bold.is_some()
                || r.italic.is_some()
                || r.script.is_some()
        };
        let chars_to = |at: usize| draft.get(..at).map_or(0, |t| t.chars().count());
        let first_wide = style.ranges.iter().filter(widens).map(|r| chars_to(r.range.start)).min();
        let last_wide = style.ranges.iter().filter(widens).map(|r| chars_to(r.range.end)).max().unwrap_or(0);
        let Some(first_wide) = first_wide.filter(|_| plain_text(style) && style.sources.is_empty()) else { return Self::none() };
        let mut wraps = Self::of(block, draft);
        // With the text as it was, the source's characters run on from the changed words.
        let typed = wraps.before < draft.chars().count();
        wraps.before = wraps.before.min(first_wide);
        wraps.after = if typed { wraps.after.max(last_wide) } else { last_wide };
        wraps
    }

    fn none() -> Self {
        Self { starts: Default::default(), before: 0, after: usize::MAX, glued: None }
    }

    /// These wraps for the rows above the first that `flow` moves or shortens.
    fn until_flow(self, flow: Option<&Flow>) -> Self {
        match flow {
            Some(f) => self.until_row(f.leading_free()),
            None => self,
        }
    }

    /// These wraps for the source's first `rows` rows only: from the start of row `rows` on, rows
    /// break anew (beside a picture the text flows around) and never take up the source's wraps
    /// again.
    fn until_row(self, rows: usize) -> Self {
        let cut = match rows.checked_sub(1) {
            None => return Self::none(),
            Some(n) => self.starts.keys().nth(n).copied(),
        };
        let Some(cut) = cut else {
            // The source has no more rows than these: all of its wraps hold.
            return Self { after: usize::MAX, ..self };
        };
        let starts = self.starts.into_iter().filter(|(at, _)| *at <= cut).collect();
        Self { starts, before: self.before.min(cut + 1), after: usize::MAX, glued: self.glued }
    }
}

/// Whether every range only colours, underlines, strikes through or changes paint mode: the letters keep their widths.
fn plain_ranges(style: &BlockStyle) -> bool {
    style.ranges.iter().all(|r| {
        r.size.is_none()
            && r.family.is_none()
            && r.resource.is_none()
            && r.char_spacing.is_none()
            && r.scale.is_none()
            && r.bold.is_none()
            && r.italic.is_none()
            && r.script.is_none()
    }) && style.width.is_none()
        && style.offset.is_none()
        && style.align.is_none()
        && style.aligns.is_empty()
        && style.line_spacing.is_none()
        && style.word_spacing.is_none()
        && own_space_after(style).is_none()
        && style.indent.is_none()
        && style.rotation.is_none()
        && style.script.is_none()
}

/// Each character of the paragraph's editor text: the source line it is of and its place in
/// that line's text. `None` for one no line shows as it reads (a wrap's newline), and for those
/// of a line whose text was put into another order or that `told` does not accept.
fn editor_origins(block: &TextBlock, lines: &[TextLine], told: impl Fn(&TextLine) -> bool) -> Vec<Option<(usize, usize)>> {
    let editor = &block.editor_text;
    let mut origin: Vec<Option<(usize, usize)>> = vec![None; editor.chars().count()];
    for (range, line) in &block.spans {
        let (Some(sub), Some(source)) = (editor.get(range.clone()), lines.get(*line)) else { continue };
        if !told(source) || source.logical_order || source.visual_order {
            continue;
        }
        let Some(at) = source.text.find(sub) else { continue };
        let first = source.text[..at].chars().count();
        let start = editor[..range.start].chars().count();
        for k in 0..sub.chars().count() {
            if let Some(slot) = origin.get_mut(start + k) {
                *slot = Some((*line, first + k));
            }
        }
    }
    origin
}

/// For each character of `draft` that the edit left alone and that a glyph of the page drew: the
/// source line it is of and the code it was drawn with. Only for the letters whose glyph a
/// rewrite keeps by a stand-in ([`Metrics::stand_in`]); `None` for every other.
///
/// A font can show one character with several glyphs, and a row written back from its characters
/// alone took the first of them for each (Dokuman: in an InDesign physics book ϑ, the symbol for
/// speed, and θ, the one for an angle, both read "θ"; typing a word into the paragraph turned
/// every ϑ of the rows it rewrote into θ).
pub(crate) fn source_glyphs(block: &TextBlock, lines: &[TextLine], draft: &str) -> Vec<Option<(usize, u32)>> {
    let count = draft.chars().count();
    if draft.chars().any(pdfcraft_fonts::pdf::is_stand_in) || pdfcraft_fonts::source_shaping::required(draft) {
        return vec![None; count];
    }
    // Several subsets going by one name: a code of one is not a code of the line's font.
    let origin = editor_origins(block, lines, |source| !source.mixed_fonts && source.char_code.len() == source.text.chars().count());
    let (map, _, _) = draft_origins(block, draft);
    // A mark over a letter is one glyph of a symbol font, whatever character it reads as.
    let over = super::grouping::over_marks(&block.rows, lines);
    let mut out: Vec<Option<(usize, u32)>> = draft
        .chars()
        .zip(map)
        .map(|(c, from)| {
            let (line, at) = from.and_then(|e| origin.get(e).copied().flatten())?;
            if !(keeps_glyph(c) || over.contains_key(&line)) {
                return None;
            }
            let code = lines.get(line)?.char_code.get(at).copied().filter(|code| *code != crate::text::NO_CODE)?;
            Some((line, code))
        })
        .collect();
    out.resize(count, None);
    out
}

/// Whether `c` is a letter a stand-in may take the place of while a paragraph is laid out: one of
/// an alphabet that wraps between words only (Latin, Greek, Cyrillic, Armenian), as the stand-in,
/// which no rule knows, wraps too. Spaces, digits, punctuation and the letters of scripts with
/// rules of their own are told apart by what they are, and stay themselves.
fn keeps_glyph(c: char) -> bool {
    c.is_alphabetic() && matches!(u32::from(c), 0x41..=0x58f | 0x1e00..=0x1fff)
}

/// Gives each letter of `chars` that the edit left alone, and that its source drew with another
/// glyph than the one its font writes for the character, a stand-in for that glyph
/// ([`source_glyphs`]), so the rewrite measures and draws it as the page had it. Letters the
/// edit typed and letters in another font than their source's are written as before, and so is
/// all of it where a font program shapes the text (`shaped`).
fn keep_source_glyphs(
    block: &TextBlock,
    lines: &[TextLine],
    draft: &str,
    mut chars: Vec<StyledChar>,
    metrics: &mut std::collections::BTreeMap<String, Metrics>,
    shaped: bool,
) -> Vec<StyledChar> {
    // But for the stand-ins the letters of another case took as their fonts were chosen
    // ([`CharacterPreparation::glyphs`]), the characters are the draft's.
    let plain = |c: &StyledChar| metrics.get(&c.2).map_or(c.0, |m| m.plain(c.0));
    if shaped || chars.len() != draft.chars().count() || chars.iter().zip(draft.chars()).any(|(c, d)| plain(c) != d) {
        return chars;
    }
    for (c, kept) in chars.iter_mut().zip(source_glyphs(block, lines, draft)) {
        let Some((line, code)) = kept else { continue };
        if lines.get(line).is_none_or(|source| source.font != c.2) {
            continue;
        }
        if let Some(stand_in) = metrics.get_mut(&c.2).and_then(|m| m.stand_in(code, c.0)) {
            c.0 = stand_in;
        }
    }
    chars
}

/// Whether the letter at `at` sits among small capitals (`small`: for each small letter the edit
/// left alone, whether the page drew it as one): the nearest such letter before it in its run
/// (`same_run`) is one, or, with none before it, the nearest after it.
pub(crate) fn among_small_capitals(small: &[Option<bool>], at: usize, same_run: impl Fn(usize) -> bool) -> bool {
    let known = |other: usize| small.get(other).copied().flatten();
    (0..at)
        .rev()
        .take_while(|other| same_run(*other))
        .find_map(known)
        .or_else(|| (at.saturating_add(1)..small.len()).take_while(|other| same_run(*other)).find_map(known))
        .unwrap_or(false)
}

/// For each rewritten row, where the source drew each of its characters (user space x, and the
/// baseline of its source line), when the
/// row is a source row whose characters an edit that keeps letter widths (`keeps_widths`: a colour)
/// left alone and the reading told where each starts ([`TextLine::char_x`]); `None` otherwise.
#[allow(clippy::too_many_arguments)]
fn exact_rows(
    block: &TextBlock,
    lines: &[TextLine],
    draft: &str,
    chars: &[StyledChar],
    rows: &[Vec<StyledChar>],
    row_ranges: &[std::ops::Range<usize>],
    metrics: &std::collections::BTreeMap<String, Metrics>,
    keeps_widths: bool,
) -> Vec<Option<Vec<KeptPlace>>> {
    let none = vec![None; rows.len()];
    let draft_chars: Vec<char> = draft.chars().collect();
    // A letter kept in its source's own glyph goes by a stand-in ([`keep_source_glyphs`]).
    let plain = |c: &StyledChar| metrics.get(&c.2).map_or(c.0, |m| m.plain(c.0));
    // Every row break of the draft is a `\n` among `chars`.
    let same = |c: &StyledChar, d: char| plain(c) == d || (c.0 == '\n' && row_break(d));
    if !keeps_widths || chars.len() != draft_chars.len() || chars.iter().zip(&draft_chars).any(|(c, d)| !same(c, *d)) {
        return none;
    }
    let editor = &block.editor_text;
    let origin = editor_origins(block, lines, |source| source.char_x.len() == source.text.chars().count());
    let (map, _, _) = draft_origins(block, draft);
    let untouched = untouched_rows(block, draft, row_ranges);
    let editor_chars: Vec<char> = editor.chars().collect();
    let starts: HashMap<usize, Vec<bool>> = block.lines.iter().filter_map(|i| Some((*i, run_starts(lines.get(*i)?)))).collect();
    rows.iter()
        .zip(row_ranges)
        .enumerate()
        .map(|(r, (row, range))| {
            // A row ending in the hyphen of a word the draft has whole: the wrap put the hyphen
            // back, where the source row's is.
            let hyphen = row.len() == range.len() + 1 && row.last().is_some_and(|c| c.0 == '-');
            if !untouched.get(r).copied().unwrap_or(false) || (row.len() != range.len() && !hyphen) {
                return None;
            }
            let own = block.rows.get(r)?;
            let mut at_editor: Vec<Option<usize>> = range.clone().map(|i| map.get(i).copied().flatten()).collect();
            if hyphen {
                at_editor.push(at_editor.last().copied().flatten().map(|e| e + 1).filter(|e| editor_chars.get(*e) == Some(&'-')));
            }
            let places = at_editor
                .iter()
                .zip(row)
                .map(|(e, c)| {
                    // A space between two of the row's runs that no glyph drew (the gap after a
                    // bullet) has no place of its own: it stays a gap.
                    let Some((line, at)) = (*e).and_then(|e| origin.get(e).copied().flatten()) else {
                        return c.0.is_whitespace().then_some(None);
                    };
                    // Every letter must be one its font can show.
                    let m = metrics.get(&c.2)?;
                    if !c.0.is_whitespace() && m.encode(c.0.encode_utf8(&mut [0; 4])).is_none() {
                        return None;
                    }
                    let source = lines.get(line).filter(|_| own.contains(&line))?;
                    let show = if starts.get(&line).and_then(|s| s.get(at)).copied().unwrap_or(false) { Show::Starts } else { Show::Follows };
                    source.char_x.get(at).map(|x| Some((*x, source.origin.baseline, show)))
                })
                .collect::<Option<Vec<_>>>()?;
            // A gap stands where the letter after it is (or, at the end, the one before it).
            let placed = |from: &mut dyn Iterator<Item = &Option<KeptPlace>>| from.flatten().next().copied();
            let places: Option<Vec<KeptPlace>> = (0..places.len())
                .map(|i| match places.get(i).copied().flatten() {
                    Some(place) => Some(place),
                    None => {
                        placed(&mut places.iter().skip(i + 1)).or_else(|| placed(&mut places.iter().take(i).rev())).map(|(x, y, _)| (x, y, Show::Gap))
                    }
                })
                .collect();
            places.filter(|xs| ligatures_encode(row, xs, metrics))
        })
        .collect()
}

/// The line a source row's baseline is read from: the one with the most letters, so a bullet
/// drawn a little higher in its own font does not set the baseline of the row's words.
pub(crate) fn main_line<'a>(row: &[usize], lines: &'a [TextLine]) -> Option<&'a TextLine> {
    let letters = |l: &TextLine| l.text.chars().filter(|c| !c.is_whitespace()).count();
    row.iter().filter_map(|i| lines.get(*i)).rev().max_by_key(|l| letters(l))
}

/// How far each of the block's lines sits above (or below) its source row's baseline, that of the
/// row's main line, for lines drawn raised or lowered by their own position rather than a text
/// rise (a superscript, a degree sign, a bullet): less than the height of the row's main line.
fn raised_lines(block: &TextBlock, lines: &[TextLine]) -> HashMap<usize, f64> {
    let mut out = HashMap::new();
    for row in &block.rows {
        let Some(anchor) = main_line(row, lines) else { continue };
        for i in row {
            let Some(line) = lines.get(*i) else { continue };
            let up = line.origin.baseline - anchor.origin.baseline;
            if up.abs() > 0.01 && up.abs() < anchor.rect[3] - anchor.rect[1] {
                out.insert(*i, up);
            }
        }
    }
    // Text typed after an arrow alone is styled as another item's, and as high beside its arrow.
    if let Some((arrow, body)) = item_beside_bare_arrow(block, lines)
        && let (Some(arrow), Some(text)) = (lines.get(arrow), lines.get(body))
    {
        out.insert(body, text.origin.baseline - arrow.origin.baseline);
    }
    out
}

/// Of the main line of each line's row: its text rise without the script it is set in (what a line
/// of the row is raised by without a script of its own; a superscript another program drew with a
/// rise has more), and how far that script raises it. In user space.
fn row_rises(block: &TextBlock, lines: &[TextLine]) -> HashMap<usize, (f64, f64)> {
    let mut out = HashMap::new();
    for row in &block.rows {
        let Some(main) = main_line(row, lines) else { continue };
        let up = main.script.rise_factor() / main.script.size_factor() * main.size;
        out.extend(row.iter().map(|i| (*i, (main.origin.state.rise * main.origin.k - up, up))));
    }
    out
}

/// An underline drawn along a row that keeps its operators (`kept`) and a rewritten one in a single
/// path (an earlier version drew a paragraph's so) can't stay for one of them: then no row is kept.
fn keep_shared_rules(block: &TextBlock, lines: &[TextLine], kept: &mut [bool]) {
    let of_row = |row: &[usize]| row.iter().filter_map(|i| lines.get(*i)).flat_map(|l| l.rules.iter().copied()).collect::<Vec<_>>();
    let (mut staying, mut going) = (std::collections::HashSet::new(), std::collections::HashSet::new());
    for (r, row) in block.rows.iter().enumerate() {
        if kept.get(r).copied().unwrap_or(false) { staying.extend(of_row(row)) } else { going.extend(of_row(row)) }
    }
    if !staying.is_disjoint(&going) {
        kept.iter_mut().for_each(|k| *k = false);
    }
}

/// The edge a justified row's spaces are widened to. `kept` is the edge of a paragraph that is
/// justified already; a row with something beside it (`beside`, or a picture that leaves room up
/// to `room`) is stretched only so far. A row asked to be justified goes to its frame's edge.
fn stretch_edge(kept: Option<f64>, asked: Option<crate::added::Align>, beside: Option<f64>, room: Option<f64>, frame: f64) -> Option<f64> {
    match asked {
        Some(crate::added::Align::Justify) => Some(frame),
        Some(_) => None,
        None => kept.map(|edge| room.or(beside).map_or(edge, |limit| edge.min(limit))),
    }
}

/// Letters that start where the one before them does are one glyph (a ligature 'ti'): drawn
/// apart they would sit on each other, so a row keeps its positions only where its font has a
/// glyph for each such group of letters.
fn ligatures_encode(row: &[StyledChar], xs: &[KeptPlace], metrics: &std::collections::BTreeMap<String, Metrics>) -> bool {
    ligatures(row.iter().map(|c| c.0), xs.iter().map(|p| p.0)).iter().all(|group| {
        group.len() < 2
            || row.get(group.clone()).is_some_and(|cs| {
                let text: String = cs.iter().map(|c| c.0).collect();
                cs.windows(2).all(|w| w[0].2 == w[1].2) && metrics.get(&cs[0].2).is_some_and(|m| m.encode_ligature(&text).is_some())
            })
    })
}

/// The groups of characters drawn as one glyph: consecutive letters (not white space) starting
/// at the same x.
fn ligatures(chars: impl Iterator<Item = char>, xs: impl Iterator<Item = f64>) -> Vec<std::ops::Range<usize>> {
    let mut groups: Vec<std::ops::Range<usize>> = Vec::new();
    let mut last: Option<(char, f64)> = None;
    for (i, (c, x)) in chars.zip(xs).enumerate() {
        let joined = last.is_some_and(|(p, px)| !p.is_whitespace() && !c.is_whitespace() && px == x);
        match groups.last_mut() {
            Some(group) if joined => group.end = i + 1,
            _ => groups.push(i..i + 1),
        }
        last = Some((c, x));
    }
    groups
}

/// Where a letter a rewrite keeps where the source drew it goes: its x and baseline (user space),
/// and how the source drew it there.
type KeptPlace = (f64, f64, Show);

/// How the source drew a letter a rewrite keeps in its place.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Show {
    /// Right after the letter before it, in the same show.
    Follows,
    /// As the first letter of a show (a `Tj` or `TJ`), placed by a move of its own.
    Starts,
    /// Not at all: a space between two of the row's runs that the gap between them stands for.
    Gap,
}

/// Which characters of `line`'s text start one of the runs it joins (a show operator of its own,
/// placed by the move before it). All `false` when its runs don't spell its text.
fn run_starts(line: &TextLine) -> Vec<bool> {
    let count = line.text.chars().count();
    let mut starts = vec![false; count];
    let mut at = 0;
    for (text, _, spaced) in line.runs() {
        at += usize::from(spaced);
        if let Some(start) = starts.get_mut(at) {
            *start = true;
        }
        at += text.chars().count();
    }
    if at != count {
        return vec![false; count];
    }
    starts
}

/// A run drawn with each character at `xs` (user space), its letters in the shows the source drew
/// them in (`shows`): each show is moved to where its first letter was with a `Td`, and its
/// glyphs are in one `TJ` whose numbers take each from where the one before ends to where the
/// source drew it. A reader that measures glyphs a little differently (PDFium rounds a composite
/// font's widths down to whole units) then lays them out as it does the source's, and a show that
/// follows on is not moved by what the ones before it measure. `k` is how wide a unit of text
/// space is along x in user space. Its operators and the width it spans.
#[allow(clippy::too_many_arguments)]
fn exact_run(
    m: &Metrics,
    chars: &[char],
    xs: &[f64],
    shows: &[Show],
    state: &TextState,
    tm: [f64; 6],
    size: f64,
    k: f64,
) -> Result<(Vec<Op>, f64), EditError> {
    let n = pdfcraft_content::num;
    // The moves to the letters' places to a millionth: as finely as a program writes its own,
    // so that the letters land where the source's moves put them.
    let fine = |v: f64| {
        let v = (v * 1e6).round() / 1e6;
        if v.fract() == 0.0 && v.abs() < 1e15 { Object::Int(v as i64) } else { Object::Real(v) }
    };
    let unit = state.scale * k;
    if unit.abs() < 1e-9 || k.abs() < 1e-9 || size.abs() < 1e-9 || chars.len() != xs.len() {
        return Err(EditError::Invalid("a run's positions could not be kept".into()));
    }
    let mut ops = vec![Op::new("BT", vec![])];
    ops.extend(state.ops());
    ops.push(Op::new("Tm", tm.iter().map(|v| n(*v)).collect()));
    let mut array = Vec::new();
    let mut pen = xs.first().copied().unwrap_or(0.0);
    let start = pen;
    // Where the show being written starts: a `Td` goes on from there.
    let mut show = pen;
    for group in ligatures(chars.iter().copied(), xs.iter().copied()) {
        let (Some(text), Some(x)) = (chars.get(group.clone()).map(|cs| cs.iter().collect::<String>()), xs.get(group.start)) else { continue };
        if shows.get(group.start) == Some(&Show::Gap) {
            continue;
        }
        let Some(bytes) = (if group.len() > 1 { m.encode_ligature(&text) } else { m.encode(&text) }) else { continue };
        if group.start > 0 && shows.get(group.start) == Some(&Show::Starts) {
            if !array.is_empty() {
                ops.push(Op::new("TJ", vec![Object::Array(std::mem::take(&mut array))]));
            }
            ops.push(Op::new("Td", vec![fine((x - show) / k), n(0.0)]));
            show = *x;
            pen = *x;
        }
        // Kerning finer than a thousandth of an em is dropped; glyphs that follow on unmoved
        // share one string.
        let number = -(x - pen) / unit * 1000.0 / size;
        let moved = number.abs() >= 0.5;
        if moved {
            array.push(fine(number));
        }
        let advance = m
            .codes(&bytes)
            .iter()
            .map(|(code, len)| m.width(*code) * size + state.char_spacing + if m.is_space(*code, *len) { state.word_spacing } else { 0.0 })
            .sum::<f64>()
            * unit;
        match array.last_mut() {
            Some(Object::String(last)) if !moved => last.bytes.extend_from_slice(&bytes),
            _ => array.push(Object::String(PdfString::literal(bytes))),
        }
        pen = if moved { *x } else { pen } + advance;
    }
    if !array.is_empty() {
        ops.push(Op::new("TJ", vec![Object::Array(array)]));
    }
    ops.push(Op::new("ET", vec![]));
    Ok((ops, pen - start))
}

/// The widths of the markers of a list item's lines (see [`hang_widths`]); none when the paragraph
/// is no list item, flows around pictures, or hangs already. A paragraph whose source drew its
/// wrapped rows with a tab to a hanging indent ([`tab_hang`], a dialogue's turns) hangs there each
/// line that has a tab (its speaker's name and the tab after it); its others start at the edge.
fn item_hangs(
    style: &BlockStyle,
    free: bool,
    block: &TextBlock,
    lines: &[TextLine],
    chars: &[StyledChar],
    measure: &impl Fn(&[StyledChar]) -> Result<f64, EditError>,
) -> Result<Vec<Option<f64>>, EditError> {
    if !free {
        return Ok(Vec::new());
    }
    if let Some(hang) = tab_hang(block, lines) {
        return Ok(chars.split(|c| c.0 == '\n').map(|line| line.iter().any(|c| c.0 == '\t').then_some(hang)).collect());
    }
    if style.list_item && !hangs_already(block, lines) { hang_widths(chars, measure) } else { Ok(Vec::new()) }
}

/// How far a list item's wrapped rows hang ([`item_hangs`]) and the gaps after the markers of the
/// draft's lines ([`marker_gaps`]), which the hanging rows are set in by too.
fn item_spacing(
    style: &BlockStyle,
    free: bool,
    block: &TextBlock,
    lines: &[TextLine],
    (draft, chars): (&str, &[StyledChar]),
    measure: &impl Fn(&[StyledChar]) -> Result<f64, EditError>,
) -> Result<(Vec<Option<f64>>, MarkerGaps), EditError> {
    if !free {
        return Ok((Vec::new(), MarkerGaps::default()));
    }
    let mut hangs = item_hangs(style, free, block, lines, chars, measure)?;
    let gaps = marker_gaps(block, lines, chars, &draft_origins(block, draft).0, measure)?;
    gaps.widen(&mut hangs);
    Ok((hangs, gaps))
}

/// How far in a row of a list item's line starts when its first row is at the left edge: not at
/// all for a row that starts a line, `hang` for one a wrap began. `None` for a line that is no item.
fn hung_indent(hang: Option<f64>, hard: bool) -> Option<f64> {
    hang.map(|hang| if hard { 0.0 } else { hang })
}

/// The first of a paragraph's rows that keeps the places of its source's letters: all of them
/// unless it is a list item, whose rows are set in where its marker puts them.
fn rows_set_by_marker(hung: bool) -> usize {
    if hung { 0 } else { usize::MAX }
}

/// Where a row of a list item's line starts and how much room it has: at the paragraph's left
/// `edge` (the first row) or `hang` further in (a row a wrap began), up to `edge + width`.
fn hung_row(edge: f64, width: f64, hang: f64, soft: bool) -> (f64, f64) {
    let start = if soft { edge + hang } else { edge };
    (start, edge + width - start)
}

/// How many characters open a line as a list marker: a bullet, or a number of up to four digits
/// and a point, then a space.
fn marker_chars(line: &[StyledChar]) -> Option<usize> {
    let digits = line.iter().take_while(|c| c.0.is_ascii_digit()).count();
    let marker =
        if digits == 0 { usize::from(bullet_sign(line.first()?.0)) } else { usize::from(digits <= 4 && line.get(digits)?.0 == '.') * (digits + 1) };
    (marker > 0 && line.get(marker)?.0 == ' ').then_some(marker + 1)
}

/// For each line of the draft (up to a line end), how wide its list marker is with the space
/// after it, when it opens with one.
fn hang_widths(chars: &[StyledChar], measure: &impl Fn(&[StyledChar]) -> Result<f64, EditError>) -> Result<Vec<Option<f64>>, EditError> {
    chars.split(|c| c.0 == '\n').map(|line| marker_chars(line).map(|n| measure(line.get(..n).unwrap_or_default())).transpose()).collect()
}

/// Whether the source's rows hang already: one after the first starts further in than the first, or
/// the paragraph's settings say so.
fn hangs_already(block: &TextBlock, lines: &[TextLine]) -> bool {
    if block.settings.is_some_and(|known| known.rest > known.first + 1.0) {
        return true;
    }
    let starts: Vec<f64> = block.rows.iter().filter_map(|row| row_visible_left(row, lines)).collect();
    starts.split_first().is_some_and(|(first, rest)| rest.iter().any(|s| *s > first + 1.0))
}

/// Whether `style` changes nothing but the text (and alignment of single rows, and pushing below).
fn plain_text(style: &BlockStyle) -> bool {
    BlockStyle {
        ranges: Vec::new(),
        sources: Vec::new(),
        aligns: Vec::new(),
        push_below: false,
        paragraphs: false,
        list_item: false,
        flow_around: Vec::new(),
        unflow: None,
        joined_body: None,
        space_after: own_space_after(style),
        typed_gap: None,
        rows_made: 0,
        lead_made: 0,
        blank_hang: None,
        blank_gap: None,
        ..style.clone()
    } == BlockStyle::default()
}

/// The gap after the paragraph's line ends that was asked for as formatting: not the one the
/// engine sets between the paragraphs a typed line end makes ([`BlockStyle::typed_gap`]), which
/// goes only between those and moves no row above them.
fn own_space_after(style: &BlockStyle) -> Option<f64> {
    style.space_after.filter(|gap| style.typed_gap != Some(*gap))
}

fn untouched_rows(block: &TextBlock, draft: &str, rows: &[std::ops::Range<usize>]) -> Vec<bool> {
    let old: Vec<char> = block.editor_text.chars().collect();
    let (map, _, _) = draft_origins(block, draft);
    let origin = |i: usize| map.get(i).copied().flatten();
    let Some(source_rows) = source_rows(block) else { return vec![false; rows.len()] };
    rows.iter()
        .enumerate()
        .map(|(r, range)| {
            source_rows.get(r).is_some_and(|source| {
                // A wrap trims the spaces a row ends in; the source row may still show them.
                let trailing = old.get(source.clone()).unwrap_or_default().iter().rev().take_while(|c| **c == ' ').count();
                let trimmed = source.start..source.end - trailing;
                // A row that ends in the hyphen of a split word the draft has whole.
                let hyphen = if source.end > source.start && old.get(source.end - 1) == Some(&'-') && old.get(source.end) == Some(&'\n') {
                    source.start..source.end - 1
                } else {
                    trimmed.clone()
                };
                // A row whose indent was drawn with spaces the draft hasn't got.
                let lead = old.get(source.clone()).unwrap_or_default().iter().take_while(|c| **c == ' ').count();
                let unindented = (source.start + lead).min(trimmed.end)..trimmed.end;
                !range.is_empty()
                    && [source.clone(), trimmed, hyphen, unindented]
                        .iter()
                        .any(|source| range.len() == source.len() && range.clone().zip(source.clone()).all(|(i, j)| origin(i) == Some(j)))
            })
        })
        .collect()
}

/// How wide the letters of a run kept at its source's places (each starting at `xs`, the run ending
/// at `end`) are: each reaches to where the next one starts.
fn kept_letter_widths(xs: &[f64], end: f64) -> Vec<f64> {
    let ends = xs.iter().skip(1).copied().chain(std::iter::once(end));
    xs.iter().zip(ends).map(|(from, to)| (to - from).max(0.0)).collect()
}

fn segment_underline_runs(
    widths: &[f64],
    segment_width: f64,
    x: f64,
    default_style: usize,
    row_styles: Option<&[Option<usize>]>,
    pos: usize,
    stretched: &[f64],
) -> Vec<(usize, f64, f64)> {
    let width_sum = widths.iter().copied().sum::<f64>();
    // What justification added to the spaces is theirs, not the letters' beside them.
    let drawn = segment_width - stretched.iter().sum::<f64>();
    let width_scale = if width_sum > 1e-6 { drawn / width_sum } else { 0.0 };
    let mut cursor = x;
    let mut runs: Vec<(usize, f64, f64)> = Vec::new();
    for (offset, width) in widths.iter().enumerate() {
        let style_index = row_styles.and_then(|styles| styles.get(pos.saturating_add(offset))).and_then(|style| *style).unwrap_or(default_style);
        let next = cursor + *width * width_scale + stretched.get(offset).copied().unwrap_or(0.0);
        match runs.last_mut() {
            Some((prev, _, to)) if *prev == style_index => *to = next,
            _ => runs.push((style_index, cursor, next)),
        }
        cursor = next;
    }
    runs
}

/// Keep spaces in a subset without a space glyph attached to an adjacent glyph-bearing segment on
/// the same row so `source_show` wraps them in one `/ActualText` span (#4229).
///
/// The returned slot is the space's style index from before that reassignment, where the
/// grouping key changed. Underlines stay with that style; the row itself keeps the neighbour's
/// key so the space is not a group of its own.
///
/// A mark over a letter (`rides`) is no neighbour: it takes no room in the row, and a space in
/// its run would take none either.
fn assign_subset_space_fonts(
    row: &mut [(char, usize, String)],
    metrics: &std::collections::BTreeMap<String, Metrics>,
    rides: impl Fn(usize) -> bool,
) -> Vec<Option<usize>> {
    let mut right_any = vec![None; row.len()];
    let mut next_any: Option<(usize, String)> = None;
    for (i, item) in row.iter().enumerate().rev() {
        if item.0 != ' ' {
            if !rides(item.1) {
                next_any = Some((item.1, item.2.clone()));
            }
        } else if let Some(slot) = right_any.get_mut(i) {
            *slot = next_any.clone();
        }
    }
    let mut prev_any: Option<(usize, String)> = None;
    let mut underline_style = vec![None; row.len()];
    for (i, item) in row.iter_mut().enumerate() {
        if item.0 != ' ' {
            if !rides(item.1) {
                prev_any = Some((item.1, item.2.clone()));
            }
            continue;
        }
        if metrics.get(&item.2).is_none_or(|m| m.encode(" ").is_some()) {
            continue;
        }
        if let Some((style, font)) = prev_any.as_ref().or_else(|| right_any.get(i).and_then(Option::as_ref)) {
            let original = item.1;
            item.1 = *style;
            item.2 = font.clone();
            if let Some(slot) = underline_style.get_mut(i)
                && item.1 != original
            {
                *slot = Some(original);
            }
        }
    }
    underline_style
}

/// Operator index of the paragraph's first text object, and of the next line's text object
/// when one follows.
fn paragraph_span(block: &TextBlock, lines: &[TextLine]) -> Option<(usize, Option<usize>)> {
    let belongs: std::collections::HashSet<usize> = block.lines.iter().copied().collect();
    let start = block.lines.iter().filter_map(|i| lines.get(*i)).map(|line| line.origin.bt_op).min()?;
    let end =
        block.lines.iter().filter_map(|i| lines.get(*i)).flat_map(|line| line.ops.iter().copied().chain(std::iter::once(line.origin.bt_op))).max()?;
    let next = lines
        .iter()
        .enumerate()
        .filter(|(index, _)| !belongs.contains(index))
        .filter_map(|(_, line)| (line.origin.bt_op > end).then_some(line.origin.bt_op))
        .min();
    Some((start, next))
}

/// The scope shared by every line of the paragraph, when each one is in the same marked region.
fn shared_scope(block: &TextBlock, lines: &[TextLine]) -> Option<usize> {
    let mut scopes = block.lines.iter().filter_map(|i| lines.get(*i)).map(|line| line.scope);
    let first = scopes.next().flatten()?;
    scopes.all(|scope| scope == Some(first)).then_some(first)
}

/// Where an extra `/P` marker belongs.
///
/// The marker is omitted when the paragraph is already one marked region and the next line is
/// in a different one. Otherwise it closes after the paragraph's last `ET` (`ops.len()` means
/// append it after the stream). Closing at the next line's `BT` is too late when that line's
/// region opened with `BDC` before the `BT`: the `EMC` would end the neighbour's region. Closing
/// inside the rewritten operators leaves a kept source row outside the marker.
///
/// A neighbour in the same text object has no `BT` of its own. Closing after the shared `ET`
/// would take that neighbour into the marker. The marker then opens after `BT` and closes
/// before the neighbour's text, so `BT` and `ET` stay matched.
///
/// No marker is written where it would not nest with the page's own marked-content sequences
/// (see [`marked_balanced`]).
fn paragraph_marker(block: &TextBlock, lines: &[TextLine], ops: &[Op]) -> Option<(usize, Option<usize>, usize)> {
    marker_place(block, lines, ops).filter(|(open, _, close)| marked_balanced(ops, *open, *close))
}

/// [`paragraph_marker`]'s place, before the check that it nests.
fn marker_place(block: &TextBlock, lines: &[TextLine], ops: &[Op]) -> Option<(usize, Option<usize>, usize)> {
    let (start, next) = paragraph_span(block, lines)?;
    if let Some(region) = shared_scope(block, lines)
        && let Some(at) = next
    {
        let next_scope = lines.iter().find(|line| line.origin.bt_op == at).map(|line| line.scope);
        if next_scope != Some(Some(region)) {
            return None;
        }
    }
    let belongs: std::collections::HashSet<usize> = block.lines.iter().copied().collect();
    let end =
        block.lines.iter().filter_map(|i| lines.get(*i)).flat_map(|line| line.ops.iter().copied().chain(std::iter::once(line.origin.bt_op))).max()?;
    let after_text = ops
        .iter()
        .enumerate()
        .skip(end.saturating_add(1))
        .find(|(_, op)| op.op.as_slice() == b"ET")
        .map(|(index, _)| index.saturating_add(1))
        .unwrap_or(ops.len());
    let neighbour = lines
        .iter()
        .enumerate()
        .filter(|(index, _)| !belongs.contains(index))
        .filter_map(|(_, line)| line.ops.iter().copied().filter(|op| *op > end).min())
        .min();
    let open = block.lines.iter().filter_map(|i| lines.get(*i)).flat_map(|line| line.ops.iter().copied()).min()?;
    if let Some(op) = neighbour.filter(|op| *op < after_text) {
        // `BT` stays outside the marker. Both ends are inside the one text object.
        if open > start {
            return Some((open, None, op));
        }
    }
    // The last paragraph of a shared text object has no neighbour after it. Opening at the
    // shared `BT` would take the preceding paragraph into the marker. Open at this paragraph's
    // first operator instead, and close before the shared `ET`, so both ends stay inside it.
    let preceding =
        lines.iter().enumerate().filter(|(index, _)| !belongs.contains(index)).any(|(_, line)| line.ops.iter().any(|op| *op > start && *op < open));
    if preceding {
        if let Some(et) = after_text.checked_sub(1).filter(|index| ops.get(*index).is_some_and(|op| op.op.as_slice() == b"ET"))
            && open > start
            && open < et
        {
            return Some((open, None, et));
        }
        return None;
    }
    // `None` is the next-line index: the close is after this paragraph's `ET`, not at the
    // following line's `BT`.
    Some((start, None, after_text))
}

/// Whether the operators from `open` up to `close` open and close their marked-content sequences
/// among themselves: a marker around them then nests as the page's own do. One opened inside a
/// sequence the page tagged (a paragraph's rows in `/P <</MCID 2>>`, the hyphen of its split word
/// in a `/HyphenSpan` of its own, its next rows in `/P <</MCID 4>>`) would be closed by the page's
/// `EMC` of that sequence, and leave the sequence open over the rest of the paragraph.
fn marked_balanced(ops: &[Op], open: usize, close: usize) -> bool {
    let mut depth = 0usize;
    for op in ops.iter().take(close).skip(open) {
        match op.op.as_slice() {
            b"BMC" | b"BDC" => depth += 1,
            b"EMC" => match depth.checked_sub(1) {
                Some(d) => depth = d,
                None => return false,
            },
            _ => {}
        }
    }
    depth == 0
}

/// Whether `ops` (those of a text object from its `BT` up to a row's first show) close a
/// marked-content sequence opened before the `BT`: the `BT` then stands in another sequence than
/// the row (on a tagged page, the heading's above: `BT … EMC /P <</MCID 8>> BDC … TJ`). Rows
/// written before that `BT` would be read as part of that sequence, apart from the paragraph's
/// rows kept as they were, and the paragraph fell in two (Dokuman: test file 16, page 5, a word
/// deleted in the first row of "Adalimumab is indicated…"; its next edit wrote the second row
/// twice).
fn closes_outer_sequence(ops: &[Op]) -> bool {
    let mut depth = 0usize;
    for op in ops {
        match op.op.as_slice() {
            b"BMC" | b"BDC" => depth += 1,
            b"EMC" => match depth.checked_sub(1) {
                Some(d) => depth = d,
                None => return true,
            },
            _ => {}
        }
    }
    false
}

/// The marked-content sequences `ops` (those of a text object from its `BT` up to a row's first
/// show) open and leave open. An InDesign book tags each row in its text object so
/// (`BT /P <</MCID 7>> BDC … TJ EMC /P <</MCID 8>> BDC … TJ EMC ET`).
fn open_sequences(ops: &[Op]) -> Vec<&Op> {
    let mut open = Vec::new();
    for op in ops {
        match op.op.as_slice() {
            b"BMC" | b"BDC" => open.push(op),
            b"EMC" => {
                open.pop();
            }
            _ => {}
        }
    }
    open
}

struct RewriteAnchor<'a> {
    lead: &'a TextLine,
    drop: std::collections::HashSet<usize>,
    start: usize,
    split: bool,
}

fn rewrite_anchor<'a>(
    block: &TextBlock,
    lines: &'a [TextLine],
    first: &'a TextLine,
    ops: &[Op],
    kept_lines: &std::collections::HashSet<usize>,
    kept: &mut [bool],
) -> RewriteAnchor<'a> {
    let rewritten: Vec<&TextLine> = block.lines.iter().filter(|index| !kept_lines.contains(index)).filter_map(|index| lines.get(*index)).collect();
    let lead = rewritten
        .last()
        .copied()
        .filter(|_| !rewritten.iter().flat_map(|line| &line.ops).any(|index| ops.get(*index).is_some_and(|op| op.is("'") || op.is("\""))));
    // The row's own marked-content sequence may open after its text object's `BT`. Written before
    // that `BT`, the rewritten rows would stand outside it, apart from the paragraph's rows kept
    // as they were, and the paragraph fell in two (Dokuman: the number changed at the start of a
    // tagged two-row list item; the next edit wrote over the wrong paragraph). They go inside it,
    // unless something else opens there too (a `/Span` whose `/ActualText` would then be read for
    // them): then every row is drawn anew.
    let opened = lead.map(|l| open_sequences(ops.get(l.origin.bt_op..l.ops.first().copied().unwrap_or(l.origin.bt_op)).unwrap_or_default()));
    let opened = opened.unwrap_or_default();
    let inside = !opened.is_empty() && !kept_lines.is_empty();
    let lead = lead.filter(|_| !inside || opened.iter().all(|op| crate::text::opens_region(op)));
    let inside = inside && lead.is_some();
    let (members, lead) = match lead {
        Some(lead) if !kept_lines.is_empty() => (rewritten, lead),
        _ => {
            kept.iter_mut().for_each(|value| *value = false);
            let all: Vec<&TextLine> = block.lines.iter().filter_map(|index| lines.get(*index)).collect();
            let last = all.last().copied().unwrap_or(first);
            (all, last)
        }
    };
    let origin = &lead.origin;
    let mut drop = coincident_ops(lines, &members);
    drop.extend(members.iter().flat_map(|line| line.ops.iter().copied()));
    drop.extend(rules_with(lines, &drop));
    let start = lead.ops.first().copied().unwrap_or(origin.bt_op);
    let between = ops.get(origin.bt_op..start).unwrap_or_default();
    let split = between
        .iter()
        .enumerate()
        .any(|(index, op)| matches!(op.op.as_slice(), b"Tj" | b"TJ" | b"'" | b"\"") && !drop.contains(&(origin.bt_op + index)))
        || closes_outer_sequence(between)
        || inside;
    RewriteAnchor { lead, drop, start, split }
}

/// Open (`op` is `"BMC"`) or close (`"EMC"`) the `/P` marker that wraps the whole rewrite when
/// `marked` (every row is in this rewrite, see [`rewrite_styled_block`]), so the paragraph
/// cannot be mistaken for a neighbour by geometry alone (#2517).
fn push_whole_paragraph_marker(block_ops: &mut Vec<Op>, marked: bool, op: &str) {
    if !marked {
        return;
    }
    let operands = if op == "BMC" { vec![Object::name("P")] } else { Vec::new() };
    block_ops.push(Op::new(op, operands));
}

/// How many empty rows the draft ends with after a row with letters that is rewritten (not
/// kept as the source had it). The last empty row has no row of its own in `rows`: it is the
/// draft's last line end.
fn trailing_blank_rows(rows: &[Vec<StyledChar>], kept: &[bool], draft: &str) -> usize {
    match rows.iter().rposition(|r| !r.is_empty()) {
        Some(last) if !kept.get(last).copied().unwrap_or(false) => draft[draft.trim_end().len()..].matches('\n').count(),
        _ => 0,
    }
}

/// Whether the empty row `at` of `rows` has a row with letters before it and after it.
fn blank_between(rows: &[Vec<StyledChar>], at: usize) -> bool {
    rows.get(at).is_some_and(Vec::is_empty) && at > 0 && rows.iter().take(at).any(|r| !r.is_empty()) && rows.iter().skip(at).any(|r| !r.is_empty())
}

/// `count` empty rows typed after the row just drawn: nothing is drawn, and a marker each says
/// the room is a row of its own, which reads back as the end of the paragraph above it.
fn push_blank_rows(block_ops: &mut Vec<Op>, count: usize, hang: bool, gap: f64) {
    for n in 0..count {
        let last = n + 1 == count;
        block_ops.extend(crate::text::blank_marker(hang && last, if last { gap } else { 0.0 }));
    }
}

/// An empty marker between two rows of one rewrite. `/PCHard` is a newline that was already in
/// the text. `/PCSoft` is a wrap and rejoins when the box widens, with `/N` the exact number of
/// separator characters it consumed (0 for a Chinese, Japanese or Thai word split), so a rejoin restores
/// what was actually there instead of guessing a single space (#2529). Neither is a paragraph
/// region, so the lines stay in one scope. With `paragraphs` a newline ends the `/P` the rows are
/// in and starts another ([`BlockStyle::paragraphs`]).
/// For each row break of `draft` (a CRLF is one), whether it is a line break inside a paragraph
/// rather than the end of one: a U+2028, or a newline the paragraph already had where a rewrite
/// kept a break on purpose (`/PCHard`: a line break typed before is read back so).
fn line_separated(block: &TextBlock, draft: &str) -> Vec<bool> {
    let (map, _, _) = draft_origins(block, draft);
    let editor: Vec<char> = block.editor_text.chars().collect();
    // The rows the page reads as one paragraph are one: a row break the paragraph had, among
    // its rows with letters, stays a break inside it, whatever ended the row (a wrap the reader
    // could not rejoin, a short row of a narrow table cell, a line break typed before). Only the
    // line ends typed now end a paragraph. Each row of a table cell's paragraph (rows that end
    // well short of the cell's edge) became a paragraph of its own when Enter was typed in the
    // cell: the window kept typing into the paragraph by its number, which was now only the
    // cell's first row, and the next key wrote the cell's text a second time over the rest.
    // An empty row the paragraph ends with (Enter pressed after its last row) is no row of it:
    // a row typed after it is a paragraph of its own.
    let last_letter = editor.iter().rposition(|c| !c.is_whitespace()).unwrap_or(0);
    // A wrap the reader rejoins (a space in the reflow text) is no break: a line end typed there
    // ends the paragraph. Only a row break the reflow text keeps is the paragraph's own.
    let kept: std::collections::HashSet<usize> = {
        // The editor text's newlines (by character) that the reflow text keeps.
        let char_of: std::collections::HashMap<usize, usize> =
            block.editor_text.char_indices().enumerate().filter(|(_, (_, c))| *c == '\n').map(|(i, (byte, _))| (byte, i)).collect();
        if block.reflow_origin.is_empty() {
            if block.reflow_text == block.editor_text { char_of.values().copied().collect() } else { Default::default() }
        } else {
            block
                .reflow_text
                .char_indices()
                .filter(|(_, c)| *c == '\n')
                .filter_map(|(at, _)| block.reflow_origin.get(at).copied().flatten().and_then(|byte| char_of.get(&byte).copied()))
                .collect()
        }
    };
    let kept_in_reflow = |e: usize| kept.contains(&e);
    let mut chars = draft.chars().enumerate().peekable();
    let mut breaks = Vec::new();
    while let Some((j, c)) = chars.next() {
        if c == '\r' && chars.peek().is_some_and(|(_, n)| *n == '\n') {
            continue;
        }
        if row_break(c) {
            let had =
                c == '\n' && map.get(j).copied().flatten().is_some_and(|e| editor.get(e) == Some(&'\n') && e < last_letter && kept_in_reflow(e));
            breaks.push(c == '\u{2028}' || had);
        }
    }
    breaks
}
fn push_row_break_marker(block_ops: &mut Vec<Op>, row_soft: &[bool], row_gap: &[usize], row_index: usize, paragraphs: bool) {
    if row_soft.get(row_index).copied().unwrap_or(false) {
        let mut properties = Dict::new();
        let gap = row_gap.get(row_index).copied().unwrap_or(1);
        properties.set(b"N".to_vec(), Object::Int(i64::try_from(gap).unwrap_or(i64::MAX)));
        block_ops.push(Op::new("BDC", vec![Object::name("PCSoft"), Object::Dict(properties)]));
    } else if paragraphs {
        push_whole_paragraph_marker(block_ops, true, "EMC");
        push_whole_paragraph_marker(block_ops, true, "BMC");
        return;
    } else {
        block_ops.push(Op::new("BMC", vec![Object::name("PCHard")]));
    }
    block_ops.push(Op::new("EMC", vec![]));
}

/// [`splice`] with the rewritten rows spliced in at `at`, and (when `marker` names one) a `/P`
/// marker opened at its start and closed at its `next` line or, when nothing follows, after the
/// paragraph's own last `ET` (appended past the stream's last operator when that close is at or
/// beyond `ops.len()`, since `splice`'s callback never visits that index). A dropped operator
/// `i` leaves `left_behind(i, keep)` in its place: its line move, spacing and advance.
fn splice_with_marker(
    pieces: &Pieces,
    ops: &[Op],
    marker: Option<(usize, Option<usize>, usize)>,
    at: usize,
    mut block_ops: Vec<Op>,
    drop: &std::collections::HashSet<usize>,
    mut left_behind: impl FnMut(usize, bool) -> Vec<Op>,
) -> Vec<Vec<u8>> {
    let data = splice(pieces, ops, |i| {
        let mut insert = Vec::new();
        if let Some((start_at, next, close)) = marker {
            if i == start_at {
                insert.push(Op::new("BMC", vec![Object::name("P")]));
            }
            if next.is_none() && i == close {
                insert.push(Op::new("EMC", vec![]));
            }
            if next == Some(i) {
                insert.push(Op::new("EMC", vec![]));
            }
        }
        if i == at {
            insert.append(&mut block_ops);
        }
        let keep = !drop.contains(&i);
        insert.extend(left_behind(i, keep));
        (insert, keep)
    });
    if !marker.is_some_and(|(_, next, close)| next.is_none() && close >= ops.len()) {
        return data;
    }
    let mut data = data;
    if let Some(last) = data.last_mut() {
        if last.last().is_some_and(|byte| !byte.is_ascii_whitespace()) {
            last.push(b'\n');
        }
        // `splice` never visits `ops.len()`, so a close after the final operator is appended.
        last.extend_from_slice(&pdfcraft_content::serialize_ops(&[Op::new("EMC", vec![])]));
    }
    data
}

/// The source run each part of the draft is styled from: the ones given, which must cover the draft
/// in order, on character boundaries, from the block's runs or those of the
/// paragraph joined onto it ([`BlockStyle::joined_runs`]), or else the edit's own.
fn draft_sources(block: &TextBlock, draft: &str, style: &BlockStyle) -> Result<Vec<(std::ops::Range<usize>, usize)>, EditError> {
    if style.sources.is_empty() {
        return Ok(block.edited_spans(draft));
    }
    let known = |source: &usize| block.lines.contains(source) || style.joined_runs.contains(source);
    let mut at = 0;
    for (range, source) in &style.sources {
        if range.start != at || range.start >= range.end || draft.get(range.clone()).is_none() || !known(source) {
            return Err(EditError::Invalid("the text's style sources must cover it in order with the paragraph's own runs".into()));
        }
        at = range.end;
    }
    if at != draft.len() {
        return Err(EditError::Invalid("the text's style sources must cover it in order with the paragraph's own runs".into()));
    }
    Ok(style.sources.clone())
}

/// The list marker a text opens with (a bullet, or digits and a point, then a space), in bytes.
fn marker_prefix(text: &str) -> usize {
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    match digits {
        0 => text.strip_prefix(bullet_sign).and_then(|rest| rest.strip_prefix(' ')).map_or(0, |rest| text.len() - rest.len()),
        1..=4 if text[digits..].starts_with(". ") => digits + 2,
        _ => 0,
    }
}

/// `sources` with the text after a list marker set in the font of the item's text, not the
/// marker's: a bullet is drawn in a symbol font that has no letters, and what is typed right
/// behind it (in an item whose text is gone, a new one) took that font, which the page had no
/// letters of, so Helvetica drew them. The item's text is the first run of the paragraph with
/// letters in it, or, for a paragraph of a marker alone, that of the item above it (the nearest
/// paragraph standing at the same left edge that opens with a marker and has text).
fn body_after_marker(
    doc: &Document,
    page: usize,
    block: &TextBlock,
    draft: &str,
    mut sources: Vec<(std::ops::Range<usize>, usize)>,
    lines: &[TextLine],
    style: &BlockStyle,
) -> Vec<(std::ops::Range<usize>, usize)> {
    let prefix = marker_prefix(draft);
    let Some((range, source)) = sources.first().cloned().filter(|_| prefix > 0 && style.sources.is_empty()) else {
        return sources;
    };
    let lettered = |l: &TextLine| l.text.chars().any(char::is_alphanumeric);
    // The span's source must be the marker's own run: a symbol or marker alone.
    if range.end <= prefix || lines.get(source).is_none_or(|l| lettered(l) || marker_prefix(&format!("{} ", l.text.trim())) == 0) {
        return sources;
    }
    let own = block.lines.iter().copied().find(|i| *i != source && lines.get(*i).is_some_and(lettered));
    let body = own.or_else(|| {
        let left = block.rect[0];
        crate::text::page_blocks(doc, page, lines)
            .iter()
            .filter(|b| b.rect[1] >= block.rect[3] - 1.0 && (b.rect[0] - left).abs() < 3.0 && marker_prefix(&b.editor_text) > 0)
            .min_by(|a, b| a.rect[1].total_cmp(&b.rect[1]))
            .and_then(|b| b.lines.iter().copied().find(|i| lines.get(*i).is_some_and(lettered)))
    });
    let Some(body) = body else { return sources };
    sources[0] = (range.start..prefix, source);
    sources.insert(1, (prefix..range.end, body));
    sources
}

/// The runs the parts of `draft` are styled from ([`draft_sources`]), with those a list item's
/// marker calls for ([`body_after_marker`], [`arrows_in_their_font`]).
fn item_sources(
    doc: &Document,
    page: usize,
    block: &TextBlock,
    draft: &str,
    lines: &[TextLine],
    style: &BlockStyle,
) -> Result<Vec<(std::ops::Range<usize>, usize)>, EditError> {
    let mut sources = draft_sources(block, draft, style)?;
    if item_beside_bare_arrow(block, lines).is_none() {
        sources = body_after_marker(doc, page, block, draft, sources, lines, style);
    }
    // Last: the text after a marker may hold the next item's arrow.
    Ok(arrows_in_their_font(block, draft, sources, lines, style))
}

/// `sources` with the arrow a draft's line opens with as its bullet ([`ARROW`]) in the font the
/// paragraph's other arrows are drawn in, or else the nearest one of the page (Dokuman): that is a
/// font of signs, and an arrow typed (Enter at the end of an item puts one in the next) took the
/// text's font, which has none, so an arrow of another look came from an installed font. What is
/// typed after the arrow of an item with no text yet is styled as the text of the item next to it.
fn arrows_in_their_font(
    block: &TextBlock,
    draft: &str,
    sources: Vec<(std::ops::Range<usize>, usize)>,
    lines: &[TextLine],
    style: &BlockStyle,
) -> Vec<(std::ops::Range<usize>, usize)> {
    // The styles the edit itself gave stand as given.
    if !style.sources.is_empty() || !draft.contains(ARROW) {
        return sources;
    }
    let draws = |i: &usize| lines.get(*i).is_some_and(|l| l.text.contains(ARROW));
    let away = |i: &usize| lines.get(*i).map_or(f64::MAX, |l| (l.rect[1] - block.rect[3]).abs());
    let arrow = block.lines.iter().copied().find(draws).or_else(|| (0..lines.len()).filter(draws).min_by(|a, b| away(a).total_cmp(&away(b))));
    let Some(arrow) = arrow else { return sources };
    let body = item_beside_bare_arrow(block, lines).map(|(_, body)| body);
    let mut out = Vec::with_capacity(sources.len());
    for (range, source) in sources {
        // The run of an arrow alone has nothing to style text with.
        let text = body.filter(|_| draws(&source)).unwrap_or(source);
        let mut from = range.start;
        if text != source || !draws(&source) {
            for (at, sign) in draft.get(range.clone()).unwrap_or_default().match_indices(ARROW) {
                let at = range.start.saturating_add(at);
                if !draft.get(..at).is_some_and(|before| before.is_empty() || before.ends_with('\n')) {
                    continue;
                }
                if from < at {
                    out.push((from..at, text));
                }
                from = at.saturating_add(sign.len());
                out.push((at..from, arrow));
            }
        }
        if from < range.end {
            out.push((from..range.end, text));
        }
    }
    out
}

/// `sources` with each mark over a letter (`over`, see [`super::grouping::over_marks`]) styling
/// only itself: what is typed right behind it takes the style of its letter's line, not the
/// mark's (small, raised and drawn back over the letter).
fn marks_style_themselves(
    draft: &str,
    sources: Vec<(std::ops::Range<usize>, usize)>,
    over: &HashMap<usize, (usize, f64)>,
    lines: &[TextLine],
    style: &BlockStyle,
) -> Vec<(std::ops::Range<usize>, usize)> {
    // The styles the edit itself gave stand as given.
    if over.is_empty() || !style.sources.is_empty() {
        return sources;
    }
    let mut out = Vec::with_capacity(sources.len());
    for (range, source) in sources {
        let Some((base, _)) = over.get(&source) else {
            out.push((range, source));
            continue;
        };
        let text = draft.get(range.clone()).unwrap_or_default();
        let mark = lines.get(source).and_then(|l| l.text.chars().next());
        let own = mark.filter(|c| text.starts_with(*c)).map_or(0, char::len_utf8);
        let cut = range.start + own;
        if own > 0 {
            out.push((range.start..cut, source));
        }
        if cut < range.end {
            out.push((cut..range.end, *base));
        }
    }
    out
}

/// `sources` with the gap beside an underlined or struck word in the style of the words on its
/// other side: a gap between two runs is of neither, so the line must not run on under it. A space
/// that is part of the run itself keeps its line.
fn rules_end_at_words(
    draft: &str,
    mut sources: Vec<(std::ops::Range<usize>, usize)>,
    lines: &[TextLine],
    style: &BlockStyle,
) -> Vec<(std::ops::Range<usize>, usize)> {
    // The styles the edit itself gave stand as given.
    if !style.sources.is_empty() {
        return sources;
    }
    let more_ruled = |a: usize, b: usize| {
        lines.get(a).zip(lines.get(b)).is_some_and(|(a, b)| (a.underline && !b.underline) || (a.strikethrough && !b.strikethrough))
    };
    for i in 1..sources.len() {
        let Some([before, after]) = sources.get_mut(i - 1..=i) else { break };
        if before.0.end != after.0.start {
            continue;
        }
        let own = |source: usize, end: bool| {
            lines.get(source).is_some_and(|l| if end { l.text.ends_with(char::is_whitespace) } else { l.text.starts_with(char::is_whitespace) })
        };
        if more_ruled(after.1, before.1) && !own(after.1, false) {
            let text = draft.get(after.0.clone()).unwrap_or_default();
            let gap = text.len() - text.trim_start().len();
            before.0.end += gap;
            after.0.start += gap;
        } else if more_ruled(before.1, after.1) && !own(before.1, true) {
            let text = draft.get(before.0.clone()).unwrap_or_default();
            let gap = text.len() - text.trim_end().len();
            before.0.end -= gap;
            after.0.start -= gap;
        }
    }
    sources.retain(|(range, _)| !range.is_empty());
    sources
}

/// How far each of `rows` rows is above the next one (`step`: as the source's rows of their numbers
/// are), and whether it follows from the row above it, not the source row that had its number: a
/// row `anew`, wrapped onto anew, takes the step of the row above it.
fn row_leads(rows: usize, step: impl Fn(usize) -> f64, anew: impl Fn(usize) -> bool) -> (Vec<f64>, Vec<bool>) {
    let mut leads: Vec<f64> = Vec::with_capacity(rows);
    for r in 0..rows {
        let above = leads.last().copied().filter(|_| anew(r));
        leads.push(above.unwrap_or_else(|| step(r)));
    }
    (leads, (0..rows).map(|r| r > 0 && anew(r - 1)).collect())
}

/// How far apart the paragraph's rows are: the last step between two of them. A lone row's next one
/// is the leading its text was set with below it, where the page says one a paragraph can have
/// (`TL`; a move on to the next paragraph sets it too, to more), else 1.2 times the size of
/// its words, not of a larger bullet they stand after. A paragraph that carries its settings has
/// the step they say.
pub(crate) fn source_leading(block: &TextBlock, lines: &[TextLine], first: &TextLine) -> f64 {
    if let Some(known) = block.settings {
        return known.step;
    }
    block
        .rows
        .windows(2)
        .filter_map(|rows| {
            let (a, b) = (main_line(&rows[0], lines)?, main_line(&rows[1], lines)?);
            Some((a.origin.baseline - b.origin.baseline).abs())
        })
        .rfind(|v| *v > 0.0)
        .unwrap_or_else(|| {
            let main = block.rows.first().and_then(|row| main_line(row, lines)).unwrap_or(first);
            let stated = main.wrap_leading();
            if stated >= main.size && stated <= main.size * MOST_LEADING { stated } else { main.size * 1.2 }
        })
}

/// The widest leading, in the size of the letters, a lone row's `TL` is taken for.
const MOST_LEADING: f64 = 1.8;

/// How the paragraphs typed after a heading are set ([`BlockStyle::next_body`]), for row `row` of
/// a draft that has them (the heading is one row).
fn body_after(style: &BlockStyle, block: &TextBlock, new_paragraphs: bool, row: usize) -> Option<crate::text::NextBody> {
    style.next_body.filter(|_| new_paragraphs && row > 0 && block.rows.len() == 1)
}

/// The alignment of a row: the body text's after a heading, else `asked`.
fn body_alignment(body: Option<crate::text::NextBody>, asked: Option<crate::added::Align>) -> Option<crate::added::Align> {
    body.map_or(asked, |n| Some(n.align.unwrap_or(crate::added::Align::Left)))
}

/// Where a row starts, and how much room it has: a paragraph typed after a heading starts as its
/// body text does, from the column's left edge; its wrapped rows and other rows are as `other`.
fn body_start(body: Option<crate::text::NextBody>, starts_paragraph: bool, left: f64, width: f64, other: (f64, f64)) -> (f64, f64) {
    match body {
        Some(n) if starts_paragraph => (left + n.indent, width - n.indent),
        _ => other,
    }
}

/// How far the first row of the paragraphs typed into a paragraph starts from its left edge.
fn first_row_indent(style: &BlockStyle, block: &TextBlock, indents: &[f64]) -> f64 {
    style.next_body.filter(|_| block.rows.len() == 1).map_or_else(|| indents.first().copied().unwrap_or(0.0), |n| n.indent)
}

/// The edges `beside` that still hold: none for a paragraph without indents, or one that flows
/// around the pictures `around`, which give its rows their room instead.
fn kept_beside<'a>(beside: &'a [Option<f64>], indents: &[f64], around: &[[f64; 4]]) -> &'a [Option<f64>] {
    if indents.is_empty() || !around.is_empty() { &[] } else { beside }
}

/// The indent of flowing row `row` at the column's left edge: the first row's for the first, the
/// least of the others' for the rest.
/// The lines `draft` ends with that `block` ends with too, unchanged, by their number in `draft`,
/// each with the source row it starts on (`wrapped`: [`TextBlock::wrapped_rows`]). None where the
/// draft is the source's text: then every row is laid out from its own already.
fn kept_last_lines(block: &TextBlock, wrapped: &[bool], draft: &str) -> HashMap<usize, usize> {
    let starts: Vec<usize> = (0..block.rows.len()).filter(|row| !wrapped.get(*row).copied().unwrap_or(false)).collect();
    let source: Vec<&str> = block.reflow_text.split('\n').collect();
    let typed: Vec<&str> = draft.split('\n').collect();
    if source.len() != starts.len() || draft == block.reflow_text {
        return HashMap::new();
    }
    source
        .iter()
        .zip(&starts)
        .rev()
        .zip(typed.iter().enumerate().rev())
        .take_while(|((own, _), (_, line))| own == line)
        .map(|((_, start), (line, _))| (line, *start))
        .collect()
}

fn flow_indent(indents: &[f64], row: usize) -> f64 {
    let least = if row == 0 { indents.first().copied() } else { indents.iter().skip(1).copied().reduce(f64::min) };
    least.unwrap_or(0.0)
}

/// At most this many times a row beside a picture is found too narrow for its word and the
/// paragraph laid out again.
const MAX_FLOW_TRIES: usize = 256;

/// Where the rows of `block`, `width` wide, go around the pictures `around` (user space): on the
/// lines its rows are on, and below them a line every leading.
///
/// A paragraph that flows around a picture already has rows on one line (beside the picture on
/// both sides) and lines without a row (where it had no room beside it): its lines are its rows'
/// baselines, one each, and the lines a leading apart in the gaps between them.
fn paragraph_flow(
    block: &TextBlock,
    lines: &[TextLine],
    style: &BlockStyle,
    width: f64,
    centered: bool,
    first: &TextLine,
    around: &[[f64; 4]],
) -> Flow {
    let (mut ascent, mut descent) = (first.size * 0.8, first.size * 0.2);
    let mut rows: Vec<f64> = Vec::new();
    for row in &block.rows {
        let Some(main) = main_line(row, lines) else { continue };
        let baseline = main.origin.baseline;
        if let Some(r) = row_rect(row, lines) {
            ascent = ascent.max(r[3] - baseline);
            descent = descent.max(baseline - r[1]);
        }
        if rows.last().is_none_or(|last| last - baseline > first.size * 0.3) {
            rows.push(baseline);
        }
    }
    // The leading: the least step between two lines.
    let leading = rows.windows(2).map(|p| p[0] - p[1]).fold(f64::INFINITY, f64::min);
    let leading = if leading.is_finite() { leading } else { source_leading(block, lines, first) };
    let mut baselines: Vec<f64> = Vec::new();
    for b in rows {
        if let Some(last) = baselines.last().copied() {
            let missing = ((last - b) / leading).round() as usize;
            for k in 1..missing.min(super::flow::MAX_GAP_LINES) {
                baselines.push(last - leading * k as f64);
            }
        }
        baselines.push(b);
    }
    // Another size or line spacing sets the rows a leading apart from the first.
    if style.line_spacing.is_some() || style.size.is_some() {
        baselines.truncate(1);
    }
    // A centred line (a title) is laid out in the box it already sits in: the room up to the
    // page's margin, which a single row is given otherwise, would put it outside the text.
    let right = if centered { block.rect[2].max(block.rect[0] + first.size) } else { block.rect[0] + width };
    let shape = FlowShape {
        left: block.rect[0],
        right,
        size: first.size,
        ascent,
        descent,
        baselines,
        step: if style.line_spacing.is_some() || style.size.is_some() { row_step(style, first.size, leading, 1.0) } else { leading },
    };
    Flow::new(shape, around)
}

/// The lines of `block` when its rows don't simply follow the source's: around the pictures
/// `around`, or without them again ([`BlockStyle::unflow`]).
fn block_flow(
    block: &TextBlock,
    lines: &[TextLine],
    style: &BlockStyle,
    width: f64,
    centered: bool,
    first: &TextLine,
    around: &[[f64; 4]],
) -> Option<Flow> {
    match style.unflow {
        Some(to) => Some(unflowed(block, lines, to, style.joined_body, first)),
        None => (!around.is_empty()).then(|| paragraph_flow(block, lines, style, width, centered, first, around)),
    }
}

/// Where row `row` starts in its room `slot`: with its `indent` at the column's left edge `left`.
fn slot_start(style: &BlockStyle, slot: Slot, row: usize, left: f64, indent: f64) -> f64 {
    match style.unflow {
        Some(to) if row == 0 => to.first,
        Some(to) => to.left,
        None if slot.left <= left + 0.01 => slot.left + indent,
        None => slot.left,
    }
}

/// The rows of `block`, which a picture shortened or parted, one under the other again
/// ([`BlockStyle::unflow`]): the rows above the first gap on the lines they are on, the others a
/// leading apart below them.
///
/// The rows of a heading that body text was joined onto ([`BlockStyle::joined_body`]) are as far
/// apart as the heading's, those of the text below them a leading apart.
fn unflowed(block: &TextBlock, lines: &[TextLine], to: crate::text::Unflow, body: Option<crate::text::JoinedBody>, first: &TextLine) -> Flow {
    let mut baselines: Vec<f64> = Vec::new();
    for b in block.rows.iter().filter_map(|row| main_line(row, lines)).map(|l| l.origin.baseline) {
        match baselines.last() {
            Some(last) if (last - b).abs() <= first.size * 0.3 => {}
            Some(last) if last - b > to.leading * 1.5 => break,
            _ => baselines.push(b),
        }
    }
    if let (Some(body), Some(top)) = (body, baselines.first().copied()) {
        baselines = (0..body.head_rows.max(1)).map(|row| top - row as f64 * body.head_step).collect();
        baselines.push(top - (baselines.len() - 1) as f64 * body.head_step - body.first_step);
    }
    Flow::anew(FlowShape {
        left: to.left,
        right: to.right,
        size: first.size,
        ascent: first.size * 0.8,
        descent: first.size * 0.2,
        baselines,
        step: to.leading,
    })
}

/// Apply optional CCW rotation around the block's centre to `block_ops` and `run_ctm`.
fn apply_rotation_cm(
    block: &TextBlock,
    dx: f64,
    dy: f64,
    rotation: Option<f64>,
    block_ops: &mut Vec<Op>,
    run_ctm: &mut [f64; 6],
) -> Result<(), EditError> {
    let Some(target_deg) = rotation else { return Ok(()) };
    let delta_deg = target_deg - block.rotation;
    if delta_deg.abs() <= 1e-6 {
        return Ok(());
    }
    let n = pdfcraft_content::num;
    let (s, c) = delta_deg.to_radians().sin_cos();
    let (cx, cy) = ((block.rect[0] + block.rect[2]) / 2.0 + dx, (block.rect[1] + block.rect[3]) / 2.0 + dy);
    let u = Matrix([1.0, 0.0, 0.0, 1.0, -cx, -cy]).then(&Matrix([c, s, -s, c, 0.0, 0.0])).then(&Matrix([1.0, 0.0, 0.0, 1.0, cx, cy]));
    let inv = Matrix(*run_ctm).invert().ok_or_else(|| EditError::Invalid("the paragraph has a singular transform".into()))?;
    let rot_cm = Matrix(*run_ctm).then(&u).then(&inv);
    block_ops.push(Op::new("cm", rot_cm.0.iter().map(|v| n(*v)).collect()));
    *run_ctm = rot_cm.then(&Matrix(*run_ctm)).0;
    Ok(())
}

/// Apply per-run and block-level style overrides onto a copy of the source run's [`TextState`].
/// `script`: the script the run changes to, and its rise without one.
#[allow(clippy::too_many_arguments)]
fn apply_run_style_overrides(
    state: &mut TextState,
    source: &TextLine,
    font_name: &str,
    font_size: f64,
    base_size: f64,
    override_style: Option<&RangeStyle>,
    style: &BlockStyle,
    ctm: [f64; 6],
    script: Option<(TextScript, f64)>,
) -> Option<crate::text::TextRenderMode> {
    let n = pdfcraft_content::num;
    state.font = Some((font_name.to_owned(), font_size));
    if let Some((script, plain_rise)) = script {
        state.rise = plain_rise + base_size * script.rise_factor();
    }
    if let Some(c) = override_style.and_then(|r| r.char_spacing).or(style.char_spacing) {
        state.char_spacing = c / source.origin.k.max(1e-6);
    }
    if let Some(tw) = style.word_spacing {
        state.word_spacing = tw / source.origin.k.max(1e-6);
    }
    if let Some(s) = override_style.and_then(|r| r.scale).or(style.scale) {
        state.scale = (s / 100.0).clamp(0.1, 10.0);
    }
    let render_mode = override_style.and_then(|r| r.render_mode).or(style.render_mode);
    if let Some(mode) = render_mode {
        state.render_mode = mode.pdf_mode();
    }
    if let Some([r, g, b]) = override_style.and_then(|r| r.stroke_color).or(style.stroke_color) {
        state.stroke = vec![Op::new("RG", vec![n(r), n(g), n(b)])];
    }
    if let Some(sw) = override_style.and_then(|r| r.stroke_width).or(style.stroke_width) {
        state.line_width = Some(sw / ctm[2].hypot(ctm[3]).max(1e-6));
    }
    if let Some([r, g, b]) = override_style.and_then(|r| r.color).or(style.color) {
        state.fill = vec![Op::new("rg", vec![n(r), n(g), n(b)])];
    }
    render_mode
}

/// The highlights ([`Highlight`]) behind a single drawn run segment, each as tall as its source's.
fn run_highlights(
    runs: &[(usize, f64, f64)],
    lines: &[TextLine],
    first: &TextLine,
    size_of: &impl Fn(&TextLine, usize) -> f64,
    back: Matrix,
    ctm: [f64; 6],
    run_baseline: f64,
) -> Vec<Op> {
    let mut ops = Vec::new();
    for &(style_index, from, to) in runs {
        let source = lines.get(style_index).unwrap_or(first);
        let Some(highlight) = source.highlight.filter(|_| to > from) else { continue };
        let line_size = size_of(source, style_index) * source.origin.k;
        let base_y = run_baseline - ctm[5];
        let (x0, y0) = back.apply(from - ctm[4], base_y + line_size * highlight.bottom);
        let (x1, y1) = back.apply(to - ctm[4], base_y + line_size * highlight.top);
        ops.extend(highlight_ops(highlight.color, [x0, y0, x1, y1]));
    }
    ops
}

/// Emit underline and strikethrough rules for a single drawn run segment.
#[allow(clippy::too_many_arguments)]
fn emit_run_decorations(
    block_ops: &mut Vec<Op>,
    runs: Vec<(usize, f64, f64)>,
    lines: &[TextLine],
    first: &TextLine,
    underlines: &HashMap<usize, bool>,
    strikethroughs: &HashMap<usize, bool>,
    overrides: &HashMap<usize, &RangeStyle>,
    style: &BlockStyle,
    size_of: &impl Fn(&TextLine, usize) -> f64,
    back: Matrix,
    ctm: [f64; 6],
    run_baseline: f64,
    run_rise_user: f64,
) {
    let n = pdfcraft_content::num;
    for (style_index, from, to) in runs {
        let source = lines.get(style_index).unwrap_or(first);
        let do_underline = underlines.get(&style_index).copied().or(style.underline).unwrap_or(source.underline);
        let do_strike = strikethroughs.get(&style_index).copied().or(style.strikethrough).unwrap_or(source.strikethrough);
        if (!do_underline && !do_strike) || to <= from {
            continue;
        }
        let [r, g, b] = overrides.get(&style_index).and_then(|r| r.color).or(style.color).unwrap_or(source.color);
        let line_size = size_of(source, style_index) * source.origin.k;
        let rule_width = line_size * WEIGHT / ctm[2].hypot(ctm[3]).max(1e-6);
        let base_y = run_baseline + run_rise_user - ctm[5];
        block_ops.push(Op::new("RG", vec![n(r), n(g), n(b)]));
        block_ops.push(Op::new("w", vec![n(rule_width)]));
        for (enabled, offset) in [(do_underline, UNDERLINE), (do_strike, STRIKETHROUGH)] {
            if enabled {
                let y = base_y + line_size * offset;
                block_ops.extend(rule_ops(back.apply(from - ctm[4], y), back.apply(to - ctm[4], y)));
            }
        }
    }
}

/// How much of each row the spaces after its last letter take (nothing in a row of spaces).
fn row_tails(rows: &[Vec<StyledChar>], measure: &impl Fn(&[StyledChar]) -> Result<f64, EditError>) -> Result<Vec<f64>, EditError> {
    rows.iter()
        .map(|row| {
            let letters = row.len() - row.iter().rev().take_while(|c| c.0 == ' ').count();
            row.get(letters..).filter(|spaces| letters > 0 && !spaces.is_empty()).map_or(Ok(0.0), measure)
        })
        .collect()
}

/// Rewrite visual rows while keeping the source style on each surviving character. Resource
/// names may differ between Unicode subsets of the same face; encoding searches those subsets.
/// `beside` gives, by source row, the right edge something beside the row keeps it to; `around`,
/// the boxes of pictures the rows flow around ([`BlockStyle::flow_around`]), which replace it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn rewrite_styled_block(
    doc: &mut Document,
    page: usize,
    block: &TextBlock,
    lines: &[TextLine],
    text: Option<&str>,
    style: &BlockStyle,
    max_glyphs: usize,
    beside: &[Option<f64>],
    around: &[[f64; 4]],
) -> Result<LineEdit, EditError> {
    let first = block.lines.first().and_then(|i| lines.get(*i)).ok_or_else(|| EditError::Invalid("the paragraph has no source runs".into()))?;
    let draft = replacement_text(block, text, style)?;
    if has_no_effective_style_change(block, draft, style) {
        return Ok(LineEdit::default());
    }
    let ranges = validated_ranges(draft, style)?;
    let source_count = lines.len();
    // The marks drawn over a letter: each is drawn again where it was from its letter's end.
    let over = super::grouping::over_marks(&block.rows, lines);
    let sources = item_sources(doc, page, block, draft, lines, style)?;
    let sources = marks_style_themselves(draft, sources, &over, lines, style);
    let sources = rules_end_at_words(draft, sources, lines, style);
    let mut styled = apply_range_styles(first, lines, sources, &ranges, style);
    let p = page_dict(doc, page)?;
    let crop = p.crop(doc);
    // A heading that body text was joined onto is set as that text was.
    let centered = set_centred(block, lines, style, (crop[0] + crop[2]) / 2.0, first.size);
    // A justified paragraph keeps its justification (Dokuman): its rows wrap to the edge they were
    // stretched to, not to its box, which reaches past it by the stretched space each row ends in.
    let auto_justified = kept_justification(block, lines, &mut styled.lines, style, centered, around);
    let tab_gaps = tab_gaps(block, lines);
    let drawn_gap = drawn_word_gap(block, lines);
    // A gap shrunk below a word gap's least would read as no space at all.
    let shrink = drawn_gap.map_or(MAX_GAP_SHRINK, |gap| MAX_GAP_SHRINK.min(gap - MIN_GAP).max(0.0));
    let gap_stretch = GapStretch::of(block, lines);
    let lines = styled.lines.as_slice();
    let styled_spans = styled.spans;
    let underlines = styled.underlines;
    let strikethroughs = styled.strikethroughs;
    let overrides = styled.overrides;
    let parents = styled.parents;
    // A mark over a letter, in its own style or one a range gave it: where it starts from the
    // end of the letter before it.
    let rides = |index: usize| over.get(parents.get(&index).unwrap_or(&index)).map(|(_, start)| *start);
    let mut res = p.dict.get(b"Resources").and_then(|resource| doc.resolve(resource).as_dict().cloned()).unwrap_or_default();
    let (mut fonts, mut metrics) = page_font_metrics(doc, &res, block, lines);
    let (dx, dy, width) = paragraph_geometry(doc, &p, block, style, centered)?;
    // The room between the page's margins, where it has them: a word wider than that breaks.
    let margin_room = crate::text::break_room(doc, &p, block.rect, block.rows.len(), dx, centered);
    let (effective_indent, width) = indented(style, block.rect[0] + dx, width, crop);
    let prepared = CharacterPreparation {
        doc,
        first,
        lines,
        draft,
        spans: styled_spans,
        style,
        overrides: &overrides,
        fonts: &mut fonts,
        metrics: &mut metrics,
        max_glyphs,
        glyphs: source_glyphs(block, lines, draft),
    }
    .prepare()?;
    let thai = prepared.thai;
    // Not where a font program shapes the text: it is given the characters themselves.
    let shaped = !(thai.outlined.is_empty() && thai.program.is_empty());
    let chars = keep_source_glyphs(block, lines, draft, prepared.values, &mut metrics, shaped);
    let substituted = prepared.substituted;
    let prepared_fonts = prepared.fonts;
    let phrase_size = block.phrase_size();
    // Asked to be what it is, a superscript keeps its size and height as they are.
    let script_of = |index: usize| {
        let asked = overrides.get(&index).and_then(|r| r.script).or(style.script)?;
        let sized = overrides.get(&index).and_then(|r| r.size).or(style.size).is_some();
        (sized || asked == TextScript::Normal || lines.get(index).is_none_or(|l| l.script != asked)).then_some(asked)
    };
    // The size the run is set from: a superscript that stops being one gets that of its text back.
    let base_size_of = |source: &TextLine, index: usize| {
        let own = script_of(index).map_or(1.0, |_| source.script.size_factor());
        overrides.get(&index).and_then(|r| r.size).or(style.size).or(phrase_size).unwrap_or(source.size / own).max(0.1) / source.origin.k.max(1e-6)
    };
    // How far above the line its run is drawn without the script its source is set in: 0 where a
    // text has no rise; a moved paragraph's text has one.
    let row_rises = row_rises(block, lines);
    let plain_rise_of = |source: &TextLine, index: usize| {
        // A range's size is its clone's already; the source's is in its text state.
        let drawn = source.origin.state.font.as_ref().map_or(source.size, |(_, size)| *size);
        let size = drawn / source.script.size_factor();
        match source.script {
            TextScript::Normal => {
                row_rises.get(parents.get(&index).unwrap_or(&index)).map_or(source.origin.state.rise, |(rise, _)| rise / source.origin.k.max(1e-6))
            }
            script => source.origin.state.rise - size * script.rise_factor(),
        }
    };
    let size_of = |source: &TextLine, index: usize| {
        let base = base_size_of(source, index);
        script_of(index).map_or(base, |script| (base * script.size_factor()).max(0.1))
    };
    let word_spacing_of = |source: &TextLine| style.word_spacing.map_or(source.origin.state.word_spacing, |w| w / source.origin.k.max(1e-6));
    // A source run may carry TJ kerning/justification that is absent from its text state.
    // Keep its measured advance when rebuilding the run instead of making it wrap on entry.
    // Each font's space width, worked out once: when a font can't show a space, finding one
    // reads every font on the page, and doing that for every character of a paragraph made each
    // keystroke in a long paragraph take half a second (#2616).
    // Only for the fonts the paragraph uses, when first asked: working out every page font's width
    // up front would scan the page once per font for a short edit on a page of many fonts.
    let spaces: std::cell::RefCell<HashMap<String, f64>> = std::cell::RefCell::new(HashMap::new());
    let word_gaps = WordGaps::of(drawn_gap, style, lines);
    let space_of = |name: &str, m: &Metrics| {
        if let Some(w) = spaces.borrow().get(name) {
            return *w;
        }
        let w = if m.encode(" ").is_none() {
            word_gaps.in_font(name).unwrap_or_else(|| source_space(doc, &fonts, m))
        } else {
            source_space(doc, &fonts, m)
        };
        spaces.borrow_mut().insert(name.to_owned(), w);
        w
    };
    let mut calibration = calibration_factors(lines, &metrics, style, &overrides, space_of);
    fit_to_phrase(&mut calibration, lines, phrase_size);
    // A tab is as wide as the gap the source drew it as (it moved the text on to a tab stop); one
    // the source didn't have is a space wide.
    let tab_advance = |item: &(char, usize, String), space: f64| -> f64 {
        tab_gaps.get(&item.1).copied().unwrap_or_else(|| {
            let source = lines.get(item.1).unwrap_or(first);
            space * size_of(source, item.1) * source.origin.state.scale * across(source)
        })
    };
    let advance = |item: &(char, usize, String)| -> f64 {
        let source = lines.get(item.1).unwrap_or(first);
        let Some(m) = metrics.get(&item.2) else { return 0.0 };
        if item.0 == '\t' && !source_encodes(m, "\t") {
            return tab_advance(item, space_of(&item.2, m));
        }
        let natural =
            source_width(
                m,
                &item.0.to_string(),
                size_of(source, item.1),
                space_of(&item.2, m),
                overrides
                    .get(&item.1)
                    .and_then(|r| r.char_spacing)
                    .or(style.char_spacing)
                    .map_or(source.origin.state.char_spacing, |c| c / source.origin.k.max(1e-6)),
                word_spacing_of(source),
            ) * overrides.get(&item.1).and_then(|r| r.scale).or(style.scale).map_or(source.origin.state.scale, |s| (s / 100.0).clamp(0.1, 10.0))
                * across(source)
                * calibration.get(&item.1).copied().unwrap_or(1.0);
        // A mark over a letter moves the row on only by what it reaches past that letter.
        rides(item.1).map_or(natural, |start| (start + natural).max(0.0))
    };
    let measure = |items: &[(char, usize, String)]| -> Result<f64, EditError> {
        let mut width = 0.0;
        let mut at = 0;
        while let Some(item) = items.get(at) {
            let end = styled_run_end(items, at);
            let segment = items.get(at..end).unwrap_or_default();
            let string: String = segment.iter().map(|v| v.0).collect();
            if let Some(shaped) = shape_source(doc, &fonts, &thai, &item.2, &string)? {
                let shaped = &shaped.run;
                let source = lines.get(item.1).unwrap_or(first);
                let scale =
                    overrides.get(&item.1).and_then(|r| r.scale).or(style.scale).map_or(source.origin.state.scale, |s| (s / 100.0).clamp(0.1, 10.0));
                let spacing = overrides
                    .get(&item.1)
                    .and_then(|r| r.char_spacing)
                    .or(style.char_spacing)
                    .map_or(source.origin.state.char_spacing, |s| s / source.origin.k.max(1e-6));
                width += (shaped.advance * size_of(source, item.1)
                    + spacing * string.chars().count() as f64
                    + word_spacing_of(source) * string.matches(' ').count() as f64)
                    * scale
                    * source.origin.k;
            } else {
                width += segment.iter().map(&advance).sum::<f64>();
            }
            at = end;
        }
        Ok(width)
    };
    // A row is drawn from where the same row of the source starts (see `left` below), so an
    // indented first row has that much less room before the paragraph's right edge (Dokuman).
    // Centred text, an explicit width, indent or alignment lay rows out across the whole width. A row the
    // source didn't have starts where its last row does (a list item's hanging indent).
    let source_row = |row: usize| block.rows.get(row).or_else(|| block.rows.last().filter(|_| block.rows.len() >= 2));
    // Which source row a row of the draft is laid out from: a row a wrap began from a source row a
    // wrap began too (the last such row where the same row of the source is a line of its own, a
    // signature set in with spaces, or where the source has no row so far down); a line the draft
    // ends with that is one the source ends with, unchanged, from its own first row.
    let wrapped = block.wrapped_rows();
    let last_wrapped = wrapped.iter().rposition(|w| *w);
    let own_lines = kept_last_lines(block, &wrapped, draft);
    let row_source = |row: usize, hard: bool, line: usize| -> usize {
        if hard {
            return own_lines.get(&line).copied().unwrap_or(row);
        }
        match last_wrapped {
            Some(last) if !wrapped.get(row).copied().unwrap_or(false) => last,
            _ => row,
        }
    };
    let indents: Vec<f64> = if style.width.is_none() && style.indent.is_none() && style.align.is_none() && style.aligns.is_empty() && !centered {
        block.rows.iter().map(|row| row_visible_left(row, lines).map_or(0.0, |x| (x - block.rect[0]).clamp(0.0, width / 2.0))).collect()
    } else {
        Vec::new()
    };
    let width = auto_justified.map_or(width, |edge| (edge - block.rect[0]).max(1.0));
    // A source row that something beside it kept short (a picture the text flows around) has the
    // room up to that only; the others, and rows the source didn't have, the paragraph's width.
    let beside = kept_beside(beside, &indents, around);
    // A one-row paragraph among others: its next rows start at the left edge of their column.
    let column_left = style
        .neighbour_edges
        .filter(|_| block.rows.len() == 1 && style.indent.is_none())
        .map(|[left, _]| if block.settings.is_some() { left } else { left.min(block.rect[0]) });
    let indent_of = |row: usize| {
        let own = indents.get(row).or_else(|| indents.last().filter(|_| indents.len() >= 2)).copied();
        match (own, column_left) {
            (None, Some(left)) if row > 0 => left - block.rect[0],
            (own, _) => own.unwrap_or(0.0),
        }
    };
    // Flowing, a row at the column's left edge has the first row's indent when it is the first,
    // and the least of the others' else (a row the source had beside a picture stood further in).
    let flow_indent = |row: usize| flow_indent(&indents, row);
    // Rows flowing around pictures (Dokuman's Wrap Text Around) take the room their lines leave
    // beside them, from the first row a picture moves or shortens on.
    let mut flow = block_flow(block, lines, style, width, centered, first, around);
    // Such a row's room, and where it starts: a row at the column's left edge keeps its indent.
    let flowed = |flow: &Option<Flow>, row: usize| -> Option<(Slot, f64)> {
        let f = flow.as_ref().filter(|f| row >= f.leading_free())?;
        let s = f.slot(row);
        Some((s, slot_start(style, s, row, block.rect[0], flow_indent(row))))
    };
    // Lines typed into the paragraph as paragraphs of their own start as its first row does: with
    // its indent (a row after a line end is the start of one).
    let new_paragraphs = style.paragraphs && crate::text::line_end_added(draft, &block.reflow_text);
    // Which draft lines follow a line break inside their paragraph (U+2028, Shift+Enter in a word
    // processor, or one typed so before) rather than a line end: among paragraphs such a line goes
    // on the next row at the paragraph's own pitch, without a paragraph's indent, gap or `/P` of
    // its own.
    let in_line = line_separated(block, draft);
    let continues = |line: usize| line.checked_sub(1).and_then(|l| in_line.get(l)).copied().unwrap_or(false);
    // A list item (Dokuman): a line of the draft that opens with a bullet or a number hangs, unless
    // the source's rows hang already (they keep their own starts): its first row starts at the
    // paragraph's left edge, its other rows where the text after the marker does.
    // The gap the source set between an item's marker and its text stays as wide as it was.
    let (hangs, marker_gaps) = item_spacing(style, flow.is_none(), block, lines, (draft, &chars), &measure)?;
    let placed = style.width.is_some() || style.indent.is_some() || style.align.is_some() || centered;
    let wrapped_left = |soft: bool, line: usize| marker_gaps.wrapped_left(soft && !placed, line);
    let unflowed_width = |row: usize, hard: bool, line: usize| {
        let hung = hangs.get(line).copied().flatten();
        let indent = hung_indent(hung, hard).or_else(|| wrapped_left(!hard, line).map(|left| left - block.rect[0]));
        let first_indent = first_row_indent(style, block, &indents);
        let indent = indent.unwrap_or(match own_lines.get(&line) {
            // The source's own line had the room from where its row starts, the spaces it opens
            // with included.
            Some(own) if hard => {
                block.rows.get(*own).and_then(|r| row_rect(r, lines)).map_or_else(|| indent_of(*own), |r| (r[0] - block.rect[0]).max(0.0))
            }
            _ if new_paragraphs && hard && row > 0 && !continues(line) => first_indent,
            _ => indent_of(row_source(row, hard, line)),
        });
        let room = width - indent - marker_gaps.extra(hard, line);
        beside.get(row).copied().flatten().map_or(room, |edge| room.min(edge - block.rect[0] - (width - room)))
    };
    // Only where every character keeps its width can the source's wraps still hold.
    // Set to the left or justified, the rows keep the source's wraps too.
    let set_anew = style.in_column.is_some();
    let unmoved = BlockStyle { in_column: None, ..style.clone() };
    let same_widths = plain_text(&unmoved)
        && style.sources.is_empty()
        && style.ranges.iter().all(|r| {
            r.size.is_none()
                && r.family.is_none()
                && r.resource.is_none()
                && r.char_spacing.is_none()
                && r.scale.is_none()
                && r.bold.is_none()
                && r.italic.is_none()
                && r.script.is_none()
        });
    let source_wraps = SourceWraps::around(block, draft, &unmoved, same_widths).until_flow(flow.as_ref());
    // A justified row keeps a word that is a little too wide for it by drawing its word gaps
    // narrower (not where a run is shaped, whose spaces keep their places).
    let squeeze = word_keeping_squeeze((auto_justified.is_some(), flow.is_some(), around.is_empty()), style, draft, first.size.abs(), shrink);
    let hyphen = |c: &StyledChar| metrics.get(&c.2).filter(|m| m.encode("-").is_some()).map(|_| c.2.clone());
    let (mut rows, row_ranges, row_lines, row_soft, row_gap, row_full) = wrap_flowing(
        &chars,
        &mut flow,
        flowed,
        unflowed_width,
        measure,
        &source_wraps,
        WrapGlyphs { hyphen, rides: |c: &StyledChar| rides(c.1).is_some(), limit: margin_room, squeeze },
    )?;
    // Whether a row starts after a line break inside its paragraph.
    let row_continues = |row: usize| row_soft.get(row) == Some(&false) && row_lines.get(row).copied().is_some_and(continues);
    // How wide the spaces each row opens with are drawn.
    let openings = rows
        .iter()
        .map(|row| measure(row.get(..row.iter().take_while(|c| c.0 == ' ').count()).unwrap_or_default()))
        .collect::<Result<Vec<_>, _>>()?;
    let space_styles: Vec<_> = rows.iter_mut().map(|row| assign_subset_space_fonts(row, &metrics, |line| rides(line).is_some())).collect();
    let typed_openings = typed_openings(block);
    // How wide a space is in each row's first font (0 where it cannot be measured alone).
    let row_spaces: Vec<f64> = rows.iter().map(|row| row.first().and_then(|c| measure(&[(' ', c.1, c.2.clone())]).ok()).unwrap_or(0.0)).collect();
    let streams = content_streams(doc, &p.dict)?;
    let pieces = crate::text::joined(&streams);
    let ops = crate::text::held::ops(&pieces);
    // A row the edit doesn't reach keeps its source operators, so its kerning, TJ word gaps and
    // glyph widths stay exactly as they were instead of being rebuilt from the text state. A row
    // aligned on its own is reached; the rows around it are not.
    let plain = plain_text(style);
    let growths = row_growths(&rows, lines, &parents, &overrides);
    let resized = growths.iter().any(|g| (g - 1.0).abs() > 0.01);
    let mut kept = if plain {
        untouched_rows(block, draft, &row_ranges)
            .into_iter()
            .zip(&rows)
            .zip(&row_lines)
            .map(|((same, row), line)| same && row.iter().all(|c| c.1 < source_count) && style.aligns.get(*line).copied().flatten().is_none())
            .collect()
    } else {
        vec![false; rows.len()]
    };
    // Flowing around a picture every row is drawn anew, those above it with each letter where
    // it was (`exact` below): the paragraph is then one marked paragraph, its rows joined by the
    // wrap markers between them, and is read again as one however its rows sit.
    // Lines that become paragraphs of their own are each marked as one, so all are drawn anew too.
    let paragraphs = style.paragraphs && draft.contains('\n');
    let hung = hangs.iter().any(Option::is_some);
    // Rows made larger or smaller move the ones below them: all are drawn anew, so that the
    // paragraph is one marked paragraph again however far apart its rows come to stand (a first
    // row left in the source and the rest drawn after it were read as two paragraphs).
    kept.iter_mut().for_each(|k| *k &= flow.is_none() && !paragraphs && !hung && !resized);
    // The rewritten rows are drawn together, after the last of them: a kept row between two of
    // them would come before the one above it in reading order, and be read as a paragraph apart.
    let rewritten = kept.iter().position(|k| !*k).zip(kept.iter().rposition(|k| !*k));
    if let Some((first, last)) = rewritten {
        kept.iter_mut().take(last).skip(first).for_each(|k| *k = false);
    }
    // A row that is to follow its item's first one to another place is drawn anew there.
    let moves = |r: usize| {
        let to = row_lines.get(r).and_then(|line| wrapped_left(row_soft.get(r) == Some(&true), *line));
        to.zip(block.rows.get(r).and_then(|row| row_visible_left(row, lines))).is_some_and(|(to, from)| (to - from).abs() > 0.1)
    };
    kept.iter_mut().enumerate().for_each(|(r, k)| *k &= !moves(r));
    keep_shared_rules(block, lines, &mut kept);
    let kept_lines: std::collections::HashSet<usize> =
        kept.iter().enumerate().filter(|(_, k)| **k).filter_map(|(r, _)| block.rows.get(r)).flatten().copied().collect();
    // The rewrite is placed after the last rewritten row unless a text-show operator there
    // would make a kept following row depend on that position.
    // A row whose words a colour change leaves as they were is drawn with each letter where the
    // source drew it (its kerning and spacing kept), not laid out again from the fonts' widths.
    let mut exact = exact_rows(block, lines, draft, &chars, &rows, &row_ranges, &metrics, same_widths && !set_anew && plain_ranges(style));
    exact.iter_mut().skip(flow.as_ref().map_or(usize::MAX, Flow::leading_free)).for_each(|e| *e = None);
    // A list item's rows are set in where the marker puts them, not where the source had them.
    exact.iter_mut().skip(rows_set_by_marker(hung)).for_each(|e| *e = None);
    exact.iter_mut().enumerate().filter(|(r, _)| moves(*r)).for_each(|(_, e)| *e = None);
    let anchor = rewrite_anchor(block, lines, first, &ops, &kept_lines, &mut kept);
    let RewriteAnchor { lead, mut drop, start, split } = anchor;
    // The empty rows a rewrite wrote after the paragraph go with it: the new text says which stay.
    let markers = crate::text::blank_marker_ops(&ops, &drop);
    drop.extend(markers);
    let o = &lead.origin;
    // What is in force where the rewrite is drawn, and what the text after it expects.
    let after = if split { &o.state } else { &o.bt_state };
    let at = if split { start } else { o.bt_op };
    validate_contextual_rows(&rows, &kept)?;
    let row_gaps = marker_gaps.in_rows(&row_soft, &row_lines, &row_ranges);
    let measured = measured_rows(&rows, &row_gaps, &measure)?;
    let row_tails = row_tails(&rows, &measure)?;
    let shaped = prepare_shaped_rows(doc, &fonts, &thai, &rows, &kept, advance)?;
    let ShapedRows { runs: shaped_runs, advances: segment_advances, char_advances } = shaped;
    let glyph_resources = embed_shaped_resources(doc, &mut fonts, &shaped_runs)?;
    let n = pdfcraft_content::num;
    let mut block_ops = vec![Op::new("q", vec![])];
    block_ops.extend(reveal_ops(block, lines, style, o.ctm)?);
    let back = Matrix([o.ctm[0], o.ctm[1], o.ctm[2], o.ctm[3], 0.0, 0.0])
        .invert()
        .ok_or_else(|| EditError::Invalid("the paragraph is drawn in a space it cannot be edited in".into()))?;
    let (tx, ty) = back.apply(dx, dy);
    block_ops.push(Op::new("cm", vec![n(1.0), n(0.0), n(0.0), n(1.0), n(tx), n(ty)]));
    let mut run_ctm = Matrix([1.0, 0.0, 0.0, 1.0, tx, ty]).then(&Matrix(o.ctm)).0;
    apply_rotation_cm(block, dx, dy, style.rotation, &mut block_ops, &mut run_ctm)?;
    // A new row can land one leading above the next paragraph and look like the same
    // paragraph. When every row is in this rewrite, a paragraph marker keeps them in one
    // scope so the neighbour stays out (#2517). A row left in the source stream cannot share
    // that marker, so it is omitted and geometry groups those rows as before.
    let marked = kept.iter().all(|row| !*row);
    push_whole_paragraph_marker(&mut block_ops, marked, "BMC");
    let source_leading = source_leading(block, lines, first);
    // Revealed OCR text that something is painted over goes on top of the page, where it starts
    // from the initial state.
    let largest =
        block.lines.iter().filter_map(|i| lines.get(*i)).map(|l| l.size).chain(style.ranges.iter().filter_map(|r| r.size)).fold(first.size, f64::max);
    // At least one line of the largest glyphs, so a larger range reaches up as far as it draws.
    const LINE_EM: f64 = 1.2;
    let sizes = row_sizes(&rows, lines);
    // The step each row of the source was from the one below, where it had one. A row after the
    // first that the draft wraps onto anew, not where a source row started, takes the step of the
    // row above it instead: a line joined onto the row above it (Backspace at its start, Dokuman)
    // came from farther down (a list item under the line asking for it), and the row it wrapped
    // onto was set as far down as that line had been.
    let source_step = |r: usize| {
        let pair = block.rows.get(r).zip(block.rows.get(r + 1)).and_then(|(a, b)| Some((main_line(a, lines)?, main_line(b, lines)?)));
        pair.map(|(a, b)| (a.origin.baseline - b.origin.baseline).abs()).filter(|v| *v > 0.0).unwrap_or(source_leading)
    };
    let wrapped_anew = |r: usize| {
        row_ranges.get(r + 1).is_some_and(|next| source_wraps.glued.is_some_and(|g| next.start > g) && !source_wraps.starts.contains_key(&next.start))
    };
    let draft_rows = DraftRows { soft: &row_soft, lines: &row_lines, own: &own_lines };
    let (leads, chained) = marker_gaps.steps(block, &draft_rows, source_step).unwrap_or_else(|| row_leads(rows.len(), source_step, wrapped_anew));
    let most_grown = growths.iter().copied().fold(1.0, f64::max);
    let pitch = (source_leading * most_grown).max(row_step(style, largest, source_leading, most_grown)).max(largest * LINE_EM);
    let widest = measured.iter().copied().fold(width, f64::max);
    // This path lays rows out along user-space baselines, so the paragraph is upright here.
    let reach = crate::Reach { rect: block.rect, offset: [dx, dy], width: widest, rows: rows.len(), pitch, upright: true };
    let over = crate::revealed_under_paint(doc, page, block.invisible, reach.bounds(), &ops, at);
    let initial = TextState::initial();
    let drawn_from = if over { &initial } else { after };
    let mut drawn_from_run = drawn_from.clone();
    if block.invisible {
        drawn_from_run.render_mode = 0;
    }
    let raised = raised_lines(block, lines);
    let mut baseline = block.rows.first().and_then(|r| main_line(r, lines)).unwrap_or(first).origin.baseline;
    // A first row made larger or smaller keeps its top: its baseline moves by the change.
    let old_first = block.rows.first().into_iter().flatten().filter_map(|i| lines.get(*i)).map(|l| l.size).fold(0.0, f64::max);
    let new_first = rows
        .first()
        .into_iter()
        .flatten()
        .filter_map(|c| lines.get(c.1).map(|l| overrides.get(&c.1).and_then(|r| r.size).or(style.size).unwrap_or(l.size)))
        .fold(0.0, f64::max);
    baseline -= first_row_drop(old_first, new_first);
    for (row_index, row) in rows.iter().enumerate() {
        let anchor = block.rows.get(row_index).and_then(|r| r.first()).and_then(|i| lines.get(*i));
        if style.line_spacing.is_none()
            && style.size.is_none()
            && style.space_after.is_none()
            && !resized
            // A row wrapped anew follows from the row above it (see `leads`), not from the source
            // row that had its number.
            && !chained.get(row_index).copied().unwrap_or(false)
            && let Some(main) = block.rows.get(row_index).and_then(|r| main_line(r, lines))
        {
            baseline = main.origin.baseline;
        }
        baseline = flow.as_ref().map_or(baseline, |f| f.baseline(f.slot(row_index).line));
        let slot = flowed(&flow, row_index);
        let mut marker_gap = row_gaps.get(row_index).and_then(Option::as_ref);
        let anchor = anchor.unwrap_or(first);
        if kept.get(row_index).copied().unwrap_or(false) {
            // Kept rows only occur without spacing or size changes of their own, so this is the
            // step below (larger where the row below is made larger).
            baseline -= leads[row_index] * step_growth(&growths, &sizes, leads[row_index], row_index);
            continue;
        }
        if !row.is_empty() && row_index > 0 {
            push_row_break_marker(&mut block_ops, &row_soft, &row_gap, row_index, paragraphs && marked && !row_continues(row_index));
        }
        push_blank_rows(&mut block_ops, usize::from(paragraphs && marked && blank_between(&rows, row_index)), false, 0.0);
        let w = measured.get(row_index).copied().unwrap_or(0.0);
        // The row's own alignment, or the paragraph's.
        let asked = row_lines.get(row_index).and_then(|l| style.aligns.get(*l)).copied().flatten().or(style.align);
        // The paragraphs typed after a heading are aligned and indented as its body text is.
        let body_after = body_after(style, block, new_paragraphs, row_index);
        let asked = body_alignment(body_after, asked);
        let align = asked.unwrap_or(if centered { crate::added::Align::Center } else { crate::added::Align::Left });
        // Right-aligned, the last letter stands at the edge: a space typed after it goes past it.
        let w = w - row_tails.get(row_index).copied().filter(|_| align == crate::added::Align::Right).unwrap_or(0.0);
        // A paragraph typed into this one is laid out from the paragraph's first row, as it stands.
        let source_row = |row: usize| {
            let hard = row_soft.get(row) != Some(&true);
            let line = row_lines.get(row).copied().unwrap_or(0);
            source_row(match own_lines.get(&line) {
                Some(own) if hard => *own,
                _ if new_paragraphs && row > 0 && hard && !row_continues(row) => 0,
                _ => row_source(row, hard, line),
            })
        };
        let beyond = column_left
            .map_or(block.rect, |left| [left, block.rect[1], block.rect[2].max(style.neighbour_edges.map_or(0.0, |e| e[1])), block.rect[3]]);
        let original_rect = source_row(row_index).and_then(|row| row_rect(row, lines)).unwrap_or(beyond);
        // Where the source row's letters start, past an indent drawn with spaces; a row that still
        // opens with spaces starts as far before that as they are now wide (a space the source
        // drew as a wide gap, with the item's first word in it, is a space wide again).
        // Spaces the source row opens with that are text (typed after a line break, and in the
        // paragraph's text) are where that row starts: what is typed before them, or one of them
        // taken away, moves the letters after them. A row the source did not open with spaces
        // starts where its letters did, whatever spaces now open it.
        let lead = row.iter().take_while(|c| c.0 == ' ').count();
        let opening = (lead, openings.get(row_index).copied().unwrap_or(0.0));
        let space = row_spaces.get(row_index).copied().unwrap_or(0.0);
        let letters = source_row(row_index).and_then(|source| row_start(block, lines, source, &typed_openings, opening, space));
        let under_text = row_lines.get(row_index).and_then(|line| wrapped_left(row_soft.get(row_index) == Some(&true), *line));
        let left = if let Some(left) = under_text {
            left
        } else if style.indent.is_some() {
            block.rect[0] + effective_indent
        } else if style.width.is_none() && asked.is_none() {
            letters.unwrap_or(original_rect[0])
        } else {
            block.rect[0]
        };
        let available = if style.width.is_none() && style.indent.is_none() && asked.is_none() { original_rect[2] - original_rect[0] } else { width };
        // A list item's line hangs: its first row at the left edge, its others under the text.
        let hang = row_lines.get(row_index).and_then(|line| hangs.get(*line).copied().flatten());
        let edge = block.rect[0] + effective_indent;
        let (left, available) = hang.map_or((left, available), |hang| hung_row(edge, width, hang, row_soft.get(row_index) == Some(&true)));
        // Beside a picture: the room the line leaves there.
        let (left, available) = slot.map_or((left, available), |(s, start)| (start, s.right - start));
        let (left, available) =
            body_start(body_after, row_soft.get(row_index) == Some(&false), column_left.unwrap_or(block.rect[0]), width, (left, available));
        let exact_row = exact.get(row_index).and_then(Option::as_ref).filter(|_| asked.is_none());
        let mut x = left
            + match align {
                crate::added::Align::Center => (available - w) / 2.0,
                crate::added::Align::Right => available - w,
                _ => 0.0,
            };
        // A justified row that a wrap ends is stretched to the edge by widening its spaces, those
        // of runs drawn from their font's own codes (a shaped run keeps its positions).
        let edge = stretch_edge(auto_justified, asked, beside.get(row_index).copied().flatten(), slot.map(|(s, _)| s.right), left + available);
        let wrapped = row_soft.get(row_index + 1).copied().unwrap_or(false);
        let em = anchor.size.abs();
        let text: String = row.iter().map(|c| metrics.get(&c.2).map_or(c.0, |m| m.plain(c.0))).collect();
        // Beside a picture a row is stretched all the way: the text's edge there is straight. So
        // is a row that ends because the next word did not fit in it, however wide its gaps
        // come to be: in a justified paragraph only the last row stops short of the edge.
        let full = row_full.get(row_index).copied().unwrap_or(false);
        let most = if asked.is_some() || style.in_column.is_some_and(|c| c.asked) || full || slot.is_some_and(|(s, _)| !s.free) {
            f64::INFINITY
        } else {
            em * gap_stretch.most(row_index, &text)
        };
        // A row that kept a word by squeezing its gaps is drawn that much narrower, also when no
        // wrap ends it (the paragraph's last row).
        let needed = edge
            .filter(|edge| wrapped || squeezed_past(squeeze, *edge, x + w))
            .map_or(0.0, |edge| row_stretch(row, marker_gap, |at| shaped_runs.contains_key(&(row_index, at)), edge - (x + w)));
        let stretch = if needed > 0.0 { gap_widening(needed, most, em, gap_stretch.loose()) } else { needed.max(-em * shrink) };
        // The spaces a row opens with keep their width: the row is drawn from as far before its
        // place as widening them takes it.
        x -= opening_stretch(lead, stretch, exact_row.is_some(), shaped_runs.contains_key(&(row_index, 0)));
        let mut pos = 0;
        // Where the run began whose second piece is drawn next, when it was cut at a marker's gap:
        // what is known of a run is kept by where it begins.
        let mut cut_from: Option<usize> = None;
        while pos < row.len() {
            let Some(item) = row.get(pos) else { break };
            let source = lines.get(item.1).unwrap_or(first);
            let whole_end = styled_run_end(row, pos);
            // A shaped run keeps its glyphs together.
            let end = if shaped_runs.contains_key(&(row_index, pos)) { whole_end } else { run_end(marker_gap, pos, whole_end) };
            let run_start = cut_from.take().unwrap_or(pos);
            if end < whole_end {
                cut_from = Some(run_start);
            }
            let piece_widths =
                char_advances.get(&(row_index, run_start)).and_then(|widths| widths.get(pos - run_start..end - run_start)).unwrap_or(&[]);
            x += step_over(&mut marker_gap, pos, stretch);
            let segment = row.get(pos..end).unwrap_or_default();
            let string: String = segment.iter().map(|c| c.0).collect();
            let m = metrics.get(&item.2).ok_or_else(|| EditError::Invalid("the paragraph font is missing".into()))?;
            let mut state = source.origin.state.clone();
            let run_render_mode = apply_run_style_overrides(
                &mut state,
                source,
                &item.2,
                size_of(source, item.1),
                base_size_of(source, item.1),
                overrides.get(&item.1).copied(),
                style,
                o.ctm,
                script_of(item.1).map(|script| (script, plain_rise_of(source, item.1))),
            );
            let positions = exact_row.and_then(|xs| xs.get(pos..end));
            // A run kept at its source positions starts where its first letter was, unscaled.
            let shaped = shaped_runs.contains_key(&(row_index, pos));
            let factor = calibration.get(&item.1).copied().filter(|_| !shaped).unwrap_or(1.0);
            state.scale *= positions.map_or(factor, |_| 1.0);
            x = positions.and_then(|xs| xs.first()).map_or(x, |p| p.0);
            // On its own source line's baseline too: a bullet in a symbol font sits lower or
            // higher than the words beside it. Elsewhere as far above or below the row's as in the
            // source (a degree sign drawn raised).
            // A letter in a style a range gave it is as far up as its source, unless it is the
            // range that says how far.
            let ride = rides(item.1);
            let parent = parents.get(&item.1).unwrap_or(&item.1);
            let up = match script_of(item.1) {
                Some(_) => {
                    let own = (source.origin.state.rise - plain_rise_of(source, item.1)) * source.origin.k;
                    own - row_rises.get(parent).map_or(0.0, |(_, up)| *up)
                }
                None => raised.get(&item.1).or_else(|| raised.get(parent)).copied().unwrap_or(0.0),
            };
            let lifted = baseline + up;
            let run_baseline = positions.and_then(|xs| xs.first()).map_or(lifted, |p| p.1);
            let inverse = Matrix(o.ctm).invert().ok_or_else(|| EditError::Invalid("the paragraph has a singular transform".into()))?;
            let mut tm = Matrix(source.origin.tm).then(&Matrix(source.origin.ctm)).then(&inverse).0;
            // Over its letter: back from where the letter ends, as far as the source drew it.
            // The spaces between the two were widened with the row's: the mark is not moved by that.
            let between = row.get(..pos).unwrap_or_default().iter().rev().take_while(|c| c.0 == ' ').count();
            let drawn_x = x + ride.filter(|_| positions.is_none()).map_or(0.0, |start| start - stretch * between as f64);
            let (ax, ay) = back.apply(drawn_x - source.origin.x, run_baseline - source.origin.baseline);
            tm[4] += ax;
            tm[5] += ay;
            let mut segment_width = if run_start == pos && end == whole_end {
                segment_advances.get(&(row_index, pos)).copied().unwrap_or(0.0)
            } else {
                piece_widths.iter().sum()
            };
            let mut stretched = Vec::new();
            let mut kept_widths = None;
            // Each run in its own graphics state, restating what its source set inside its text
            // object (`gs`, stroke, line width, `Tr`; #3508/#3509) from the state the rewrite is
            // drawn in: a `gs` has no inverse, so one run's ExtGState would stay for the next.
            block_ops.push(Op::new("q", vec![]));
            block_ops.extend(state.paint_ops(&drawn_from_run, run_ctm));
            let reset_tr = run_render_mode.is_some() && state.render_mode != 0;
            let shows = block_ops.len();
            if let Some(shaped) = shaped_runs.get(&(row_index, pos)) {
                let resources = glyph_resources.get(&(row_index, pos)).ok_or_else(|| EditError::Invalid("shaped font is missing".into()))?;
                let drawing = ShapedRunDrawing {
                    doc,
                    fonts: &fonts,
                    shaped: &shaped.run,
                    resources,
                    text: &string,
                    matrix: tm,
                    size: size_of(source, item.1),
                    thai: string.chars().any(|c| matches!(u32::from(c), 0x0e00..=0x0e7f)),
                };
                segment_width = drawing.draw(&mut block_ops, &mut state)? * state.scale * source.origin.k;
            } else if let Some(xs) = positions {
                let shows: Vec<Show> = xs.iter().map(|p| p.2).collect();
                let xs: Vec<f64> = xs.iter().map(|p| p.0).collect();
                // Along x, text space is as wide as the source's matrices make it (a row squeezed
                // with a matrix 0.37 % narrower than it is tall drifted by a point and a half).
                let along = Matrix(source.origin.tm).then(&Matrix(source.origin.ctm)).0[0];
                let (ops, width) =
                    exact_run(m, &segment.iter().map(|c| c.0).collect::<Vec<_>>(), &xs, &shows, &state, tm, size_of(source, item.1), along)?;
                block_ops.extend(ops);
                segment_width = width;
                kept_widths = Some(kept_letter_widths(&xs, x + width));
            } else {
                let space = spaces.borrow().get(&item.2).copied().unwrap_or_else(|| match word_gaps.in_font(&item.2) {
                    Some(gap) if m.encode(" ").is_none() => gap,
                    _ => source_space(doc, &fonts, m),
                });
                // The justification's extra per space, in this run's unscaled text space.
                let per_unit = state.scale * source.origin.k;
                let extra = if stretch != 0.0 && per_unit.abs() > 1e-9 { stretch / per_unit } else { 0.0 };
                let tab = if per_unit.abs() > 1e-9 { tab_advance(item, space) / per_unit } else { 0.0 };
                let run = SourceRun { metrics: m, text: &string, size: size_of(source, item.1), space, matrix: tm, tab };
                block_ops.extend(run.show(&mut state, extra)?);
                stretched = string.chars().map(|c| if c == ' ' { stretch } else { 0.0 }).collect();
                segment_width += stretched.iter().sum::<f64>();
            }
            mark_script(&mut block_ops, shows, script_of(item.1).unwrap_or(source.script));
            if reset_tr {
                block_ops.push(Op::new("Tr", vec![Object::Int(0)]));
            }
            // A space reassigned onto a neighbour keeps that neighbour's grouping key, and its
            // own style for the underline and strikethrough. Stroke each run separately.
            let widths = kept_widths.as_deref().unwrap_or(piece_widths);
            let deco_runs = segment_underline_runs(widths, segment_width, x, item.1, space_styles.get(row_index).map(Vec::as_slice), pos, &stretched);
            // The highlight goes behind the letters, before them.
            let behind = run_highlights(&deco_runs, lines, first, &size_of, back, o.ctm, run_baseline);
            block_ops.splice(shows..shows, behind);
            emit_run_decorations(
                &mut block_ops,
                deco_runs,
                lines,
                first,
                &underlines,
                &strikethroughs,
                &overrides,
                style,
                &size_of,
                back,
                o.ctm,
                run_baseline,
                // `run_baseline` is where the run is drawn at the rise its source has.
                (state.rise - source.origin.state.rise) * source.origin.k,
            );
            block_ops.push(Op::new("Q", vec![]));
            x += segment_width;
            pos = end;
        }
        // The gap between paragraphs goes before the next row with letters: an empty row (Enter,
        // Dokuman) is one step of the rows, as Enter makes it and as the page reads it back. Set
        // a gap apart too, empty rows Enter had made 14 points apart were 26 apart once a word
        // was typed after them, and that word and all below it went 2 400 points lower than the
        // caret after 200 of them, under where the page flow looks for the page's text: lost.
        let next_letters = rows.get(row_index + 1).is_some_and(|r| !r.is_empty());
        let extra_after = if next_letters && row_soft.get(row_index + 1) == Some(&false) && !row_continues(row_index + 1) {
            style.space_after.unwrap_or(0.0)
        } else {
            0.0
        };
        baseline -= row_step(style, anchor.size, leads[row_index], step_growth(&growths, &sizes, leads[row_index], row_index)) + extra_after;
    }
    push_blank_rows(
        &mut block_ops,
        trailing_blank_rows(&rows, &kept, draft),
        style.blank_hang.unwrap_or(block.blank_hang),
        style.blank_gap.unwrap_or(block.blank_gap),
    );
    push_whole_paragraph_marker(&mut block_ops, marked, "EMC");
    block_ops.push(Op::new("Q", vec![]));
    let on_top = crate::lift_on_top(over, &mut block_ops);
    block_ops.extend(after.ops());
    if split {
        block_ops.insert(0, Op::new("ET", vec![]));
        block_ops.extend(crate::text::reopen_text_object(o.tlm, o.tm, after.font.as_ref().map(|(_, size)| *size), after.scale));
    }
    // A kept source row sits outside `block_ops`. Bound the whole paragraph when a marker is
    // safe. The close is not part of `block_ops`: that vector can end inside a text object
    // when the rewrite splits one, and a kept row's operators come later in the stream.
    // A marker that would not hold the rewritten rows is left out: it would set the rows kept as
    // they were apart from them (a marker opened after a `BT` the rewritten rows are written
    // before), and the paragraph read as two (Dokuman: bold on the first two rows of a panel in a
    // lesson book, then a colour, wrote the panel's other rows twice).
    let marker =
        if marked { None } else { paragraph_marker(block, lines, &ops).filter(|(open, next, close)| *open <= at && at < next.unwrap_or(*close)) };
    // A dropped `'` or `"` leaves its line move and spacing, and a dropped show its advance.
    let mut advances = crate::text::dropped_advances(doc, &ops, &res, &drop);
    let split_at = split.then_some(start);
    // The groups, text objects and markers the dropped rows leave empty go with them.
    let gone = crate::text::emptied(&ops, &drop, at);
    drop.extend(gone.iter().copied());
    let left_behind = |i: usize, keep: bool| {
        if gone.contains(&i) {
            return Vec::new();
        }
        let mut out = crate::text::dropped_side_effects(&ops, i, keep, split_at);
        out.extend(advances.remove(&i));
        out
    };
    let data = splice_with_marker(&pieces, &ops, marker, at, block_ops, &drop, left_behind);
    let contents = rewritten_contents(doc, &streams, data)?;
    res.set(b"Font".to_vec(), Object::Dict(fonts));
    doc.update_dict(p.obj, |d| {
        d.set(b"Contents".to_vec(), contents);
        d.set(b"Resources".to_vec(), Object::Dict(res));
    })?;
    crate::draw_on_top(doc, &p, o.ctm, &on_top)?;
    Ok(LineEdit { substituted, fonts: prepared_fonts })
}

#[cfg(test)]
mod tests {
    use super::styled_run_end;

    #[test]
    fn styled_runs_stop_at_style_or_font_changes() {
        let items = vec![('a', 0, "F1".into()), (' ', 0, "F1".into()), ('b', 1, "F1".into()), ('c', 1, "F2".into())];
        assert_eq!(styled_run_end(&items, 0), 2);
        assert_eq!(styled_run_end(&items, 1), 2);
        assert_eq!(styled_run_end(&items, 2), 3);
        assert_eq!(styled_run_end(&items, 3), 4);
        assert_eq!(styled_run_end(&items, 4), 4);
        assert_eq!(styled_run_end(&[], 0), 0);
    }
}

#[cfg(test)]
mod family_tests {
    use super::family_key;

    #[test]
    fn the_family_key_leaves_out_the_subset_tag_and_style_words() {
        assert_eq!(family_key("ZPCESP+TimesNewRomanPS-BoldMT"), family_key("ELAYRG+TimesNewRomanPSMT"));
        assert_eq!(family_key("DYZSWH+TimesNewRomanPS-ItalicMT"), family_key("TimesNewRomanPSMT"));
        assert_eq!(family_key("Arial-BoldMT"), family_key("ArialMT"));
        assert_ne!(family_key("Arial-BoldMT"), family_key("TimesNewRomanPSMT"));
    }
}
