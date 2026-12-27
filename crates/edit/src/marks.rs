use std::collections::BTreeSet;
use std::sync::Arc;

use pdfcraft_fonts::installed::FontClass;
use pdfcraft_fonts::shaped_text::{Piece, ShapedFonts, clusters, first_undrawable_in_line, is_thai, thai_message, thai_pieces, thai_refusal};
use pdfcraft_fonts::win_ansi_encodable;

use super::{Dict, Document, EditError, Object, Rgb, added};

/// The Thai of a header, footer or text watermark, drawn from the Thai face as Add text draws it:
/// Type 3 fonts added to the document once and to each page the mark goes on, beside the page
/// font that draws the rest.
#[derive(Default)]
pub(crate) struct MarkText {
    shaped: ShapedFonts,
    /// The fonts, by the resource names the marked pages give them.
    fonts: Dict,
}

impl MarkText {
    /// The fonts for the Thai in `lines` (every line the mark draws, on any page), named so that
    /// none of `pages` (of `all`) has the name already. Thai this build can't draw (it has no Thai
    /// face, or the face lacks a character) is refused, saying what to do.
    pub(crate) fn new<'a>(
        doc: &mut Document,
        all: &[pdfcraft_model::Page],
        pages: &[usize],
        lines: impl IntoIterator<Item = &'a str>,
    ) -> Result<Self, EditError> {
        let thai = |line: &str| thai_pieces(line).map_err(|e| EditError::Invalid(thai_message(e, line)));
        let pieces = lines.into_iter().filter(|l| l.chars().any(is_thai)).map(thai).collect::<Result<Vec<_>, _>>()?;
        if pieces.is_empty() {
            return Ok(Self::default());
        }
        let taken = taken_fonts(doc, all, pages);
        let mut fonts = Dict::new();
        let shaped =
            ShapedFonts::new(clusters(pieces.iter().map(Vec::as_slice)), pdfcraft_fonts::shaped_glyph, &taken, &mut fonts, "PCTh", &mut |o| {
                Object::Ref(doc.add(o))
            })
            .map_err(|(e, c)| EditError::Invalid(thai_message(e, &c.text)))?;
        Ok(Self { shaped, fonts })
    }

    /// Show `line` inside `BT … ET` from `x` on baseline `y` at `size`: its Thai from the fonts,
    /// the rest in the page font `latin` (selected when `current` is `None`), written by `encode`
    /// and `width` wide.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn show(
        &self,
        out: &mut Vec<u8>,
        line: &str,
        x: f64,
        y: f64,
        size: f64,
        latin: &str,
        encode: impl Fn(&str) -> Vec<u8>,
        width: impl Fn(&str) -> f64,
        current: &mut Option<usize>,
    ) {
        let plain = || vec![Piece::Latin(line.into())];
        // `new` shaped every line drawn, so this shapes.
        let pieces = if self.fonts.is_empty() || !line.chars().any(is_thai) { plain() } else { thai_pieces(line).unwrap_or_else(|_| plain()) };
        self.shaped.show_line(out, &pieces, x, y, size, latin, encode, width, current);
    }

    /// Add the fonts to `page`'s own resources.
    pub(crate) fn add_to(&self, doc: &mut Document, page: &pdfcraft_model::Page) -> Result<(), EditError> {
        if self.fonts.is_empty() {
            return Ok(());
        }
        crate::place::add_page_fonts(doc, page, &self.fonts)
    }
}

/// An installed font for a header or footer with letters the standard fonts lack: the one closest
/// to the standard face, as for letters typed into a paragraph.
pub(crate) struct MarkFont {
    /// Its PostScript name.
    name: String,
    program: Arc<Vec<u8>>,
}

/// Whether `c` is drawn as it stands in the text: not a control or direction mark, and not of a
/// script whose letters join, combine or run from right to left.
fn stands_alone(c: char) -> bool {
    match u32::from(c) {
        // Latin, Greek, Cyrillic, Armenian; accents standing alone are left out.
        0x20..=0x7E | 0xA0..=0x2FF | 0x370..=0x482 | 0x48A..=0x58F | 0x10A0..=0x10FF | 0x1C80..=0x1CBF | 0x1E00..=0x1FFF => true,
        // Punctuation, currencies, arrows, symbols.
        0x2010..=0x2027 | 0x2030..=0x205F | 0x2070..=0x20CF | 0x2100..=0x2BFF | 0x2C60..=0x2C7F | 0xA720..=0xA7FF => true,
        // Chinese, Japanese and Korean.
        0x3000..=0x3029 | 0x3030..=0x3098 | 0x309B..=0x30FF | 0x3400..=0x9FFF | 0xAC00..=0xD7A3 | 0xFF00..=0xFFEF => true,
        _ => false,
    }
}

impl MarkFont {
    /// The font `lines` need instead of the standard face of `family`; `None` when that draws
    /// them all. The error is a character no font here can draw.
    pub(crate) fn needed<'a>(family: added::Family, lines: impl IntoIterator<Item = &'a str>) -> Result<Option<Self>, char> {
        let lines: Vec<&str> = lines.into_iter().collect();
        let Some(first) = lines.iter().find_map(|l| first_undrawable_in_line(l)) else { return Ok(None) };
        let foreign = |c: &char| !is_thai(*c) && !win_ansi_encodable(*c);
        if lines.iter().any(|l| thai_refusal(l).is_some()) {
            return Err(first);
        }
        if let Some(c) = lines.iter().flat_map(|l| l.chars()).find(|c| foreign(c) && !stands_alone(*c)) {
            return Err(c);
        }
        let letters: String =
            lines.iter().flat_map(|l| l.chars()).filter(|c| !is_thai(*c) && *c != '\t').collect::<BTreeSet<_>>().into_iter().collect();
        let class = match family {
            added::Family::Helvetica => FontClass::Sans,
            added::Family::Times => FontClass::Serif,
            added::Family::Courier => FontClass::Mono,
        };
        let installed = crate::text::installed_fonts();
        let mut lacking = None;
        for (face, _) in installed.candidates(family.base_font(false, false), false, false, class) {
            let Some(program) = face.bytes() else { continue };
            let has = |c: char| pdfcraft_fonts::embedding::covers(&program, c.encode_utf8(&mut [0; 4]));
            match letters.chars().find(|c| !has(*c)) {
                None => return Ok(Some(Self { name: face.postscript.clone(), program })),
                missing => lacking = lacking.or(missing),
            }
        }
        Err(lacking.unwrap_or(first))
    }
}

/// The part of a [`MarkFont`] a mark uses, embedded in the document.
pub(crate) struct MarkFace {
    pub(crate) resource: String,
    /// The font under that name.
    fonts: Dict,
    letters: pdfcraft_fonts::embedding::Letters,
}

/// What the resource names of [`MarkFace`]s start with.
pub(crate) const MARK_FACE: &str = "PCHF";

impl MarkFace {
    /// Embed the letters of `lines` (every line the mark draws, on any page) under a name none
    /// of `pages` (of `all`) has.
    pub(crate) fn new<'a>(
        doc: &mut Document,
        all: &[pdfcraft_model::Page],
        pages: &[usize],
        font: &MarkFont,
        lines: impl IntoIterator<Item = &'a str>,
    ) -> Result<Self, EditError> {
        // A tab is drawn as a space.
        let letters = lines.into_iter().flat_map(str::chars).filter(|c| !is_thai(*c) && *c != '\t').chain([' ']).collect();
        let mut table = taken_fonts(doc, all, pages);
        let (resource, letters) =
            pdfcraft_fonts::embedding::embed_letters(doc, &mut table, &font.program, &font.name, &letters, MARK_FACE).map_err(EditError::Invalid)?;
        let mut fonts = Dict::new();
        if let Some(font) = table.get(resource.as_bytes()) {
            fonts.set(resource.clone().into_bytes(), font.clone());
        }
        Ok(Self { resource, fonts, letters })
    }

    fn letter(&self, c: char) -> (u16, f64) {
        self.letters.get(&if c == '\t' { ' ' } else { c }).copied().unwrap_or_default()
    }

    pub(crate) fn encode(&self, s: &str) -> Vec<u8> {
        s.chars().flat_map(|c| self.letter(c).0.to_be_bytes()).collect()
    }

    pub(crate) fn width(&self, s: &str, size: f64) -> f64 {
        s.chars().map(|c| self.letter(c).1).sum::<f64>() * size
    }

    /// Add the font to `page`'s own resources.
    pub(crate) fn add_to(&self, doc: &mut Document, page: &pdfcraft_model::Page) -> Result<(), EditError> {
        crate::place::add_page_fonts(doc, page, &self.fonts)
    }
}

/// The fonts of all of `pages` (of `all`), by the names they are taken under.
fn taken_fonts(doc: &Document, all: &[pdfcraft_model::Page], pages: &[usize]) -> Dict {
    let mut taken = Dict::new();
    for page in pages.iter().filter_map(|&i| all.get(i)) {
        for (name, font) in crate::place::page_fonts(doc, page).iter() {
            taken.set(name.clone(), font.clone());
        }
    }
    taken
}

/// The kinds of page marks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkKind {
    HeaderFooter,
    Watermark,
    Background,
    /// Printer marks: trim, bleed, registration, colour bars, page information.
    PrinterMarks,
    /// Bates numbers, kept apart from headers and footers ([`BatesSettings`]).
    Bates,
}

impl MarkKind {
    pub(crate) fn tag(self) -> &'static str {
        match self {
            MarkKind::HeaderFooter => "HeaderFooter",
            MarkKind::Watermark => "Watermark",
            MarkKind::Background => "Background",
            MarkKind::PrinterMarks => "PrinterMarks",
            MarkKind::Bates => "Bates",
        }
    }
}

/// Header and footer settings (Acrobat's Add Header and Footer dialog).
#[derive(Clone, Debug, PartialEq)]
pub struct HeaderFooter {
    /// Left, centre and right header text, then left, centre and right footer text. Tokens:
    /// `<<1>>` page number, `<<n>>` page count, `<<1 of n>>`, `<<1/n>>`, `<<Page 1>>`,
    /// `<<Page 1 of n>>`, dates `<<m/d/yyyy>>`, `<<mm/dd/yyyy>>`, `<<d/m/yyyy>>`, `<<yyyy-mm-dd>>`,
    /// `<<yyyy/mm/dd>>`, `<<yyyy/m/d>>`, `<<m/d/yy>>`, `<<mmmm d, yyyy>>`, the dotted day-first
    /// dates of German-speaking and much of Central and Eastern Europe `<<dd.mm.yyyy>>`,
    /// `<<d.m.yyyy>>`, `<<dd.mm.yy>>`, `<<d.m.yy>>`, the file's name `<<filename>>`, and Bates numbers `<<Bates Number#6#1#PRE#SUF>>`
    /// (digits, start, prefix, suffix).
    pub text: [String; 6],
    /// The standard face the text is drawn in (#3754): Helvetica (the default), Times or Courier.
    /// Text with letters these lack (`ğ`, `ı`, `ş`, `İ`) is drawn in the installed font closest
    /// to it, of which the letters used are embedded.
    pub font: added::Family,
    pub font_size: f64,
    pub color: Rgb,
    pub underline: bool,
    /// Margins in points: top, bottom, left, right (the text's distance from the page edges).
    pub margins: [f64; 4],
    /// The number `<<1>>` shows on the first page of the range.
    pub start_number: u32,
    /// Number each page by its place in the document instead of counting the chosen pages:
    /// `<<1>>` shows `start_number` on the document's first page, whether chosen or not.
    pub number_by_place: bool,
    /// Shrink the page content so the header and footer don't cover it (Acrobat's Appearance
    /// Options): the original content is scaled down evenly into the band the header and footer
    /// leave free, centred across the page. Remove and Update take the scaling away again.
    pub shrink: bool,
    /// What `<<filename>>` shows. `None`: the name the context gives ([`Context::filename`]).
    pub filename: Option<String>,
}

impl Default for HeaderFooter {
    /// Acrobat's defaults: 8 pt black, margins 0.5 in top and bottom, 1 in left and right.
    fn default() -> Self {
        Self {
            text: Default::default(),
            font: added::Family::Helvetica,
            font_size: 8.0,
            color: [0.0; 3],
            underline: false,
            margins: [36.0, 36.0, 72.0, 72.0],
            start_number: 1,
            number_by_place: false,
            shrink: false,
            filename: None,
        }
    }
}

impl HeaderFooter {
    /// The first character [`add_header_footer`] would refuse, because neither the standard
    /// fonts, nor an installed font, nor (for Thai) the Thai face can draw it (#125). Tokens only add ASCII (Bates
    /// prefixes and suffixes are part of the template), so checking the templates, split as
    /// `expand`'s output is, covers every page (and a `\r` that would be drawn is refused too).
    /// The dialog asks this too, so its preview never offers text that applying refuses (#2013).
    pub fn first_undrawable(&self) -> Option<char> {
        let text = self.text.each_ref().map(|t| pdfcraft_fonts::composed(t));
        MarkFont::needed(self.font, text.iter().flat_map(|t| t.lines())).err()
    }

    /// The room the header and the footer take at the top and the bottom of a page, in points:
    /// the margin, the lines of the tallest box, and a clearance of half the font size. A side
    /// without text takes none. This is the room [`HeaderFooter::shrink`] keeps free.
    pub fn bands(&self) -> (f64, f64) {
        let size = self.font_size;
        let line_h = size * 1.2;
        let lines = |boxes: &[String]| boxes.iter().filter(|t| !t.trim().is_empty()).map(|t| t.lines().count().max(1)).max();
        let (header, footer) = self.text.split_at(3);
        // Header lines hang below the top margin (a full line each); the footer's last line sits
        // on the bottom margin, so only its capitals (0.8 of the size) rise above it.
        let top = lines(header).map_or(0.0, |n| self.margins[0] + size + (n - 1) as f64 * line_h + size / 2.0);
        let bottom = lines(footer).map_or(0.0, |n| self.margins[1] + size * 0.8 + (n - 1) as f64 * line_h + size / 2.0);
        (top, bottom)
    }
}

/// The `cm` that shrinks a page's original content (user space) into the band `hf` leaves free,
/// for a page shown `size` (display space) with view matrix `view` (display to user space): an
/// even scale, centred across, the content's bottom on the footer's band.
pub(crate) fn shrink_matrix(hf: &HeaderFooter, size: (f64, f64), view: [f64; 6]) -> Result<[f64; 6], EditError> {
    let (w, h) = size;
    let (top, bottom) = hf.bands();
    let free = h - top - bottom;
    if !(free.is_finite() && free >= 1.0 && w.is_finite() && w > 0.0) {
        return Err(EditError::Invalid("the header and footer margins leave no room for the page content to shrink into".into()));
    }
    let k = free / h;
    let v = kurbo::Affine::new(view);
    let det = v.determinant();
    if !(det.is_finite() && det.abs() > 1e-12) {
        return Err(EditError::Invalid("the page can't be shrunk: its view matrix is degenerate".into()));
    }
    let shrink = kurbo::Affine::new([k, 0.0, 0.0, k, (w - w * k) / 2.0, bottom]);
    // User space to display space, shrink there, and back.
    Ok((v * shrink * v.inverse()).as_coeffs())
}

/// Bates numbers: one number per page, counting on from page to page, drawn as a mark of its own
/// ([`MarkKind::Bates`]) beside any header and footer.
#[derive(Clone, Debug, PartialEq)]
pub struct BatesSettings {
    /// Where: 0 top left, 1 top centre, 2 top right, 3 bottom left, 4 bottom centre, 5 bottom right.
    pub slot: usize,
    /// The least number of digits, filled up with zeros: 3 to 15.
    pub digits: u8,
    /// The number on the first of the pages.
    pub start: i64,
    /// What each page adds to the number before it. A negative one counts down, and stops at 0.
    pub step: i64,
    pub prefix: String,
    pub suffix: String,
    pub font: added::Family,
    pub font_size: f64,
    pub color: Rgb,
    /// Margins in points: top, bottom, left, right (the number's distance from the page edges).
    pub margins: [f64; 4],
    /// Degrees counter-clockwise. The turned number keeps the margins.
    pub angle: f64,
}

impl Default for BatesSettings {
    /// Six digits from 1 at the bottom right, 8 pt black Helvetica, half an inch from the edges.
    fn default() -> Self {
        Self {
            slot: 5,
            digits: 6,
            start: 1,
            step: 1,
            prefix: String::new(),
            suffix: String::new(),
            font: added::Family::Helvetica,
            font_size: 8.0,
            color: [0.0; 3],
            margins: [36.0; 4],
            angle: 0.0,
        }
    }
}

impl BatesSettings {
    /// The number on page `index` (from 0) of the numbered pages: never below 0.
    pub fn value(&self, index: usize) -> i64 {
        let steps = i64::try_from(index).unwrap_or(i64::MAX);
        self.start.saturating_add(self.step.saturating_mul(steps)).max(0)
    }

    /// The text on page `index` (from 0) of the numbered pages.
    pub fn text(&self, index: usize) -> String {
        format_bates_number(self.value(index), self.digits, &self.prefix, &self.suffix)
    }
}

/// `value` as a Bates number: `prefix`, at least `digits` digits (3 to 15; others are brought into
/// that range), `suffix`. A negative value is 0.
pub fn format_bates_number(value: i64, digits: u8, prefix: &str, suffix: &str) -> String {
    let digits = usize::from(digits.clamp(3, 15));
    format!("{prefix}{:0digits$}{suffix}", value.max(0))
}

/// A picture for a background or watermark (Acrobat: Source ▸ File): an XObject already in
/// the document, an image (drawn into a unit square) or a form (a page of a PDF).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MarkSource {
    pub xobject: pdfcraft_cos::ObjRef,
    /// Its natural size in points.
    pub size: (f64, f64),
    /// An image XObject (unit square); otherwise a form whose `/Matrix` maps it to `size`.
    pub image: bool,
}

/// A watermark: text, or a picture from a file (`source`; the text is then ignored).
#[derive(Clone, Debug, PartialEq)]
pub struct Watermark {
    pub text: String,
    pub source: Option<MarkSource>,
    /// Pictures: size relative to the page (1.0 fits the page).
    pub scale: f64,
    /// 0 = fit: about half the page diagonal.
    pub font_size: f64,
    pub color: Rgb,
    /// 0–1.
    pub opacity: f64,
    /// Degrees counter-clockwise (Acrobat's 45° runs from bottom-left to top-right).
    pub rotation: f64,
    /// Draw behind the page content instead of on top.
    pub behind: bool,
    /// Offset of the centre from the page centre, in points (right, up).
    pub offset: [f64; 2],
    /// Repeat the text or picture in a grid over the whole page, turned as `rotation` says. A
    /// `font_size` of 0 (fit) is then a tenth of the page's diagonal, and a picture's `scale` of
    /// 1 still fits the page. `offset` moves the whole grid.
    pub tiled: bool,
    /// The gaps between the copies of a tiled watermark, along and across its text, in points.
    pub tile_spacing: [f64; 2],
    /// Whether it shows on screen and on paper. One without the other makes it an optional
    /// content group with that usage, which viewers and printers follow; neither is refused.
    pub show_on_screen: bool,
    pub show_in_print: bool,
}

impl Watermark {
    /// The first character of a text watermark [`add_watermark`] would refuse, because neither
    /// the standard fonts nor (for Thai) the Thai face can draw it (#125). A picture watermark
    /// draws no text.
    pub fn first_undrawable(&self) -> Option<char> {
        match self.source {
            Some(_) => None,
            None => self.text.trim().lines().find_map(first_undrawable_in_line),
        }
    }
}

impl Default for Watermark {
    fn default() -> Self {
        Self {
            text: String::new(),
            source: None,
            scale: 0.5,
            font_size: 0.0,
            color: [0.6, 0.6, 0.6],
            opacity: 0.5,
            rotation: 45.0,
            behind: false,
            offset: [0.0; 2],
            tiled: false,
            tile_spacing: [120.0, 120.0],
            show_on_screen: true,
            show_in_print: true,
        }
    }
}

/// A background behind the page content: a solid colour, or a picture from a file.
#[derive(Clone, Debug, PartialEq)]
pub struct Background {
    pub color: Rgb,
    pub opacity: f64,
    pub source: Option<MarkSource>,
    /// Pictures: size relative to the page (1.0 fits the page).
    pub scale: f64,
    /// Replace a white backdrop the page paints itself, which would hide the background
    /// ([`backdrop`](crate::backdrop)). Removing the background turns it back on where that is
    /// still safe ([`backdrops_left_off`](crate::backdrops_left_off) are the pages where it isn't).
    pub replace_backdrop: bool,
}

impl Default for Background {
    /// A light yellow that still reads as a colour on screen (a near-white default looked as if
    /// nothing had happened).
    fn default() -> Self {
        Self { color: [1.0, 0.95, 0.7], opacity: 1.0, source: None, scale: 1.0, replace_backdrop: true }
    }
}

/// Drawing a picture mark: fitted to the page at `scale`, centred (plus `offset`), turned by
/// `rotation` degrees. Returns the content and the resource name it uses.
pub(crate) fn picture(src: &MarkSource, page: (f64, f64), scale: f64, rotation: f64, offset: [f64; 2]) -> String {
    let (w, h) = page;
    let (sw, sh) = (src.size.0.max(0.01), src.size.1.max(0.01));
    let k = (w / sw).min(h / sh) * if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
    let (dw, dh) = (sw * k, sh * k);
    let (s, c) = rotation.to_radians().sin_cos();
    let (cx, cy) = (w / 2.0 + offset[0], h / 2.0 + offset[1]);
    // Centre, rotate, then place the picture's box (unit square for images).
    let place = if src.image {
        format!("{} 0 0 {} {} {} cm", n(dw), n(dh), n(-dw / 2.0), n(-dh / 2.0))
    } else {
        format!("{} 0 0 {} {} {} cm", n(k), n(k), n(-dw / 2.0), n(-dh / 2.0))
    };
    format!("{} {} {} {} {} {} cm\n{place}\n/PCPic{} Do\n", n(c), n(s), n(-s), n(c), n(cx), n(cy), src.xobject.num)
}

/// Register a mark picture in the page's own resources (`/PCPic<num>`).
pub(crate) fn add_picture_resource(doc: &mut Document, page: &pdfcraft_model::Page, src: &MarkSource) -> Result<(), EditError> {
    let p = doc.get(page.obj).as_dict().cloned().unwrap_or_default();
    let mut res = p.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_default();
    let mut xo = res.get(b"XObject").map(|x| doc.resolve(x)).and_then(|x| x.as_dict().cloned()).unwrap_or_default();
    xo.set(format!("PCPic{}", src.xobject.num).into_bytes(), Object::Ref(src.xobject));
    res.set(b"XObject".to_vec(), Object::Dict(xo));
    doc.update_dict(page.obj, |d| d.set(b"Resources".to_vec(), Object::Dict(res)))?;
    Ok(())
}

/// Values tokens need that come from outside the document.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Context {
    /// Today's date: (year, month 1–12, day 1–31).
    pub date: (i64, u32, u32),
    /// The document's file name, for `<<filename>>`.
    pub filename: Option<String>,
}

// Model-derived transforms can contain tiny scale factors; retain their PDF decimal precision.
pub(crate) fn matrix_number(value: f64) -> String {
    let mut bytes = Vec::new();
    pdfcraft_cos::serialize(&Object::Real(value), &mut bytes);
    String::from_utf8_lossy(&bytes).into_owned()
}

pub(crate) fn n(v: f64) -> String {
    let s = format!("{:.3}", if v.abs() < 5e-4 { 0.0 } else { v });
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}

pub(crate) fn rgb(c: Rgb) -> String {
    let c = c.map(|x| x.clamp(0.0, 1.0));
    format!("{} {} {} rg", n(c[0]), n(c[1]), n(c[2]))
}

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

/// Expand `<<…>>` tokens for page `index` (0-based within the range) of `count`.
pub fn expand(template: &str, page_number: u32, count: usize, bates: u64, cx: &Context) -> String {
    let (y, m, d) = cx.date;
    let mut out = String::new();
    let mut rest = template;
    while let Some(start) = rest.find("<<") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find(">>") else {
            out.push_str(&rest[start..]);
            return out;
        };
        let token = &after[..end];
        let p = page_number;
        let value = match token {
            "1" => p.to_string(),
            "n" => count.to_string(),
            "1 of n" => format!("{p} of {count}"),
            "1/n" => format!("{p}/{count}"),
            "Page 1" => format!("Page {p}"),
            "Page 1 of n" => format!("Page {p} of {count}"),
            "m/d" => format!("{m}/{d}"),
            "m/d/yy" => format!("{m}/{d}/{:02}", y.rem_euclid(100)),
            "m/d/yyyy" => format!("{m}/{d}/{y}"),
            "mm/dd/yy" => format!("{m:02}/{d:02}/{:02}", y.rem_euclid(100)),
            "mm/dd/yyyy" => format!("{m:02}/{d:02}/{y}"),
            "d/m/yy" => format!("{d}/{m}/{:02}", y.rem_euclid(100)),
            "d/m/yyyy" => format!("{d}/{m}/{y}"),
            "dd/mm/yyyy" => format!("{d:02}/{m:02}/{y}"),
            "d.m.yy" => format!("{d}.{m}.{:02}", y.rem_euclid(100)),
            "d.m.yyyy" => format!("{d}.{m}.{y}"),
            "dd.mm.yy" => format!("{d:02}.{m:02}.{:02}", y.rem_euclid(100)),
            "dd.mm.yyyy" => format!("{d:02}.{m:02}.{y}"),
            "yyyy-mm-dd" => format!("{y}-{m:02}-{d:02}"),
            "yyyy/mm/dd" => format!("{y}/{m:02}/{d:02}"),
            "yyyy/m/d" => format!("{y}/{m}/{d}"),
            "filename" => cx.filename.clone().unwrap_or_default(),
            "mmmm d, yyyy" => format!("{} {d}, {y}", MONTHS[(m.clamp(1, 12) - 1) as usize]),
            t if t.starts_with("Bates Number") => {
                // Bates Number#digits#start#prefix#suffix (start is applied by the caller).
                let parts: Vec<&str> = t.split('#').collect();
                let digits = parts.get(1).and_then(|d| d.parse::<usize>().ok()).unwrap_or(6).clamp(1, 15);
                format!("{}{:0digits$}{}", parts.get(3).unwrap_or(&""), bates, parts.get(4).unwrap_or(&""))
            }
            _ => {
                // Not a token: emit one `<` and retry, so a later token is still found.
                out.push('<');
                rest = &rest[start + 1..];
                continue;
            }
        };
        out.push_str(&value);
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    out
}

/// The Bates start number in a template (`<<Bates Number#digits#start#…>>`), if any.
pub(crate) fn bates_start(template: &str) -> Option<u64> {
    let i = template.find("<<Bates Number")?;
    let t = &template[i + 2..];
    let t = &t[..t.find(">>")?];
    t.split('#').nth(2).and_then(|s| s.parse().ok()).or(Some(1))
}

#[cfg(test)]
mod expand_tests {
    use super::*;

    #[test]
    fn expand_token_after_extra_angle_brackets() {
        let cx = Context::default();
        assert_eq!(expand("<<<1>>>", 3, 9, 1, &cx), "<3>");
        assert_eq!(expand("<< <<1>>", 3, 9, 1, &cx), "<< 3");
        assert_eq!(expand("<<x>> <<1>>", 3, 9, 1, &cx), "<<x>> 3");
    }
}
