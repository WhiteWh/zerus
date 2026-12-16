//! Local desktop consent only. No CLI setter or renderer-supplied additions.
use serde_json::Value;
use tauri::AppHandle;

#[tauri::command]
pub async fn child_startup_view() -> Result<Option<Value>, String> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if !crate::actions::blocked() {
        return tauri::async_runtime::spawn_blocking(local::view)
            .await
            .map_err(|e| e.to_string())?
            .map(Some);
    }
    Ok(None)
}

#[tauri::command]
pub async fn child_startup_change(
    app: AppHandle,
    revision: String,
    action: String,
    remove: Option<String>,
) -> Result<Value, String> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if !crate::actions::blocked() {
        let picked = if action == "add" {
            crate::newsession::pick_local_folder(app.clone(), String::new()).await
        } else {
            None
        };
        return tauri::async_runtime::spawn_blocking(move || {
            local::change(app, revision, action, remove, picked)
        })
        .await
        .map_err(|e| e.to_string())?;
    }
    let _ = (app, revision, action, remove);
    Err("Child startup preferences are unavailable.".into())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod local {
    use super::*;
    use std::{
        io::Write,
        path::{Path, PathBuf},
    };
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
    use zerus_client_core::{
        child_trust::{self, Folder, Mode, Policy},
        text,
    };

    fn state() -> Result<PathBuf, String> {
        let root = std::env::var_os("HGS_STATE_DIR")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("XDG_STATE_HOME")
                    .map(PathBuf::from)
                    .or_else(|| {
                        std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state"))
                    })
                    .map(|p| p.join("hgs/sessions"))
            });
        root.filter(|p| p.is_absolute())
            .ok_or_else(|| "Missing local state directory".into())
    }

    fn load(dir: &Path) -> Result<Policy, String> {
        Policy::load(dir).map_err(|e| e.to_string())
    }

    pub(super) fn view() -> Result<Value, String> {
        serde_json::to_value(load(&state()?)?).map_err(|e| e.to_string())
    }

    fn confirm(app: &AppHandle, policy: &Policy) -> Result<bool, String> {
        let window = crate::main_window(app).ok_or("The main window is unavailable.")?;
        let render = |t: zerus_client_core::text::Text| crate::native_text::render(&t);
        let all = policy.mode == Mode::All;
        let title = if all {
            render(text!("Trust every folder and Codex startup hook?"))
        } else {
            render(text!("Allow child sessions to trust these folders?"))
        };
        let summary = render(text!("Agents here and on verified peers can confirm folder trust for new Codex, Claude Code and Kimi sessions on this computer. The account’s permissions apply, including bypass mode. Trust may persist for the account and subfolders after you turn this off."));
        let hooks = if all {
            render(text!("This includes all working folders, Git roots and Codex account and project hooks. Hooks can run code without asking you."))
        } else if policy.mode == Mode::Startup {
            render(text!("Codex can also save trust for the installed Zerus hooks on the launching account. Project hooks still require review."))
        } else {
            String::new()
        };
        let mut paths = policy
            .folders
            .iter()
            .rev()
            .take(4)
            .map(|f| f.path.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        if policy.folders.len() > 4 {
            paths.push_str(&format!(
                "\n{} {}",
                render(text!("Total folders")),
                policy.folders.len()
            ));
        }
        let message = if all {
            format!("{summary}\n\n{hooks}")
        } else {
            format!("{summary}\n{hooks}\n\n{paths}")
        };
        Ok(app
            .dialog()
            .message(message)
            .title(title)
            .parent(&window)
            .kind(MessageDialogKind::Warning)
            .buttons(MessageDialogButtons::OkCancelCustom(
                render(text!("Allow")),
                render(text!("Cancel")),
            ))
            .blocking_show())
    }

    pub(super) fn change(
        app: AppHandle,
        revision: String,
        action: String,
        remove: Option<String>,
        picked: Option<String>,
    ) -> Result<Value, String> {
        let dir = state()?;
        let original = load(&dir)?;
        let stale = "Child session settings changed. Reopen this page.";
        if original.revision != revision {
            return Err(stale.into());
        }
        let mut policy = original.clone();
        match action.as_str() {
            "manual" => policy.mode = Mode::Manual,
            "folders" => policy.mode = Mode::Folders,
            "startup" => policy.mode = Mode::Startup,
            "all" => policy.mode = Mode::All,
            "add" if policy.mode != Mode::All => {
                let Some(path) = picked else { return view() };
                let folder =
                    Folder::pick(Path::new(&path)).ok_or("Choose a local working folder.")?;
                policy.folders.retain(|f| f.path != folder.path);
                policy.folders.push(folder);
            }
            "remove" if policy.mode != Mode::All => {
                policy.folders.retain(|f| Some(&f.path) != remove.as_ref());
            }
            _ => return Err("Unknown child startup setting".into()),
        }
        let bytes = policy.encode().map_err(|e| e.to_string())?;
        if policy.expands_access_from(&original) {
            if policy.mode != Mode::All && !policy.folders.iter().all(Folder::matches) {
                return Err("Choose each trusted folder again if it moved or was replaced.".into());
            }
            if !confirm(&app, &policy)? {
                return view();
            }
        }
        static GUARD: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = GUARD.lock().map_err(|e| e.to_string())?;
        if load(&dir)? != original || crate::actions::blocked() {
            return Err(stale.into());
        }
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)
            .map_err(|e| e.to_string())?;
        let mut file = tempfile::NamedTempFile::new_in(&dir).map_err(|e| e.to_string())?;
        file.write_all(&bytes)
            .and_then(|_| file.as_file().sync_all())
            .map_err(|e| e.to_string())?;
        file.persist(child_trust::path(&dir))
            .map_err(|e| e.to_string())?;
        std::fs::File::open(&dir)
            .and_then(|d| d.sync_all())
            .map_err(|e| e.to_string())?;
        view()
    }
}
