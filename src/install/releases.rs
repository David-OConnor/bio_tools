//! The newest upstream release of a tool, so installs and reinstalls always track it.

use std::{
    path::{Path, PathBuf},
    process::Command,
};

use serde_json::Value;

use super::{InstallError, Installer, common::CONDA_FORGE};

/// A GitHub release: its version, from the tag, and its files.
pub(super) struct GithubRelease {
    pub version: String,
    pub assets: Vec<GithubAsset>,
}

pub(super) struct GithubAsset {
    pub name: String,
    pub url: String,
    /// Hex SHA-256 that GitHub recorded on upload. Absent for assets older than that feature.
    pub sha256: Option<String>,
}

impl GithubRelease {
    /// The first asset whose name `wanted` accepts.
    pub fn asset(&self, wanted: impl Fn(&str) -> bool) -> Option<&GithubAsset> {
        self.assets.iter().find(|asset| wanted(&asset.name))
    }
}

/// The newest release of `repo` (`owner/name`) not marked a pre-release.
pub(super) fn latest_github_release(repo: &str) -> Result<GithubRelease, InstallError> {
    let url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let failed = |message: String| InstallError::Download {
        url: url.clone(),
        message,
    };

    let body = ureq::get(&url)
        .header("Accept", "application/vnd.github+json")
        .call()
        .and_then(|mut response| response.body_mut().read_to_string())
        .map_err(|error| failed(error.to_string()))?;
    let release: Value = serde_json::from_str(&body).map_err(|error| failed(error.to_string()))?;

    let version = release["tag_name"]
        .as_str()
        .ok_or_else(|| failed("the release has no tag".to_owned()))?
        .trim_start_matches('v')
        .to_owned();

    let assets = release["assets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|asset| {
            Some(GithubAsset {
                name: asset["name"].as_str()?.to_owned(),
                url: asset["browser_download_url"].as_str()?.to_owned(),
                sha256: asset["digest"]
                    .as_str()
                    .and_then(|digest| digest.strip_prefix("sha256:"))
                    .map(str::to_owned),
            })
        })
        .collect();

    Ok(GithubRelease { version, assets })
}

/// Download `asset` into `directory`, and check it against GitHub's SHA-256.
pub(super) fn download_asset(
    installer: &Installer,
    asset: &GithubAsset,
    directory: &Path,
) -> Result<PathBuf, InstallError> {
    let path = directory.join(&asset.name);
    installer.download(&asset.url, &path)?;

    if let Some(expected) = &asset.sha256 {
        check_sha256(installer, &path, expected)?;
    }
    Ok(path)
}

/// The newest conda-forge version matching `spec`, such as `gromacs=*=nompi_h*`, for the platform
/// `micromamba` targets. Pre-releases are skipped.
pub(super) fn newest_conda_forge_version(
    installer: &Installer,
    micromamba: Command,
    spec: &str,
) -> Result<String, InstallError> {
    newest_version(&conda_forge_builds(installer, micromamba, spec)?, spec)
}

/// conda-forge's builds matching `spec` for the platform `micromamba` targets, as its search
/// reports them.
pub(super) fn conda_forge_builds(
    installer: &Installer,
    mut micromamba: Command,
    spec: &str,
) -> Result<Vec<Value>, InstallError> {
    micromamba.args([
        "search",
        "--json",
        "--override-channels",
        "-c",
        CONDA_FORGE,
        spec,
    ]);
    let output = installer.capture(&mut micromamba)?;

    let mut found: Value = serde_json::from_slice(&output.stdout).map_err(|error| {
        InstallError::InvalidConfiguration(format!(
            "unable to read micromamba's search for {spec}: {error}"
        ))
    })?;

    Ok(match found["result"]["pkgs"].take() {
        Value::Array(builds) => builds,
        _ => Vec::new(),
    })
}

/// The newest version among `builds`, which matched `spec`. Pre-releases are skipped.
pub(super) fn newest_version(builds: &[Value], spec: &str) -> Result<String, InstallError> {
    builds
        .iter()
        .filter_map(|build| build["version"].as_str())
        .filter_map(|version| Some((release_number(version)?, version)))
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, version)| version.to_owned())
        .ok_or_else(|| {
            InstallError::InvalidConfiguration(format!(
                "conda-forge has no release of {spec} for this platform"
            ))
        })
}

/// The newest Python that `version`'s builds support, such as `3.15`. Left alone, the solver
/// settles on an older one.
pub(super) fn newest_python(builds: &[Value], version: &str) -> Option<String> {
    builds
        .iter()
        .filter(|build| build["version"].as_str() == Some(version))
        .flat_map(|build| build["depends"].as_array().into_iter().flatten())
        .filter_map(|dependency| {
            // Such as `python >=3.15,<3.16.0a0`.
            let minimum = dependency.as_str()?.strip_prefix("python >=")?;
            minimum.split(',').next()
        })
        .filter_map(|minimum| Some((release_number(minimum)?, minimum)))
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, minimum)| minimum.to_owned())
}

/// `2026.3` or `1.10.1` as numbers, for ordering. `None` for anything else, such as `1.11rc1`.
fn release_number(version: &str) -> Option<Vec<u64>> {
    version.split('.').map(|part| part.parse().ok()).collect()
}

/// Uses the platform's own tool: `certutil` on Windows, `shasum` on macOS, `sha256sum` elsewhere.
fn check_sha256(installer: &Installer, file: &Path, expected: &str) -> Result<(), InstallError> {
    let mut hash = if cfg!(windows) {
        let mut command = Command::new("certutil");
        command.arg("-hashfile").arg(file).arg("SHA256");
        command
    } else if cfg!(target_os = "macos") {
        let mut command = Command::new("shasum");
        command.args(["-a", "256"]).arg(file);
        command
    } else {
        let mut command = Command::new("sha256sum");
        command.arg(file);
        command
    };
    let output = installer.capture(&mut hash)?;

    // Older Windows versions space the digits out. The others follow the hash with the file name.
    let matches = String::from_utf8_lossy(&output.stdout).lines().any(|line| {
        line.replace(' ', "")
            .get(..expected.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(expected))
    });

    if matches {
        Ok(())
    } else {
        Err(InstallError::InvalidConfiguration(format!(
            "{} does not match its published SHA-256",
            file.display()
        )))
    }
}
