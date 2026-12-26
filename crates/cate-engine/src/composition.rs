//! What `serve` adds to every workspace it composes: the host's shell, agent
//! profiles, credentials and skills.
use super::ServeOptions;
use std::{collections::BTreeMap, io, path::PathBuf, sync::Arc, time::Duration};

const LOGIN: Duration = Duration::from_secs(8);

pub(super) struct Composition {
    github_credential: Option<PathBuf>,
    default_keychain: bool,
    memory_passwords: bool,
    bundled_skills: Option<PathBuf>,
    github_stand_in: Option<u16>,
    profile: Option<cate_engine::TerminalShellProfile>,
    agents: Option<BTreeMap<cate_model::AgentProvider, cate_engine::AgentLaunchProfile>>,
    login: Option<PathBuf>,
}

pub(super) struct Prepared {
    pub(super) composition: Arc<Composition>,
    pub(super) direct: Option<super::direct_host::DirectHost>,
    /// The Bonjour helper, and whether a helper that is gone is an error.
    pub(super) bonjour: Option<(PathBuf, bool)>,
}

impl ServeOptions {
    /// Read what the options name, before anything starts. `installed` is a
    /// desktop's engine, which is told its helpers by the environment.
    pub(super) fn prepare(
        mut self,
        installed: bool,
    ) -> Result<Prepared, Box<dyn std::error::Error>> {
        let direct = self.direct.prepare()?;
        let agents = self.agents()?;
        let installed_skills = installed
            .then(|| std::env::var_os(cate_foundation::INSTALLED_SKILL_ROOT_ENV))
            .flatten()
            .map(PathBuf::from);
        #[cfg(target_os = "macos")]
        let bonjour = match self.bonjour_helper.take() {
            Some(helper) => Some((helper, true)),
            None => installed
                .then(|| std::env::var_os(cate_foundation::INSTALLED_BONJOUR_HELPER_ENV))
                .flatten()
                .map(|helper| (PathBuf::from(helper), false)),
        };
        #[cfg(not(target_os = "macos"))]
        let bonjour = None;
        #[cfg(target_os = "macos")]
        let default_keychain = self.browser_passwords_default_keychain;
        #[cfg(not(target_os = "macos"))]
        let default_keychain = false;
        let composition = Composition {
            github_credential: self.github_credential_file.take(),
            default_keychain,
            memory_passwords: self.browser_passwords_memory,
            bundled_skills: self.bundled_skills.take().or(installed_skills),
            github_stand_in: self.github_stand_in,
            login: self.login_environment_program.clone(),
            agents,
            profile: self.profile()?,
        };
        if let Err(error) = cate_foundation::raise_open_files() {
            eprintln!("cate-engine: the open file limit stays low: {error}");
        }
        Ok(Prepared {
            composition: Arc::new(composition),
            direct,
            bonjour,
        })
    }

    fn agents(
        &self,
    ) -> io::Result<Option<BTreeMap<cate_model::AgentProvider, cate_engine::AgentLaunchProfile>>>
    {
        use std::io::Read;
        const MAX_BYTES: u64 = 512 * 1024;
        let Some(path) = self.agent_profiles.as_ref() else {
            return Ok(None);
        };
        if !std::fs::metadata(path)?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "agent profile catalog must be a regular file",
            ));
        }
        let mut contents = Vec::new();
        std::fs::File::open(path)?
            .take(MAX_BYTES + 1)
            .read_to_end(&mut contents)?;
        if contents.len() as u64 > MAX_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "agent profile catalog exceeds its byte limit",
            ));
        }
        serde_json::from_slice(&contents).map(Some).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "invalid agent profile catalog")
        })
    }
}

impl Composition {
    /// The workspace of `config` with everything of this host, not yet served.
    /// `resume` names the deliberately stopped epoch of a folder's own socket.
    pub(super) async fn start(
        &self,
        mut config: cate_engine::EngineConfig,
        resume: Option<cate_model::EpochId>,
    ) -> Result<cate_engine::LocalRuntime, Box<dyn std::error::Error>> {
        if let Some(path) = self.github_credential.as_ref() {
            config = config.with_github_credential_file(path)?;
        }
        #[cfg(target_os = "macos")]
        if self.default_keychain {
            config = config.with_browser_passwords(Box::new(
                cate_engine::browser_passwords::KeychainVault::default_keychain(
                    cate_engine::browser_passwords::KEYCHAIN_SERVICE.into(),
                )?,
            ))?;
        }
        if self.memory_passwords {
            config = config.with_browser_passwords(Box::new(
                cate_engine::browser_passwords::MemoryVault::default(),
            ))?;
        }
        if let Some(root) = self.bundled_skills.as_ref() {
            config = config.with_bundled_skill_root(root)?;
        }
        if let Some(port) = self.github_stand_in {
            config = config.with_github_stand_in(port);
        }
        let mut runtime = match (resume, self.profile.clone()) {
            (Some(epoch), profile) => {
                config
                    .start_local_terminals_resuming(profile, epoch)
                    .await?
            }
            (None, Some(profile)) => config.start_local_terminals_with_shell(profile).await?,
            (None, None) => config.start_local_terminals().await?,
        };
        if let Some(profiles) = self.agents.clone() {
            runtime.configure_agent_launches(profiles)?;
        } else {
            // The engine archive ships the `cate` hook bridge beside the engine.
            let bridge = std::env::current_exe()
                .ok()
                .and_then(|engine| Some(engine.parent()?.join("cate")));
            runtime.enable_agent_discovery(bridge)?;
        }
        runtime.continue_terminals();
        runtime.enable_model_rates();
        if let Some(program) = self.login.clone() {
            let sessions = runtime
                .terminal_sessions()
                .expect("composed terminal owner");
            sessions.configure_startup_login(program.clone(), LOGIN)?;
            let request = cate_engine::LoginCaptureRequest {
                epoch: runtime.endpoint().epoch().clone(),
                operation: 1,
                environment_program: program,
                timeout: LOGIN,
            };
            sessions.capture_login_environment(request).await?;
        }
        Ok(runtime)
    }
}
