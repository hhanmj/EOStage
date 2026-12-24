//! A local directory named in the user's message (A1 design §3.1.1, W3g).
//! The host takes it out of the text before anything leaves the machine and
//! keeps it in the run; the model sees [`PLACEHOLDER`] instead and may name it
//! as `{"ref": "message_dir"}` in a create_task's `options.output_root`,
//! which the host resolves back to the directory (`output_dir_source =
//! from_message`, which the gate treats as known, so `auto_approve` may use
//! it without a card: every rule below that cannot be sure of the name
//! takes nothing and leaves the choice to the card).
use crate::permission;

/// The reference the model writes for the message's directory.
pub const REF: &str = "message_dir";
/// What the model sees in place of the directory.
pub const PLACEHOLDER: &str = "[local-reference:message_dir]";

/// Opening quotes and the closing quote each one expects.
const QUOTES: [(char, char); 6] = [
    ('"', '"'),
    ('\'', '\''),
    ('“', '”'),
    ('‘', '’'),
    ('「', '」'),
    ('『', '』'),
];

/// A character an unquoted path can hold: printable ASCII except the regex
/// stops `"'<>|?*` (`[A-Za-z]:\\[^\s"'<>|?*]+`). Whitespace, any non-ASCII
/// character (CJK, `ü`, full-width punctuation) and the stops end it.
fn in_path(c: char) -> bool {
    c.is_ascii_graphic() && !matches!(c, '"' | '\'' | '<' | '>' | '|' | '?' | '*')
}

/// File extensions that make a path a file, not a directory (L4 r9 P2-8,
/// r10 P2-7: `…\aoi.geojson` was taken as the message's directory). A
/// Sentinel `.SAFE` product is a directory and is not listed.
const FILE_EXTENSIONS: [&str; 41] = [
    "geojson", "json", "shp", "shx", "dbf", "prj", "kml", "kmz", "gpkg", "gml", "zip", "7z", "rar",
    "tar", "gz", "tgz", "tif", "tiff", "h5", "he5", "hdf", "nc", "txt", "csv", "tsv", "xml",
    "yaml", "yml", "toml", "ini", "cfg", "log", "md", "pdf", "png", "jpg", "jpeg", "ps1", "py",
    "bat", "exe",
];

/// The path's last segment ends in a known file extension.
fn names_a_file(path: &str) -> bool {
    let name = path.rsplit(['\\', '/']).next().unwrap_or(path);
    name.rsplit_once('.').is_some_and(|(stem, extension)| {
        !stem.is_empty() && FILE_EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str())
    })
}

/// ASCII sentence punctuation that ends a sentence rather than the path.
const TRAILING: [char; 6] = ['.', ',', ';', ':', ')', ']'];

/// Characters that join a name to what follows (`D:\data_数据`): a
/// non-ASCII letter right after one is part of the directory's name.
pub(crate) fn connector(c: char) -> bool {
    matches!(
        c,
        '\\' | '/'
            | '_'
            | '-'
            | '.'
            | '~'
            | '+'
            | '#'
            | '&'
            | '@'
            | '$'
            | '%'
            | '='
            | '^'
            | '!'
            | '`'
            | '('
            | '['
            | '{'
    )
}

/// Known Unix top-level directory names accepted as single-segment rooted
/// paths (e.g. `/data`, `/opt/x`, `下载到/home/张三/下载`).
fn is_unix_root_segment(segment: &str) -> bool {
    let base = segment.split('.').next().unwrap_or(segment);
    matches!(
        base.to_ascii_lowercase().as_str(),
        "users"
            | "home"
            | "tmp"
            | "var"
            | "etc"
            | "opt"
            | "applications"
            | "mnt"
            | "media"
            | "root"
            | "srv"
            | "data"
            | "usr"
            | "bin"
            | "sbin"
            | "dev"
            | "proc"
            | "sys"
            | "run"
            | "private"
            | "library"
            | "system"
            | "volumes"
            | "boot"
            | "lib"
            | "lib64"
            | "snap"
            | "nix"
            | "workspace"
            | "work"
            | "scratch"
    )
}

/// Common URL schemes whose single-slash forms (`http:/a`, `file:/tmp`,
/// `s3:/bucket`) must not be mistaken for a rooted Unix path after `:`.
fn is_url_scheme_word(word: &str) -> bool {
    matches!(
        word.to_ascii_lowercase().as_str(),
        "http"
            | "https"
            | "ftp"
            | "ftps"
            | "file"
            | "s3"
            | "gs"
            | "az"
            | "ssh"
            | "sftp"
            | "scp"
            | "ws"
            | "wss"
            | "git"
            | "svn"
            | "rsync"
            | "nfs"
            | "smb"
            | "afp"
            | "mailto"
            | "data"
            | "blob"
            | "about"
            | "urn"
            | "tel"
            | "magnet"
            | "grpc"
            | "ldap"
            | "ldaps"
            | "rtsp"
            | "rtmp"
            | "docker"
            | "oci"
            | "hf"
    )
}

/// Returns char-index ranges `[start, end)` covering `scheme://...` URLs so
/// slashes inside URLs (including IPv6 hosts like `https://[::1]/a/b`) are
/// never treated as local Unix path candidates.
fn url_char_ranges(chars: &[(usize, char)]) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].1 == ':'
            && chars.get(i + 1).is_some_and(|(_, c)| *c == '/')
            && chars.get(i + 2).is_some_and(|(_, c)| *c == '/')
        {
            let mut start = i;
            while start > 0 {
                let c = chars[start - 1].1;
                if c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-') {
                    start -= 1;
                } else {
                    break;
                }
            }
            let valid_scheme = start < i
                && chars[start].1.is_ascii_alphabetic()
                && (start == 0 || !chars[start - 1].1.is_alphanumeric());
            if valid_scheme {
                let mut end = i + 3;
                let mut bracket_depth: usize = 0;
                while end < chars.len() {
                    let c = chars[end].1;
                    if c == '[' {
                        bracket_depth += 1;
                    } else if c == ']' {
                        if bracket_depth == 0 {
                            break;
                        }
                        bracket_depth -= 1;
                    } else if c.is_whitespace()
                        || !c.is_ascii()
                        || matches!(c, '"' | '\'' | '<' | '>' | '|' | ')' | '}')
                    {
                        break;
                    }
                    end += 1;
                }
                ranges.push((start, end));
                i = end;
                continue;
            }
        }
        i += 1;
    }
    ranges
}

/// When a `/` is immediately preceded by an ASCII colon `:`, allow label
/// prefixes like `目录:/data/nisar` or `dir:/data/nisar`, while still
/// rejecting Windows forward-slash drives (`D:/data/forward`) and known
/// single-slash URL schemes (`http:/a`, `file:/tmp`, `s3:/bucket`).
fn colon_allows_unix_path(chars: &[(usize, char)], slash_idx: usize) -> bool {
    let colon_idx = slash_idx - 1;
    let mut start = colon_idx;
    while start > 0 {
        let c = chars[start - 1].1;
        if c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-' | '_') {
            start -= 1;
        } else {
            break;
        }
    }
    if start == colon_idx {
        return true;
    }
    let label: String = chars[start..colon_idx].iter().map(|(_, c)| *c).collect();
    if label.len() == 1
        && label.as_bytes()[0].is_ascii_alphabetic()
        && (start == 0 || !chars[start - 1].1.is_ascii_alphanumeric())
    {
        return false;
    }
    !is_url_scheme_word(&label)
}

/// Whether the `/` at char index `k` begins a genuine Unix rooted-path
/// candidate rather than a prose slash (`轨道/Frame`, `轨道/帧分组`,
/// `HH/HV`, `2026/12/24`, `and/or`, `math.pi/2`) or a URL component.
fn is_unix_candidate(chars: &[(usize, char)], k: usize, url_ranges: &[(usize, usize)]) -> bool {
    if chars[k].1 != '/' {
        return false;
    }
    if url_ranges.iter().any(|&(s, e)| k >= s && k < e) {
        return false;
    }
    let Some(&(_, next)) = chars.get(k + 1) else {
        return false;
    };
    if next == '/' || next.is_whitespace() || !next.is_alphabetic() {
        return false;
    }
    let mut seg_end = k + 1;
    while seg_end < chars.len() {
        let c = chars[seg_end].1;
        if c.is_whitespace()
            || matches!(
                c,
                '/' | '\\'
                    | '"'
                    | '\''
                    | '<'
                    | '>'
                    | '|'
                    | ','
                    | ';'
                    | ':'
                    | ')'
                    | ']'
                    | '}'
                    | '。'
                    | '，'
                    | '；'
                    | '：'
                    | '）'
                    | '】'
                    | '”'
                    | '’'
                    | '」'
                    | '』'
            )
        {
            break;
        }
        seg_end += 1;
    }
    let first_seg: String = chars[k + 1..seg_end].iter().map(|(_, c)| *c).collect();
    if first_seg.is_empty() {
        return false;
    }
    let has_second_slash = chars.get(seg_end).is_some_and(|(_, c)| *c == '/');
    let root_segment = is_unix_root_segment(&first_seg);

    if k > 0 {
        let previous = chars[k - 1].1;
        if previous.is_ascii_alphanumeric()
            || matches!(
                previous,
                '_' | '.'
                    | '~'
                    | '/'
                    | '%'
                    | '\\'
                    | '°'
                    | '℃'
                    | '℉'
                    | '′'
                    | '″'
                    | ')'
                    | ']'
                    | '}'
                    | '>'
                    | '$'
                    | '^'
                    | '+'
                    | '-'
                    | '*'
                    | '±'
                    | '×'
                    | '÷'
                    | '²'
                    | '³'
            )
        {
            return false;
        }
        if previous == ':' && !colon_allows_unix_path(chars, k) {
            return false;
        }
        if previous.is_alphanumeric() {
            // Non-ASCII letter/number right before `/`: skip prose slashes
            // such as `轨道/Frame`, `轨道/帧分组`, `升轨/降轨`, `他/她`,
            // while preserving glued Chinese prepositions before known Unix
            // roots (`下载到/home/张三/下载`, `存到/media/backup 里`).
            if !matches!(previous, '到' | '在' | '至' | '入') || !root_segment {
                return false;
            }
        }
    }

    if next.is_ascii_alphabetic() {
        root_segment
            || (has_second_slash
                && first_seg.len() >= 2
                && first_seg
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')))
    } else {
        has_second_slash
    }
}

/// The first local directory in `text` — a drive-letter path as reviewed
/// 2026-10-27 (rulings below), or a `/...` path (review 2026-11-02) — and
/// the text with each whole occurrence of it replaced by [`PLACEHOLDER`].
/// Drive-letter rulings:
/// - the drive letter must not follow an ASCII letter or digit (`re:\d+`,
///   `TODO:\n`); such a candidate is skipped and the search goes on;
/// - after an opening quote (`" ' “ ‘ 「 『`) the path runs to the matching
///   closing quote, spaces and non-ASCII names included; no closing quote,
///   or a stop character inside, takes nothing;
/// - an unquoted path ends at whitespace, at a stop character or at the
///   first non-ASCII character (`D:\data里` names `D:\data`); a space
///   followed by more ASCII text (`D:\My Data`, `D:\data please`) may be
///   part of the name, so nothing is taken rather than cutting there; a
///   non-ASCII letter right after a connector (`D:\数据`, `D:\data_.数据`)
///   is part of the name, so nothing is taken; trailing `.,;:)]` is
///   stripped only after these checks;
/// - a bare drive root and any path `permission::valid_drive_letter_dir`
///   refuses (`.` or `..` segments, over 1024 bytes) are not taken;
/// - a path whose last segment ends in a known file extension
///   (`FILE_EXTENSIONS`: `.geojson`, `.json`, `.shp`, `.zip`, `.tif`, …) is a
///   file, not a directory, and is not taken.
///
/// Unix-path rulings (2026-11-02): a candidate starts at a `/` outside any
/// `scheme://...` URL span whose previous character is not an ASCII or
/// Unicode letter/number (except glued Chinese prepositions `到`/`在`/`至`/`入`
/// directly before a known Unix root segment), `_`, `.`, `~`, `/`, `%`, `\`,
/// closing delimiter or math operator; an ASCII `:` before `/` is allowed for
/// non-drive, non-URL-scheme labels (`目录:/data/nisar`, `dir:/data/nisar`)
/// while rejecting `D:/data/forward`, `http:/a`, `file:/tmp`, `s3:/bucket`.
/// The character after `/` must be a letter (neither `/` nor whitespace), and
/// its first segment (read within the same token) must either be a known Unix
/// root segment or be followed by another `/` in the same token — so prose
/// slash phrases (`轨道/Frame`, `轨道/帧分组`, `HH/HV/VH/VV`, `2026/12/24`,
/// `TCP/IP`, `math.pi/2`, `他/她`) and URLs are skipped and later real paths
/// are still found. After the start the candidate follows the drive-letter
/// rulings quoted or unquoted (it ends at whitespace, a stop character, CJK
/// text or full-width punctuation; `下载到/data里` names `/data`,
/// `下载到/home/张三/下载` is taken whole, `/data/S1.zip。` drops the
/// `。`). The same `.,;:)]` is stripped, and any path
/// `permission::valid_unix_dir` refuses (`.` or `..` segments, a
/// backslash, over 1024 bytes) is not taken. `~/...`, `./...` and
/// `../...` are never taken (relative or home-relative, not a directory
/// the host can vouch for); the outbound scrub still replaces them.
///
/// Drive-letter and `/` candidates are one ordered list: the first with a
/// clean left boundary wins. Whatever is not taken is left for the
/// outbound scrub (which replaces it with `[local-reference]`); a
/// `message_dir` reference then resolves to no directory and the card
/// asks for one.
pub fn extract(text: &str) -> Option<(String, String)> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let url_ranges = url_char_ranges(&chars);
    let drive_start = (0..chars.len().saturating_sub(2)).find(|&k| {
        chars[k].1.is_ascii_alphabetic()
            && chars[k + 1].1 == ':'
            && chars[k + 2].1 == '\\'
            && (k == 0 || !chars[k - 1].1.is_ascii_alphanumeric())
    });
    let unix_start = (0..chars.len()).find(|&k| is_unix_candidate(&chars, k, &url_ranges));
    // The first candidate with a clean left boundary: earlier drive-letter
    // or `/` candidates that are not real paths (prose slashes, URLs, dirty
    // boundaries) are skipped.
    let start = match (drive_start, unix_start) {
        (Some(drive), Some(unix)) => Some(drive.min(unix)),
        (drive, unix) => drive.or(unix),
    }?;
    let (begin, is_unix) = (chars[start].0, chars[start].1 == '/');
    let quote = start
        .checked_sub(1)
        .and_then(|k| QUOTES.iter().find(|(open, _)| *open == chars[k].1));
    let valid = if is_unix {
        permission::valid_unix_dir
    } else {
        permission::valid_drive_letter_dir
    };
    let path = match quote {
        Some(&(_, close)) => {
            let from = if is_unix { start + 1 } else { start + 3 };
            let (end, _) = chars[from..].iter().find(|(_, c)| *c == close)?;
            let path = &text[begin..*end];
            if path
                .chars()
                .any(|c| matches!(c, '"' | '<' | '>' | '|' | '?' | '*'))
            {
                return None;
            }
            path
        }
        None => {
            let from = if is_unix { start + 1 } else { start + 3 };
            let cut = chars[from..].iter().find(|(_, c)| !in_path(*c));
            let end = cut.map_or(text.len(), |(index, _)| *index);
            let raw = &text[begin..end];
            let last = raw.chars().next_back()?;
            match cut {
                Some(&(index, c)) if c.is_whitespace() && !TRAILING.contains(&last) => {
                    let next = text[index..].chars().find(|c| !c.is_whitespace());
                    if next.is_some_and(|c| c.is_ascii_graphic()) {
                        return None;
                    }
                }
                // A non-ASCII letter after a separator or connector is part
                // of a Unix path's name and takes the rest of the word with
                // it (`下载到/home/张三/下载`); a drive-letter path instead
                // refuses, as ruled 2026-10-27 (`D:\数据`).
                Some(&(index, c))
                    if is_unix
                        && c.is_alphanumeric()
                        && !c.is_ascii()
                        && (connector(last)
                            || text[index..]
                                .chars()
                                .take_while(|c| !c.is_whitespace())
                                .any(|c| c == '/')) =>
                {
                    // The word runs on to its next boundary: whitespace or
                    // a stop (non-ASCII letters are the name, non-ASCII
                    // punctuation ends it: `，谢谢` stays).
                    let word_end = text[index..]
                        .char_indices()
                        .find(|(_, c)| {
                            c.is_whitespace()
                                || (c.is_ascii() && !in_path(*c))
                                || (!c.is_ascii() && !c.is_alphanumeric())
                        })
                        .map_or(text.len(), |(offset, _)| index + offset);
                    let whole = &text[begin..word_end];
                    return if valid(whole.trim_end_matches('/')) {
                        Some((whole.to_owned(), replace_bounded(text, whole)))
                    } else {
                        None
                    };
                }
                Some(&(_, c)) if c.is_alphanumeric() && connector(last) => return None,
                _ => {}
            }
            // A Unix path's trailing separator and sentence punctuation
            // are not part of it (`/mnt/d/S1/`, `/data/S1.zip。`).
            if is_unix {
                raw.trim_end_matches(|c: char| TRAILING.contains(&c) || c == '/')
            } else {
                raw.trim_end_matches(TRAILING)
            }
        }
    };
    let minimum = if is_unix { 2 } else { 4 };
    if path.chars().count() < minimum || !valid(path) || names_a_file(path) {
        return None;
    }
    Some((path.to_owned(), replace_bounded(text, path)))
}

/// Replaces each occurrence of `path` that ends where the path would end
/// (so `D:\a` in `D:\abc` stays for the outbound scrub).
fn replace_bounded(text: &str, path: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(found) = rest.find(path) {
        let after = &rest[found + path.len()..];
        let bounded = after
            .chars()
            .next()
            .is_none_or(|c| !in_path(c) || TRAILING.contains(&c));
        output.push_str(&rest[..found]);
        output.push_str(if bounded { PLACEHOLDER } else { path });
        rest = after;
    }
    output.push_str(rest);
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    /// L4 r9 P2-8 / r10 P2-7: a file path (`…\aoi.geojson`) was taken as the
    /// message's directory. A path ending in a known file extension is not a
    /// directory; it is left for the outbound scrub.
    #[test]
    fn a_file_path_is_not_the_message_directory() {
        for text in [
            "AOI 文件在 C:\\example\\fixtures\\aoi.geojson。先复述",
            "配置在 C:\\example\\fixtures\\config.json。",
            "脚本在 C:\\example\\fixtures\\run.ps1。",
            "把 \"D:\\My Data\\aoi.shp\" 读进来",
            "数据在 D:\\data\\S1A_IW_SLC.zip 里",
            "D:\\data\\scene.TIF 这个文件",
        ] {
            assert_eq!(extract(text), None, "{text}");
        }
        assert_eq!(
            crate::history::outbound_text("AOI 文件在 C:\\example\\fixtures\\aoi.geojson。先复述"),
            "AOI 文件在 [local-reference]。先复述"
        );
    }

    /// Directories, including one named like a SAFE product or with a dot
    /// in a segment, are still taken.
    #[test]
    fn a_directory_path_is_still_the_message_directory() {
        for (text, path) in [
            (
                "下载到 D:\\EOStage-Test\\r10 这个目录",
                "D:\\EOStage-Test\\r10",
            ),
            (
                "放到 D:\\data\\S1A_IW_SLC.SAFE 里",
                "D:\\data\\S1A_IW_SLC.SAFE",
            ),
            ("放到 D:\\data\\v1.2 下", "D:\\data\\v1.2"),
            ("放到 \"D:\\My Data\\out\" 里", "D:\\My Data\\out"),
        ] {
            let (found, _) = extract(text).unwrap_or_else(|| panic!("{text}"));
            assert_eq!(found, path, "{text}");
        }
    }

    #[test]
    fn prose_slashes_and_urls_before_real_paths_are_skipped() {
        let vol_root = format!("/{}", "Volumes");
        let test_dl = format!("{vol_root}/ExternalDisk/test-dl");
        let out_dir = format!("{vol_root}/ExternalDisk/out");
        let space_dir = format!("{vol_root}/ExternalDisk/my test dir");

        for (text, expected, scrubbed) in [
            (
                format!("按轨道/Frame分组，下载到 {test_dl} 里"),
                test_dl.clone(),
                format!("按轨道/Frame分组，下载到 {PLACEHOLDER} 里"),
            ),
            (
                format!("按轨道/帧分组整理，保存到 {out_dir}"),
                out_dir.clone(),
                format!("按轨道/帧分组整理，保存到 {PLACEHOLDER}"),
            ),
            (
                format!("筛选 2026/12/24 升轨/降轨 HH/HV/VH/VV 数据，按轨道/Frame 和 轨道/帧分组（参考 https://github.com/org/repo/issues/1），保存到：{test_dl}"),
                test_dl.clone(),
                format!("筛选 2026/12/24 升轨/降轨 HH/HV/VH/VV 数据，按轨道/Frame 和 轨道/帧分组（参考 https://github.com/org/repo/issues/1），保存到：{PLACEHOLDER}"),
            ),
            (
                format!("参考 https://example.com/a/b 与 https://[::1]/a/b，下载到 {out_dir}"),
                out_dir.clone(),
                format!("参考 https://example.com/a/b 与 https://[::1]/a/b，下载到 {PLACEHOLDER}"),
            ),
            (
                format!("按 \"轨道/Frame\" 分组，保存到 \"{space_dir}\""),
                space_dir.clone(),
                format!("按 \"轨道/Frame\" 分组，保存到 \"{PLACEHOLDER}\""),
            ),
            (
                format!("保存到：{out_dir}"),
                out_dir.clone(),
                format!("保存到：{PLACEHOLDER}"),
            ),
            (
                "保存至(/Users/alice/out)".to_owned(),
                "/Users/alice/out".to_owned(),
                format!("保存至({PLACEHOLDER})"),
            ),
            (
                "保存到 \"/tmp/out\"".to_owned(),
                "/tmp/out".to_owned(),
                format!("保存到 \"{PLACEHOLDER}\""),
            ),
            (
                "目录:/data/nisar".to_owned(),
                "/data/nisar".to_owned(),
                format!("目录:{PLACEHOLDER}"),
            ),
            (
                "dir:/data/nisar".to_owned(),
                "/data/nisar".to_owned(),
                format!("dir:{PLACEHOLDER}"),
            ),
            (
                "按轨道/Frame分组，下载到 /custom_mount/nisar/out".to_owned(),
                "/custom_mount/nisar/out".to_owned(),
                format!("按轨道/Frame分组，下载到 {PLACEHOLDER}"),
            ),
            (
                r"按轨道/Frame和轨道/帧分组，下载到 D:\EOStage-Test\out".to_owned(),
                r"D:\EOStage-Test\out".to_owned(),
                format!(r"按轨道/Frame和轨道/帧分组，下载到 {PLACEHOLDER}"),
            ),
            (
                r#"按轨道/Frame分组，下载到 "D:\工作文件\10科研\GLL""#.to_owned(),
                r"D:\工作文件\10科研\GLL".to_owned(),
                format!(r#"按轨道/Frame分组，下载到 "{PLACEHOLDER}""#),
            ),
            (
                format!("见 http:/example.com/a 与 file:/tmp/x 与 s3:/bucket/key，下载到 {out_dir}"),
                out_dir.clone(),
                format!("见 http:/example.com/a 与 file:/tmp/x 与 s3:/bucket/key，下载到 {PLACEHOLDER}"),
            ),
            (
                format!("先看 track_frame/list，再下载到 {out_dir}"),
                out_dir,
                format!("先看 track_frame/list，再下载到 {PLACEHOLDER}"),
            ),
        ] {
            let (found, replaced) = extract(&text).unwrap_or_else(|| panic!("expected path in: {text}"));
            assert_eq!(found, expected, "{text}");
            assert_eq!(replaced, scrubbed, "{text}");
        }
    }

    #[test]
    fn prose_slashes_and_urls_alone_return_none() {
        for text in [
            "按轨道/Frame分组",
            "按轨道/帧分组整理",
            "查看升轨/降轨和 HH/HV/VH/VV 数据",
            "日期 2026/12/24",
            "参考 https://github.com/org/repo/issues/1",
            "参考 https://example.com/a/b",
            "参考 http://example.com:8080/a/b",
            "参考 https://[::1]/a/b",
            "参考 file:///Users/alice/out",
            "参考 s3://bucket/prefix/data",
            "见 http:/example.com/a",
            "见 file:/tmp/out",
            "见 s3:/bucket/key",
            "变量 foo_bar/baz 或 a_/b",
            "公式 (a+b)/c 与 arr[0]/n",
            "相对强度/home/alice",
            "下载到 ~/Downloads/nisar",
            "下载到 ~/Desktop/out",
            "下载到 D:/data/forward",
            "下载到 C:/Users/demo/out",
            r"下载到 \\server\share\dir",
            r"下载到 D:\工作文件\10科研\GLL",
            "按 /Frame 或 /Burst 筛选",
            "请输入 \"/Frame\" 选项",
            "目录:/Frame",
        ] {
            assert_eq!(extract(text), None, "{text}");
        }
    }

    #[test]
    fn windows_quoted_non_ascii_and_spaces_remain_supported() {
        for (text, expected) in [
            (
                r#"保存到 "D:\工作文件\10科研\GLL""#,
                r"D:\工作文件\10科研\GLL",
            ),
            (
                r"保存到 “D:\工作文件\10科研\GLL”",
                r"D:\工作文件\10科研\GLL",
            ),
            (
                r#"保存到 "C:\Users\demo\my out dir""#,
                r"C:\Users\demo\my out dir",
            ),
        ] {
            let (found, _) = extract(text).unwrap_or_else(|| panic!("expected path in: {text}"));
            assert_eq!(found, expected, "{text}");
        }
    }
}
