//! Windows and Node without execve keep the official npm wrapper as the
//! supervised process. Only its package's immediate native child owns hooks.
use crate::platform::{self, ProcessImage};
use std::path::Path;

pub(super) fn owns(wrapper: u32, child: u32) -> bool {
    let Some(before) = platform::process_identity(child).filter(|id| id.parent == wrapper) else {
        return false;
    };
    let Some(node) = platform::describe(wrapper) else {
        return false;
    };
    let Some(native) = platform::describe(child) else {
        return false;
    };
    matches_package(&node, &native, targets())
        && platform::process_identity(child).as_ref() == Some(&before)
        && platform::describe(wrapper).as_ref() == Some(&node)
        && platform::describe(child).as_ref() == Some(&native)
}

type Target = (&'static str, &'static str, &'static str);

fn targets() -> &'static [Target] {
    if cfg!(windows) {
        &[
            ("codex-win32-x64", "x86_64-pc-windows-msvc", "codex.exe"),
            ("codex-win32-arm64", "aarch64-pc-windows-msvc", "codex.exe"),
        ]
    } else if cfg!(target_os = "macos") {
        &[
            ("codex-darwin-x64", "x86_64-apple-darwin", "codex"),
            ("codex-darwin-arm64", "aarch64-apple-darwin", "codex"),
        ]
    } else if cfg!(target_os = "linux") {
        &[
            ("codex-linux-x64", "x86_64-unknown-linux-musl", "codex"),
            ("codex-linux-arm64", "aarch64-unknown-linux-musl", "codex"),
        ]
    } else {
        &[]
    }
}

fn matches_package(node: &ProcessImage, native: &ProcessImage, targets: &[Target]) -> bool {
    if platform::program_name(Path::new(&node.executable)).as_deref() != Some("node") {
        return false;
    }
    let (Some([_, script, forwarded @ ..]), Some([original, args @ ..])) =
        (node.argv.as_deref(), native.argv.as_deref())
    else {
        return false;
    };
    let script = Path::new(script);
    let image = Path::new(&native.executable);
    if forwarded != args || !script.is_absolute() || !image.is_absolute() {
        return false;
    }
    let Ok(script) = platform::canonical(script) else {
        return false;
    };
    if !script.ends_with("node_modules/@openai/codex/bin/codex.js") {
        return false;
    }
    let Some(package) = script.parent().and_then(Path::parent) else {
        return false;
    };
    let Some(scope) = package.parent() else {
        return false;
    };
    let Ok(image) = platform::canonical(image) else {
        return false;
    };
    targets.iter().any(|&(name, target, executable)| {
        let suffix = Path::new("vendor")
            .join(target)
            .join("bin")
            .join(executable);
        // npm on Windows renames a package with a still-running binary
        // before installing its replacement. argv[0] keeps the launch path.
        // Require the exact old package layout under the same scope, the
        // identical target and forwarded arguments, and a canonical sibling.
        if cfg!(windows) && image.ends_with(&suffix) {
            let nested = Path::new("node_modules/@openai").join(name).join(&suffix);
            let moved = image.strip_prefix(scope).is_ok_and(|relative| {
                let Some(dir) = relative.iter().next().and_then(|d| d.to_str()) else { return false; };
                let Some(tag) = dir.strip_prefix(".codex-") else { return false; };
                tag.len() == 8
                    && tag.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
                    && relative == Path::new(dir).join(&nested)
            });
            if moved && Path::new(original) == package.join(&nested) {
                return true;
            }
        }
        image.ends_with(&suffix)
            && [
                package.to_owned(),
                package.join("node_modules/@openai").join(name),
                scope.join(name),
            ]
            .iter()
            .any(|folder| platform::canonical(folder.join(&suffix)).as_ref().ok() == Some(&image))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn npm_wrapper_must_forward_the_same_arguments_to_its_own_packaged_image() {
        let root = tempfile::tempdir().unwrap();
        let make = |relative: &str| {
            let file = root.path().join(relative);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, []).unwrap();
            file.to_string_lossy().into_owned()
        };
        let script = make("node_modules/@openai/codex/bin/codex.js");
        let wrapper = ProcessImage {
            executable: "node".into(),
            argv: Some(vec!["node".into(), script, "/clear".into()]),
        };
        let target = "x86_64-pc-windows-msvc";
        let targets = &[("codex-win32-x64", target, "codex.exe")];
        let child = |file: String, arg: &str| ProcessImage {
            executable: file.clone(),
            argv: Some(vec![file, arg.into()]),
        };
        let valid = make(&format!(
            "node_modules/@openai/codex-win32-x64/vendor/{target}/bin/codex.exe"
        ));
        assert!(matches_package(
            &wrapper,
            &child(valid.clone(), "/clear"),
            targets
        ));
        assert!(!matches_package(
            &wrapper,
            &child(valid, "different"),
            targets
        ));

        #[cfg(windows)]
        {
            let moved = |dir: &str, arg: &str| {
                let tail = format!("node_modules/@openai/codex-win32-x64/vendor/{target}/bin/codex.exe");
                let original = make(&format!("node_modules/@openai/codex/{tail}"));
                let mut process = child(original, arg);
                process.executable = make(&format!("node_modules/@openai/{dir}/{tail}"));
                process
            };
            let mut retired = moved(".codex-Ab_c12-d", "/clear");
            assert!(matches_package(&wrapper, &retired, targets));
            retired.argv.as_mut().unwrap()[0] = retired.executable.clone();
            assert!(!matches_package(&wrapper, &retired, targets));
            assert!(!matches_package(&wrapper, &moved(".codex-Ab_c12-d", "other"), targets));
            assert!(!matches_package(&wrapper, &moved(".codex-unrelated", "/clear"), targets));
        }
        let elsewhere = make(&format!("other/vendor/{target}/bin/codex.exe"));
        assert!(!matches_package(
            &wrapper,
            &child(elsewhere, "/clear"),
            targets
        ));
    }
}
