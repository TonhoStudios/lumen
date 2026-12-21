#![forbid(unsafe_code)]

//! Fonts of the operating system that draw what no page font and no built-in face can:
//! CJK ideographs, kana and Hangul, emoji, and other scripts.
//!
//! As in mainstream browsers, a character that every font of the cascade lacks is drawn
//! with an installed system font that has it. Applications turn this on with
//! [`enable_system_fallback_fonts`]; it is off by default, so library users and tests render
//! the same on every machine.
//!
//! Each candidate font is read only the first time a character needs it, and stays loaded
//! for the process. The candidates are fixed file names in the system font folders, tried
//! in order for the kind of character: never a path a page chooses. A candidate that is
//! missing, unreadable or malformed is skipped (logged once at low severity).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use lumen_error::{record, ErrorTier, Subsystem};
use lumen_limits::ResourceLimits;

use crate::{FontInner, FontLink, RasterCache};

/// The largest system font file read (CJK collections reach 20 MiB).
const MAX_SYSTEM_FONT_BYTES: usize = 64 * 1024 * 1024;
/// Folder levels searched below a system font folder (Linux nests by vendor and format).
const MAX_SCAN_DEPTH: usize = 4;
/// Folder entries looked at while searching, in total.
const MAX_SCAN_ENTRIES: usize = 20_000;

/// The kind of character a fallback is chosen for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Script {
    Emoji,
    Hangul,
    Cjk,
    Other,
}

fn script_of(ch: char) -> Script {
    match ch as u32 {
        0x1F000..=0x1FAFF | 0x2600..=0x27BF | 0x2B00..=0x2BFF => Script::Emoji,
        0x1100..=0x11FF | 0x3130..=0x318F | 0xA960..=0xA97F | 0xAC00..=0xD7FF => Script::Hangul,
        0x2E80..=0x2FFF
        | 0x3000..=0x312F
        | 0x3190..=0x9FFF
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE4F
        | 0xFF00..=0xFFEF
        | 0x20000..=0x3FFFF => Script::Cjk,
        _ => Script::Other,
    }
}

/// Candidate file names, best first, for each kind of character.
#[cfg(target_os = "windows")]
fn candidates(script: Script) -> &'static [&'static str] {
    const CJK: &[&str] = &[
        "msyh.ttc",
        "YuGothR.ttc",
        "malgun.ttf",
        "simsun.ttc",
        "msgothic.ttc",
    ];
    match script {
        Script::Emoji => &["seguiemj.ttf", "seguisym.ttf"],
        Script::Hangul => &["malgun.ttf", "msyh.ttc", "YuGothR.ttc"],
        Script::Cjk => CJK,
        Script::Other => &[
            "segoeui.ttf",
            "seguisym.ttf",
            "Nirmala.ttc",
            "LeelawUI.ttf",
            "ebrima.ttf",
            "gadugi.ttf",
            "arial.ttf",
            "msyh.ttc",
        ],
    }
}

#[cfg(not(target_os = "windows"))]
fn candidates(script: Script) -> &'static [&'static str] {
    const CJK: &[&str] = &[
        "NotoSansCJK-Regular.ttc",
        "NotoSansCJKsc-Regular.otf",
        "NotoSansCJKjp-Regular.otf",
        "NotoSansSC-Regular.otf",
        "wqy-microhei.ttc",
        "wqy-zenhei.ttc",
        "DroidSansFallbackFull.ttf",
        "DroidSansFallback.ttf",
    ];
    match script {
        Script::Emoji => &[
            "NotoEmoji-Regular.ttf",
            "NotoEmoji[wght].ttf",
            "Symbola.ttf",
            "DejaVuSans.ttf",
        ],
        Script::Hangul => &[
            "NotoSansCJK-Regular.ttc",
            "NotoSansCJKkr-Regular.otf",
            "NanumGothic.ttf",
            "UnDotum.ttf",
            "DroidSansFallbackFull.ttf",
        ],
        Script::Cjk => CJK,
        Script::Other => &[
            "DejaVuSans.ttf",
            "NotoSans-Regular.ttf",
            "LiberationSans-Regular.ttf",
            "FreeSans.ttf",
            "NotoSansCJK-Regular.ttc",
            "DroidSansFallbackFull.ttf",
        ],
    }
}

/// The system font folders.
fn system_font_dirs() -> Vec<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        let root = std::env::var_os("SystemRoot")
            .map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
        vec![root.join("Fonts")]
    }
    #[cfg(not(target_os = "windows"))]
    {
        vec![
            PathBuf::from("/usr/share/fonts"),
            PathBuf::from("/usr/local/share/fonts"),
        ]
    }
}

/// Reads a system font file by name, or gives `None` when there is none.
pub type SystemFontReader = Box<dyn Fn(&str) -> Option<Vec<u8>> + Send + Sync>;

/// Where system font files come from.
enum Source {
    /// Searched for in these folders.
    Folders(Vec<PathBuf>, OnceLock<HashMap<String, PathBuf>>),
    /// Read by someone else, such as the host of a sandboxed content process.
    Reader(SystemFontReader),
}

/// System fonts, loaded as characters need them.
pub(crate) struct SystemFallback {
    source: Source,
    /// Loaded fonts by file name; `None` for one that could not be used.
    loaded: Mutex<HashMap<&'static str, Option<&'static FontLink>>>,
    limits: ResourceLimits,
}

impl SystemFallback {
    pub(crate) fn new(dirs: Vec<PathBuf>) -> Self {
        Self::with_source(Source::Folders(dirs, OnceLock::new()))
    }

    fn with_source(source: Source) -> Self {
        Self {
            source,
            loaded: Mutex::new(HashMap::new()),
            limits: system_font_limits(),
        }
    }

    /// The first candidate system font that has a glyph for `ch`, with that glyph.
    pub(crate) fn glyph_for(&self, ch: char) -> Option<(&'static FontLink, u16)> {
        candidates(script_of(ch)).iter().find_map(|&name| {
            let link = self.font(name)?;
            let glyph = link.glyph_id(ch);
            (glyph != 0).then_some((link, glyph))
        })
    }

    fn font(&self, name: &'static str) -> Option<&'static FontLink> {
        let mut loaded = self
            .loaded
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(found) = loaded.get(name) {
            return *found;
        }
        let link = self.load(name);
        loaded.insert(name, link);
        link
    }

    fn load(&self, name: &str) -> Option<&'static FontLink> {
        let bytes = match &self.source {
            Source::Folders(dirs, files) => read_from_folders(dirs, files, name)?,
            Source::Reader(read) => read(name)?,
        };
        match crate::ttf::parse_ttf(&bytes, &self.limits) {
            Ok(data) => {
                let link = FontLink {
                    inner: Arc::new(FontInner {
                        data,
                        limits: self.limits,
                        cache: Mutex::new(RasterCache::default()),
                    }),
                    ranges: Arc::from([]),
                    bold: false,
                    oblique: false,
                };
                // Loaded once per process and kept for it, like the fonts of the system.
                Some(Box::leak(Box::new(link)))
            }
            Err(err) => {
                skipped(name, err.code);
                None
            }
        }
    }
}

/// Reads the candidate `name` from the system font folders `dirs`, searched once.
fn read_from_folders(
    dirs: &[PathBuf],
    files: &OnceLock<HashMap<String, PathBuf>>,
    name: &str,
) -> Option<Vec<u8>> {
    let files = files.get_or_init(|| {
        let mut files = HashMap::new();
        let mut budget = MAX_SCAN_ENTRIES;
        for dir in dirs {
            scan(dir, 0, &mut budget, &mut files);
        }
        files
    });
    let path = files.get(&name.to_ascii_lowercase())?;
    match read_bounded(path) {
        Ok(bytes) => Some(bytes),
        Err(reason) => {
            skipped(name, &reason);
            None
        }
    }
}

/// Whether `name` is one of the system fonts a fallback may use.
fn is_candidate(name: &str) -> bool {
    [Script::Emoji, Script::Hangul, Script::Cjk, Script::Other]
        .into_iter()
        .any(|script| candidates(script).contains(&name))
}

/// Limits for system fonts: larger files and glyph sets than web fonts (CJK faces hold
/// tens of thousands of glyphs, emoji outlines many points), still bounded.
fn system_font_limits() -> ResourceLimits {
    ResourceLimits {
        max_font_bytes: MAX_SYSTEM_FONT_BYTES,
        max_font_glyphs: usize::from(u16::MAX),
        max_glyph_points: 65_535,
        max_glyph_contours: 4_096,
        ..ResourceLimits::default()
    }
}

fn scan(dir: &Path, depth: usize, budget: &mut usize, files: &mut HashMap<String, PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if *budget == 0 {
            return;
        }
        *budget -= 1;
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            if depth < MAX_SCAN_DEPTH {
                scan(&path, depth + 1, budget, files);
            }
        } else if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            files.entry(name.to_ascii_lowercase()).or_insert(path);
        }
    }
}

fn read_bounded(path: &Path) -> Result<Vec<u8>, String> {
    let size = std::fs::metadata(path)
        .map_err(|_| "unreadable".to_string())?
        .len();
    if size > MAX_SYSTEM_FONT_BYTES as u64 {
        return Err("larger than the system font limit".to_string());
    }
    std::fs::read(path).map_err(|_| "unreadable".to_string())
}

fn skipped(name: &str, reason: &str) {
    let _ = record(
        ErrorTier::Low,
        Subsystem::Font,
        "SYSTEM_FONT_SKIPPED",
        format!("system fallback font {name} was not used: {reason}"),
    );
}

static ACTIVE: OnceLock<SystemFallback> = OnceLock::new();

/// Lets characters that no font of a page can draw use the installed fonts of the operating
/// system (CJK, emoji and other scripts), as browsers do. Call it once at startup; it reads
/// nothing until a character needs a fallback.
pub fn enable_system_fallback_fonts() {
    let _ = ACTIVE.set(SystemFallback::new(system_font_dirs()));
}

/// Like [`enable_system_fallback_fonts`], with font files read by `reader` instead of from
/// the system folders: a sandboxed content process asks its host. `reader` is called once
/// per font name, with one of the fixed candidate names only.
pub fn enable_system_fallback_fonts_from(reader: SystemFontReader) {
    let _ = ACTIVE.set(SystemFallback::with_source(Source::Reader(reader)));
}

/// Whether this process uses system fallback fonts read from the system folders, so it can
/// share them with the content processes it hosts.
#[must_use]
pub fn system_fallback_fonts_enabled() -> bool {
    ACTIVE
        .get()
        .is_some_and(|active| matches!(active.source, Source::Folders(..)))
}

/// The file of the system fallback font `name`, for a host to send to a content process.
/// Gives `None` unless system fallback fonts are on here and `name` is one of the fixed
/// candidate names, so a content process can read no other file.
#[must_use]
pub fn system_fallback_font_bytes(name: &str) -> Option<Vec<u8>> {
    if !is_candidate(name) {
        return None;
    }
    match &ACTIVE.get()?.source {
        Source::Folders(dirs, files) => read_from_folders(dirs, files, name),
        Source::Reader(_) => None,
    }
}

/// The system fallback for `ch`, when system fallback fonts are on.
pub(crate) fn active_glyph_for(ch: char) -> Option<(&'static FontLink, u16)> {
    ACTIVE.get()?.glyph_for(ch)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn characters_are_sorted_by_the_fonts_that_draw_them() {
        assert_eq!(script_of('中'), Script::Cjk);
        assert_eq!(script_of('あ'), Script::Cjk);
        assert_eq!(script_of('한'), Script::Hangul);
        assert_eq!(script_of('😀'), Script::Emoji);
        assert_eq!(script_of('☕'), Script::Emoji);
        assert_eq!(script_of('א'), Script::Other);
    }

    /// A TrueType font whose glyph 1, a square, draws `ch`.
    fn font_with(ch: char) -> Vec<u8> {
        use crate::tests::{
            assemble_sfnt, encode_simple_square_glyph, make_head, make_hhea, make_maxp, write_i16,
            write_u16, write_u32,
        };
        let code = u16::try_from(ch as u32).unwrap();
        let mut cmap = Vec::new();
        for v in [0u16, 1, 3, 1] {
            write_u16(&mut cmap, v);
        }
        write_u32(&mut cmap, 12);
        for v in [4u16, 32, 0, 4, 4, 1, 0, code, 0xFFFF, 0, code, 0xFFFF] {
            write_u16(&mut cmap, v);
        }
        write_i16(&mut cmap, (1 - i32::from(code)) as i16);
        write_i16(&mut cmap, 1);
        write_u16(&mut cmap, 0);
        write_u16(&mut cmap, 0);
        let square = encode_simple_square_glyph(0, 0, 800, 800);
        let mut loca = Vec::new();
        write_u32(&mut loca, 0);
        write_u32(&mut loca, 0);
        write_u32(&mut loca, u32::try_from(square.len()).unwrap());
        let mut hmtx = Vec::new();
        for _ in 0..2 {
            write_u16(&mut hmtx, 1000);
            write_i16(&mut hmtx, 0);
        }
        assemble_sfnt(vec![
            (*b"head", make_head(1000, 1)),
            (*b"hhea", make_hhea(880, -120, 0, 2)),
            (*b"maxp", make_maxp(2)),
            (*b"cmap", cmap),
            (*b"hmtx", hmtx),
            (*b"loca", loca),
            (*b"glyf", square),
        ])
    }

    /// `font` as the only face of a TrueType collection.
    fn collection_of(font: &[u8]) -> Vec<u8> {
        const HEADER: u32 = 16;
        let mut out = b"ttcf".to_vec();
        out.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        out.extend_from_slice(&1u32.to_be_bytes());
        out.extend_from_slice(&HEADER.to_be_bytes());
        let mut face = font.to_vec();
        let tables = usize::from(u16::from_be_bytes([face[4], face[5]]));
        for table in 0..tables {
            let at = 12 + table * 16 + 8;
            let offset = u32::from_be_bytes(face[at..at + 4].try_into().unwrap()) + HEADER;
            face[at..at + 4].copy_from_slice(&offset.to_be_bytes());
        }
        out.extend(face);
        out
    }

    #[test]
    fn system_fonts_draw_what_page_fonts_lack() {
        let _logs = lumen_error::ScopedThreadLogDir::new_temp("system_fallback_found");
        let dir = std::env::temp_dir().join(format!("lumen-system-fonts-{}", std::process::id()));
        let nested = dir.join("vendor").join("cjk");
        std::fs::create_dir_all(&nested).unwrap();
        // The best CJK candidate is a collection; a broken emoji candidate is skipped.
        let cjk_name = candidates(Script::Cjk)[0];
        std::fs::write(nested.join(cjk_name), collection_of(&font_with('中'))).unwrap();
        let emoji_name = candidates(Script::Emoji)[0];
        std::fs::write(dir.join(emoji_name), b"not a font").unwrap();
        let fallback = SystemFallback::new(vec![dir.clone()]);

        let (link, glyph) = fallback.glyph_for('中').expect("the CJK font draws it");
        assert_eq!(glyph, 1);
        assert_eq!(link.inner.data.units_per_em, 1000);
        // A character the font lacks, and one whose fonts are broken, get none.
        assert!(fallback.glyph_for('国').is_none());
        assert!(fallback.glyph_for('😀').is_none());
        // The same font is reused.
        let (again, _) = fallback.glyph_for('中').unwrap();
        assert!(std::ptr::eq(link, again));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nested_collections_are_rejected() {
        let _logs = lumen_error::ScopedThreadLogDir::new_temp("nested_collection");
        let nested = collection_of(&collection_of(&font_with('中')));
        assert!(crate::Font::from_ttf_bytes(&nested, &ResourceLimits::default()).is_err());
        let single = collection_of(&font_with('中'));
        let font = crate::Font::from_ttf_bytes(&single, &ResourceLimits::default()).unwrap();
        assert_eq!(font.glyph_id_for_char('中'), 1);
    }

    #[test]
    fn only_candidate_fonts_are_shared() {
        assert!(is_candidate(candidates(Script::Cjk)[0]));
        assert!(is_candidate(candidates(Script::Emoji)[0]));
        for name in ["../../etc/passwd", "notepad.exe", "", "hosts"] {
            assert!(!is_candidate(name), "{name}");
            assert!(system_fallback_font_bytes(name).is_none());
        }
    }

    #[test]
    fn fonts_can_come_from_a_reader() {
        let _logs = lumen_error::ScopedThreadLogDir::new_temp("system_fallback_reader");
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&asked);
        let cjk = font_with('中');
        let fallback = SystemFallback::with_source(Source::Reader(Box::new(move |name| {
            seen.lock().unwrap().push(name.to_string());
            (name == candidates(Script::Cjk)[0]).then(|| cjk.clone())
        })));
        assert_eq!(fallback.glyph_for('中').map(|(_, g)| g), Some(1));
        assert_eq!(fallback.glyph_for('中').map(|(_, g)| g), Some(1));
        // Each font is asked for once, by candidate name.
        let asked = asked.lock().unwrap();
        assert_eq!(
            asked
                .iter()
                .filter(|n| *n == candidates(Script::Cjk)[0])
                .count(),
            1
        );
        assert!(asked.iter().all(|n| is_candidate(n)));
    }

    #[test]
    fn missing_folders_and_fonts_give_no_fallback() {
        let _logs = lumen_error::ScopedThreadLogDir::new_temp("system_fallback_missing");
        let fallback = SystemFallback::new(vec![PathBuf::from("/nonexistent/lumen-fonts")]);
        assert!(fallback.glyph_for('中').is_none());
        assert!(fallback.glyph_for('😀').is_none());
    }
}
