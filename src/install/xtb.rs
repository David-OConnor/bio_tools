//! xTB and g-xTB from their official binary releases, always the newest:
//! <https://github.com/grimme-lab/xtb/releases>, <https://github.com/grimme-lab/g-xtb/releases>.
//!
//! g-xTB is a modified xTB build, also named `xtb`. It is installed beside xTB, not over it: xTB's
//! own releases carry newer GFNn-xTB and GFN-FF.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

use super::{
    InstallError, Installer,
    common::{ScratchDir, executable_name},
    releases::{self, GithubRelease},
};
use crate::tool_definitions::Tool;

const VERSION_MARKER: &str = ".version";

fn repo(tool: Tool) -> &'static str {
    match tool {
        Tool::Gxtb => "grimme-lab/g-xtb",
        _ => "grimme-lab/xtb",
    }
}

/// Where the recipe places `tool`'s `xtb`, whether or not it is installed.
pub(super) fn executable(installer: &Installer, tool: Tool) -> PathBuf {
    installer
        .tools_root()
        .join(tool.slug())
        .join("bin")
        .join(executable_name("xtb"))
}

pub(super) fn install(installer: &mut Installer, tool: Tool) -> Result<(), InstallError> {
    let name = tool.name();
    let target = installer.tools_root().join(tool.slug());
    let executable = executable(installer, tool);
    let installed = fs::read_to_string(target.join(VERSION_MARKER)).unwrap_or_default();
    let installed = installed.trim();

    match releases::latest_github_release(repo(tool)) {
        Ok(release) if release.version == installed && executable.is_file() => {
            installer.note(format!("{name} {installed} is already installed"));
        }
        Ok(release) => install_release(installer, tool, &release, &target)?,
        // Offline, or rate-limited by GitHub.
        Err(error) if executable.is_file() => installer.note(format!(
            "Unable to look up the newest {name}; keeping the installed one: {error}"
        )),
        Err(error) => return Err(error),
    }

    let mut verify = Command::new(executable);
    verify.arg("--version");
    installer.checked(&mut verify)?;
    installer.note(format!("{name} installed at {}", target.display()));
    Ok(())
}

fn install_release(
    installer: &Installer,
    tool: Tool,
    release: &GithubRelease,
    target: &Path,
) -> Result<(), InstallError> {
    let name = tool.name();
    let markers = platform_markers();
    let asset = release
        .asset(|asset| is_archive(asset) && markers.iter().any(|marker| asset.contains(marker)))
        .ok_or_else(|| {
            InstallError::InvalidConfiguration(format!(
                "{name} {} publishes no build for {} on {}",
                release.version,
                env::consts::OS,
                env::consts::ARCH
            ))
        })?;

    let scratch = ScratchDir::new_in(installer.tools_root(), tool.slug())?;
    let archive = releases::download_asset(installer, asset, scratch.path())?;

    let extracted = scratch.path().join("extracted");
    installer.extract_archive(&archive, &extracted)?;
    let unpacked = distribution_root(&extracted, name)?;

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
            format!("unable to install {name} into {}", target.display()),
            error,
        ));
    }

    fs::write(
        target.join(VERSION_MARKER),
        format!("{}\n", release.version),
    )
    .map_err(|error| InstallError::io(format!("unable to write the {name} version marker"), error))
}

/// This platform in release asset names, as both projects spell it.
fn platform_markers() -> &'static [&'static str] {
    match (env::consts::OS, env::consts::ARCH) {
        ("linux", "x86_64") => &["-linux-x86_64"],
        ("linux", "aarch64") => &["-linux-aarch64", "-linux-arm64"],
        ("macos", "x86_64") => &["-macos-x86_64"],
        ("macos", "aarch64") => &["-macos-arm64", "-macos-aarch64"],
        ("windows", "x86_64") => &["-windows-x86_64"],
        _ => &[],
    }
}

/// A binary archive, not a checksum, signature, or source tarball.
fn is_archive(asset: &str) -> bool {
    !asset.contains("source")
        && [".tar.xz", ".tar.gz", ".zip"]
            .iter()
            .any(|extension| asset.ends_with(extension))
}

/// The directory holding `bin/xtb`: the archive's root, or one of its top-level folders. The
/// layout is undocumented and differs between projects and releases.
fn distribution_root(extracted: &Path, name: &str) -> Result<PathBuf, InstallError> {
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
                "the {name} archive has an unexpected layout under {}",
                extracted.display()
            ))
        })
}
