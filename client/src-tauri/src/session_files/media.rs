//! Pictures, animations and videos an agent names: the reference resolves against the
//! session's folder (`session_file_reference`, the dialog's rules); a file on
//! this computer is read in place, a peer's through the download cache. A
//! remote preview uses the device setting as its SFTP size ceiling. Each
//! token grants one file via zerus-file or a Linux video stream.
use super::*;
use std::collections::VecDeque;

/// Whole-file previews are capped. Linux video frames use the streaming route.
pub const PREVIEW_LIMIT: u64 = 64 * 1024 * 1024;
/// Tokens kept at once; the oldest goes first.
const GRANTS: usize = 256;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    #[default]
    None,
    Image,
    Animation,
    Video,
}

/// A file's media kind, by its extension.
pub fn kind(path: &str) -> Kind {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let Some((_, suffix)) = name.rsplit_once('.') else {
        return Kind::None;
    };
    match suffix.to_ascii_lowercase().as_str() {
        "png" | "jpg" | "jpeg" | "webp" | "bmp" => Kind::Image,
        "gif" => Kind::Animation,
        "mp4" | "webm" | "mov" | "mkv" | "m4v" | "avi" => Kind::Video,
        _ => Kind::None,
    }
}

/// The files the webview may read, by token.
#[derive(Default)]
pub struct Grants {
    order: VecDeque<String>,
    paths: HashMap<String, Grant>,
}

#[derive(Clone, PartialEq)]
struct Grant {
    path: PathBuf,
    remote: bool,
    #[cfg(target_os = "linux")]
    video: Option<video::Identity>,
}

impl Grants {
    fn grant(&mut self, file: Grant) -> String {
        if let Some((token, _)) = self.paths.iter().find(|(_, granted)| **granted == file) {
            self.order.retain(|key| key != token);
            self.order.push_back(token.clone());
            return token.clone();
        }
        let token = uuid::Uuid::new_v4().simple().to_string();
        self.paths.insert(token.clone(), file);
        self.order.push_back(token.clone());
        while self.order.len() > GRANTS {
            if let Some(old) = self.order.pop_front() {
                self.paths.remove(&old);
            }
        }
        token
    }
    pub fn path(&self, token: &str) -> Option<PathBuf> {
        (token.len() == 32 && token.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| self.paths.get(token).map(|p| p.path.clone()))
            .flatten()
    }
}

/// One answer: `ready` with a token, `loading` (a `session-media` event
/// follows with the same request), `click` (manual download needed) or `error` with its code: `invalid`, `unknown_folder`, `missing`,
/// `too_large`, `offline`, `not_media` or `failed` (with the detail).
#[derive(Clone, Debug, Default, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub struct MediaAnswer {
    pub request: u64,
    pub state: String,
    pub code: String,
    pub detail: String,
    pub token: String,
    pub kind: Kind,
    pub size: u64,
    pub name: String,
}

fn error(request: u64, code: &str, detail: String, kind: Kind, name: String) -> MediaAnswer {
    MediaAnswer {
        request,
        state: "error".into(),
        code: code.into(),
        detail,
        kind,
        name,
        ..Default::default()
    }
}

/// What a file on this computer allows.
pub fn local_answer(
    request: u64,
    path: &Path,
    open: bool,
    remote: bool,
    grants: &Mutex<Grants>,
) -> MediaAnswer {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let kind = kind(&path.to_string_lossy());
    if kind == Kind::None {
        return error(request, "not_media", String::new(), kind, name);
    }
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => metadata,
        _ => return error(request, "missing", String::new(), kind, name),
    };
    let size = metadata.len();
    let streaming = cfg!(target_os = "linux") && kind == Kind::Video;
    if !open && !streaming && size > PREVIEW_LIMIT {
        return error(request, "too_large", String::new(), kind, name);
    }
    let token = lock(grants).grant(Grant {
        path: path.to_path_buf(),
        remote,
        #[cfg(target_os = "linux")]
        video: streaming.then(|| video::Identity::from(&metadata)),
    });
    MediaAnswer {
        request,
        state: "ready".into(),
        token,
        kind,
        size,
        name,
        ..Default::default()
    }
}

impl SessionFiles {
    pub(super) fn media(
        self: &Arc<Self>,
        request: u64,
        computer: String,
        href: String,
        key: String,
        open: bool,
    ) -> MediaAnswer {
        let remote = !computer.is_empty();
        let state = self.app.state::<crate::commands::AppState>();
        let Some(row) = state.pump().row(&computer, &key) else {
            return error(
                request,
                "unknown_folder",
                String::new(),
                Kind::None,
                String::new(),
            );
        };
        let cwd = if row.cwd.is_empty() {
            row.cwd_canonical
        } else {
            row.cwd
        };
        let style = if !remote {
            paths::build()
        } else if cwd.as_bytes().get(1) == Some(&b':') {
            Style::Windows
        } else {
            Style::Posix
        };
        let target = session_file_reference::parse(&href, style);
        let shown = kind(&target.path);
        // A Windows peer's path separates with backslashes too.
        let name = download_cache::filename(&target.path.replace('\\', "/"));
        if target.path.is_empty() {
            return error(request, "invalid", String::new(), shown, name);
        }
        let home = self.app.path().home_dir().ok();
        let mut resolved = session_file_reference::resolve(
            &target,
            &cwd,
            if remote {
                None
            } else {
                home.as_deref().and_then(Path::to_str)
            },
            style,
        );
        if remote && resolved.is_empty() && target.path.starts_with("~/") {
            resolved = target.path.clone();
        }
        if resolved.is_empty() {
            return error(request, "unknown_folder", String::new(), shown, name);
        }
        if !remote {
            return local_answer(request, Path::new(&resolved), open, false, &self.media);
        }
        if shown == Kind::None {
            return error(request, "not_media", String::new(), shown, name);
        }
        if !self.online(&computer) {
            return error(request, "offline", String::new(), shown, name);
        }
        let limit = (!open).then(|| {
            self.app
                .state::<crate::settings::Store>()
                .0
                .get("downloads/previewMiB")
                .as_u64()
                .unwrap_or(0)
                .min(64)
                << 20
        });
        let me = self.clone();
        let root = crate::files::folder(&self.app);
        let answered = name.clone();
        self.downloads.cached_with_limit(
            root,
            Source {
                host: computer,
                path: resolved,
            },
            false,
            limit,
            Box::new(move |result| {
                let answer = match result {
                    Ok((path, _)) => {
                        external_file::mark_downloaded(&path);
                        let mut answer = local_answer(request, &path, open, true, &me.media);
                        answer.name = answered;
                        answer
                    }
                    Err(_) if !open => MediaAnswer {
                        request,
                        state: "click".into(),
                        kind: shown,
                        name: answered,
                        ..Default::default()
                    },
                    Err(detail) => error(request, "failed", detail, shown, answered),
                };
                let _ = me.app.emit("session-media", answer);
            }),
        );
        MediaAnswer {
            request,
            state: "loading".into(),
            kind: shown,
            name,
            ..Default::default()
        }
    }

    /// The granted file, for the `zerus-file` media route.
    pub fn media_path(&self, token: &str) -> Option<PathBuf> {
        lock(&self.media).path(token)
    }

    #[cfg(target_os = "linux")]
    pub(super) fn granted_video(&self, token: &str) -> Option<(PathBuf, video::Identity)> {
        let grants = lock(&self.media);
        let grant = grants.paths.get(token)?;
        Some((grant.path.clone(), grant.video?))
    }

    /// "Open in default app": a granted file only.
    pub(super) fn media_external(self: &Arc<Self>, token: &str) -> Result<(), String> {
        let Grant { path, remote, .. } = lock(&self.media)
            .paths
            .get(token)
            .cloned()
            .ok_or_else(|| "This file is no longer available.".to_string())?;
        if !path.is_file() {
            return Err("This file is no longer available.".into());
        }
        self.open(
            path,
            if remote {
                Origin::OtherMachine
            } else {
                Origin::ThisComputer
            },
            false,
        );
        Ok(())
    }
}

#[tauri::command(async)]
pub fn session_media(
    files: tauri::State<'_, Arc<SessionFiles>>,
    request: u64,
    computer: String,
    href: String,
    key: String,
    open: bool,
) -> MediaAnswer {
    files.media(request, computer, href, key, open)
}

#[tauri::command(async)]
pub fn session_media_external(
    files: tauri::State<'_, Arc<SessionFiles>>,
    token: String,
) -> Result<(), String> {
    files.media_external(&token)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_follow_the_file_extension() {
        assert_eq!(kind("/work/shot.PNG"), Kind::Image);
        assert_eq!(kind("C:\\work\\a.jpeg"), Kind::Image);
        assert_eq!(kind("spin.gif"), Kind::Animation);
        assert_eq!(kind("/tmp/demo.webm"), Kind::Video);
        assert_eq!(kind("/tmp/notes.md"), Kind::None);
        assert_eq!(kind("/tmp/no-extension"), Kind::None);
        assert_eq!(kind("/tmp.d/file"), Kind::None);
    }

    #[test]
    fn grants_are_bounded_tokens_for_granted_files_only() {
        let mut grants = Grants::default();
        let picture = |path: &str| Grant {
            path: PathBuf::from(path),
            remote: false,
            #[cfg(target_os = "linux")]
            video: None,
        };
        let first = grants.grant(picture("/work/a.png"));
        assert_eq!(first.len(), 32);
        assert_eq!(
            grants.grant(picture("/work/a.png")),
            first,
            "one token per file"
        );
        assert_eq!(grants.path(&first), Some(PathBuf::from("/work/a.png")));
        assert_eq!(grants.path("../../etc/passwd"), None);
        assert_eq!(grants.path(&"0".repeat(32)), None);
        for n in 0..GRANTS {
            grants.grant(picture(&format!("/work/{n}.png")));
        }
        assert_eq!(grants.path(&first), None, "the oldest token goes first");
        assert!(grants.paths.len() <= GRANTS);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn large_local_and_cached_videos_allow_streaming_but_images_keep_the_cap() {
        let dir = tempfile::tempdir().unwrap();
        let grants = Mutex::new(Grants::default());
        let video = dir.path().join("clip.mp4");
        let image = dir.path().join("picture.png");
        std::fs::File::create(&video)
            .unwrap()
            .set_len(PREVIEW_LIMIT + 1)
            .unwrap();
        for cached in [false, true] {
            let answer = local_answer(1, &video, false, cached, &grants);
            assert_eq!(answer.state, "ready");
            assert_eq!(answer.kind, Kind::Video);
            assert_eq!(answer.size, PREVIEW_LIMIT + 1);
        }
        std::fs::rename(video, &image).unwrap();
        assert_eq!(
            local_answer(2, &image, false, false, &grants).code,
            "too_large"
        );
    }

    #[test]
    fn a_local_file_is_granted_within_the_preview_rules() {
        let dir = std::env::temp_dir().join(format!("zerus-media-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let picture = dir.join("shot.png");
        std::fs::write(&picture, [137, 80, 78, 71]).unwrap();
        let grants = Mutex::new(Grants::default());
        let answer = local_answer(7, &picture, false, false, &grants);
        assert_eq!(
            (
                answer.request,
                answer.state.as_str(),
                answer.kind,
                answer.size,
                answer.name.as_str()
            ),
            (7, "ready", Kind::Image, 4, "shot.png")
        );
        assert_eq!(lock(&grants).path(&answer.token), Some(picture.clone()));
        let missing = local_answer(8, &dir.join("gone.png"), false, false, &grants);
        assert_eq!(
            (
                missing.state.as_str(),
                missing.code.as_str(),
                missing.token.as_str()
            ),
            ("error", "missing", "")
        );
        let text = dir.join("notes.txt");
        std::fs::write(&text, "x").unwrap();
        assert_eq!(
            local_answer(9, &text, true, false, &grants).code,
            "not_media"
        );
        assert_eq!(
            local_answer(10, &dir, true, false, &grants).code,
            "not_media"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
