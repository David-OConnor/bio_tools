//! g-xTB from its official binary releases: <https://github.com/grimme-lab/g-xtb/releases>.
//!
//! A modified xTB build, also named `xtb`. Installed beside xTB, not over it: xTB's own releases
//! carry newer GFNn-xTB and GFN-FF.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

use super::{
    InstallError, Installer,
    common::{ScratchDir, executable_name},
};

/// Pinned: g-xTB is a preliminary release, and its results change between versions.
const VERSION: &str = "2.0.1";
/// The xTB build this release's assets are named after.
const BUILD: &str = "xtb-6.7.1-gxtb-140526";
const RELEASES: &str = "https://github.com/grimme-lab/g-xtb/releases/download";

/// Where the recipe places g-xTB, whether or not it is installed.
pub(super) fn executable(installer: &Installer) -> PathBuf {
    installer
        .tools_root()
        .join("gxtb")
        .join("bin")
        .join(executable_name("xtb"))
}

pub(super) fn install(installer: &mut Installer) -> Result<(), InstallError> {
    let target = installer.tools_root().join("gxtb");
    let executable = executable(installer);
    let installed = fs::read_to_string(target.join(".version")).unwrap_or_default();

    if installed.trim() == VERSION && executable.is_file() {
        installer.note(format!("g-xTB {VERSION} is already installed"));
    } else {
        install_release(installer, &target)?;
    }

    let mut verify = Command::new(executable);
    verify.arg("--version");
    installer.checked(&mut verify)?;
    installer.note(format!("g-xTB installed at {}", target.display()));
    Ok(())
}

fn install_release(installer: &Installer, target: &Path) -> Result<(), InstallError> {
    let asset = asset_name()?;
    let scratch = ScratchDir::new_in(installer.tools_root(), "gxtb")?;
    let archive = scratch.path().join(&asset);
    installer.download(&format!("{RELEASES}/v{VERSION}/{asset}"), &archive)?;

    let extracted = scratch.path().join("extracted");
    installer.extract_archive(&archive, &extracted)?;
    let unpacked = distribution_root(&extracted)?;

    let old = scratch.path().join("previous-install");
    if target.exists() {
        fs::rename(target, &old).map_err(|error| {
            InstallError::io(format!("unable to stage {}", target.display()), error)
        })?;
    }
    if let Err(error) = fs::rename(&unpacked, target) {
        if old.exists() {
            let _ = fs::rename(&old, target);
        }
        return Err(InstallError::io(
            format!("unable to install g-xTB into {}", target.display()),
            error,
        ));
    }

    fs::write(target.join(".version"), format!("{VERSION}\n"))
        .map_err(|error| InstallError::io("unable to write the g-xTB version marker", error))
}

/// The directory holding `bin/xtb`: the archive's root, or one of its top-level folders.
/// Upstream does not document the layout, and it may differ between platforms.
fn distribution_root(extracted: &Path) -> Result<PathBuf, InstallError> {
    let has_executable =
        |directory: &Path| directory.join("bin").join(executable_name("xtb")).is_file();
    if has_executable(extracted) {
        return Ok(extracted.to_owned());
    }

    let entries = fs::read_dir(extracted).map_err(|error| {
        InstallError::io(format!("unable to read {}", extracted.display()), error)
    })?;

    entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| has_executable(path))
        .ok_or_else(|| {
            InstallError::InvalidConfiguration(format!(
                "the g-xTB archive has an unexpected layout under {}",
                extracted.display()
            ))
        })
}

/// This platform's archive, as named on the releases page.
fn asset_name() -> Result<String, InstallError> {
    let platform = match (env::consts::OS, env::consts::ARCH) {
        ("linux", "x86_64") => "linux-x86_64.tar.xz",
        ("macos", "x86_64") => "macos-x86_64.tar.gz",
        ("macos", "aarch64") => "macos-arm64.tar.gz",
        ("windows", "x86_64") => "windows-x86_64.zip",
        (os, arch) => {
            return Err(InstallError::InvalidConfiguration(format!(
                "g-xTB publishes no {VERSION} release for {os} on {arch}"
            )));
        }
    };

    Ok(format!("{BUILD}-{platform}"))
}
