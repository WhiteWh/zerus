//! Private, checkout-local fingerprints for declared registered job artifacts.
use super::*;
use sha2::Digest;

const ARTIFACT_BYTES: usize = 256 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Artifact {
    pub(crate) path: String,
    pub(crate) bytes: usize,
    pub(crate) sha256: String,
    generation: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct JobResult {
    pub(crate) revision: String,
    pub(crate) root: String,
    root_relative: PathBuf,
    root_identity: profile::DirectoryId,
    pub(crate) artifacts: Vec<Artifact>,
}

pub(crate) struct Start {
    checkout: PathBuf,
    identity: profile::DirectoryId,
    revision: String,
}

impl Start {
    pub(super) fn new(checkout: PathBuf) -> Option<Self> {
        let identity = profile::DirectoryId::read(&checkout).ok()?;
        let revision = revision(&checkout)?;
        Some(Self {
            checkout,
            identity,
            revision,
        })
    }
}

fn git(checkout: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let mut command = crate::state::teams::dispatcher::git_command(checkout.to_str()?);
    let (status, stdout, _) = platform::run_bounded_git(
        command.args(args),
        [8192, 2048],
        Instant::now() + Duration::from_secs(3),
        &|| false,
    )
    .ok()?;
    status.success().then_some(stdout)
}

fn revision(checkout: &Path) -> Option<String> {
    if !git(checkout, &["status", "--porcelain", "--untracked-files=no"])?.is_empty() {
        return None;
    }
    let head = String::from_utf8(git(checkout, &["rev-parse", "--verify", "HEAD"])?).ok()?;
    let head = head.trim();
    (matches!(head.len(), 40 | 64) && head.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then(|| head.to_owned())
}

fn fingerprint(
    root: &Path,
    identity: profile::DirectoryId,
    path: &str,
) -> Decision<(Artifact, Vec<u8>)> {
    let (mut file, _) = files::declared_file(root, identity, path)?;
    let before = platform::FileIdentity::of(&file).map_err(|_| Refusal::FileUnavailable)?;
    let mut bytes = Vec::new();
    (&mut file)
        .take(ARTIFACT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Refusal::FileUnavailable)?;
    if bytes.len() > ARTIFACT_BYTES {
        return Err(Refusal::ResultTooLarge);
    }
    let (current, _) = files::declared_file(root, identity, path)?;
    if platform::FileIdentity::of(&file).ok() != Some(before)
        || platform::FileIdentity::of(&current).ok() != Some(before)
        || file.metadata().ok().map(|meta| meta.len()) != Some(bytes.len() as u64)
    {
        return Err(Refusal::FileConflict);
    }
    let generation = Sha256::digest(format!(
        "{}:{}:{}:{}",
        before.device, before.inode, before.modified, before.modified_nanos
    ));
    let record = Artifact {
        path: path.into(),
        bytes: bytes.len(),
        sha256: format!("{:x}", Sha256::digest(&bytes)),
        generation: format!("{generation:x}"),
    };
    Ok((record, bytes))
}

impl JobResult {
    pub(super) fn finish(
        start: Start,
        root: &Path,
        identity: profile::DirectoryId,
        logical: &str,
        files: &[Value],
    ) -> Option<Self> {
        let root_relative = root.strip_prefix(&start.checkout).ok()?.to_owned();
        if profile::DirectoryId::read(&start.checkout).ok()? != start.identity
            || revision(&start.checkout)? != start.revision
            || profile::DirectoryId::read(root).ok()? != identity
        {
            return None;
        }
        let artifacts = files
            .iter()
            .filter(|file| file["status"] == "present" && file["fresh"] == true)
            .filter_map(|file| fingerprint(root, identity, file["path"].as_str()?).ok())
            .map(|(record, _)| record)
            .take(4)
            .collect();
        Some(Self {
            revision: start.revision,
            root: logical.into(),
            root_relative,
            root_identity: identity,
            artifacts,
        })
    }

    pub(crate) fn artifact(&self, checkout: &Path, expected: &Artifact) -> anyhow::Result<Vec<u8>> {
        use anyhow::{anyhow, ensure};
        ensure!(
            self.artifacts.contains(expected)
                && self
                    .root_relative
                    .components()
                    .all(|component| matches!(component, std::path::Component::Normal(_))),
            "The artifact does not belong to this registered job"
        );
        let root = checkout.join(&self.root_relative);
        ensure!(
            platform::canonical(&root).ok().as_deref() == Some(root.as_path()),
            "The original registered root is unavailable"
        );
        let (found, bytes) = fingerprint(&root, self.root_identity, &expected.path)
            .map_err(|_| anyhow!("The original artifact is unavailable"))?;
        ensure!(
            &found == expected,
            "The original artifact is unavailable because its contents changed"
        );
        Ok(bytes)
    }
}

pub(crate) fn receipt(
    state: &Path,
    id: Uuid,
    team: &str,
    task: u32,
    member: &str,
    attempt: &str,
    project: &str,
    workspace: &str,
    checkout: &Path,
) -> anyhow::Result<(JobResult, String)> {
    use anyhow::{ensure, Context};
    let value = ledger::review_receipt(
        state, id, team, task, member, attempt, project, workspace, checkout,
    )?;
    ensure!(
        value["status"] == "completed",
        "The registered job did not complete successfully"
    );
    let proof = serde_json::from_value(value["team_review"].clone())
        .context("The registered job has no verified revision and artifact receipt")?;
    let log = value["tail"]
        .as_str()
        .unwrap_or_default()
        .chars()
        .take(4000)
        .collect();
    Ok((proof, log))
}
