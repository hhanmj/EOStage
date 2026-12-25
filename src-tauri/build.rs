use std::path::PathBuf;

#[path = "skill_embed.rs"]
mod skill_embed;

fn main() {
    tauri_build::build();
    println!("cargo:rerun-if-changed=../contracts/compat-worker-component.v1.json");
    println!("cargo:rerun-if-changed=../ui/dist-tauri/index.html");
    println!("cargo:rerun-if-changed=../ui/dist-tauri/assets");
    println!("cargo:rerun-if-changed=skill_embed.rs");

    let manifest_dir =
        PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let skills_root = manifest_dir.join("../ui/public/skills");
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    skill_embed::generate_embedded_builtin_skills(&skills_root, &out_dir);
}
