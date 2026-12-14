//! Team authorization reuses the Project Tools catalog, pairing and worktree gates.
use super::*;
use anyhow::{Context, Result, anyhow, ensure};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Selection {
    pub folder_id: String,
    pub peer: Uuid,
    pub worktree: Worktree,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Worktree {
    Existing { id: String },
    Create,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Approved {
    binding: Binding,
    anchor: PathBuf,
    identity: DirectoryId,
    revision: Uuid,
    pair: String,
    pub(crate) selection: Selection,
    pub(crate) agent: String,
    pub(crate) computer: String,
    pub(crate) directory: String,
    pub(crate) checkout: Option<Checkout>,
}

fn error(reason: Refusal) -> anyhow::Error {
    reason.into()
}

impl Approved {
    pub(crate) fn review(
        config: &Config,
        project: &str,
        team_folder: &Path,
        selection: &Selection,
        agent: &str,
        computer: &str,
        directory: &str,
    ) -> Result<Self> {
        ensure!(
            cfg!(windows) && supports_native(agent),
            "This Team member cannot launch with managed Project Tools"
        );
        ensure!(
            !computer.is_empty() && !config.is_self(computer),
            "Choose the paired agent computer for Project Tools"
        );
        ensure!(
            directory.len() <= 8192
                && !directory.chars().any(char::is_control)
                && Path::new(directory).is_absolute(),
            "Choose an absolute launch folder on the agent computer"
        );
        let binding = Binding {
            project_id: project.into(),
            folder_id: selection.folder_id.clone(),
            machine_id: local_machine(config).map_err(error)?,
        };
        let anchor = binding.verify(config).map_err(error)?;
        ensure!(
            platform::canonical(team_folder)? == anchor.path,
            "Team is not anchored to the registered local project checkout"
        );
        let stored = binding
            .existing(config, &anchor)
            .map_err(error)?
            .ok_or_else(|| anyhow!("Register Project Tools for the Team's project first"))?;
        let peer = pairing::Peer {
            alias: computer.into(),
            machine_id: selection.peer,
        };
        let pair = pairing::team_pair(config, &binding, &anchor, &peer).map_err(error)?;
        let checkout = match &selection.worktree {
            Worktree::Existing { id } => choose_worktree(config, &anchor, Some(id))
                .map_err(|diagnostic| error(diagnostic.reason))?,
            Worktree::Create => None,
        };
        Ok(Self {
            binding,
            anchor: anchor.path,
            identity: anchor.identity,
            revision: stored
                .registry_revision
                .ok_or_else(|| error(Refusal::WrongProject))?,
            pair,
            selection: selection.clone(),
            agent: agent.into(),
            computer: computer.into(),
            directory: directory.into(),
            checkout,
        })
    }

    pub(crate) fn project(&self) -> &str {
        &self.binding.project_id
    }

    pub(crate) fn executor(&self) -> Uuid {
        self.binding.machine_id
    }

    fn peer(&self) -> pairing::Peer {
        pairing::Peer {
            alias: self.computer.clone(),
            machine_id: self.selection.peer,
        }
    }

    fn anchor(&self, config: &Config) -> Result<DirectoryBinding> {
        let anchor = self.binding.verify(config)
            .map_err(error)
            .context("Could not verify the Team's catalog project folder")?;
        ensure!(
            anchor.path == self.anchor && anchor.identity == self.identity,
            "The approved Team project checkout changed"
        );
        Ok(anchor)
    }

    pub(crate) fn check(&self, config: &Config) -> Result<()> {
        let anchor = self.anchor(config)?;
        let profile = self.binding.existing(config, &anchor)
            .map_err(error)
            .context("Could not verify the Team's registered Project Tools profile")?;
        ensure!(
            profile.and_then(|stored| stored.registry_revision) == Some(self.revision),
            "The Project Tools registration changed after Team approval"
        );
        ensure!(
            pairing::team_pair(config, &self.binding, &anchor, &self.peer()).map_err(error)?
                == self.pair,
            "The approved Project Tools pair changed"
        );
        if let Some(checkout) = &self.checkout {
            ensure!(
                checkout.verify(
                    &config.state,
                    &anchor.path,
                    Instant::now() + Duration::from_secs(3)
                ),
                "The approved Team worktree changed"
            );
        }
        Ok(())
    }

    pub(crate) fn record_created(
        &mut self,
        config: &Config,
        folder: &Path,
        branch: &str,
    ) -> Result<()> {
        ensure!(
            self.checkout.is_none() && self.selection.worktree == Worktree::Create,
            "The Team worktree is already selected"
        );
        // Capture ownership before the next catalog read. A transient lock
        // must not discard the identity of a checkout we have just made.
        // The caller persists this receipt and runs check() before dispatch.
        self.checkout = Some(
            state::project_worktrees::select_created(
                &config.state,
                &self.anchor,
                folder,
                branch,
                Instant::now() + Duration::from_secs(3),
            )
            .ok_or_else(|| anyhow!("The new Team worktree's ownership could not be verified"))?,
        );
        Ok(())
    }

    pub(crate) fn verify_run(
        &self,
        config: &Config,
        run: &NativeRun,
        launch_id: Option<&str>,
    ) -> Result<VerifiedRun> {
        self.check(config)?;
        ensure!(
            self.checkout.is_some(),
            "The Team worktree has no verified receipt"
        );
        ensure!(
            !run.conversation_id.is_empty(),
            "The native conversation is still unconfirmed"
        );
        let target = pairing::Run {
            peer: self.peer(),
            session_id: run.session_id.clone(),
            name: run.name.clone(),
            run_id: run.run_id.clone(),
            native: Some(pairing::TeamRun {
                directory: self.directory.clone(),
                conversation_id: run.conversation_id.clone(),
                launch_id: launch_id.map(str::to_owned),
            }),
        };
        let anchor = self.anchor(config)?;
        let (access, answer) =
            pairing::verify_run_metadata(config, &self.binding, &anchor, &target, Some(&self.pair))
                .map_err(error)
                .context("Session has no verified live Zerus Project Tools binding")?;
        ensure!(
            answer["native_verified"] == true,
            "The agent computer did not confirm the live Zerus Project Tools adapter"
        );
        Ok(VerifiedRun { access })
    }

    pub(crate) fn grant(&self, config: &Config, verified: VerifiedRun) -> Result<()> {
        self.change_grant(config, verified, None)
    }

    pub(crate) fn transfer(
        &self, config: &Config, previous: &NativeRun, verified: VerifiedRun,
    ) -> Result<()> {
        self.change_grant(config, verified, Some(previous))
    }

    fn change_grant(
        &self, config: &Config, verified: VerifiedRun, previous: Option<&NativeRun>,
    ) -> Result<()> {
        let worktree = self
            .checkout
            .as_ref()
            .ok_or_else(|| error(Refusal::WorktreeUnverified))?;
        self.check(config)?;
        change_checked(config, self.project(), |current| {
            let anchor = self.anchor(config).map_err(|error| {
                error.downcast_ref::<Refusal>()
                    .copied()
                    .unwrap_or(Refusal::WrongProject)
            })?;
            self.binding.check_stored(&anchor, current.as_ref())?;
            let mut stored = current.ok_or(Refusal::WrongProject)?;
            if stored.registry_revision != Some(self.revision)
                || !worktree.verify(
                    &config.state,
                    &anchor.path,
                    Instant::now() + Duration::from_secs(3),
                )
                || pairing::team_pair(config, &self.binding, &anchor, &self.peer())? != self.pair
            {
                return Err(Refusal::WorktreeUnverified.into());
            }
            let existing = stored
                .accesses()
                .find(|(row, _)| row.same_label(&verified.access));
            if let Some((row, scope)) = existing {
                if previous.is_none() && row == &verified.access && scope == Some(worktree) {
                    return Ok(stored);
                }
                if !previous.is_some_and(|previous| {
                    row.machine_id == self.selection.peer && row.name == previous.name
                        && row.run_id == previous.run_id && scope == Some(worktree)
                }) {
                    return Err(Refusal::FileConflict.into());
                }
            }
            if let Some(previous) = previous {
                let count = stored.scoped_grants.len();
                stored.scoped_grants.retain(|row| {
                    row.session.machine_id != self.selection.peer || row.session.name != previous.name
                        || row.session.run_id != previous.run_id || row.worktree != *worktree
                });
                if stored.scoped_grants.len() + 1 != count {
                    return Err(Refusal::ToolNotGranted.into());
                }
            }
            apply_access(
                config,
                self.project(),
                &mut stored,
                verified.access,
                Some(worktree.clone()),
            )?;
            Ok(stored)
        })
        .map_err(|diagnostic| error(diagnostic.reason))?;
        Ok(())
    }

    pub(crate) fn has_grant(&self, config: &Config, run: &NativeRun) -> Result<bool> {
        let worktree = self
            .checkout
            .as_ref()
            .ok_or_else(|| error(Refusal::WorktreeUnverified))?;
        let anchor = self.anchor(config)?;
        let stored = self
            .binding
            .existing(config, &anchor)
            .map_err(error)?
            .ok_or_else(|| error(Refusal::ToolNotGranted))?;
        if pairing::team_pair(config, &self.binding, &anchor, &self.peer()).map_err(error)?
            != self.pair
            || !worktree.verify(
                &config.state,
                &anchor.path,
                Instant::now() + Duration::from_secs(3),
            )
        {
            return Ok(false);
        }
        Ok(stored.scoped_grants.iter().any(|scope| {
            scope.session.machine_id == self.selection.peer
                && scope.session.name == run.name
                && scope.session.run_id == run.run_id
                && scope.worktree == *worktree
        }))
    }
}

pub(crate) struct VerifiedRun {
    access: Access,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct NativeRun {
    pub session_id: String,
    pub name: String,
    pub run_id: String,
    pub conversation_id: String,
}
