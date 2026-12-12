//! Fonts installed on this computer, for completing a document font whose embedded subset lacks
//! a letter.
//!
//! A PDF usually embeds only the glyphs its text used. A letter typed later that the subset
//! lacks is drawn with the *same* font when it is installed here (matched by its PostScript name,
//! or by its family and style once the subset tag and the usual `PS`/`MT` suffixes are left
//! out), and otherwise with the closest installed font of the same kind (serif, sans-serif or
//! monospaced; bold and italic kept). Either way the face is embedded, so the saved file needs
//! no installed font to show it again.
//!
//! The index reads only each file's table directory and its `name`, `OS/2`, `head` and `post`
//! tables, once per process ([`InstalledFonts::system`]); a face's program is read only when an
//! edit needs it. Font collections (`.ttc`), variable fonts and faces whose `OS/2` `fsType`
//! forbids editable embedding (restricted, preview & print, bitmap only) are left out, as
//! [`crate::embedding::validate`] refuses them.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

/// What kind of letters a face has, for choosing a stand-in of the same kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FontClass {
    Serif,
    Sans,
    Mono,
    /// Script, decorative and symbol faces: never chosen as a stand-in.
    Other,
}

/// One installed font file.
#[derive(Clone, Debug, PartialEq)]
pub struct InstalledFace {
    pub path: PathBuf,
    /// The typographic family ("Times New Roman").
    pub family: String,
    /// The style name ("Bold Italic").
    pub style: String,
    /// The PostScript name ("TimesNewRomanPS-BoldItalicMT").
    pub postscript: String,
    pub weight: u16,
    pub bold: bool,
    pub italic: bool,
    pub class: FontClass,
}

impl InstalledFace {
    /// The font program, read once and kept for the rest of the run.
    pub fn bytes(&self) -> Option<Arc<Vec<u8>>> {
        type Programs = Mutex<HashMap<PathBuf, Option<Arc<Vec<u8>>>>>;
        static CACHE: OnceLock<Programs> = OnceLock::new();
        let cache = CACHE.get_or_init(Default::default);
        if let Some(found) = cache.lock().ok().and_then(|c| c.get(&self.path).cloned()) {
            return found;
        }
        let read = std::fs::read(&self.path).ok().filter(|b| b.len() <= 16 << 20 && crate::embedding::validate(b).is_ok()).map(Arc::new);
        if let Ok(mut c) = cache.lock() {
            c.insert(self.path.clone(), read.clone());
        }
        read
    }
}

/// How an installed face stands in for a document font.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Match {
    /// The same font (family and style) as the document's.
    Same,
    /// Another font of the same kind.
    Other,
}

/// The fonts installed on this computer that may be embedded.
#[derive(Clone, Debug, Default)]
pub struct InstalledFonts {
    faces: Vec<InstalledFace>,
}

/// The usual font folders of this system.
pub fn installed_directories() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if cfg!(target_os = "macos") {
        let mut dirs = vec![PathBuf::from("/System/Library/Fonts"), PathBuf::from("/Library/Fonts")];
        dirs.extend(home.map(|h| h.join("Library/Fonts")));
        dirs
    } else if cfg!(windows) {
        let mut dirs: Vec<PathBuf> = std::env::var_os("WINDIR").map(|p| PathBuf::from(p).join("Fonts")).into_iter().collect();
        dirs.extend(std::env::var_os("LOCALAPPDATA").map(|l| PathBuf::from(l).join("Microsoft/Windows/Fonts")));
        dirs
    } else {
        let mut dirs = vec![PathBuf::from("/usr/share/fonts"), PathBuf::from("/usr/local/share/fonts")];
        if let Some(home) = home {
            dirs.extend([home.join(".local/share/fonts"), home.join(".fonts")]);
        }
        dirs
    }
}

/// Folder entries looked at in one scan, and how deep it goes.
const MAX_ENTRIES: usize = 50_000;
const MAX_DEPTH: usize = 8;

impl InstalledFonts {
    /// The fonts in this system's font folders, scanned the first time it is asked for.
    pub fn system() -> Arc<InstalledFonts> {
        static SYSTEM: OnceLock<Arc<InstalledFonts>> = OnceLock::new();
        SYSTEM
            .get_or_init(|| {
                if cfg!(target_arch = "wasm32") {
                    return Arc::new(InstalledFonts::default());
                }
                Arc::new(InstalledFonts::scan(&installed_directories()))
            })
            .clone()
    }

    /// The embeddable faces under `roots` (links followed, each file once).
    pub fn scan(roots: &[PathBuf]) -> InstalledFonts {
        let mut pending: Vec<(PathBuf, usize)> = roots.iter().map(|r| (r.clone(), 0)).collect();
        let mut seen = std::collections::HashSet::new();
        let mut faces = Vec::new();
        let mut entries = 0usize;
        while let Some((path, depth)) = pending.pop() {
            entries += 1;
            if entries > MAX_ENTRIES {
                break;
            }
            let Ok(real) = path.canonicalize() else { continue };
            if !seen.insert(real.clone()) {
                continue;
            }
            let Ok(meta) = std::fs::metadata(&real) else { continue };
            if meta.is_dir() {
                if depth < MAX_DEPTH
                    && let Ok(children) = std::fs::read_dir(&real)
                {
                    let mut children: Vec<PathBuf> = children.filter_map(Result::ok).map(|e| e.path()).collect();
                    children.sort();
                    pending.extend(children.into_iter().rev().map(|p| (p, depth + 1)));
                }
            } else if meta.is_file()
                && meta.len() <= 16 << 20
                && font_extension(&real)
                && let Some(face) = read_face(&real)
            {
                faces.push(face);
            }
        }
        faces.sort_by(|a, b| a.family.cmp(&b.family).then(a.postscript.cmp(&b.postscript)).then(a.path.cmp(&b.path)));
        faces.dedup_by(|a, b| a.postscript == b.postscript && a.family == b.family && a.style == b.style);
        InstalledFonts { faces }
    }

    /// Every face, by family.
    pub fn faces(&self) -> &[InstalledFace] {
        &self.faces
    }

    pub fn is_empty(&self) -> bool {
        self.faces.is_empty()
    }

    /// The faces that may stand in for the document font `base_font` (its `/BaseFont`, subset
    /// tag and all), drawn `bold` and `italic`, best first: the same font first (by PostScript
    /// name, then by family and style), then fonts of the same kind (`class`), those made to
    /// the same measure as the document's (Liberation Serif for Times New Roman) before the
    /// rest. Faces of another kind, or script and symbol faces, are never offered.
    pub fn candidates(&self, base_font: &str, bold: bool, italic: bool, class: FontClass) -> Vec<(&InstalledFace, Match)> {
        let wanted_ps = key(strip_subset_tag(base_font));
        let wanted_family = family_key(base_font);
        let group = metric_group(&wanted_family);
        let mut same: Vec<(u32, &InstalledFace)> = Vec::new();
        let mut other: Vec<(u32, &InstalledFace)> = Vec::new();
        for face in &self.faces {
            let style = style_distance(face, bold, italic);
            if !wanted_ps.is_empty() && key(&face.postscript) == wanted_ps {
                same.push((0, face));
            } else if !wanted_family.is_empty() && key(&face.family) == wanted_family {
                if style == 0 {
                    same.push((1 + weight_distance(face, bold), face));
                } else {
                    // The family in another style is still nearer than another family.
                    other.push((style * 20 + weight_distance(face, bold), face));
                }
            } else if face.class == class && class != FontClass::Other {
                let fkey = key(&face.family);
                let in_group = group.is_some() && metric_group(&fkey) == group;
                let preferred = PREFERRED.iter().position(|(c, name)| *c == class && key(name) == fkey).map_or(100, |p| p as u32);
                let rank = 10_000 + if in_group { 0 } else { 1_000 } + style * 200 + preferred * 20 + weight_distance(face, bold);
                other.push((rank, face));
            }
        }
        same.sort_by_key(|(rank, _)| *rank);
        other.sort_by_key(|(rank, _)| *rank);
        same.into_iter().map(|(_, f)| (f, Match::Same)).chain(other.into_iter().map(|(_, f)| (f, Match::Other))).collect()
    }

    /// Like [`Self::candidates`], but when `preferred_family` is set, installed faces matching
    /// that family or PostScript name (closest weight/slant first) are tried first before the
    /// automatic matches.
    pub fn candidates_with_fallback(
        &self,
        base_font: &str,
        bold: bool,
        italic: bool,
        class: FontClass,
        preferred_family: Option<&str>,
    ) -> Vec<(&InstalledFace, Match)> {
        let Some(preferred_name) = preferred_family.map(str::trim).filter(|s| !s.is_empty()) else {
            return self.candidates(base_font, bold, italic, class);
        };
        let wanted_pref = key(preferred_name);
        let wanted_base = family_key(base_font);
        let mut preferred: Vec<(u32, &InstalledFace, Match)> = Vec::new();
        for face in &self.faces {
            if key(&face.family) == wanted_pref || key(&face.postscript) == wanted_pref {
                let style = style_distance(face, bold, italic);
                let rank = style * 20 + weight_distance(face, bold);
                let kind = if !wanted_base.is_empty() && key(&face.family) == wanted_base && style == 0 { Match::Same } else { Match::Other };
                preferred.push((rank, face, kind));
            }
        }
        preferred.sort_by_key(|(rank, _, _)| *rank);
        let mut out: Vec<(&InstalledFace, Match)> = preferred.into_iter().map(|(_, f, m)| (f, m)).collect();
        for (face, matched) in self.candidates(base_font, bold, italic, class) {
            if !out.iter().any(|(existing, _)| existing.path == face.path) {
                out.push((face, matched));
            }
        }
        out
    }
}

/// Well-known faces, best first within their kind, for a stand-in when no face is made to the
/// document font's measure.
const PREFERRED: &[(FontClass, &str)] = &[
    (FontClass::Serif, "Liberation Serif"),
    (FontClass::Serif, "Tinos"),
    (FontClass::Serif, "Times New Roman"),
    (FontClass::Serif, "DejaVu Serif"),
    (FontClass::Serif, "Noto Serif"),
    (FontClass::Serif, "Georgia"),
    (FontClass::Sans, "Liberation Sans"),
    (FontClass::Sans, "Arimo"),
    (FontClass::Sans, "Arial"),
    (FontClass::Sans, "DejaVu Sans"),
    (FontClass::Sans, "Noto Sans"),
    (FontClass::Sans, "Verdana"),
    (FontClass::Mono, "Liberation Mono"),
    (FontClass::Mono, "Cousine"),
    (FontClass::Mono, "Courier New"),
    (FontClass::Mono, "DejaVu Sans Mono"),
    (FontClass::Mono, "Noto Sans Mono"),
];

/// Families made to the same widths: a letter from one sits in a word of another without
/// changing its length.
fn metric_group(family: &str) -> Option<u8> {
    const GROUPS: &[(u8, &[&str])] = &[
        (1, &["times", "timesnewroman", "timesroman", "tinos", "liberationserif", "nimbusroman", "nimbusromno9l", "texgyretermes"]),
        (2, &["arial", "helvetica", "arimo", "liberationsans", "nimbussans", "nimbussansl", "texgyreheros"]),
        (3, &["courier", "couriernew", "cousine", "liberationmono", "nimbusmono", "nimbusmonops", "texgyrecursor"]),
    ];
    GROUPS.iter().find(|(_, names)| names.contains(&family)).map(|(g, _)| *g)
}

/// How far `face` is from the wanted style: 0 the same, more for each of bold and italic missed.
fn style_distance(face: &InstalledFace, bold: bool, italic: bool) -> u32 {
    u32::from(face.bold != bold) * 2 + u32::from(face.italic != italic)
}

/// How far the face's weight is from the one wanted (700 bold, else 400), in hundreds.
fn weight_distance(face: &InstalledFace, bold: bool) -> u32 {
    u32::from(face.weight.abs_diff(if bold { 700 } else { 400 }) / 100)
}

/// `ABCDEF+Arial` → `Arial`.
fn strip_subset_tag(name: &str) -> &str {
    let b = name.as_bytes();
    if b.get(6) == Some(&b'+') && b.get(..6).is_some_and(|t| t.iter().all(u8::is_ascii_uppercase)) { name.get(7..).unwrap_or(name) } else { name }
}

/// Letters and digits, lower case.
fn key(name: &str) -> String {
    name.chars().filter(char::is_ascii_alphanumeric).flat_map(char::to_lowercase).collect()
}

/// A font name's family, for comparing a PDF's `/BaseFont` with an installed family:
/// `ABCDEF+TimesNewRomanPS-BoldMT`, `TimesNewRoman,Bold`, `TimesNewRomanPSMT` and
/// `Times New Roman` are all `timesnewroman`; `ArialMT` and `Arial-BoldItalicMT` are `arial`.
pub fn family_key(name: &str) -> String {
    let name = strip_subset_tag(name);
    let family = name.split([',', '-']).next().unwrap_or(name);
    let mut k = key(family);
    for suffix in ["psmt", "mt", "ps"] {
        if k.len() > suffix.len() + 2
            && let Some(rest) = k.strip_suffix(suffix)
        {
            k = rest.to_owned();
            break;
        }
    }
    // Style words run on without a separator (`TimesNewRomanBold`).
    loop {
        let before = k.len();
        for word in ["bolditalic", "boldoblique", "bold", "italic", "oblique", "regular"] {
            if k.len() > word.len() + 2
                && let Some(rest) = k.strip_suffix(word)
            {
                k = rest.to_owned();
            }
        }
        if k.len() == before {
            break;
        }
    }
    k
}

fn font_extension(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("ttf") || e.eq_ignore_ascii_case("otf"))
}

/// The tables of one font file the index reads, at most this long each.
const MAX_TABLE: u32 = 1 << 20;

/// Reads the face's names, style and kind from its tables, or `None` for a file that can't be
/// embedded (a collection, a variable font, no outlines, an `fsType` that forbids it).
fn read_face(path: &Path) -> Option<InstalledFace> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut head = [0u8; 12];
    file.read_exact(&mut head).ok()?;
    let version = u32::from_be_bytes([head[0], head[1], head[2], head[3]]);
    if !matches!(version, 0x0001_0000 | 0x4F54_544F | 0x7472_7565) {
        return None;
    }
    let count = usize::from(u16::from_be_bytes([head[4], head[5]]));
    if count == 0 || count > 256 {
        return None;
    }
    let mut dir = vec![0u8; count * 16];
    file.read_exact(&mut dir).ok()?;
    let mut tables: HashMap<[u8; 4], (u32, u32)> = HashMap::new();
    for rec in dir.as_chunks::<16>().0 {
        let tag = [rec[0], rec[1], rec[2], rec[3]];
        let offset = u32::from_be_bytes([rec[8], rec[9], rec[10], rec[11]]);
        let length = u32::from_be_bytes([rec[12], rec[13], rec[14], rec[15]]);
        tables.insert(tag, (offset, length));
    }
    if tables.contains_key(b"fvar") || !(tables.contains_key(b"glyf") || tables.contains_key(b"CFF ")) {
        return None;
    }
    let mut table = |tag: &[u8; 4]| -> Option<Vec<u8>> {
        let (offset, length) = *tables.get(tag)?;
        if length > MAX_TABLE {
            return None;
        }
        file.seek(SeekFrom::Start(u64::from(offset))).ok()?;
        let mut data = vec![0u8; length as usize];
        file.read_exact(&mut data).ok()?;
        Some(data)
    };
    let os2 = table(b"OS/2")?;
    let name = table(b"name")?;
    let head_table = table(b"head");
    let post = table(b"post");
    let u16_at = |d: &[u8], at: usize| d.get(at..at + 2).map(|b| u16::from_be_bytes([b[0], b[1]]));
    let fs_type = u16_at(&os2, 8)?;
    if fs_type & (0x0002 | 0x0004 | 0x0200) != 0 {
        return None;
    }
    let weight = u16_at(&os2, 4).unwrap_or(400);
    let family_class = u16_at(&os2, 30).unwrap_or(0) >> 8;
    let panose: Vec<u8> = os2.get(32..42).map(<[u8]>::to_vec).unwrap_or_default();
    let selection = u16_at(&os2, 62).unwrap_or(0);
    let mac_style = head_table.as_deref().and_then(|h| u16_at(h, 44)).unwrap_or(0);
    let fixed = post.as_deref().and_then(|p| p.get(12..16)).is_some_and(|b| b != [0, 0, 0, 0]);
    let names = read_names(&name);
    let family = names.get(&16).or_else(|| names.get(&1)).cloned()?;
    let style = names.get(&17).or_else(|| names.get(&2)).cloned().unwrap_or_default();
    let postscript = names.get(&6).cloned().unwrap_or_else(|| family.replace(' ', ""));
    let lower_style = style.to_ascii_lowercase();
    let bold = weight >= 600 || selection & 0x20 != 0 || mac_style & 1 != 0;
    let italic =
        selection & 0x01 != 0 || selection & 0x200 != 0 || mac_style & 2 != 0 || lower_style.contains("italic") || lower_style.contains("oblique");
    let class = classify(&family, family_class, &panose, fixed);
    Some(InstalledFace { path: path.to_path_buf(), family, style, postscript, weight, bold, italic, class })
}

/// The face's kind, from its name first (most reliable), then its `OS/2` family class and PANOSE.
fn classify(family: &str, family_class: u16, panose: &[u8], fixed: bool) -> FontClass {
    let lower = family.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| lower.contains(w));
    if has(&["symbol", "emoji", "dingbat", "wingding", "webding", "music", "math", "icons", "awesome"]) {
        return FontClass::Other;
    }
    if fixed || has(&["mono", "courier", "consol", "code"]) || panose.get(3) == Some(&9) && panose.first() == Some(&2) {
        return FontClass::Mono;
    }
    if has(&["sans", "arial", "helvetica", "verdana", "tahoma", "gothic", "grotesk", "arimo"]) {
        return FontClass::Sans;
    }
    if has(&["serif", "times", "roman", "georgia", "garamond", "book", "tinos", "palatino", "cambria", "minion"]) {
        return FontClass::Serif;
    }
    if has(&["script", "hand", "brush", "comic", "dancing"]) {
        return FontClass::Other;
    }
    match (panose.first().copied(), panose.get(1).copied(), family_class) {
        (Some(2), Some(11..=13), _) | (_, _, 8) => FontClass::Sans,
        (Some(2), Some(2..=10), _) | (_, _, 1..=5 | 7) => FontClass::Serif,
        (Some(3..=5), _, _) | (_, _, 9..=12) => FontClass::Other,
        // Most faces that say nothing are plain sans-serif text faces.
        _ => FontClass::Sans,
    }
}

/// The English (or else first readable) names of a `name` table, by name ID.
fn read_names(table: &[u8]) -> HashMap<u16, String> {
    let u16_at = |at: usize| table.get(at..at + 2).map(|b| u16::from_be_bytes([b[0], b[1]]));
    let mut out: HashMap<u16, (u8, String)> = HashMap::new();
    let (Some(count), Some(storage)) = (u16_at(2), u16_at(4)) else { return HashMap::new() };
    for i in 0..usize::from(count) {
        let rec = 6 + i * 12;
        let (Some(platform), Some(encoding), Some(language), Some(id), Some(length), Some(offset)) =
            (u16_at(rec), u16_at(rec + 2), u16_at(rec + 4), u16_at(rec + 6), u16_at(rec + 8), u16_at(rec + 10))
        else {
            break;
        };
        if !matches!(id, 1 | 2 | 6 | 16 | 17) {
            continue;
        }
        let start = usize::from(storage) + usize::from(offset);
        let Some(bytes) = table.get(start..start + usize::from(length)) else { continue };
        let (rank, text) = match (platform, encoding) {
            (3, 0 | 1 | 10) => {
                let units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|c| u16::from_be_bytes(*c)).collect();
                (if language == 0x409 { 0 } else { 2 }, String::from_utf16_lossy(&units))
            }
            (0, _) => {
                let units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|c| u16::from_be_bytes(*c)).collect();
                (1, String::from_utf16_lossy(&units))
            }
            (1, 0) => (if language == 0 { 1 } else { 3 }, bytes.iter().map(|b| char::from(*b)).collect()),
            _ => continue,
        };
        let text = text.trim().to_owned();
        if text.is_empty() || text.len() > 128 {
            continue;
        }
        if out.get(&id).is_none_or(|(r, _)| rank < *r) {
            out.insert(id, (rank, text));
        }
    }
    out.into_iter().map(|(id, (_, t))| (id, t)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assets() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts")
    }

    #[test]
    fn pdf_font_names_lose_their_tag_suffixes_and_style() {
        for name in [
            "ABCDEF+TimesNewRomanPS-BoldMT",
            "TimesNewRoman,Bold",
            "TimesNewRomanPSMT",
            "Times New Roman",
            "TQNPFG+TimesNewRoman",
            "TimesNewRomanBold",
        ] {
            assert_eq!(family_key(name), "timesnewroman", "{name}");
        }
        assert_eq!(family_key("XQLNXU+ArialMT"), "arial");
        assert_eq!(family_key("Arial-BoldItalicMT"), "arial");
        assert_eq!(family_key("Inter-Regular"), "inter");
        assert_eq!(family_key("Calibri"), "calibri");
    }

    #[test]
    fn the_repository_faces_are_indexed_with_their_names_style_and_kind() {
        let fonts = InstalledFonts::scan(&[assets()]);
        let inter = fonts.faces().iter().find(|f| f.postscript == "Inter-Regular").expect("Inter Regular is indexed");
        assert_eq!((inter.family.as_str(), inter.bold, inter.italic, inter.class), ("Inter", false, false, FontClass::Sans));
        let semibold = fonts.faces().iter().find(|f| f.postscript == "Inter-SemiBold").expect("Inter SemiBold is indexed");
        assert!(semibold.bold, "weight 600 counts as bold");
        let mono = fonts.faces().iter().find(|f| f.family.contains("JetBrains")).expect("JetBrains Mono is indexed");
        assert_eq!(mono.class, FontClass::Mono);
        assert!(inter.bytes().is_some_and(|b| crate::embedding::covers(&b, "şğİı")));
    }

    #[test]
    fn the_same_font_comes_first_then_the_same_kind_never_another_kind() {
        let fonts = InstalledFonts::scan(&[assets()]);
        let found = fonts.candidates("ABCDEF+Inter-Regular", false, false, FontClass::Sans);
        assert_eq!(found.first().map(|(f, m)| (f.postscript.as_str(), *m)), Some(("Inter-Regular", Match::Same)));
        let bold = fonts.candidates("ABCDEF+Inter,Bold", true, false, FontClass::Sans);
        assert_eq!(bold.first().map(|(f, m)| (f.postscript.as_str(), *m)), Some(("Inter-SemiBold", Match::Same)), "the bold face of the family");
        let other = fonts.candidates("ABCDEF+FrutigerLT-Roman", false, false, FontClass::Sans);
        assert!(other.iter().all(|(f, m)| *m == Match::Other && f.class == FontClass::Sans), "{other:?}");
        assert_eq!(other.first().map(|(f, _)| f.postscript.as_str()), Some("Inter-Regular"), "the regular face before the bold one");
        let serif = fonts.candidates("ABCDEF+Garamond", false, false, FontClass::Serif);
        assert!(serif.is_empty(), "no serif face in the repository's fonts: {serif:?}");
        let mono = fonts.candidates("Courier", false, false, FontClass::Mono);
        assert_eq!(mono.first().map(|(f, m)| (f.class, *m)), Some((FontClass::Mono, Match::Other)));
    }
}
