//! GROMACS from prebuilt binaries; it is never compiled here.
//!
//! The project publishes source only. Linux and macOS use conda-forge. conda-forge skips Windows,
//! which uses <https://github.com/Arifmaulanaazis/Gromacs-Prebuild-Windows>. Linux and Windows get
//! CUDA builds. macOS gets a CPU build: conda-forge has no GPU build there.
//!
//! Always the newest release, unless `GROMACS_VERSION` names one (Linux and macOS only).

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

use super::{
    InstallError, Installer,
    common::{CONDA_FORGE, ScratchDir, executable_name},
    releases::{self, GithubRelease},
};

const WINDOWS_REPO: &str = "Arifmaulanaazis/Gromacs-Prebuild-Windows";

/// Absent from source builds made by earlier versions of this recipe, so those get replaced.
const VERSION_MARKER: &str = ".version";

fn prefix(installer: &Installer) -> PathBuf {
    installer
        .config
        .gromacs_prefix
        .clone()
        .unwrap_or_else(|| installer.tools_root().join("gromacs"))
}

/// Where the recipe places `gmx`, whether or not it is installed.
pub(super) fn executable(installer: &Installer) -> PathBuf {
    prefix(installer).join("bin").join(executable_name("gmx"))
}

pub(super) fn install(installer: &mut Installer) -> Result<(), InstallError> {
    let target = prefix(installer);
    let executable = executable(installer);
    let installed = fs::read_to_string(target.join(VERSION_MARKER)).unwrap_or_default();
    let installed = installed.trim();

    // The Windows release is kept for its assets.
    let wanted = if cfg!(target_os = "windows") {
        releases::latest_github_release(WINDOWS_REPO)
            .map(|release| (release.version.clone(), Some(release)))
    } else if let Some(version) = installer.config.gromacs_version.clone() {
        Ok((version, None))
    } else {
        let micromamba = installer.micromamba_command()?;
        let spec = format!("gromacs=*={}", conda_build());
        releases::newest_conda_forge_version(installer, micromamba, &spec)
            .map(|version| (version, None))
    };

    let version = match wanted {
        Ok((version, _)) if version == installed && executable.is_file() => {
            installer.note(format!("GROMACS {version} is already installed"));
            version
        }
        Ok((version, release)) => {
            check_hardware(installer)?;

            match release {
                Some(release) => install_windows_release(installer, &target, &release)?,
                None => install_conda_package(installer, &target, &version)?,
            }

            fs::write(target.join(VERSION_MARKER), format!("{version}\n")).map_err(|error| {
                InstallError::io("unable to write the GROMACS version marker", error)
            })?;
            version
        }
        // Offline, or rate-limited by GitHub.
        Err(error) if executable.is_file() => {
            installer.note(format!(
                "Unable to look up the newest GROMACS; keeping the installed one: {error}"
            ));
            installed.to_owned()
        }
        Err(error) => return Err(error),
    };

    verify_full_performance(installer, &executable)?;
    installer.note(format!(
        "GROMACS {version} installed at {}",
        target.display()
    ));
    Ok(())
}

/// Outside macOS, every prebuilt option is x86-64 CUDA. `CONDA_OVERRIDE_CUDA` is honoured because
/// it is how micromamba is told to install CUDA packages on a host without a GPU, such as an image
/// build. The macOS CPU build covers both architectures.
fn check_hardware(installer: &Installer) -> Result<(), InstallError> {
    if cfg!(target_os = "macos") {
        return Ok(());
    }

    if env::consts::ARCH != "x86_64" {
        return Err(InstallError::InvalidConfiguration(format!(
            "no prebuilt CUDA GROMACS exists for {}",
            env::consts::ARCH
        )));
    }

    if installer.nvidia_driver_version().is_none() && env::var_os("CONDA_OVERRIDE_CUDA").is_none() {
        return Err(InstallError::InvalidConfiguration(
            "GROMACS is only installed as a CUDA build, and no NVIDIA GPU was found".to_owned(),
        ));
    }

    Ok(())
}

fn install_conda_package(
    installer: &mut Installer,
    target: &Path,
    version: &str,
) -> Result<(), InstallError> {
    clear_previous(installer, target)?;

    let mut create = installer.micromamba_command()?;
    create
        .args(["create", "--yes", "--prefix"])
        .arg(target)
        .args(["-c", CONDA_FORGE])
        .arg(format!("gromacs={version}={}", conda_build()));
    installer.checked(&mut create)
}

/// `nompi` is the thread-MPI build, whose binary is the `gmx` the adapters call. Its `bin/gmx` is a
/// wrapper that picks the best SIMD build for this CPU, so needs no activation. `nompi_h` excludes
/// the double-precision CPU build.
fn conda_build() -> &'static str {
    if cfg!(target_os = "macos") {
        "nompi_h*"
    } else {
        "nompi_cuda_*"
    }
}

/// The CUDA build's AVX2 archive: the AVX-512 one crashes on CPUs without AVX-512, and GROMACS's
/// install guide notes AVX2 can be faster on GPU runs. A community asset can be replaced after
/// publication; it is checked against the SHA-256 GitHub reports for it.
fn install_windows_release(
    installer: &Installer,
    target: &Path,
    release: &GithubRelease,
) -> Result<(), InstallError> {
    let asset = release
        .asset(|name| {
            name.contains(".Prebuild.Windows.X64.CUDA")
                && !name.contains("AVX512")
                && name.ends_with(".zip")
        })
        .ok_or_else(|| {
            InstallError::InvalidConfiguration(format!(
                "GROMACS {} has no Windows CUDA build",
                release.version
            ))
        })?;

    let parent = target.parent().unwrap_or(installer.tools_root());
    let scratch = ScratchDir::new_in(parent, "gromacs")?;
    let archive = releases::download_asset(installer, asset, scratch.path())?;

    let unpacked = scratch.path().join("unpacked");
    installer.extract_archive(&archive, &unpacked)?;
    let root = release_root(&unpacked)?;

    clear_previous(installer, target)?;
    fs::rename(&root, target).map_err(|error| {
        InstallError::io(
            format!("unable to install GROMACS into {}", target.display()),
            error,
        )
    })
}

/// The install tree in an unpacked release: the archive's root, or a single folder within it.
fn release_root(unpacked: &Path) -> Result<PathBuf, InstallError> {
    let children = fs::read_dir(unpacked)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path());

    std::iter::once(unpacked.to_path_buf())
        .chain(children)
        .find(|root| {
            root.join("bin").join(executable_name("gmx")).is_file()
                && root.join("share").join("gromacs").join("top").is_dir()
        })
        .ok_or_else(|| {
            InstallError::InvalidConfiguration(format!(
                "the GROMACS archive has an unexpected layout under {}",
                unpacked.display()
            ))
        })
}

/// Removes an earlier install. A `GROMACS_INSTALL_PREFIX` outside the managed tree may hold the
/// operator's other files, so it is only cleared if this recipe populated it.
fn clear_previous(installer: &Installer, target: &Path) -> Result<(), InstallError> {
    let Ok(mut entries) = fs::read_dir(target) else {
        return Ok(());
    };

    let ours = target.starts_with(installer.tools_root()) || target.join(VERSION_MARKER).is_file();
    if entries.next().is_some() && !ours {
        return Err(InstallError::InvalidConfiguration(format!(
            "GROMACS_INSTALL_PREFIX points at {}, which already holds other files; empty it or \
             choose another location",
            target.display()
        )));
    }

    fs::remove_dir_all(target)
        .map_err(|error| InstallError::io(format!("unable to clear {}", target.display()), error))
}

/// Runs the installed `gmx` and rejects an FFTPACK build, or a CPU-only one outside macOS, whatever
/// it was labelled.
fn verify_full_performance(installer: &Installer, executable: &Path) -> Result<(), InstallError> {
    let cpu_only = cfg!(target_os = "macos");
    let output = installer.capture(Command::new(executable).arg("--version"))?;
    let report = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let has_cuda = report
        .lines()
        .any(|line| line.contains("GPU support") && line.contains("CUDA"));
    let has_slow_fft = report
        .lines()
        .any(|line| line.contains("FFT library") && line.to_lowercase().contains("fftpack"));

    if (has_cuda || cpu_only) && !has_slow_fft {
        Ok(())
    } else {
        let required = if cpu_only {
            "a fast FFT library is required"
        } else {
            "CUDA and a fast FFT library are required"
        };

        Err(InstallError::InvalidConfiguration(format!(
            "{} is not a full-performance build ({required}):\n{report}",
            executable.display()
        )))
    }
}
