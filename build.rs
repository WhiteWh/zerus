// Informational only. A CLI version often spans multiple Dev builds.
// Do not attribute a source archive to an enclosing checkout.
fn source_commit() -> Option<String> {
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git").args(args).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
    };
    let root = std::env::current_dir().ok()?.canonicalize().ok()?;
    if !root.join(".git").exists()
        || std::path::Path::new(&git(&["rev-parse", "--show-toplevel"])?).canonicalize().ok()? != root
    {
        return None;
    }
    let watch = |name: &str| {
        if let Some(path) = git(&["rev-parse", "--git-path", name]) {
            if std::path::Path::new(&path).is_file() {
                println!("cargo:rerun-if-changed={path}");
            }
        }
    };
    watch("HEAD");
    watch("packed-refs");
    if let Some(branch) = git(&["symbolic-ref", "-q", "HEAD"]) {
        watch(&branch);
        watch(&format!("logs/{branch}"));
    }
    let commit = git(&["rev-parse", "HEAD"])?;
    (commit.len() == 40 && commit.bytes().all(|b| b.is_ascii_hexdigit())).then_some(commit)
}

fn main() {
    println!("cargo:rustc-env=ZERUS_CLI_REVISION={}", source_commit().unwrap_or_default());
    // Only the Windows tab fixture example defines the observation sink.
    // Register the spelling without enabling it for the CLI or tests.
    println!("cargo:rustc-check-cfg=cfg(zerus_tab_fixture)");
    println!("cargo:rerun-if-changed=src/macos_session.c");
    println!("cargo:rerun-if-changed=src/platform/unix/macos_watch.c");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        cc::Build::new()
            .file("src/macos_session.c")
            .file("src/platform/unix/macos_watch.c")
            .flag_if_supported("-Wno-deprecated-declarations")
            .compile("hgs_macos_session");
        for library in ["framework=Security", "framework=CoreFoundation", "bsm"] {
            println!("cargo:rustc-link-lib={library}");
        }
    }
    // hgs.exe gets the application manifest hgs-tray.exe has: UTF-8 as the ANSI
    // code page, long paths and the Windows 10 and 11 compatibility section.
    // link.exe embeds it; other targets link nothing extra.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
    {
        println!("cargo:rerun-if-changed=src/hgs.manifest");
        let manifest = std::path::Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap())
            .join("src")
            .join("hgs.manifest");
        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
        println!(
            "cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}",
            manifest.display()
        );
    }
}
