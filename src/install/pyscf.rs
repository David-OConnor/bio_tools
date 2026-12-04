use std::process::Command;

use super::{
    InstallError, Installer, TorchBackendPreference,
    common::{CONDA_FORGE, PipOptions, version_at_least},
};
use crate::tool_definitions::Tool;

pub(crate) const PROBE: &str = "\
from importlib.util import find_spec
import pyscf
from pyscf import dft
from pyscf.geomopt import geometric_solver
gpu = find_spec('gpu4pyscf') is not None
if gpu:
    mol = pyscf.M(atom='He 0 0 0', basis='sto-3g', verbose=0)
    mf = dft.RKS(mol).density_fit().to_gpu()
    mf.kernel()
    assert mf.converged, 'GPU4PySCF SCF probe did not converge'
print('PySCF', pyscf.__version__, 'GPU' if gpu else 'CPU')";

pub(super) fn install(installer: &mut Installer) -> Result<(), InstallError> {
    let packages = requirements(installer)?;
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        // PyPI publishes the macOS wheel for x64. Conda-forge also builds for Apple Silicon.
        let prefix = installer.environment_path(Tool::PyScf);
        let action = if prefix.join("conda-meta/history").is_file() {
            "install"
        } else {
            "create"
        };
        let mut command = installer.micromamba_command()?;
        command
            .args([action, "--yes", "--prefix"])
            .arg(prefix)
            .args([
                "--override-channels",
                "-c",
                CONDA_FORGE,
                "python=3.12",
                "pyscf",
                "geometric",
            ]);
        installer.checked(&mut command)?;
    } else {
        installer.create_venv("pyscf", "3.12")?;
        installer.pip_install("pyscf", packages, PipOptions::default())?;
    }
    let mut probe = Command::new(installer.venv_python("pyscf"));
    installer.checked(probe.args(["-I", "-c", PROBE]))
}

fn requirements(installer: &Installer) -> Result<&'static [&'static str], InstallError> {
    let info = if cfg!(all(target_os = "linux", target_arch = "x86_64"))
        && installer.config.torch_backend != TorchBackendPreference::Cpu
    {
        installer.nvidia_query("driver_version,compute_cap")
    } else {
        None
    };
    let gpu = info.as_deref().and_then(|line| line.split_once(','));
    Ok(match gpu {
        Some((driver, capability))
            if version_at_least(driver, "580.65.06")
                && version_at_least(capability.trim(), "7.5")
                && installer.config.torch_backend == TorchBackendPreference::Auto =>
        {
            &[
                "gpu4pyscf-cuda13x",
                "cupy-cuda13x[ctk]",
                "cutensor-cu13",
                "basis-set-exchange",
                "pyscf-dispersion",
            ]
        }
        Some((driver, capability))
            if version_at_least(driver, "525.60.13")
                && version_at_least(capability.trim(), "7.0") =>
        {
            &[
                "gpu4pyscf-cuda12x",
                "cupy-cuda12x[ctk]",
                "cutensor-cu12",
                "basis-set-exchange",
                "pyscf-dispersion",
            ]
        }
        _ if installer.config.torch_backend == TorchBackendPreference::Cuda126 => {
            return Err(InstallError::InvalidConfiguration(
                "GPU4PySCF requires x64 Linux, NVIDIA compute capability 7.0+, and a CUDA 12 driver.".into(),
            ));
        }
        // The 3c composites need basis-set-exchange for the vDZP basis and auxiliary bases, and
        // pyscf-dispersion for their D3, D4, and gCP corrections. It has Linux wheels only.
        _ if cfg!(target_os = "linux") => &[
            "pyscf>=2.15",
            "geometric",
            "basis-set-exchange",
            "pyscf-dispersion",
        ],
        _ => &["pyscf>=2.15", "geometric", "basis-set-exchange"],
    })
}
