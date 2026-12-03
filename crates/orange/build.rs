use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=app.rc");
    println!("cargo:rerun-if-changed=../../assets/icon.ico");

    let manifest = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets this"));
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("cargo sets this"));

    let version = env!("CARGO_PKG_VERSION");
    let original_filename = format!("{}.exe", env!("CARGO_PKG_NAME"));
    // FILEVERSION requires four numeric components; Cargo's version has three.
    let commas = {
        let mut parts: Vec<&str> = version.split('.').collect();
        parts.resize(4, "0");
        parts.join(",")
    };

    // The generated resource is outside the crate, so use an absolute icon path.
    // Backslashes are escapes inside an .rc string literal.
    let workspace = manifest
        .parent()
        .and_then(|crates| crates.parent())
        .expect("the crate lives two directories below the workspace root");
    let icon = workspace
        .join("assets")
        .join("icon.ico")
        .display()
        .to_string()
        .replace('\\', "\\\\");

    let template =
        std::fs::read_to_string(manifest.join("app.rc")).expect("app.rc must be readable");
    let generated = out.join("app.rc");
    std::fs::write(
        &generated,
        template
            .replace("@ICON@", &icon)
            .replace("@ORIGINAL_FILENAME@", &original_filename)
            .replace("@VERSION_COMMAS@", &commas)
            .replace("@VERSION@", version),
    )
    .expect("the generated resource script must be writable");

    embed_resource::compile(&generated, embed_resource::NONE)
        .manifest_required()
        .expect("the Windows application resources must compile");
}
