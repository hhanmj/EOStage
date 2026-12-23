//! Regression guard for P1-2 from the Item 156 audit: `build.rs` must embed only
//! UTF-8 text files so a binary asset (for example `assets/legend.png`) or a
//! Windows shell file (`Thumbs.db`) can never crash `include_str!`.

use std::fs;
use std::path::{Path, PathBuf};

#[allow(dead_code)]
#[path = "../skill_embed.rs"]
mod skill_embed;

fn temp_root(name: &str) -> PathBuf {
    let root =
        std::env::temp_dir().join(format!("eostage-skill-embed-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("create temp root");
    root
}

fn write(root: &Path, rel: &str, bytes: &[u8]) {
    let target = root.join(rel);
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    fs::write(&target, bytes).expect("write fixture file");
}

fn collect(skill_dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    skill_embed::collect_skill_files(skill_dir, skill_dir, &mut out);
    out.into_iter()
        .map(|rel| rel.to_string_lossy().replace('\\', "/"))
        .collect()
}

#[test]
fn embedded_skill_files_skip_binary_assets_and_non_utf8_files() {
    let root = temp_root("skill");
    let skill_dir = root.join("demo-skill");
    write(
        &skill_dir,
        "SKILL.md",
        b"---\nname: demo-skill\n---\n\n# Demo\n",
    );
    write(&skill_dir, "references/guide.md", b"# Guide\n");
    write(&skill_dir, "scripts/run.py", b"print('ok')\n");
    write(
        &skill_dir,
        "scripts/tool",
        b"#!/usr/bin/env python3\nprint('ok')\n",
    );
    write(
        &skill_dir,
        "assets/legend.png",
        b"\x89PNG\r\n\x1a\n\x00\xff\xfe",
    );
    write(&skill_dir, "assets/notes.txt", b"bad \xff\xfe utf8\n");
    write(&skill_dir, "Thumbs.db", b"\x00\x01\x02binary");
    write(&skill_dir, "desktop.ini", b"[.ShellClassInfo]\r\n");
    write(
        &skill_dir,
        "scripts/__pycache__/run.cpython-313.pyc",
        b"\xf3\r\r\n",
    );
    write(&skill_dir, "scripts/stale.pyc", b"\xf3\r\r\n");

    #[cfg(unix)]
    {
        let outside = root.join("outside.md");
        write(&root, "outside.md", b"# secret\n");
        std::os::unix::fs::symlink(&outside, skill_dir.join("references/leak.md"))
            .expect("create symlink fixture");
    }

    let files = collect(&skill_dir);
    assert_eq!(
        files,
        vec![
            "SKILL.md".to_owned(),
            "references/guide.md".to_owned(),
            "scripts/run.py".to_owned(),
            "scripts/tool".to_owned(),
        ],
        "binary assets, non-UTF-8 files, shell metadata, bytecode and symlinks must be skipped"
    );
    for skipped in [
        "assets/legend.png",
        "assets/notes.txt",
        "Thumbs.db",
        "desktop.ini",
        "scripts/stale.pyc",
        "references/leak.md",
    ] {
        assert!(
            !files.iter().any(|f| f == skipped),
            "skipped entry leaked into embedded list: {skipped}"
        );
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn generated_embed_source_never_includes_binary_assets() {
    let root = temp_root("codegen");
    let skills_root = root.join("skills");
    write(
        &skills_root,
        "demo-skill/SKILL.md",
        b"---\nname: demo-skill\n---\n",
    );
    write(&skills_root, "demo-skill/scripts/run.py", b"print('ok')\n");
    write(
        &skills_root,
        "demo-skill/assets/legend.png",
        b"\x89PNG\r\n\x1a\n\x00\xff",
    );
    let out_dir = root.join("out");
    fs::create_dir_all(&out_dir).expect("create out dir");

    skill_embed::generate_embedded_builtin_skills(&skills_root, &out_dir);

    let generated = fs::read_to_string(out_dir.join("embedded_builtin_skills.rs"))
        .expect("read generated file");
    assert!(generated.contains("\"SKILL.md\""), "{generated}");
    assert!(generated.contains("\"scripts/run.py\""), "{generated}");
    assert!(
        !generated.contains("legend.png"),
        "binary asset must not reach include_str!: {generated}"
    );
    assert!(
        !generated.contains("include_bytes!"),
        "binary assets are skipped, never embedded as bytes: {generated}"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn repository_bundled_skills_embed_text_files_only() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let skills_root = manifest_dir.join("../ui/public/skills");
    let mut skills = 0usize;
    let entries = fs::read_dir(&skills_root)
        .expect("read bundled skills root")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir());
    for skill_dir in entries {
        skills += 1;
        let files = collect(&skill_dir);
        assert!(
            files.iter().any(|rel| rel == "SKILL.md"),
            "{}: embedded list missing SKILL.md",
            skill_dir.display()
        );
        for rel in files {
            assert!(
                skill_embed::is_embeddable_text(&skill_dir.join(&rel)),
                "{}: non-text file reached the embedded table: {rel}",
                skill_dir.display()
            );
        }
    }
    assert!(
        skills >= 29,
        "expected at least 29 bundled skills, saw {skills}"
    );
}

#[test]
fn extensionless_standard_text_files_are_embedded_case_insensitively() {
    let root = temp_root("standard-names");
    let skill_dir = root.join("docs-demo");
    write(&skill_dir, "SKILL.md", b"---\nname: docs-demo\n---\n");
    for (name, body) in [
        ("LICENSE", "Apache License\nVersion 2.0\n"),
        ("NOTICE", "Copyright notice body\n"),
        ("Readme", "readme body\n"),
        ("CHANGELOG", "changelog body\n"),
        ("COPYING", "copying body\n"),
        ("AUTHORS", "authors body\n"),
    ] {
        write(&skill_dir, name, body.as_bytes());
    }
    // Non-standard extensionless files stay excluded unless they carry a
    // Python shebang.
    write(
        &skill_dir,
        "scripts/mystery",
        b"plain text without extension\n",
    );
    write(
        &skill_dir,
        "scripts/tool",
        b"#!/usr/bin/env python3\nprint('ok')\n",
    );

    // UTF-8 validation still applies to extensionless license files.
    let bad_utf8_dir = root.join("bad-utf8");
    write(&bad_utf8_dir, "SKILL.md", b"---\nname: bad-utf8\n---\n");
    write(&bad_utf8_dir, "LICENSE", b"bad \xff\xfe utf8\n");

    let files = collect(&skill_dir);
    assert_eq!(
        files,
        vec![
            "AUTHORS".to_owned(),
            "CHANGELOG".to_owned(),
            "COPYING".to_owned(),
            "LICENSE".to_owned(),
            "NOTICE".to_owned(),
            "Readme".to_owned(),
            "SKILL.md".to_owned(),
            "scripts/tool".to_owned(),
        ],
        "standard extensionless text files must be embedded case-insensitively"
    );
    assert!(!files.iter().any(|rel| rel == "scripts/mystery"));
    assert!(!skill_embed::is_embeddable_text(
        &skill_dir.join("scripts/mystery")
    ));
    assert!(skill_embed::is_embeddable_text(&skill_dir.join("NOTICE")));
    assert!(skill_embed::is_embeddable_text(&skill_dir.join("Readme")));
    assert!(!skill_embed::is_embeddable_text(
        &bad_utf8_dir.join("LICENSE")
    ));
    let bad_files = collect(&bad_utf8_dir);
    assert!(!bad_files.iter().any(|rel| rel == "LICENSE"));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn repository_ecmwf_open_data_embeds_extensionless_license_and_notice() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let skills_root = manifest_dir.join("../ui/public/skills");
    let ecmwf_dir = skills_root.join("ecmwf-open-data");
    let files = collect(&ecmwf_dir);
    for expected in ["LICENSE", "NOTICE"] {
        assert!(
            files.iter().any(|rel| rel == expected),
            "ecmwf-open-data embedded list missing {expected}: {files:?}"
        );
        assert!(
            skill_embed::is_embeddable_text(&ecmwf_dir.join(expected)),
            "ecmwf-open-data/{expected} must be embeddable text"
        );
    }

    let out_dir = temp_root("ecmwf-codegen").join("out");
    fs::create_dir_all(&out_dir).expect("create out dir");
    skill_embed::generate_embedded_builtin_skills(&skills_root, &out_dir);
    let generated = fs::read_to_string(out_dir.join("embedded_builtin_skills.rs"))
        .expect("read generated file");
    for expected in ["LICENSE", "NOTICE"] {
        let entry = format!("(\"ecmwf-open-data\", \"{expected}\"");
        assert!(
            generated.contains(&entry),
            "generated embedded table missing ecmwf-open-data/{expected}"
        );
    }
}
