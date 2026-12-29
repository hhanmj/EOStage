//! Compile-time embedding helpers for bundled built-in skill files.
//!
//! Shared by `build.rs` (which emits `embedded_builtin_skills.rs`) and the
//! integration test `tests/skill_embed_text_only.rs`. Only UTF-8 text files are
//! eligible for `include_str!`: binary assets (images, PDFs), Windows shell
//! metadata (`Thumbs.db`), Python bytecode and symbolic links are skipped so the
//! build can never fail on a non-UTF-8 byte sequence.

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

/// Extensions that are safe to embed through `include_str!`.
const EMBEDDED_TEXT_EXTENSIONS: &[&str] = &[
    "md", "txt", "py", "pyw", "yaml", "yml", "json", "html", "css", "js", "mjs", "ts", "svg",
    "xml", "csv", "toml", "ini", "cfg", "mplstyle",
];

/// Extensionless standard text filenames (matched case-insensitively) that are
/// safe to embed through `include_str!`, for example `ecmwf-open-data/LICENSE`
/// and `ecmwf-open-data/NOTICE`.
const EMBEDDED_TEXT_BASENAMES: &[&str] = &[
    "license",
    "notice",
    "readme",
    "copying",
    "authors",
    "changelog",
];

/// Windows shell metadata files that must never be embedded.
const IGNORED_FILE_NAMES: &[&str] = &["thumbs.db", "desktop.ini"];

/// Cache directories that must never be embedded.
const IGNORED_DIR_NAMES: &[&str] = &["__pycache__"];

fn is_standard_text_basename(name: &str) -> bool {
    EMBEDDED_TEXT_BASENAMES
        .iter()
        .any(|standard| name.eq_ignore_ascii_case(standard))
}

fn has_python_shebang(path: &Path) -> bool {
    let Ok(file) = fs::File::open(path) else {
        return false;
    };
    let mut first_line = String::new();
    if BufReader::new(file).read_line(&mut first_line).is_err() {
        return false;
    }
    first_line.starts_with("#!") && first_line.contains("python")
}

/// Returns true when `path` is a UTF-8 text file allowed into `include_str!`.
pub fn is_embeddable_text(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    if name.starts_with('.')
        || IGNORED_FILE_NAMES
            .iter()
            .any(|ignored| name.eq_ignore_ascii_case(ignored))
    {
        return false;
    }
    let extension = path
        .extension()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase);
    let allowed = match extension.as_deref() {
        Some(ext) => EMBEDDED_TEXT_EXTENSIONS.contains(&ext),
        None => is_standard_text_basename(name) || has_python_shebang(path),
    };
    if !allowed {
        return false;
    }
    match fs::read(path) {
        Ok(bytes) => std::str::from_utf8(&bytes).is_ok(),
        Err(_) => false,
    }
}

/// Collects embeddable skill files relative to `base`, skipping symlinks.
pub fn collect_skill_files(base: &Path, cur: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(cur) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for p in paths {
        let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if name.starts_with('.') || IGNORED_DIR_NAMES.contains(&name) {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&p) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            println!("cargo:rerun-if-changed={}", p.display());
            collect_skill_files(base, &p, out);
        } else if meta.is_file() {
            println!("cargo:rerun-if-changed={}", p.display());
            if !is_embeddable_text(&p) {
                continue;
            }
            if let Ok(rel) = p.strip_prefix(base) {
                out.push(rel.to_path_buf());
            }
        }
    }
}

/// Writes `embedded_builtin_skills.rs` into `out_dir` for every bundled skill.
pub fn generate_embedded_builtin_skills(skills_root: &Path, out_dir: &Path) {
    println!("cargo:rerun-if-changed={}", skills_root.display());

    let mut entries: Vec<(String, String)> = Vec::new();
    if let Ok(read_dir) = fs::read_dir(skills_root) {
        let mut skill_dirs: Vec<PathBuf> = read_dir
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                fs::symlink_metadata(p).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink())
                    && p.file_name()
                        .and_then(|s| s.to_str())
                        .is_some_and(|n| !n.starts_with('.'))
            })
            .collect();
        skill_dirs.sort();
        for skill_dir in skill_dirs {
            let Some(skill_id) = skill_dir.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            println!("cargo:rerun-if-changed={}", skill_dir.display());
            let mut rel_files = Vec::new();
            collect_skill_files(&skill_dir, &skill_dir, &mut rel_files);
            for rel in rel_files {
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                if rel_str == "manifest.json" {
                    continue;
                }
                entries.push((skill_id.to_owned(), rel_str));
            }
        }
    }

    let mut code = String::from(
        "/// Compile-time embedded built-in skill files for standalone portable packages.\n\
         pub const EMBEDDED_BUILTIN_SKILLS: &[(&str, &str, &str)] = &[\n",
    );
    for (skill_id, rel_path) in entries {
        code.push_str(&format!(
            "    ({:?}, {:?}, include_str!(concat!(env!(\"CARGO_MANIFEST_DIR\"), {:?}))),\n",
            skill_id,
            rel_path,
            format!("/../ui/public/skills/{skill_id}/{rel_path}")
        ));
    }
    code.push_str("];\n");
    fs::write(out_dir.join("embedded_builtin_skills.rs"), code)
        .expect("write embedded_builtin_skills.rs");
}
