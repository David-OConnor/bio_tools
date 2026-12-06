use crate::{
    LaunchType, License, LicenseCategory, ProcessExpense, SpecData, ToolCategory,
    tool_definitions::{
        Tool,
        catalog::{CatalogEntry, Identity},
    },
};

/// Costlier than GFN2-xTB, but still seconds to minutes for most molecules.
pub const ENTRY: CatalogEntry = CatalogEntry {
    identity: Identity::Installed(Tool::Gxtb),
    categories: &[ToolCategory::QuantumChemistry],
    launch_type: LaunchType::Executable,
    license_type: LicenseCategory::Copyleft,
    expense: ProcessExpense::Moderate,
    primary_output: None,
    primary_inputs: &[],
    top_choice: false,
    spec: SpecData {
        summary: "General-purpose semiempirical quantum mechanical method",
        description: "g-xTB is a general-purpose semiempirical quantum mechanical method from the \
        Grimme group, approximating ωB97M-V/def2-TZVPPD properties for all elements up to \
        lawrencium (Z = 1–103). It ships as a modified xtb executable, run with `--gxtb`. Its \
        GFNn-xTB methods are older than those in xtb's own releases.",
        availability: "The official release binaries are installed by bio_tools on Linux x86_64, \
        macOS, and Windows x86_64. Runs on CPU; no GPU is used. A preliminary release: molecular \
        systems only, not every xtb feature is supported, and results change between versions.",
        license_details: "GPL 3.0.",
        repo_url: Some("https://github.com/grimme-lab/g-xtb"),
        home_url: None,
        docs_url: Some("https://github.com/grimme-lab/g-xtb#usage"),
        input_params_url: Some("https://xtb-docs.readthedocs.io/en/latest/commandline.html"),
        examples_url: Some("https://github.com/grimme-lab/g-xtb#usage"),
        paper_url: Some("https://doi.org/10.26434/chemrxiv-2025-bjxvt"),
        license: License::Gpl3Only,
        license_url: Some("https://github.com/grimme-lab/g-xtb/blob/main/LICENSE"),
        tested: false,
    },
};
