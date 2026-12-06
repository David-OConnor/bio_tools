//! Psi4 from conda-forge, always the newest release.

use std::{
    env,
    path::{self, PathBuf},
    process::Command,
};

use super::{
    InstallError, Installer,
    common::{CONDA_FORGE, ScratchDir},
    releases,
};
use crate::{
    run::{self, CommandSpec},
    tool_definitions::Tool,
};

const TOOL: Tool = Tool::Psi4;
/// Optional add-ons Psi4's conda-forge build supports: DFT-D3, DFT-D4, gCP,
/// geomeTRIC, EFP and Basis Set Exchange.
/// https://psicode.org/psi4manual/master/interfacing.html
const ADD_ONS: &[&str] = &[
    "basis_set_exchange",
    "dftd3-python",
    "dftd4-python",
    // dftd4-python reads its functional parameters with a TOML parser it does not depend on.
    "tomli",
    "gcp-correction",
    "geometric",
    "pylibefp",
];
/// ADC (adcc) and ddX solvation (pyddx) have no Windows builds.
const UNIX_ADD_ONS: &[&str] = &["adcc", "pyddx"];

pub(super) fn install(installer: &mut Installer) -> Result<(), InstallError> {
    let prefix = installer.environment_path(TOOL);
    let exists = prefix.join("conda-meta/history").is_file();
    let action = if exists { "install" } else { "create" };

    let search = micromamba(installer)?;
    let newest = releases::conda_forge_builds(installer, search, "psi4").and_then(|builds| {
        let version = releases::newest_version(&builds, "psi4")?;
        let python = releases::newest_python(&builds, &version);
        Ok((version, python))
    });

    match newest {
        Ok((version, python)) => {
            let mut command = micromamba(installer)?;
            command
                .args([action, "--yes", "--prefix"])
                .arg(&prefix)
                .args(["--override-channels", "-c", CONDA_FORGE])
                .arg(format!("psi4=={version}"))
                .args(python.map(|python| format!("python={python}")))
                .args(ADD_ONS);
            if !cfg!(windows) {
                command.args(UNIX_ADD_ONS);
            }
            installer.checked(&mut command)?;
        }
        Err(error) if exists => installer.note(format!(
            "Unable to look up the newest Psi4; keeping the installed one: {error}"
        )),
        Err(error) => return Err(error),
    }

    run::run(&installer.tool_command(TOOL).arg("--version")).map_err(|error| {
        InstallError::InvalidConfiguration(format!("Psi4 probe failed: {error}"))
    })?;
    installer.note(probe(installer)?);
    Ok(())
}

fn micromamba(installer: &mut Installer) -> Result<Command, InstallError> {
    let mut command = installer.micromamba_command()?;
    if cfg!(all(windows, target_arch = "aarch64")) {
        // Psi4 publishes only win-64. Windows 11 on ARM can run it via x64 emulation.
        command.env("CONDA_SUBDIR", "win-64");
    }
    Ok(command)
}

pub(crate) fn probe_command(installer: &Installer) -> CommandSpec {
    python_command(installer).args(["-c", "import psi4; print('Psi4', psi4.__version__)"])
}

pub(crate) fn probe(installer: &Installer) -> Result<String, InstallError> {
    // Importing Psi4 writes timer.dat at exit.
    let scratch = ScratchDir::new_in(&env::temp_dir(), "psi4-probe")?;
    let output =
        run::run(&probe_command(installer).current_dir(scratch.path())).map_err(|error| {
            InstallError::InvalidConfiguration(format!("Psi4 probe failed: {error}"))
        })?;
    Ok(output.stdout_lossy().trim().to_owned())
}

pub(super) fn launcher(installer: &Installer) -> PathBuf {
    let filename = if cfg!(windows) {
        "psi4-script.py"
    } else {
        "psi4"
    };
    let launcher = installer.venv_scripts_dir(TOOL.slug()).join(filename);
    path::absolute(&launcher).unwrap_or(launcher)
}

pub(super) fn python_command(installer: &Installer) -> CommandSpec {
    let prefix = installer.environment_path(TOOL);
    let prefix = path::absolute(&prefix).unwrap_or(prefix);
    let (python, mut paths) = if cfg!(windows) {
        (
            prefix.join("python.exe"),
            vec![
                prefix.clone(),
                prefix.join("Library/bin"),
                prefix.join("Scripts"),
            ],
        )
    } else {
        let scripts = prefix.join("bin");
        (scripts.join("python"), vec![scripts])
    };
    if let Some(inherited) = env::var_os("PATH") {
        paths.extend(env::split_paths(&inherited));
    }
    let command = CommandSpec::new(python)
        .arg("-I")
        .env("CONDA_PREFIX", prefix);
    match env::join_paths(paths) {
        Ok(path) => command.env("PATH", path),
        Err(_) => command,
    }
}
