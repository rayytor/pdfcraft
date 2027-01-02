# Editing existing text and source subsets

In **Edit text and images**, text drawn inside a Form XObject (grouped artwork) is edited
with one click: clicking its text prepares that page in an undoable **Prepare grouped text**
step and opens the paragraph clicked for typing. Nothing is prepared while pages are only
shown or scrolled. A drag still moves the selected group as a whole; a click on grouped
artwork that preparation wouldn't open (a logo, a refused group) selects it as before, and
changes nothing. To select a text group for moving, right-click it. While a paragraph is open
or another edit is waiting, the click selects the group instead, as before; the next click
prepares it. The group's original operators, clip, placement and resources become page
content; shared forms on other pages stay unchanged. Ungroup (the artwork's right-click menu)
draws one placement in place with the same code. Headless callers use `text_prepare`, then
list `text_paragraphs` and call `text_edit`.
This edits existing glyph operators; it adds neither a cover rectangle nor an Add Text box.
Preparation refuses knockout/blended groups, groups that blend in a colour space other than
the page group's (DeviceRGB on a page that names none), forms whose default
colour spaces differ from the page's, tagged forms, forms drawn inside text objects or
unfinished paths, groups whose nested content can't be checked and unreadable content. Forms
that draw only images or vector artwork are left grouped. Decoding is capped at 16 MiB, 64
placements and eight expansion levels per page; text grouped deeper is reported. Unsupported
groups remain intact: `text_prepare` lists each with its reason, and the repair log records
them when the page is prepared. A narrowly fingerprinted legacy THSarabunPSK exporter map can
also be repaired in copied page fonts, only when every glyph the subset kept advances as its
assumed Thai character does; `text_prepare` repairs it also for text that was never grouped,
and the repair log records both preparation and map recovery.

Click a text region in **Edit a PDF → Edit text and images**. One editor contains its
source rows and mixed styles. Embedded TrueType and OpenType/CFF faces are used in memory;
source font programs, colour, size and baseline anchors stay intact. A textless preview
prevents a second copy underneath. The frame shows the live extent as text grows or shrinks.
Rows a text edit doesn't reach keep their original operators, so their kerning, `TJ` word
gaps and glyph widths stay exactly as they were. Only rows whose characters changed, or that
moved because an earlier row wrapped, are rewritten, and formatting a selection rewrites
only the rows it covers. Changing the whole paragraph's formatting, width or position rewrites
every row.

Add Text also opens existing text when it is clicked; a blank-space click starts a new item.
Both text tools retype an added text item with one click. Draft boxes grow to the page edge
before wrapping, and the saved item uses that width. A single visual source row grows across font/style boundaries;
multi-row paragraphs retain their existing wrap width. Retyping uses a preview with only
that added item's old drawing removed, so deleted draft characters do not show underneath.

A subset font contains only some of the original face's glyphs. A new character cannot be
reconstructed from a glyph the PDF does not contain. **Load font…** imports an openly licensed,
embeddable standalone `.ttf` or `.otf` face. **Installed fonts…** discovers eligible user-installed
faces on request, off the UI thread; the document-font menu selects resources already on the
page. Select **Keep source fonts** to preserve each run's original face. A matching full face
completes its subsets automatically, including new Chinese characters. When the PDF itself embeds
the complete program of a paragraph's font (not a subset) and its licence allows editable
embedding, a character the font's encoding can't show is drawn with that same program. A
character no available face has is refused with an error that names it, and a CJK character
without a craft-fonts build says so. Replacement text takes the craft-fonts Japanese faces when
they can draw all of it, and the bundled Inter face (`assets/fonts`) for the Latin, Greek and
Cyrillic letters they lack (Uzbek `қизил`, Kazakh `әже`): that face needs no build input, so
these work in every build, the web one included. Choosing another face
is explicit. Fonts with restricted embedding, unsupported collections, excluded families or
no open-licence declaration are refused. Interface fallback fonts are never exported.

A letter typed into a paragraph that its font object can't show (the PDF embeds a subset that
lacks it, or a standard encoding has no code for it) comes, in this order, from another font
object of the same face on the page, a matching full face (`CRAFT_FONTS_DIR`), the source's own
complete program, **the same font installed on this computer**, **the closest installed font of
the same kind**, and only then the generated Type 3 outlines or a standard PDF font. The installed
font is matched by its PostScript name (`TimesNewRomanPS-BoldMT`), else by family and bold/italic
with the subset tag, `PS`/`MT` suffixes and style words left out (`TimesNewRoman,Bold`,
`TimesNewRomanPSMT` and "Times New Roman" are one family). The closest one keeps the kind (serif,
sans-serif, monospaced: from the name, else the font descriptor's flags), bold and italic, and takes
a font made to the same widths first (Liberation Serif or Tinos for Times New Roman, Liberation
Sans or Arimo for Arial and Helvetica, Liberation Mono or Cousine for Courier). Script, symbol
and decorative faces are never a stand-in. Only the missing letters are drawn with it, at the same
size and baseline; advances come from the installed font. The face is embedded whole (Type 0,
Identity-H, `/ToUnicode`; no subsetter yet, so a Times New Roman adds about 230 KB) and reused by
later edits of the page, also after saving and reopening. Faces whose `OS/2` `fsType` forbids
editable embedding (restricted, preview & print, bitmap only), variable fonts and collections are
skipped; this follows the font's own embedding bits, not the open-licence check that **Load font…**
and **Installed fonts…** apply to fonts a user picks. Each edit reports every stand-in
(`LineEdit::fonts`, `EditNotice::FontSubstitute`, `Document::font_substitutes`): the paragraph's
font, the font used, whether it is the same font from this computer, another installed font or a
built-in one, and the letters. A paragraph whose letters need a stand-in is rewritten by the styled
path, which keeps every other letter in the source font. The standard-font stand-in is now an
object of its own rather than a dictionary inside the page's resources, which `pdffonts` couldn't
list ("xref num not found").

The full selected program, glyph mappings, widths and Unicode text are embedded in the PDF.
Saving and reopening therefore needs no locally installed font. Editing the same text again
reuses the font resource the page already has, and every resource made from one program
shares a single copy of it. The Type 3 fonts generated for Japanese or Hebrew characters the
page's fonts lack are made anew by each edit; after an edit, those nothing on the page shows any
more leave the page's resources, unless some content that could name them can't be read.
Original subset bytes are
preserved. Optional matching faces from `CRAFT_FONTS_DIR` can also complete source subsets;
this works only when that build input actually contains the full face. This change does not
add a font binary or change the release font pin. Fonts shared by releases belong in
`storytold/craft-fonts` under the repository's asset rules.

With **Keep source fonts**, an upright single-style paragraph can combine its source font
with a fallback even when the replacement has no explicit line break (#2750). Characters
the source can draw keep that font and its advances; only missing characters enter the
generated Type 3 fonts, in batches. Wrapping and alignment measure both faces, including
character spacing and horizontal scaling. Explicit family/weight changes and the existing
turned, right-to-left and visual-order paths retain their selection rules. The styled-path
fallback grouping below remains independent of this single-style path.

**Keep source fonts** retains the existing Thai family, weight and point size. For legacy
THSarabunPSK subsets, PdfCraft reconstructs an editor-only Unicode cmap from the PDF's
Unicode and CID-to-glyph maps. HarfRust uses the retained Thai positional glyphs, and the
saved text refers to the original PDF font resources. Several subsets of the same exact
face can supply Thai and punctuation glyphs, including a Thai run whose clusters are split
across subsets, and a subset whose glyph for a character is empty is skipped; Regular and
Bold stay separate. Source font
programs are never modified or replaced. Text settings, including character/word spacing,
horizontal scale, rise, color and paint mode, remain in the PDF text state.

A source subset that lacks a needed contextual glyph produces an error asking for the
complete original face or an explicit replacement. Cross-family replacement requires an
explicit choice. The document-font menu offers **Noto Sans Thai**: pass its `text_fonts`
resource (normally `builtin:thai`) as `text_edit.font_resource` or a range's `font_resource`. This replacement
requires the optional craft-fonts Thai input and currently uses Regular. A matching Noto
subset can still be completed by that same bundled family when it is Regular and upright; a
subset its name or descriptor marks bold or italic needs an explicit replacement.

The bundled variable Thai face is written as bounded Type 3 glyph outlines, with shaped
vowel/tone positions and logical Unicode text, rather than embedded as a static font.
Saved paragraphs can be reopened and edited again without installing a font. Modern Thai
shaping of vowels and tone marks uses the source's GPOS mark positioning (a `mark` or `mkmk` feature in the script and language system the shaper
selects for Thai, not just a GPOS table); GSUB substitution is optional, as specified by
[the OpenType Thai model](https://learn.microsoft.com/en-us/typography/script-development/thai).
Verified legacy Thai PUA fonts use positional substitutions instead of requiring GPOS; their
alternates are used only when each kept one has a mark's zero advance (or, for the two
consonant forms, an advance) and, where the PDF's own map names its character, the character
that alternate stands for. A THSarabunPSK program with its own Thai mark
positioning, such as a complete face loaded with Load font, is shaped by that layout instead,
still in its own codes. One without it takes the legacy path only when every Thai glyph it keeps
is where the legacy glyph order puts it, and is otherwise shaped as an ordinary source font. A
subset needs only the glyphs its new text uses. When no subset can show the new text in its
existing codes, a complete program of the same face and style (one added with Load font, CFF
included) shapes the whole span with its own layout, Latin rows too, rather than the edit being
refused; a Regular program never completes text the source marks bold or italic.
Mixed contextual style runs and dictionary word segmentation remain limited. No font binary
or release pin changes are needed.

When mixed-style text needs outline fallback, characters using the same actual fallback face
share Type 3 fonts, with at most 240 distinct glyphs per font. Adjacent characters with the same
font and source style are written as one run. Latin characters that the source font can encode
stay in it; Japanese serif/sans and weight choices remain separate. More than 240 missing glyphs
use additional fonts; a styled paragraph needing more than 15,360 distinct fallback glyphs is
refused with an error. Unsupported glyphs are refused before fallback objects are written.
This does not expand glyph coverage, shape mixed contextual runs or remove old unused fonts
when editing again. The single-style Keep source fonts path above has its own fallback grouping.

Rewrapped Chinese and Japanese text, which has no spaces between words, may break between any
two characters. A row never begins with closing punctuation, a closing bracket or quote, a small
kana or the prolonged sound mark, and never ends with an opening bracket or quote or a currency
sign before an amount: the line-start and line-end rules of JIS X 4051, as in Unicode line
breaking (UAX #14). Latin words inside such text are not split. Korean and Thai still break only
at spaces.

Text pasted from a browser or a word processor often carries an invisible break instead of a
newline. Every Unicode row break starts a new row: U+2028 LINE SEPARATOR, U+2029 PARAGRAPH
SEPARATOR, U+0085 NEXT LINE, the vertical tab, the form feed and the information separators
(U+001C to U+001E), alongside the carriage return and the newline. These move the text down a
row rather than being looked up in a font, so a paste no longer fails because no face has an
outline for them. Other white space is still written as one space.

Select text within the editor before changing size, colour, font, underline or spacing to
format that selection. Automation supports up to 1024 disjoint UTF-8 byte ranges with the
same properties; invalid or overlapping ranges fail atomically. Untouched source formatting
survives. OpenType shaping uses the selected/source face's substitution and positioning
rules, preserves marks and ligatures, and applies Unicode bidi ordering for a single face.
Each shaped run is one text object: its glyphs are shown in one `TJ` array whose adjustments
place each glyph where shaping put it, and a mark set above or below its letter is raised
with the text rise. Logical text remains available after save/reopen through ToUnicode and ActualText.
Added Arabic text records ActualText per shaped line for copying and searching in typing order.
ActualText already supplies typing order, so the editor preserves it without applying
a second bidi reversal; adjacent visual glyph runs still recover their own reading order.
Only right-to-left ActualText is kept apart this way: left-to-right spans, such as the Latin
ligatures (`fi`, `fl`) Word and Chrome wrap in ActualText mid-word, join their line as before.

A justified paragraph stretches each row but its last to the paragraph's width by widening its
spaces. Word spacing (`Tw`) widens only single-byte code 32, so where the font shows a space with
another code (a composite font, the generated Type 3 fallback) each space is followed by a `TJ`
adjustment instead. A paragraph with several formats in it (a bold phrase, or a line end typed
in it) is justified the same way, row by row.

A justified row keeps a word that typing made a little too wide for it by drawing its word gaps
narrower, each by up to a sixteenth of an em (a quarter of a usual space); a word wider than that
goes to the next row. Not where the text flows around a picture or a run is shaped. The spaces a
row opens with (after a line break typed in front of a space) keep their own width: only the
gaps between words are stretched or squeezed. Typing into a paragraph of several rows redraws
only the rows the edit reaches, whatever the paragraph's fonts.

For headless editing, use `text_font_files` → `text_font_import` → `text_fonts` and pass a
resource to `text_edit.font_resource`. `text_edit.ranges` holds selected range formatting.
`text_edit_layout` accepts resource/ranges too and measures a draft without applying it.
All file inputs respect CLI root confinement; importing a font and applying text are undoable.

On a scanned page, recognised text (Scan & OCR) is an invisible layer over the picture. Edit
text groups it into phrases: words joined by a word space, with a table cell, a tab stop and each
scanned line kept apart. Applying an edit draws the new text visibly in the scan's ink colour (or
the one chosen) and first covers the old words with the paper colour sampled around them. Each
word keeps its position and width, and a longer phrase grows rightwards rather than wrapping.
OCR sizes each word from its own box, so a phrase's words can come out several points apart: the
editor and the rewrite set the whole phrase in one size, the median of its words' sizes.
A text edit covers and redraws only the words it changes: the rest of the line stays the scan, and
a deleted word leaves its gap, because the words after it are pixels. A replacement a little too
wide is squeezed across to fit its place (by up to a quarter); wider than that it takes over the
word it would run into, and new words with nothing to replace take a neighbour.
The whole phrase is redrawn for a change of formatting or a new line, and for a layer whose words
would move without the ones before them. While the phrase is open, the editor still shows all of
it in the layer's Helvetica. The cover is one flat colour, and the text uses the layer's Helvetica, not the scanned typeface.
This applies to any invisible text (rendering mode 3), not just a PdfCraft OCR layer: editing
invisible text, such as another OCR tool's layer, makes the rewritten paragraph visible over a
painted cover in the sampled paper colour. Edit text also groups invisible text differently: its lines never
merge into multi-line paragraphs, and words split at gaps of 0.6 em or more.

Explicit marked paragraph/heading scopes prevent unrelated tagged regions from merging.
Compatible geometry groups untagged content, including runs split across content streams
or equivalent graphics transforms. Geometry cannot infer author intent in every untagged
PDF. Semantic structure-tree preservation, legacy Type 1/Type 3 inline font preview,
font collections/variable-font instances, mixed-font/style contextual runs and complete rotated
layout fidelity still need broader coverage. Do not interpret the passing real-file checks
as a guarantee for every PDF.

Private acceptance tests are opt-in and keep inputs unmodified. They exercise actual Chinese
keyboard insertion/deletion on all four pages, source-face/baseline checks and identical
in-memory renders before and after saving/reopening. Synthetic tests cover full TrueType
mapping, OpenType/CFF, Arabic marks/ligatures/mixed bidi, repeated edits, disjoint styles,
invalid ranges, font selection and root confinement. CLI acceptance repeats insertion/deletion
and two saves/reopens on four pages; independent PDFium checks extraction and rendering.
No private document, font or screenshot
is included in the repository.

## Symbols set in their own frame (InDesign)

InDesign anchors a formula symbol in the middle of a sentence as a small frame of its own, tags
it as a paragraph inside the paragraph (`P > Story > P > Span`), and draws a vector arrow over
it as one small glyph in a text object of its own. Three rules keep such a sentence one
paragraph, and its symbols intact, when it is edited:

- **Glyphs.** A letter the edit leaves alone is written with the glyph code the page drew it
  with, also when the font has a lower code that reads the same ("ϑ" and "θ"). Typed letters
  take the lowest code, as before. Letters only (Latin, Greek, Cyrillic, Armenian), and the
  marks below.
- **Marks.** One small raised glyph that starts over the last letter of the run before it is a
  mark over that letter, not text after it (`over_marks` in `text_regions/grouping.rs`). It
  joins the letter's row, moves and wraps with the letter, keeps its own size and rise, and
  takes no room in the row. Spaces after the letter in its run do not part the two.
- **Tags.** A paragraph element set between the kids of another paragraph, through grouping
  elements only (`Story`, `Sect`, `Div`, `Span`…), is part of that paragraph (`paragraph_of`
  in `text/structure.rs`). One that is its first or last kid is still its own.

Two details of such files the rules lean on. Every space of a body line is a glyph in an
`/ActualText` span of its own: the span's characters have no glyph code, the letters around
them keep theirs, and a space is never drawn in a mark's run (a font without a space glyph
has its spaces drawn by the run beside them). And a subscript starts where its letter ends,
which is a letter spacing before the end of the letter's run: an overlap of up to a tenth of
the smaller size is still "behind" for joining a raised or lowered run to its row.

A font with no space it can show (these files: the space glyph has no Unicode value) has its
spaces rewritten as gaps. Spaces a gap can't tell (before a row's first word, or several
together) get an `/ActualText` span of their own around their gaps, and `interp.rs` reads such a
glyph-less span of spaces back. One span around the whole run is wrong: every reader then
spreads the run's letters evenly over its box, and a cursor stands letters away from its place.

Not covered: a framed symbol that opens or closes its paragraph, and a full stop raised to
stand for a multiplication dot right after a superscript, which comes down to the baseline
when its row is rewritten.

## Small capitals drawn with the capitals (InDesign)

InDesign draws small capitals with a font's capital glyphs at a smaller size and says what they
read as in one of two ways: a font of capitals only (`OptimaLTStd-DemiBold-SC700`) whose
`ToUnicode` reads each capital as its small letter, with `/ActualText` around the ones that are
real capitals; or the body font, with `/ActualText (ummary)` around `(UMMARY)`. Asked letter by
letter, such a font seems to lack letters ("S" reads "s"), and a rewrite drew them in another font
or as small letters. Now:

- A span that only tells its letters' case (one glyph for each character, the same letters) keeps
  each letter's code and place when the page is read, and its own glyphs' width.
- A letter the page drew with the glyph of its other case keeps that glyph through a rewrite
  (`Metrics::stand_in`), and is written back inside an `/ActualText` span of its own
  (`source_show`, by `Metrics::told`).
- A letter typed among small capitals takes its capital's glyph too; a capital the font's text has
  no code for takes the glyph the encoding names; a small letter typed in a font of capitals only
  is drawn with its capital (`Metrics::typed_stand_in`). A letter the subset has no capital of
  still comes from another font, as a small letter.
- A glyph the font reads with white space around (the full stop of a font that also draws leader
  dots reads " .") still writes its character, inside a span that says so; before, pasted text
  with a full stop was drawn in another font.
- A heading drawn twice a little apart (a fake bold) is one line to the check of what a rewrite
  leaves, as it is to the rewrite, which replaces both.
- A row with no font of the row before it and of quite another size (a heading over its byline)
  ends a line of its own (`break_gap`), however full the heading's row is.

- A one-row heading over a ragged column that nearly fills the page (nine tenths of the room up
  to the mirror of the left margin) is typed on up to that mirror (`to_mirrored_margin`), not
  only to the column's widest row: the report's heading ended 11 pt right of the text under it,
  and with a letter deleted and typed again its last word went down a row.

Tests: `small_capitals_tests.rs`, and three in `crates/fonts/src/pdf/tests.rs`.

## Paragraph numbers (automation)

A paragraph's number is its position in a list that is regrouped from geometry on every read,
so an edit that merges two paragraphs, or splits one, moves the others. After `text_paragraphs`
the numbers name the paragraphs *that listing showed*: `text_edit`, `text_edit_layout` and
`page_render`'s `hide_text_block` find the paragraph again by its text and box, so editing paragraph 3 then paragraph 1 still edits the
two the listing showed. A paragraph an edit merged into a neighbour (or changed) is refused, and so is the edited paragraph
itself when the edit merged it into one, with
a message to list the page again, instead of rewriting whichever paragraph took its number
(#2516). The result of an edit names the numbers that are gone in `stale_paragraphs`. Listing
a page again renumbers it. The listings kept are capped (256 pages); once the cap drops
them, a page of an affected document is refused until it is listed again, instead of reading its
numbers as positions. Without a listing, a number is a position in the page's current
paragraphs, as before. The inline editor holds the paragraph a switching click asked for the
same way. What is still missing is an identity that survives save and reopen (design: #2508).

## Table cells (Dokuman)

A PDF has no tables, only lines and text. `Document::table_cells(page)` gives the boxes that the
page's thin drawn lines make (`crates/edit/src/text/cells.rs`): lines that touch are one table,
boxes with no line between them are one cell, and a table that goes on from the page before has
an open first row. Only the page's own content is read, not what is drawn inside a form, and a
cell drawn as one stroked rectangle is not seen yet.

- An editor keeps a cell's text in its cell with it: Dokuman joins no paragraph to one in another
  cell, or to the text around the table, and takes no short text in the cell before for a
  paragraph's number.
- A row is as high as its fullest cell (`row_rise`, used by `move_below`): a paragraph in a cell
  that loses rows, or all of its text, lets what lies under it up only as far as the other cells
  of its row leave room, and an emptied row keeps the height of one row of text. Before, the
  line under the emptied cell went up alone and the row came apart.
- The other way round (`row_fall`): a paragraph that gets higher pushes what lies under it down
  only as far as it comes to reach under the text of the other cells of its row. Enter in a
  one-row cell beside a cell of two rows leaves the row as high as it was.
  The clips the paragraph stands in still grow by all of its new rows (Google Docs clips every
  cell's text to the height it had): the new row was in the file and shown by nothing.
- The gap set between the two paragraphs that Enter makes (`typed_paragraph_gap`) is taken only
  from paragraphs of the same cell: the text of the cell above or below is as far away as the
  table's rows are high, and the new row stood two rows down.

### A table exported from Google Docs

Compared with Google Docs' own result for the same key presses (Dokuman's `bench/docs.py`: every
letter within a point, every table line).

- A list item is one run, `"5.<U+200B> Packing"`: each word is a text object of its own, and the
  gap after the number is made by where the next word is placed, not by spaces. `marker_gap.rs`
  keeps that gap (`inline_marker`: the space after the zero-width space starts well past it), for
  the item's own number, for a new item's number that no source row has ("6." typed under "5."),
  and for a row drawn anew before (its number, the zero-width space and its text are then three
  runs). The row is drawn in two pieces at the gap (`run_end`); each piece takes its width from
  the run's letters.
- The zero-width space is in no font of the file: Google Docs writes a space glyph that the page
  says reads as it (`/ActualText`). A rewrite draws it as an empty glyph of the built-in fallback
  (`is_zero_width_space`), and with a font's own code where a simple font has one. Before, a whole
  installed font was embedded for it and a warning said letters were drawn in another font.
- Not done: a table's rows do not move between pages. The table on a page is one band for
  `push_onward` and `pull_from_next_page` (its lines overlap everything in it), so a row that
  grows at the foot of a page goes under the margin, and room that an emptied cell leaves is not
  filled from the next page. Google Docs moves the rows, and the lines of a row split between
  two pages. Nor is a Google Docs list item outside a table read as a list item
  (`grouping.rs::opens_with_marker` wants a space right after the point).

Tests: in `cells.rs` and `kept_positions_tests.rs` (`google_docs_item`). Measured with Dokuman's
`check-reflow.sh` (edits of table cells in the real program, each saved file compared with
PDFium).
