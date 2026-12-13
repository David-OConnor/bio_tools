//! Get the status of each tool by running it with a simple command like `--version`, and confirming
//! the application and exists and is healthy, or if there's a problem. On a tool-by-tool basis,
//! provies additional data like computation devices configured for.

use std::{env, fs, path::PathBuf, time::Duration};

pub use crate::install::{StatusKind, ToolStatus};
use crate::{
    install::{InstallError, Installer, openfold3, python_tools},
    run::{CaptureLimits, CommandOutput, CommandSpec, ExitPolicy, RunError},
    tool_definitions::Tool,
};

const STATUS_DIRECTORY: &str = ".bio_tools";

pub(crate) fn record_install(installer: &Installer, tool: Tool) -> Result<(), InstallError> {
    let directory = installer
        .config
        .layout
        .environments_root
        .join(STATUS_DIRECTORY);

    fs::create_dir_all(&directory).map_err(|error| {
        InstallError::io(
            format!("unable to create status directory {}", directory.display()),
            error,
        )
    })?;

    let marker = directory.join(format!("{}.installed", tool.slug()));
    fs::write(&marker, format!("{}\n", tool.slug())).map_err(|error| {
        InstallError::io(
            format!("unable to write installation marker {}", marker.display()),
            error,
        )
    })
}

/// Whether this crate's recipe recorded `tool` as installed.
pub(crate) fn is_recorded(installer: &Installer, tool: Tool) -> bool {
    marker_path(installer, tool).is_file()
}

pub(crate) fn forget_install(installer: &Installer, tool: Tool) -> Result<(), InstallError> {
    forget_slug(installer, tool.slug())
}

/// [`forget_install`] by slug, for a tool [`Tool`] no longer names.
pub(crate) fn forget_slug(installer: &Installer, slug: &str) -> Result<(), InstallError> {
    let marker = slug_marker_path(installer, slug);
    match fs::remove_file(&marker) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(InstallError::io(
            format!(
                "unable to remove the installation marker {}",
                marker.display()
            ),
            error,
        )),
    }
}

fn marker_path(installer: &Installer, tool: Tool) -> PathBuf {
    slug_marker_path(installer, tool.slug())
}

fn slug_marker_path(installer: &Installer, slug: &str) -> PathBuf {
    installer
        .config
        .layout
        .environments_root
        .join(STATUS_DIRECTORY)
        .join(format!("{slug}.installed"))
}

/// Quickly inspect every tool installed by this crate without launching its application code.
///
/// The returned order is the stable, user-facing [`Tool::ALL`] order.
pub fn list_quick(installer: &Installer) -> Vec<(Tool, ToolStatus)> {
    Tool::ALL
        .into_iter()
        .filter(|tool| marker_path(installer, *tool).is_file())
        .map(|tool| (tool, status_quick(installer, tool)))
        .collect()
}

/// Fully probe every tool installed by this crate using the supplied installation layout.
///
/// Unlike [`list_quick`], this launches each application and, where applicable, imports its
/// compute framework to determine whether its environment can use a GPU.
pub fn list_full(installer: &Installer) -> Vec<(Tool, ToolStatus)> {
    Tool::ALL
        .into_iter()
        .filter(|tool| marker_path(installer, *tool).is_file())
        .map(|tool| (tool, status_full(installer, tool)))
        .collect()
}

/// Backwards-compatible alias for [`list_full`].
pub fn list(installer: &Installer) -> Vec<(Tool, ToolStatus)> {
    list_full(installer)
}

/// Check installation markers, required assets, and the probe executable without launching the
/// tool. This is intended for interactive status pages and other latency-sensitive callers.
pub fn status_quick(installer: &Installer, tool: Tool) -> ToolStatus {
    let was_installed = match preliminary_check(installer, tool) {
        Ok(was_installed) => was_installed,
        Err(status) => return status,
    };

    let command = if tool == Tool::AlphaFold3 {
        match alphafold3_command(installer, was_installed) {
            Ok(command) => Some(command),
            Err(status) => return status,
        }
    } else {
        probe_command(installer, tool)
    };

    let Some(command) = command else {
        return if was_installed {
            pass(
                "The bio_tools installation recipe completed successfully.",
                None,
            )
        } else {
            not_found(format!(
                "No bio_tools installation marker was found for {}.",
                tool.name()
            ))
        };
    };

    let executable = PathBuf::from(command.program.as_os_str());
    if !executable.is_file() {
        return missing_or_broken(
            was_installed,
            format!("Missing status executable at {}.", executable.display()),
        );
    }

    // A named Conda probe starts the shared Conda executable, not a file inside the tool's
    // environment. Its install marker and required assets are the quick evidence that the
    // environment recipe completed; without that marker, finding Conda says nothing about the
    // particular tool.
    if (matches!(tool, Tool::BindCraft | Tool::Genie3)
        || (tool == Tool::Germinal && !installer.venv_python(tool.slug()).is_file()))
        && !was_installed
    {
        return not_found(format!(
            "No bio_tools installation marker was found for {}.",
            tool.name()
        ));
    }

    pass(
        format!(
            "Found {}'s executable and required installation files.",
            tool.name()
        ),
        None,
    )
}

/// Launch a tool with its help/version probe and inspect its compute device where applicable.
pub fn status_full(installer: &Installer, tool: Tool) -> ToolStatus {
    let was_installed = match preliminary_check(installer, tool) {
        Ok(was_installed) => was_installed,
        Err(status) => return status,
    };

    if tool == Tool::AlphaFold3 {
        return check_alphafold3(installer, was_installed);
    }
    if tool == Tool::Psi4 {
        return match crate::install::psi4::probe(installer) {
            Ok(version) => pass(version, Some("CPU".to_owned())),
            Err(cause) => error(cause.to_string()),
        };
    }

    let command = match probe_command(installer, tool) {
        Some(command) => command,
        None if was_installed => {
            return pass(
                "The bio_tools installation recipe completed successfully.",
                None,
            );
        }
        None => {
            return not_found(format!(
                "No bio_tools installation marker was found for {}.",
                tool.name()
            ));
        }
    };

    let output = match run_probe(command) {
        Ok(output) => output,
        Err(cause) if cause.io_error_kind() == Some(std::io::ErrorKind::NotFound) => {
            return missing_or_broken(was_installed, cause.to_string());
        }
        Err(cause) => return error(format!("Could not probe {}: {cause}", tool.name())),
    };
    let detail = output_detail(&output);
    if !output.status.success()
        && (tool == Tool::PyScf
            || tool == Tool::EsmC
            || tool == Tool::DlkCat
            || tool == Tool::OpenFold3
            || detail.is_empty()
            || detail
                .trim_start()
                .starts_with("Traceback (most recent call last):"))
    {
        return error(if detail.is_empty() {
            format!("The {} status probe exited unsuccessfully.", tool.name())
        } else {
            detail
        });
    }

    if tool == Tool::PyScf {
        let stdout = String::from_utf8_lossy(&output.stdout);
        if let Some((version, device @ ("GPU" | "CPU"))) = stdout
            .trim()
            .lines()
            .last()
            .and_then(|line| line.rsplit_once(' '))
        {
            return pass(version.to_owned(), Some(device.into()));
        }
        return error("PySCF did not report its compute device.");
    }
    let detail = if detail.is_empty() {
        format!("{} answered its status probe.", tool.name())
    } else {
        headline(tool, &detail).trim().chars().take(200).collect()
    };
    if tool == Tool::OpenFold3 {
        let probe = match run_probe(openfold3::device_command(installer)) {
            Ok(output) if output.status.success() => output,
            Ok(output) => return error(output_detail(&output)),
            Err(cause) => return error(format!("Could not probe OpenFold3's backend: {cause}")),
        };
        let value: serde_json::Value = serde_json::from_slice(&probe.stdout).unwrap_or_default();
        let device = match value["backend"].as_str() {
            Some("cuda") => "CUDA",
            Some("rocm") => "ROCm",
            Some("mps") => "MPS",
            Some("cpu") => "CPU",
            _ => return error("OpenFold3 did not report its compute backend."),
        };

        return pass(detail, Some(device.to_owned()));
    }
    pass(detail, probe_device(installer, tool))
}

/// The line of a probe's output to show. xTB and g-xTB lead with a banner.
fn headline(tool: Tool, output: &str) -> &str {
    let version = output.lines().find(|line| line.contains("xtb version"));

    version
        .filter(|_| matches!(tool, Tool::Xtb | Tool::Gxtb))
        .or(output.lines().next())
        .unwrap_or_default()
}

fn preliminary_check(installer: &Installer, tool: Tool) -> Result<bool, ToolStatus> {
    if !tool.is_supported() {
        return Err(error(format!(
            "{} is not supported on this operating system.",
            tool.name()
        )));
    }

    let was_installed = marker_path(installer, tool).is_file();

    for (path, description) in required_paths(installer, tool) {
        if !path.exists() {
            return Err(missing_or_broken(
                was_installed,
                format!("Missing {description} at {}.", path.display()),
            ));
        }
    }
    Ok(was_installed)
}

fn check_alphafold3(installer: &Installer, was_installed: bool) -> ToolStatus {
    let command = match alphafold3_command(installer, was_installed) {
        Ok(command) => command,
        Err(status) => return status,
    };
    match run_probe(command) {
        Ok(output) if output.status.success() => pass(
            output_detail(&output)
                .lines()
                .last()
                .unwrap_or("AlphaFold 3 answered its status probe."),
            probe_device(installer, Tool::AlphaFold3),
        ),
        Ok(output) => error(format!(
            "AlphaFold 3 did not import: {}",
            output_detail(&output)
        )),
        Err(cause) => missing_or_broken(was_installed, cause.to_string()),
    }
}

/// The AlphaFold 3 import probe, once the checkout and the model parameters are both in place.
///
/// The parameters are checked here rather than left to the first run: they are the one part of an
/// AlphaFold 3 installation the recipe cannot provide by itself, so an environment that imports
/// cleanly but has none is the usual way this tool is "installed" and still unable to predict
/// anything. The genetic databases are not required: runs use the ColabFold MSA server by default.
fn alphafold3_command(
    installer: &Installer,
    was_installed: bool,
) -> Result<CommandSpec, ToolStatus> {
    use crate::install::alphafold3::{has_parameters, models_dir, source_dir};

    let runner = env::var_os("ALPHAFOLD3_RUNNER")
        .map(PathBuf::from)
        .unwrap_or_else(|| source_dir(installer).join("run_alphafold.py"));
    if !runner.is_file() {
        return Err(missing_or_broken(
            was_installed,
            format!(
                "Missing AlphaFold 3's run_alphafold.py at {}.",
                runner.display()
            ),
        ));
    }
    let models = models_dir(installer);
    if !has_parameters(&models) {
        return Err(missing_or_broken(
            was_installed,
            format!(
                "AlphaFold 3 is installed, but its model parameters are not: put af3.bin.zst \
                 (from https://storage.googleapis.com/alphafold3/af3.bin.zst, under the AlphaFold 3 \
                 Model Parameters Terms of Use) in {}, or set ALPHAFOLD3_MODEL_DIR.",
                models.display()
            ),
        ));
    }
    Ok(installer.tool_python_command(Tool::AlphaFold3).args([
        "-c",
        "import importlib.metadata as m, alphafold3.model.model; \
         print('AlphaFold 3', m.version('alphafold3'))",
    ]))
}

/// For commands directly runnable from CLI, launch them with a "help" or "version" command as
/// a coarse status check.
fn probe_command(installer: &Installer, tool: Tool) -> Option<CommandSpec> {
    if tool == Tool::PyScf {
        return Some(installer.tool_python_command(tool).args([
            "-I",
            "-c",
            crate::install::pyscf::PROBE,
        ]));
    }
    if tool == Tool::RdKit {
        return Some(
            installer
                .tool_python_command(tool)
                .args(["-E", "-c", crate::rdkit::PROBE]),
        );
    }
    if tool == Tool::Psi4 {
        return Some(crate::install::psi4::probe_command(installer));
    }
    // The executable's name comes from `Tool::console_script`, which is not always the slug; only
    // the probe argument is decided here.
    if tool == Tool::EsmC {
        return Some(installer.tool_python_command(tool).args([
            "-c",
            "from esm.models.esmc import EsmcForMaskedLM, EsmcTokenizer",
        ]));
    }
    if tool == Tool::DlkCat {
        return Some(
            installer
                .tool_python_command(tool)
                .args(python_tools::DLKCAT_PROBE),
        );
    }
    if tool == Tool::CatPred {
        // The prediction pipeline rather than the package: it is what the
        // adapter calls, and it imports the RDKit and pandas stack a working
        // install needs, none of which importing `catpred` alone would touch.
        return Some(installer.tool_python_command(tool).args([
            "-c",
            "from catpred.inference import PredictionRequest, run_inprocess_prediction_pipeline",
        ]));
    }
    if tool == Tool::EsmFold2 {
        return Some(installer.tool_python_command(tool).args([
            "-c",
            "from inspect import signature; from esm.models.esmfold2 import ESMFold2InputBuilder, EsmFold2Model; from esm.models.hub import read_safetensors_dir; assert 'dtype' in signature(read_safetensors_dir).parameters, 'ESMFold2 needs reinstalling to enable its low-memory checkpoint loader'",
        ]));
    }
    let arguments: &[&str] = match tool {
        Tool::OpenFold3 => &["predict", "--help"],
        Tool::OpenDde | Tool::Xtb | Tool::Gxtb | Tool::Gromacs | Tool::Gemmi => &["--version"],
        Tool::Boltz2
        | Tool::Chai1
        | Tool::Protenix
        | Tool::ImmuneBuilder
        | Tool::BoltzGen
        | Tool::BioPhi
        | Tool::ProteinMpnnDdg
        | Tool::Anarcii
        | Tool::Mber => &["--help"],
        Tool::IgBlast => {
            let executable = installer.tools_root().join("igblast/bin/igblastn");
            return Some(CommandSpec::new(executable).arg("-version"));
        }
        Tool::BindCraft | Tool::Genie3 => {
            return named_conda_probe(installer, tool);
        }
        Tool::Germinal => {
            // The micromamba branch of the recipe builds a prefix environment; only the legacy
            // install.sh branch leaves a named Conda environment behind.
            let python = installer.venv_python(tool.slug());
            if python.is_file() {
                return Some(installer.tool_python_command(tool).arg("--version"));
            }
            return named_conda_probe(installer, tool);
        }
        _ => {
            return Some(installer.tool_python_command(tool).arg("--version"));
        }
    };
    Some(installer.tool_command(tool).args(arguments))
}

fn named_conda_probe(installer: &Installer, tool: Tool) -> Option<CommandSpec> {
    let executable = installer.conda_executable_path();
    let environment = tool.conda_environment()?;
    Some(CommandSpec::new(executable).args(["run", "--name", environment, "python", "--version"]))
}

fn run_probe(command: CommandSpec) -> Result<CommandOutput, RunError> {
    crate::run::run(
        &command
            .exit_policy(ExitPolicy::AllowFailure)
            .capture_limits(CaptureLimits::new(4_000, 4_000)),
    )
}

fn required_paths(installer: &Installer, tool: Tool) -> Vec<(PathBuf, &'static str)> {
    let root = installer.tools_root();
    let relative: &[(&str, &str)] = match tool {
        Tool::BindCraft => &[(
            "BindCraft/params/params_model_5_ptm.npz",
            "BindCraft weights",
        )],
        Tool::IgBlast => &[
            ("igblast/internal_data", "IgBLAST internal data"),
            // The J coding frames, without which CDR3's end and FWR4 go unannotated.
            ("igblast/optional_file", "IgBLAST auxiliary data"),
            ("igblast/germline_db", "IgBLAST germline databases"),
        ],
        Tool::ProteinMpnn => &[
            ("ProteinMPNN/protein_mpnn_run.py", "ProteinMPNN runner"),
            (
                "ProteinMPNN/vanilla_model_weights/v_48_020.pt",
                "ProteinMPNN weights",
            ),
            ("ProteinMPNN/abmpnn_weights/v_48_020.pt", "ABMPNN weights"),
        ],
        Tool::LigandMpnn => &[
            ("LigandMPNN/run.py", "LigandMPNN runner"),
            ("LigandMPNN/score.py", "LigandMPNN scoring runner"),
        ],
        Tool::RfDiffusion3 => &[("rfd3/checkpoints/rfd3_latest.ckpt", "RFdiffusion3 weights")],
        Tool::RfAntibody => &[("RFantibody/weights/RFdiffusion_Ab.pt", "RFantibody weights")],
        Tool::Germinal => &[("germinal/run_germinal.py", "Germinal runner")],
        Tool::Mber => &[("mber-open", "mBER checkout")],
        Tool::IgDesign => &[("igdesign/predict.py", "IgDesign runner")],
        Tool::ThermoMpnn => &[(
            "ThermoMPNN/analysis/custom_inference.py",
            "ThermoMPNN runner",
        )],
        Tool::Genie3 => &[("genie3/pretrained", "Genie 3 weights")],
        Tool::DeepSp => &[("DeepSP/deepsp_cli.py", "DeepSP runner")],
        Tool::DeepImmuno => &[("DeepImmuno/deepimmuno-cnn.py", "DeepImmuno runner")],
        Tool::TlImmuno2 => &[("TLimmuno2/Python/TLimmuno2.py", "TLimmuno2 runner")],
        Tool::NetSolP => &[("NetSolP-1.0/PredictionServer", "NetSolP checkout")],
        Tool::DeepStabP => &[("deepStabP/src/Api/deepstabp_cli.py", "DeepSTABp runner")],
        Tool::DlkCat => &[(
            "DLKcat/DeeplearningApproach/Code/example/prediction_for_input.py",
            "DLKcat runner",
        )],
        Tool::CatPred => &[(
            "CatPred/capsule_data/data/pretrained",
            "CatPred checkpoint archive",
        )],
        Tool::Placer => &[("PLACER/run_PLACER.py", "PLACER runner")],
        Tool::HighFold => &[
            ("HighFold", "HighFold checkout"),
            ("alphafold_params/params", "AlphaFold 2 parameters"),
        ],
        Tool::AntiFold => &[("AntiFold", "AntiFold checkout")],
        _ => &[],
    };
    let mut paths: Vec<_> = relative
        .iter()
        .map(|(path, description)| (root.join(path), *description))
        .collect();
    if tool == Tool::DlkCat {
        let data = root.join(python_tools::DLKCAT_DATA);
        paths.extend(
            python_tools::DLKCAT_INPUTS
                .iter()
                .map(|name| (data.join(name), "DLKcat input dictionary")),
        );
    }
    if tool == Tool::Psi4 {
        paths.push((installer.executable_path(tool), "Psi4 launcher"));
    }
    if tool == Tool::OpenFold3
        && let Some(cache) = installer.tool_cache_dir(tool)
    {
        paths.push((cache.join(openfold3::CHECKPOINT), "OpenBind-0 checkpoint"));
    }
    if tool == Tool::LigandMpnn {
        paths.extend(
            crate::install::protein_mpnn::LIGAND_CHECKPOINTS
                .iter()
                .map(|filename| {
                    (
                        root.join("LigandMPNN/model_params").join(filename),
                        "LigandMPNN model weights",
                    )
                }),
        );
    }
    paths
}

fn probe_device(installer: &Installer, tool: Tool) -> Option<String> {
    let framework = if matches!(
        tool,
        Tool::AlphaFold3 | Tool::HighFold | Tool::ProteinMpnnDdg | Tool::Germinal | Tool::Mber
    ) {
        "jax"
    } else if matches!(
        tool,
        Tool::OpenDde
            | Tool::Boltz2
            | Tool::Chai1
            | Tool::Protenix
            | Tool::EsmC
            | Tool::EsmFold2
            | Tool::ImmuneBuilder
            | Tool::BoltzGen
            | Tool::ProteinMpnn
            | Tool::LigandMpnn
            | Tool::RfDiffusion3
            | Tool::RfAntibody
            | Tool::IgDesign
            | Tool::ThermoMpnn
            | Tool::Genie3
            | Tool::DeepSp
            | Tool::NetSolP
            | Tool::DeepStabP
            | Tool::DlkCat
            | Tool::CatPred
            | Tool::Anarcii
            | Tool::Placer
    ) {
        "torch"
    } else {
        return None;
    };
    let python = installer.venv_python(tool.slug());
    if !python.is_file() {
        return None;
    }
    let snippet = if framework == "jax" {
        "import jax; print('GPU' if any(d.platform == 'gpu' for d in jax.devices()) else 'CPU')"
    } else if matches!(tool, Tool::OpenDde | Tool::Boltz2 | Tool::RfDiffusion3) {
        // These also run on Apple's MPS.
        "import torch; print('GPU' if torch.cuda.is_available() \
         or torch.backends.mps.is_available() else 'CPU')"
    } else {
        "import torch; print('GPU' if torch.cuda.is_available() else 'CPU')"
    };
    let command = installer
        .tool_python_command(tool)
        .args(["-c", snippet])
        .timeout(Duration::from_secs(300))
        .capture_limits(CaptureLimits::new(4_000, 4_000));
    let output = crate::run::run(&command).ok()?;
    if !output.status.success() {
        return None;
    }
    let value = output.stdout_lossy().trim().to_owned();
    matches!(value.as_str(), "GPU" | "CPU").then_some(value)
}

fn output_detail(output: &CommandOutput) -> String {
    let stdout = output.stdout_lossy();
    let stderr = output.stderr_lossy();
    format!("{stdout}{stderr}")
        .trim()
        .chars()
        .rev()
        .take(4_000)
        .collect::<String>()
        .chars()
        .rev()
        .collect()
}

fn pass(detail: impl Into<String>, device: Option<String>) -> ToolStatus {
    ToolStatus {
        result: StatusKind::Pass,
        detail: detail.into(),
        device,
    }
}

fn not_found(detail: impl Into<String>) -> ToolStatus {
    ToolStatus {
        result: StatusKind::NotFound,
        detail: detail.into(),
        device: None,
    }
}

fn error(detail: impl Into<String>) -> ToolStatus {
    ToolStatus {
        result: StatusKind::Error,
        detail: detail.into(),
        device: None,
    }
}

fn missing_or_broken(was_installed: bool, detail: String) -> ToolStatus {
    if was_installed {
        error(detail)
    } else {
        not_found(detail)
    }
}
