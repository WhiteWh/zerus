//! Preserve the platform opener; a local Linux WebKit launch sanitizes its child.
use std::path::Path;
use tauri::AppHandle;
use tauri_plugin_opener::OpenerExt;

#[cfg(any(feature = "media", all(feature = "live", target_os = "linux")))]
pub fn url(app: &AppHandle, url: &str) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    if std::env::var_os(crate::child_environment::WEBKIT_MARKER).is_some() {
        return crate::settings::open_url(url).map_err(|error| error.to_string());
    }
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|error| error.to_string())
}

pub fn path(app: &AppHandle, path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    if path.is_absolute() && path.is_dir() {
        return windows_folder(path);
    }
    #[cfg(target_os = "linux")]
    if std::env::var_os(crate::child_environment::WEBKIT_MARKER).is_some() {
        path.metadata().map_err(|error| error.to_string())?;
        return crate::settings::open_url(&path.to_string_lossy())
            .map_err(|error| error.to_string());
    }
    app.opener()
        .open_path(path.to_string_lossy(), None::<&str>)
        .map_err(|error| error.to_string())
}

/// Shell namespace activation can wait indefinitely for Explorer. Dispatch
/// a verified folder as one literal argument, just as Settings opens a URL.
#[cfg(windows)]
pub(crate) fn windows_folder(path: &Path) -> Result<(), String> {
    use std::process::Stdio;
    let explorer = std::env::var_os("SystemRoot")
        .map(std::path::PathBuf::from)
        .filter(|root| root.is_absolute())
        .ok_or("Windows system directory is unavailable")?
        .join("explorer.exe");
    let mut child = crate::child_environment::spawn(
        crate::child_environment::command(explorer)
            .arg(dunce::simplified(path))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null()),
    )
    .map_err(|error| error.to_string())?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}
