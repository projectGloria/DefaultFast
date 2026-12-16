//! Fuzzy, case-insensitive, prefix-boosted matching. All haystacks are lowercased at index
//! time; per keystroke we lowercase the query once and score without allocating.
use crate::model::Index;

/// Higher is better; 0 = no match. Tiers: exact > prefix > word-boundary substring >
/// inner substring > subsequence (fuzzy, gap-penalized). Within a tier, shorter / earlier wins.
pub fn score(text: &str, query: &str) -> i32 {
    if query.is_empty() {
        return 0;
    }
    if text == query {
        return 100_000;
    }
    if text.starts_with(query) {
        return 90_000 - text.len().min(1000) as i32;
    }
    if let Some(pos) = text.find(query) {
        // `pos > 0` here (prefix handled above), so a previous char exists.
        let boundary = text[..pos].chars().next_back().is_none_or(|c| !c.is_alphanumeric());
        return if boundary { 80_000 } else { 60_000 } - pos.min(1000) as i32 - text.len().min(1000) as i32 / 4;
    }
    // Subsequence ("ntpd" -> notepad): must start at a word start and stay compact (at most
    // one skipped char per query char, plus one). Otherwise "vlc" matches
    // "Equalizer APO De(v)ice Se(l)e(c)tor" and fuzzy results drown the real ones.
    let qlen = query.chars().count() as i32;
    if qlen < 2 {
        return 0;
    }
    let first = query.chars().next().unwrap_or_default();
    let mut prev_alnum = false;
    let mut best = 0;
    for (start, c) in text.char_indices() {
        let word_start = !prev_alnum;
        prev_alnum = c.is_alphanumeric();
        if c != first || !word_start {
            continue;
        }
        let mut q = query.chars().skip(1);
        let mut want = q.next();
        let (mut span, mut run, mut best_run) = (1i32, 1i32, 1i32);
        for c in text[start + c.len_utf8()..].chars() {
            let Some(w) = want else { break };
            span += 1;
            if span > qlen * 2 + 1 {
                break;
            }
            if c == w {
                run += 1;
                best_run = best_run.max(run);
                want = q.next();
            } else {
                run = 0;
            }
        }
        if want.is_none() && span <= qlen * 2 + 1 {
            best = best.max(10_000 + best_run * 50 - (span - qlen) * 20);
        }
    }
    best
}

/// Best of the primary field (name / extension) and the secondary search text; primary
/// matches get a bonus so "vlc" ranks the VLC program above a file type mentioning VLC.
fn best(primary: &str, secondary: &str, q: &str) -> i32 {
    let p = score(primary, q);
    let s = score(secondary, q);
    if p > 0 {
        p + 5_000
    } else {
        s
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Program,
    FileType,
    Protocol,
}

#[derive(Default, Debug)]
pub struct Results {
    pub programs: Vec<(usize, i32)>,
    pub file_types: Vec<(usize, i32)>,
    pub protocols: Vec<(usize, i32)>,
}

pub const MAX_PER_GROUP: usize = 40;

/// Lowercases the query and strips a leading dot/space; "." alone stays (matches extensions).
pub fn normalize(query: &str) -> String {
    let q = query.trim().to_lowercase();
    if q.len() > 1 {
        q.trim_start_matches('.').to_owned()
    } else {
        q
    }
}

struct Concept {
    aliases: &'static [&'static str],
    extensions: &'static [&'static str],
    protocols: &'static [&'static str],
    keywords: &'static [&'static str],
}

const CONCEPTS: &[Concept] = &[
    Concept {
        aliases: &[
            "song", "songs", "soundtrack", "soundtracks", "ost", "music", "audio", "sound", "sounds",
            "track", "tracks", "album", "podcast", "podcasts", "voice", "ringtone", "playlist",
            "playlists", "lossless", "mp3", "melody", "beat", "beats",
        ],
        extensions: &[
            ".mp3", ".flac", ".wav", ".m4a", ".aac", ".ogg", ".opus", ".wma", ".aiff", ".aif",
            ".alac", ".ape", ".wv", ".mid", ".midi", ".m3u", ".m3u8", ".pls", ".amr", ".ac3",
            ".dts", ".mka", ".weba",
        ],
        protocols: &[],
        keywords: &["audio", "music", "sound", "playlist", "midi"],
    },
    Concept {
        aliases: &[
            "video", "videos", "movie", "movies", "film", "films", "cinema", "clip", "clips",
            "footage", "anime", "series", "episode", "subtitle", "subtitles", "captions",
        ],
        extensions: &[
            ".mp4", ".mkv", ".avi", ".mov", ".wmv", ".webm", ".m4v", ".flv", ".mpg", ".mpeg",
            ".ts", ".m2ts", ".mts", ".3gp", ".vob", ".ogv", ".rmvb", ".asf", ".divx", ".f4v",
            ".m2t", ".mp4v", ".mk3d", ".srt", ".ass", ".ssa", ".vtt", ".sub",
        ],
        protocols: &[],
        keywords: &["video", "movie", "subtitle", "avchd"],
    },
    Concept {
        aliases: &[
            "photo", "photos", "picture", "pictures", "pic", "pics", "image", "images", "img",
            "wallpaper", "screenshot", "screenshots", "drawing", "art", "artwork", "graphic",
            "graphics", "icon", "icons", "vector", "raw", "camera", "meme", "memes",
        ],
        extensions: &[
            ".png", ".jpg", ".jpeg", ".webp", ".gif", ".bmp", ".svg", ".ico", ".tif", ".tiff",
            ".heic", ".heif", ".avif", ".jfif", ".psd", ".ai", ".eps", ".raw", ".cr2", ".cr3",
            ".nef", ".arw", ".dng", ".tga", ".dds", ".exr", ".hdr", ".xcf", ".cur",
        ],
        protocols: &[],
        keywords: &["image", "photo", "picture", "bitmap", "icon", "vector", "graphic"],
    },
    Concept {
        aliases: &[
            "code", "coding", "source", "source code", "programming", "dev", "developer",
            "script", "scripts", "config", "configuration", "markup", "shader", "database",
        ],
        extensions: &[
            ".rs", ".py", ".js", ".mjs", ".cjs", ".ts", ".tsx", ".jsx", ".c", ".h", ".cpp",
            ".cc", ".cxx", ".hpp", ".cs", ".java", ".kt", ".go", ".rb", ".php", ".swift", ".lua",
            ".zig", ".dart", ".scala", ".r", ".pl", ".html", ".htm", ".css", ".scss", ".less",
            ".vue", ".svelte", ".json", ".jsonc", ".yaml", ".yml", ".toml", ".xml", ".ini",
            ".cfg", ".conf", ".env", ".sql", ".sh", ".bash", ".ps1", ".bat", ".cmd", ".md",
            ".markdown", ".diff", ".patch", ".cmake", ".gradle", ".proto", ".graphql", ".glsl",
            ".hlsl", ".wgsl",
        ],
        protocols: &[],
        keywords: &["source", "script", "json", "yaml", "xml", "stylesheet", "shader", "sql"],
    },
    Concept {
        aliases: &[
            "document", "documents", "doc", "docs", "text", "note", "notes", "writing", "essay",
            "paper", "letter", "resume", "cv", "report", "office", "word", "readme", "log", "logs",
        ],
        extensions: &[
            ".pdf", ".docx", ".doc", ".txt", ".rtf", ".odt", ".md", ".markdown", ".log", ".tex",
            ".wpd", ".pages", ".xps", ".oxps",
        ],
        protocols: &[],
        keywords: &["document", "word", "text", "rich text", "latex"],
    },
    Concept {
        aliases: &[
            "spreadsheet", "spreadsheets", "sheet", "sheets", "excel", "table", "tables",
            "csv", "workbook",
        ],
        extensions: &[".xlsx", ".xls", ".xlsm", ".xlsb", ".csv", ".tsv", ".ods", ".numbers"],
        protocols: &[],
        keywords: &["spreadsheet", "worksheet", "excel", "comma separated"],
    },
    Concept {
        aliases: &["presentation", "presentations", "slide", "slides", "deck", "powerpoint", "ppt", "keynote"],
        extensions: &[".pptx", ".ppt", ".pptm", ".ppsx", ".pps", ".odp", ".key"],
        protocols: &[],
        keywords: &["presentation", "powerpoint", "slide"],
    },
    Concept {
        aliases: &["book", "books", "ebook", "ebooks", "novel", "comic", "comics", "manga", "kindle", "reader"],
        extensions: &[".epub", ".pdf", ".mobi", ".azw", ".azw3", ".fb2", ".djvu", ".cbz", ".cbr", ".cb7", ".cbt"],
        protocols: &[],
        keywords: &["ebook", "epub", "comic", "kindle"],
    },
    Concept {
        aliases: &[
            "archive", "archives", "compressed", "zip", "unzip", "extract", "rar", "tar",
            "disk", "disk image", "iso", "installer",
        ],
        extensions: &[
            ".zip", ".7z", ".rar", ".tar", ".gz", ".tgz", ".bz2", ".xz", ".zst", ".cab", ".iso",
            ".img", ".vhd", ".vhdx", ".wim", ".dmg", ".msi", ".msix",
        ],
        protocols: &[],
        keywords: &["archive", "compressed", "zip", "disk image"],
    },
    Concept {
        aliases: &["font", "fonts", "typeface", "typography"],
        extensions: &[".ttf", ".otf", ".woff", ".woff2", ".ttc", ".fon", ".eot"],
        protocols: &[],
        keywords: &["font", "truetype", "opentype"],
    },
    Concept {
        aliases: &["3d", "model", "models", "mesh", "cad", "blender", "3d print"],
        extensions: &[
            ".obj", ".fbx", ".stl", ".gltf", ".glb", ".blend", ".3ds", ".dae", ".ply", ".step",
            ".stp", ".dwg", ".dxf", ".3mf", ".usd", ".usdz",
        ],
        protocols: &[],
        keywords: &["3d", "cad", "mesh", "stereolithography"],
    },
    Concept {
        aliases: &["web", "website", "browser", "internet", "link", "links", "url", "webpage", "browse", "surf"],
        extensions: &[".html", ".htm", ".mhtml", ".mht", ".url", ".xhtml"],
        protocols: &["http", "https", "ftp"],
        keywords: &["html", "web", "browser", "hyperlink"],
    },
    Concept {
        aliases: &["email", "emails", "mail", "inbox", "calendar", "invite", "contact", "contacts"],
        extensions: &[".eml", ".msg", ".mbox", ".ics", ".vcf"],
        protocols: &["mailto", "webcal"],
        keywords: &["email", "mail", "calendar", "vcard"],
    },
    Concept {
        aliases: &["torrent", "torrents", "magnet", "p2p"],
        extensions: &[".torrent"],
        protocols: &["magnet"],
        keywords: &["torrent", "bittorrent"],
    },
];

fn match_concepts(q: &str) -> Vec<(&'static Concept, u8)> {
    let mut hits = Vec::new();
    let tokens: Vec<&str> = q.split_whitespace().collect();
    for c in CONCEPTS {
        let mut strength = 0u8;
        for &alias in c.aliases {
            if alias == q || (tokens.len() > 1 && tokens.contains(&alias)) {
                strength = 2;
                break;
            }
            if q.len() >= 3 && alias.starts_with(q) {
                strength = strength.max(1);
            }
        }
        if strength > 0 {
            hits.push((c, strength));
        }
    }
    hits
}

/// Fills `out` (reused between keystrokes) with the top matches per group.
pub fn run(index: &Index, query: &str, out: &mut Results) {
    out.programs.clear();
    out.file_types.clear();
    out.protocols.clear();
    let q = normalize(query);
    if q.is_empty() {
        return;
    }
    if q == "." {
        for (i, _) in index.file_types.iter().enumerate().take(MAX_PER_GROUP) {
            out.file_types.push((i, 90_000 - i as i32));
        }
        return;
    }
    // A query that starts with "." is clearly about file types; skip program noise.
    let wants_ext = query.trim_start().starts_with('.');
    let concepts = if wants_ext { Vec::new() } else { match_concepts(&q) };
    if !wants_ext {
        for (i, p) in index.programs.iter().enumerate() {
            let direct = best(&p.search_name, &p.search, &q);
            let mut semantic = 0;
            for &(c, strength) in &concepts {
                let count = p
                    .supports
                    .iter()
                    .filter(|sp| c.extensions.contains(&sp.target.as_str()) || c.protocols.contains(&sp.target.as_str()))
                    .count();
                let threshold = if c.extensions.len() + c.protocols.len() <= 2 { 1 } else { 2 };
                if count >= threshold {
                    let base = if strength == 2 { 45_000 } else { 35_000 };
                    semantic = semantic.max(base + count.min(30) as i32 * 200);
                }
            }
            let s = direct.max(semantic);
            if s > 0 {
                // Programs that can actually be made default for something rank first.
                out.programs.push((i, s + if p.supports.is_empty() { 0 } else { 2_000 }));
            }
        }
        for (i, p) in index.protocols.iter().enumerate() {
            let direct = best(&p.name, &p.search, &q);
            let mut semantic = 0;
            for &(c, strength) in &concepts {
                if let Some(idx) = c.protocols.iter().position(|&pr| pr == p.name) {
                    let base = if strength == 2 { 75_000 } else { 55_000 };
                    semantic = semantic.max(base - idx as i32 * 50);
                }
            }
            let s = direct.max(semantic);
            if s > 0 {
                out.protocols.push((i, s));
            }
        }
    }
    for (i, t) in index.file_types.iter().enumerate() {
        let direct = best(&t.search_name, &t.search, &q);
        let mut semantic = 0;
        for &(c, strength) in &concepts {
            if let Some(idx) = c.extensions.iter().position(|&ext| ext == t.ext) {
                let base = if strength == 2 { 75_000 } else { 55_000 };
                semantic = semantic.max(base - idx as i32 * 50);
            } else if c.keywords.iter().any(|&kw| t.search.contains(kw)) {
                semantic = semantic.max(if strength == 2 { 40_000 } else { 30_000 });
            }
        }
        let s = direct.max(semantic);
        if s > 0 {
            out.file_types.push((i, s));
        }
    }
    for v in [&mut out.programs, &mut out.file_types, &mut out.protocols] {
        // Partial sort: only the top MAX_PER_GROUP need ordering.
        if v.len() > MAX_PER_GROUP {
            v.select_nth_unstable_by(MAX_PER_GROUP, |a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
            v.truncate(MAX_PER_GROUP);
        }
        v.sort_unstable_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    }
}

/// Group display order: the group whose best hit is strongest goes first.
pub fn group_order(r: &Results) -> [Kind; 3] {
    let top = |v: &Vec<(usize, i32)>| v.first().map(|x| x.1).unwrap_or(i32::MIN);
    let mut kinds = [(Kind::Program, top(&r.programs)), (Kind::FileType, top(&r.file_types)), (Kind::Protocol, top(&r.protocols))];
    kinds.sort_by(|a, b| b.1.cmp(&a.1));
    [kinds[0].0, kinds[1].0, kinds[2].0]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{FileType, Program, Protocol};

    #[test]
    fn tiers() {
        assert!(score("bat", "bat") > score("batch file", "bat"));
        assert!(score("batch file", "bat") > score("windows batch file", "bat"));
        assert!(score("windows batch file", "bat") > score("acrobat", "bat"));
        assert!(score("acrobat", "bat") > score("b-a-t", "bat"));
        assert_eq!(score("equalizer apo device selector", "vlc"), 0, "fuzzy must be compact and word-anchored");
        assert!(score("b-a-t", "bat") > 0);
        assert_eq!(score("pdf", "bat"), 0);
        assert_eq!(score("bxxxxxxxxxxxxaxxxxxxxxxt", "bat"), 0, "mostly gaps");
        assert!(score("türkçe 文件", "文件") > 0);
        assert!(score("türkçe pdf", "pdf") > score("türkçepdf", "pdf"), "UTF-8 word boundary vs inner match");
        assert!(score("notepad++", "ntpd") > 0, "subsequence");
        assert!(score("vlc media player", "vlc") > score("video lan client", "vlc"));
    }

    fn index() -> Index {
        let mut vlc = Program { name: "VLC media player".into(), exe: "C:\\VLC\\vlc.exe".into(), ..Default::default() };
        vlc.add_support(".mp4", "VLC.mp4");
        vlc.reindex();
        let mut np = Program { name: "Notepad++".into(), exe: "C:\\npp\\notepad++.exe".into(), ..Default::default() };
        np.reindex();
        let ft = |ext: &str, friendly: &str| FileType {
            ext: ext.into(),
            friendly: friendly.into(),
            search_name: ext[1..].into(),
            search: format!("{} {}", &ext[1..], friendly.to_lowercase()),
        };
        Index {
            programs: vec![np, vlc],
            file_types: vec![ft(".vlc", "VLC playlist"), ft(".pdf", "PDF Document"), ft(".bat", "Windows Batch File")],
            protocols: vec![Protocol { name: "vlc".into(), friendly: "VLC".into(), search: "vlc vlc".into() }],
            complete: true,
        }
    }

    #[test]
    fn grouped_results() {
        let idx = index();
        let mut r = Results::default();
        run(&idx, "VLC", &mut r);
        assert_eq!(r.programs[0].0, 1, "VLC program found case-insensitively");
        assert_eq!(idx.file_types[r.file_types[0].0].ext, ".vlc");
        assert_eq!(r.protocols.len(), 1);

        run(&idx, ".pd", &mut r);
        assert!(r.programs.is_empty(), "dot queries are file-type only");
        assert_eq!(idx.file_types[r.file_types[0].0].ext, ".pdf");

        run(&idx, ".", &mut r);
        assert!(r.programs.is_empty() && !r.file_types.is_empty(), "bare dot lists file types");

        run(&idx, "notepad", &mut r);
        assert_eq!(idx.programs[r.programs[0].0].name, "Notepad++");

        run(&idx, "zzzz", &mut r);
        assert!(r.programs.is_empty() && r.file_types.is_empty() && r.protocols.is_empty());
    }

    #[test]
    fn exact_extension_beats_friendly_name_match() {
        let idx = index();
        let mut r = Results::default();
        run(&idx, "bat", &mut r);
        assert_eq!(idx.file_types[r.file_types[0].0].ext, ".bat");
        assert_eq!(group_order(&r)[0], Kind::FileType);
    }

    #[test]
    fn semantic_concepts_match_everyday_words() {
        let ft = |ext: &str, friendly: &str| FileType {
            ext: ext.into(),
            friendly: friendly.into(),
            search_name: ext[1..].into(),
            search: format!("{} {}", &ext[1..], friendly.to_lowercase()),
        };
        let mut vlc = Program { name: "VLC media player".into(), exe: "C:\\VLC\\vlc.exe".into(), ..Default::default() };
        vlc.add_support(".mp3", "VLC.mp3");
        vlc.add_support(".flac", "VLC.flac");
        vlc.add_support(".mp4", "VLC.mp4");
        vlc.add_support(".mkv", "VLC.mkv");
        vlc.reindex();

        let idx = Index {
            programs: vec![vlc],
            file_types: vec![
                ft(".mp3", "MP3 Format Sound"),
                ft(".flac", "FLAC Audio"),
                ft(".mp4", "MP4 Video"),
                ft(".mkv", "Matroska Video"),
                ft(".rs", "Rust Source File"),
                ft(".py", "Python File"),
                ft(".png", "PNG Image"),
                ft(".html", "Chrome HTML Document"),
                ft(".eml", "Email Message"),
            ],
            protocols: vec![
                Protocol { name: "https".into(), friendly: "URL:HyperText Transfer Protocol".into(), search: "https".into() },
                Protocol { name: "mailto".into(), friendly: "URL:MailTo Protocol".into(), search: "mailto".into() },
            ],
            complete: true,
        };
        let mut r = Results::default();

        for q in ["song", "soundtrack"] {
            run(&idx, q, &mut r);
            let exts: Vec<&str> = r.file_types.iter().map(|&(i, _)| idx.file_types[i].ext.as_str()).collect();
            assert!(exts.contains(&".mp3") && exts.contains(&".flac"), "{q}: {exts:?}");
            assert_eq!(exts[0], ".mp3");
            assert_eq!(r.programs.len(), 1, "{q} should also surface VLC");
        }

        for q in ["movie", "film"] {
            run(&idx, q, &mut r);
            let exts: Vec<&str> = r.file_types.iter().map(|&(i, _)| idx.file_types[i].ext.as_str()).collect();
            assert!(exts.contains(&".mp4") && exts.contains(&".mkv"), "{q}: {exts:?}");
        }

        run(&idx, "code", &mut r);
        let code_exts: Vec<&str> = r.file_types.iter().map(|&(i, _)| idx.file_types[i].ext.as_str()).collect();
        assert!(code_exts.contains(&".rs") && code_exts.contains(&".py"));

        run(&idx, "photo", &mut r);
        assert_eq!(idx.file_types[r.file_types[0].0].ext, ".png");

        run(&idx, "browser", &mut r);
        assert!(r.protocols.iter().any(|&(i, _)| idx.protocols[i].name == "https"));
        assert!(r.file_types.iter().any(|&(i, _)| idx.file_types[i].ext == ".html"));

        run(&idx, "email", &mut r);
        assert!(r.protocols.iter().any(|&(i, _)| idx.protocols[i].name == "mailto"));
        assert!(r.file_types.iter().any(|&(i, _)| idx.file_types[i].ext == ".eml"));
    }
}
