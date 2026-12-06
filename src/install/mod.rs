//! Installation of optional third-party biology and chemistry tools.
//!
//! The installer owns the orchestration that used to live in application-specific shell and
//! PowerShell scripts: isolated Python environments, CPU/CUDA PyTorch selection, downloads,
//! source checkouts, model assets, and post-install verification. Callers choose the outer data
//! directory and can therefore share the same recipes without sharing application-specific path
//! discovery or UI code.
//!
//! Commands are always launched directly with [`std::process::Command`]. A shell is used only when
//! an upstream project itself distributes a shell installer.

use std::{
    error::Error,
    fmt,
    path::{Path, PathBuf},
    str::FromStr,
    sync::Arc,
};

use crate::{run::CommandSpec, status};

pub(crate) mod alphafold3;
mod boltz2;
mod boltzgen;
mod chai1;
mod common;
mod conda_tools;
mod gromacs;
mod gxtb;
mod igblast;
mod model_cache;
mod opendde;
pub(crate) mod openfold3;
mod package_cache;
pub(crate) mod protein_mpnn;
pub(crate) mod psi4;
pub(crate) mod pyscf;
mod python_tools;
mod uninstall;
mod xtb;

pub use uninstall::UninstallReport;

use crate::tool_definitions::Tool;

/// Directory created inside the platform's per-user data directory by [`default_root`].
const DEFAULT_ROOT_NAME: &str = "bio_tools";

/// The canonical per-user installation root, for callers that have no directory of their own.
///
/// Tool environments and model weights are machine-local and can reach tens of gigabytes, so this
/// is the platform's per-user *data* directory rather than a configuration or roaming one:
///
/// - Linux (and other Unix): `$XDG_DATA_HOME/bio_tools`, or `~/.local/share/bio_tools`
/// - macOS: `~/Library/Application Support/bio_tools`
/// - Windows: `%LOCALAPPDATA%\bio_tools`, or `%USERPROFILE%\AppData\Local\bio_tools`
///
/// If the home directory cannot be determined, this falls back to `.bio_tools` in the working
/// directory, which is the only location guaranteed to be writable.
pub fn default_root() -> PathBuf {
    match platform_data_dir() {
        Some(directory) => directory.join(DEFAULT_ROOT_NAME),
        None => PathBuf::from(".bio_tools"),
    }
}

/// `cfg!` rather than `#[cfg]` so every branch is type-checked on every platform.
fn platform_data_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        // LOCALAPPDATA rather than APPDATA: multi-gigabyte environments must not follow a roaming
        // profile between machines.
        return first_env_path(&["LOCALAPPDATA"])
            .or_else(|| Some(home_dir()?.join("AppData").join("Local")));
    }

    let home = home_dir()?;
    if cfg!(target_os = "macos") {
        return Some(home.join("Library").join("Application Support"));
    }

    // The XDG base directory specification requires a relative XDG_DATA_HOME to be ignored.
    Some(
        first_env_path(&["XDG_DATA_HOME"])
            .filter(|path| path.is_absolute())
            .unwrap_or_else(|| home.join(".local").join("share")),
    )
}

fn home_dir() -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) {
        &["USERPROFILE"]
    } else {
        &["HOME"]
    };
    first_env_path(names)
}

/// How per-tool environments and non-Python assets are laid out.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InstallLayout {
    /// Root containing source checkouts, binary distributions, and model data.
    pub tools_root: PathBuf,
    /// Root containing each isolated Python/micromamba environment.
    pub environments_root: PathBuf,
    /// Appended to a tool slug when naming its environment.
    pub environment_suffix: String,
}

impl InstallLayout {
    /// Layout used by Molchanica: `<root>/<slug>-venv` and `<root>/tools/<bundle>`.
    pub fn managed(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        Self {
            tools_root: root.join("tools"),
            environments_root: root,
            environment_suffix: "-venv".to_owned(),
        }
    }

    /// Layout used by applications that keep environments under a separate directory.
    pub fn split(tools_root: impl Into<PathBuf>, environments_root: impl Into<PathBuf>) -> Self {
        Self {
            tools_root: tools_root.into(),
            environments_root: environments_root.into(),
            environment_suffix: String::new(),
        }
    }

    /// Shared application layout: assets live directly under process_executables, while
    /// isolated Python and micromamba environments live under process_executables/python_envs.
    pub fn process_executables(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        Self::split(root.clone(), root.join("python_envs"))
    }

    pub fn environment(&self, slug: &str) -> PathBuf {
        self.environments_root
            .join(format!("{slug}{}", self.environment_suffix))
    }
}

/// Requested PyTorch wheel family.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum TorchBackendPreference {
    #[default]
    Auto,
    Cpu,
    /// 12.6
    Cuda126,
    // todo: Why doesn't this include CUDA 13? (Or a specific minor version in 13) Are these
    // todo cases covered by `Auto`? If so, why the asymetry here?
}

impl FromStr for TorchBackendPreference {
    type Err = InstallError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "cpu" => Ok(Self::Cpu),
            "cuda" | "cu126" | "cuda126" => Ok(Self::Cuda126),
            _ => Err(InstallError::InvalidConfiguration(
                "the torch backend must be auto, cpu, or cu126".to_owned(),
            )),
        }
    }
}

/// Configuration shared by all installation recipes.
#[derive(Clone, Debug)]
pub struct InstallConfig {
    pub layout: InstallLayout,
    pub torch_backend: TorchBackendPreference,
    pub uv_executable: Option<PathBuf>,
    /// Only consulted by the recipes that hand control to an upstream `install.sh`; everything
    /// else resolves [`InstallConfig::micromamba_executable`] instead.
    pub conda_executable: Option<PathBuf>,
    /// Root for the managed Miniconda installation. On WSL, Conda cannot unpack environments
    /// onto a Windows-mounted filesystem because its packages contain Unix symlinks. When this is
    /// unset the installer automatically uses a per-layout directory on WSL's native filesystem.
    pub conda_root: Option<PathBuf>,
    pub micromamba_executable: Option<PathBuf>,
    /// Project/release root containing optional adapter helper scripts.
    pub support_root: Option<PathBuf>,
    pub opendde_root: Option<PathBuf>,
    pub prewarm_opendde: bool,
    pub igblast_version: String,
    pub netsolp_models_url: Option<String>,
    /// conda-forge release, on Linux and macOS. Windows has one pinned release; see `gromacs.rs`.
    pub gromacs_version: String,
    pub gromacs_prefix: Option<PathBuf>,
}

impl InstallConfig {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            layout: InstallLayout::managed(root),
            torch_backend: TorchBackendPreference::Auto,
            uv_executable: None,
            conda_executable: None,
            conda_root: None,
            micromamba_executable: None,
            support_root: None,
            opendde_root: None,
            prewarm_opendde: true,
            igblast_version: "1.22.0".to_owned(),
            netsolp_models_url: None,
            gromacs_version: "2026.3".to_owned(),
            gromacs_prefix: None,
        }
    }

    /// Apply the compatibility environment variables used by the two original installers.
    pub fn apply_environment(mut self) -> Result<Self, InstallError> {
        if self.uv_executable.is_none() {
            self.uv_executable = first_env_path(&["BIO_TOOLS_UV", "MOLCHANICA_UV"]);
        }
        if self.conda_executable.is_none() {
            self.conda_executable = first_env_path(&["BIO_TOOLS_CONDA"]);
        }
        if self.conda_root.is_none() {
            self.conda_root = first_env_path(&["BIO_TOOLS_CONDA_ROOT"]);
        }
        if self.micromamba_executable.is_none() {
            self.micromamba_executable = first_env_path(&["BIO_TOOLS_MICROMAMBA"]);
        }
        if let Some(value) = first_env(&[
            "BIO_TOOLS_TORCH_BACKEND",
            "MOLCHANICA_TORCH_BACKEND",
            "BIO_WEB_TORCH_BACKEND",
        ]) {
            self.torch_backend = value.parse()?;
        }
        if self.opendde_root.is_none() {
            self.opendde_root = first_env_path(&["OPENDDE_ROOT_DIR"]);
        }
        if let Some(value) = first_env(&["IGBLAST_VERSION"]) {
            self.igblast_version = value;
        }
        if self.netsolp_models_url.is_none() {
            self.netsolp_models_url = first_env(&["NETSOLP_MODELS_URL"]);
        }
        if let Some(value) = first_env(&["GROMACS_VERSION"]) {
            self.gromacs_version = value;
        }
        if self.gromacs_prefix.is_none() {
            self.gromacs_prefix = first_env_path(&["GROMACS_INSTALL_PREFIX"]);
        }
        Ok(self)
    }
}

fn first_env(names: &[&str]) -> Option<String> {
    names
        .iter()
        .find_map(|name| std::env::var(name).ok().filter(|value| !value.is_empty()))
}

/// A Triton cache of its own for one tool environment.
///
/// Triton keys the helper modules it compiles (`cuda_utils.so`) by their C source and platform,
/// not by Python version, so environments on different Pythons with the same Triton release load
/// each other's builds from a shared `~/.triton/cache` and fail with "PY_SSIZE_T_CLEAN macro must
/// be defined for '#' formats". An operator's own `TRITON_CACHE_DIR` is split the same way. The
/// Python adapters' `run_command` does the same for the tools they launch.
fn triton_cache_dir(slug: &str) -> Option<PathBuf> {
    let base = first_env_path(&["TRITON_CACHE_DIR"])
        .or_else(|| home_dir().map(|home| home.join(".triton").join("cache")))?;
    Some(base.join(slug))
}

/// Run ops Apple's MPS lacks on the CPU instead of failing; Boltz-2 needs `linalg_svd`. macOS
/// only. An operator's own setting wins.
fn mps_fallback_environment() -> Option<(&'static str, &'static str)> {
    const NAME: &str = "PYTORCH_ENABLE_MPS_FALLBACK";

    (cfg!(target_os = "macos") && std::env::var_os(NAME).is_none()).then_some((NAME, "1"))
}

fn first_env_path(names: &[&str]) -> Option<PathBuf> {
    first_env(names).map(PathBuf::from)
}

/// Machine-readable outcome of a tool availability probe.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StatusKind {
    Pass,
    NotFound,
    Error,
}

/// Result returned by [Installer::status].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ToolStatus {
    pub result: StatusKind,
    pub detail: String,
    /// GPU or CPU when the installed runtime can report it.
    pub device: Option<String>,
}

/// Progress emitted at stable tool/step boundaries.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum InstallEvent {
    ToolStarted(Tool),
    Step { tool: Tool, description: String },
    Note { tool: Option<Tool>, message: String },
    ToolFinished(Tool),
}

/// Error from a recipe or one of its direct child processes.
#[derive(Debug)]
pub enum InstallError {
    Unsupported {
        tool: Tool,
        reason: String,
    },
    InvalidConfiguration(String),
    Io {
        action: String,
        source: std::io::Error,
    },
    Command {
        command: String,
        status: Option<i32>,
    },
    Download {
        url: String,
        message: String,
    },
}

impl InstallError {
    pub(crate) fn io(action: impl Into<String>, source: std::io::Error) -> Self {
        Self::Io {
            action: action.into(),
            source,
        }
    }
}

impl fmt::Display for InstallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported { tool, reason } => write!(f, "cannot install {tool}: {reason}"),
            Self::InvalidConfiguration(message) => f.write_str(message),
            Self::Io { action, source } => write!(f, "{action}: {source}"),
            Self::Command { command, status } => match status {
                Some(code) => write!(f, "`{command}` exited with status {code}"),
                None => write!(
                    f,
                    "`{command}` was terminated before reporting an exit status"
                ),
            },
            Self::Download { url, message } => write!(f, "unable to download {url}: {message}"),
        }
    }
}

impl Error for InstallError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// One failure in a multi-tool installation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InstallFailure {
    pub tool: Tool,
    pub error: String,
}

/// Results from [`Installer::install_many`]. Each recipe is attempted independently.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct InstallReport {
    pub installed: Vec<Tool>,
    pub failed: Vec<InstallFailure>,
}

impl InstallReport {
    pub fn is_success(&self) -> bool {
        self.failed.is_empty()
    }
}

type Reporter = Arc<dyn Fn(InstallEvent) + Send + Sync>;

/// Stateful installation context. The located uv/micromamba/Conda executables and selected Torch
/// backend are cached across recipes in one run.
pub struct Installer {
    pub config: InstallConfig,
    reporter: Option<Reporter>,
    current_tool: Option<Tool>,
    uv: Option<PathBuf>,
    micromamba: Option<PathBuf>,
    conda: Option<PathBuf>,
    /// Anaconda's terms only need accepting once per run, and only on the Conda path.
    conda_terms_accepted: bool,
    torch_backend: Option<common::TorchBackend>,
    /// Decided on first use: the uv cache beside the environments, when uv's own cannot be
    /// linked to them. See [`package_cache`].
    owned_uv_cache: Option<Option<PathBuf>>,
    /// Environments whose Torch build `install_torch` pinned since they were last created.
    pinned_torch: Vec<String>,
}

impl Installer {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self::from_config(InstallConfig::new(root))
    }

    /// Construct an installer using the compatibility environment variables documented by the
    /// original Molchanica and bio_web installers.
    pub fn from_environment(root: impl Into<PathBuf>) -> Result<Self, InstallError> {
        Ok(Self::from_config(
            InstallConfig::new(root).apply_environment()?,
        ))
    }
    /// Construct an installer for the shared process_executables/python_envs layout.
    pub fn for_process_executables(root: impl Into<PathBuf>) -> Result<Self, InstallError> {
        let root = root.into();
        let mut config = InstallConfig::new(&root).apply_environment()?;
        config.layout = InstallLayout::process_executables(root);
        Ok(Self::from_config(config))
    }

    pub fn from_config(config: InstallConfig) -> Self {
        Self {
            config,
            reporter: None,
            current_tool: None,
            uv: None,
            micromamba: None,
            conda: None,
            conda_terms_accepted: false,
            torch_backend: None,
            owned_uv_cache: None,
            pinned_torch: Vec::new(),
        }
    }

    pub fn with_reporter(
        mut self,
        reporter: impl Fn(InstallEvent) + Send + Sync + 'static,
    ) -> Self {
        self.reporter = Some(Arc::new(reporter));
        self
    }

    pub fn environment_path(&self, tool: Tool) -> PathBuf {
        if let Some(name) = tool.conda_environment() {
            return self.conda_environment_root().join("envs").join(name);
        }
        self.config.layout.environment(tool.slug())
    }

    /// Locate a tool's installed console entry point in its managed environment.
    pub fn executable_path(&self, tool: Tool) -> PathBuf {
        if tool == Tool::Xtb {
            return xtb::executable(self);
        }
        if tool == Tool::Gxtb {
            return gxtb::executable(self);
        }
        if tool == Tool::Gromacs {
            return gromacs::executable(self);
        }
        if tool == Tool::Psi4 {
            return psi4::launcher(self);
        }
        self.venv_script(tool.slug(), tool.console_script())
    }
    /// Build a command for a tool's console entry point in its managed environment.
    ///
    /// Set the runtime's environment variables and prepend its directories to `PATH`.
    pub fn tool_command(&self, tool: Tool) -> CommandSpec {
        if tool == Tool::Psi4 {
            return psi4::python_command(self).arg(self.executable_path(tool));
        }
        self.with_tool_environment(tool, CommandSpec::new(self.executable_path(tool)))
    }

    /// Build a command for the managed Python interpreter of a tool.
    pub fn tool_python_command(&self, tool: Tool) -> CommandSpec {
        if tool == Tool::Psi4 {
            return psi4::python_command(self);
        }
        self.with_tool_environment(tool, CommandSpec::new(self.venv_python(tool.slug())))
    }

    fn with_tool_environment(&self, tool: Tool, command: CommandSpec) -> CommandSpec {
        let environment = self.venv_dir(tool.slug());
        let scripts = self.venv_scripts_dir(tool.slug());
        let inherited = std::env::var_os("PATH")
            .map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
            .unwrap_or_default();
        let path = std::env::join_paths(std::iter::once(scripts.clone()).chain(inherited))
            .unwrap_or_else(|_| scripts.into_os_string());
        let command = command
            .env("VIRTUAL_ENV", environment)
            .env("PATH", path)
            .envs(self.model_cache_environment())
            .envs(mps_fallback_environment());
        match triton_cache_dir(tool.slug()) {
            Some(cache) => command.env("TRITON_CACHE_DIR", cache),
            None => command,
        }
    }

    pub fn tools_root(&self) -> &Path {
        &self.config.layout.tools_root
    }

    /// Where Chai-1's official example MSAs are kept, whether or not they have been downloaded.
    /// Pass it to `chai-lab fold --msa-directory`.
    pub fn chai1_example_msas_dir(&self) -> PathBuf {
        chai1::directory(self)
    }

    /// Download Chai-1's official example MSAs if they are not already present, and return the
    /// directory holding them. Chai-1's install does this too; this is for a first run on an
    /// installation that predates it.
    pub fn ensure_chai1_example_msas(&self) -> Result<PathBuf, InstallError> {
        chai1::ensure_example_msas(self)
    }

    /// Build Kalign if it is not already installed, and return the directory holding it. Chai-1's
    /// install does this too; this is for a first template run on an installation that predates it.
    pub fn ensure_chai1_kalign(&self) -> Result<PathBuf, InstallError> {
        chai1::ensure_kalign(self)
    }

    /// Install or refresh one tool. Recipes are designed to be safely rerunnable.
    pub fn install(&mut self, tool: Tool) -> Result<(), InstallError> {
        if !tool.is_supported() {
            return Err(InstallError::Unsupported {
                tool,
                reason: "upstream publishes no wheels or binaries for this platform".to_owned(),
            });
        }

        self.current_tool = Some(tool);
        self.emit(InstallEvent::ToolStarted(tool));
        uninstall::remove_retired(self);
        // Before the recipe: Chai-1's old downloads live inside the environment it recreates.
        self.adopt_legacy_caches(tool);
        let result = match tool {
            Tool::AlphaFold3 => alphafold3::install(self),
            Tool::OpenDde => opendde::install(self),
            Tool::OpenFold3 => openfold3::install(self),
            Tool::Boltz2 => boltz2::install(self),
            Tool::BoltzGen => boltzgen::install(self),
            Tool::ProteinMpnn => protein_mpnn::install_protein(self),
            Tool::LigandMpnn => protein_mpnn::install_ligand(self),
            Tool::IgBlast => igblast::install(self),
            Tool::Xtb => xtb::install(self),
            Tool::Gxtb => gxtb::install(self),
            Tool::Psi4 => psi4::install(self),
            Tool::PyScf => pyscf::install(self),
            Tool::Gromacs => gromacs::install(self),
            Tool::HighFold
            | Tool::BindCraft
            | Tool::AntiFold
            | Tool::Germinal
            | Tool::Mber
            | Tool::Genie3 => conda_tools::install(self, tool),
            _ => python_tools::install(self, tool),
        };
        if result.is_ok() {
            if let Err(error) = status::record_install(self, tool) {
                self.note(format!("Unable to record installation status: {error}"));
            }
            self.clean_package_archives();
            self.prune_uv_cache();
            self.emit(InstallEvent::ToolFinished(tool));
        }
        self.current_tool = None;
        result
    }

    /// Inspect an installed tool without launching its application code.
    pub fn status_quick(&self, tool: Tool) -> ToolStatus {
        status::status_quick(self, tool)
    }

    /// Launch an installed tool's status probe and inspect its compute device.
    pub fn status_full(&self, tool: Tool) -> ToolStatus {
        status::status_full(self, tool)
    }

    /// Backwards-compatible alias for [`Installer::status_full`].
    pub fn status(&self, tool: Tool) -> ToolStatus {
        self.status_full(tool)
    }

    /// Quickly inspect every tool installed by this crate.
    pub fn list_quick(&self) -> Vec<(Tool, ToolStatus)> {
        status::list_quick(self)
    }

    /// Fully probe every tool installed by this crate.
    pub fn list_full(&self) -> Vec<(Tool, ToolStatus)> {
        status::list_full(self)
    }

    /// Backwards-compatible alias for [`Installer::list_full`].
    pub fn list(&self) -> Vec<(Tool, ToolStatus)> {
        self.list_full()
    }
    /// Remove one tool's environment, assets, and installation marker.
    ///
    /// Rerunnable in the same sense the recipes are: a tool that is already absent uninstalls
    /// successfully with an empty report, which is what makes this safe to offer as a button
    /// beside a status that may be a few minutes stale.
    pub fn uninstall(&mut self, tool: Tool) -> Result<UninstallReport, InstallError> {
        self.current_tool = Some(tool);
        self.emit(InstallEvent::ToolStarted(tool));
        uninstall::remove_retired(self);
        let result = uninstall::uninstall(self, tool);
        if result.is_ok() {
            self.prune_uv_cache();
            self.emit(InstallEvent::ToolFinished(tool));
        }
        self.current_tool = None;
        result
    }

    /// Install several tools without letting one broken upstream release suppress the rest.
    pub fn install_many(&mut self, tools: impl IntoIterator<Item = Tool>) -> InstallReport {
        let mut report = InstallReport::default();
        for tool in tools {
            match self.install(tool) {
                Ok(()) => report.installed.push(tool),
                Err(error) => report.failed.push(InstallFailure {
                    tool,
                    error: error.to_string(),
                }),
            }
        }
        report
    }

    pub(crate) fn step(&self, description: impl Into<String>) {
        if let Some(tool) = self.current_tool {
            self.emit(InstallEvent::Step {
                tool,
                description: description.into(),
            });
        }
    }

    pub(crate) fn note(&self, message: impl Into<String>) {
        self.emit(InstallEvent::Note {
            tool: self.current_tool,
            message: message.into(),
        });
    }

    fn emit(&self, event: InstallEvent) {
        if let Some(reporter) = &self.reporter {
            reporter(event);
            return;
        }
        match event {
            InstallEvent::ToolStarted(tool) => println!("\n{tool}\n{}", "=".repeat(56)),
            InstallEvent::Step { description, .. } => println!("  {description}"),
            InstallEvent::Note { message, .. } => println!("  {message}"),
            InstallEvent::ToolFinished(_) => {}
        }
    }
}
