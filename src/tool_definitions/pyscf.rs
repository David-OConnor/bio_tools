use crate::{
    LaunchType, License, LicenseCategory, ProcessExpense, SpecData, ToolCategory,
    tool_definitions::{
        Tool,
        catalog::{CatalogEntry, Identity},
    },
};

pub const ENTRY: CatalogEntry = CatalogEntry {
    identity: Identity::Installed(Tool::PyScf),
    categories: &[ToolCategory::QuantumChemistry],
    launch_type: LaunchType::PythonBasedApp,
    license_type: LicenseCategory::Permissive,
    expense: ProcessExpense::Expensive,
    primary_output: None,
    primary_inputs: &[],
    top_choice: false,
    spec: SpecData {
        summary: "Electronic structure calculations with PySCF and GPU4PySCF",
        description: "Run PySCF Python scripts or build a Hartree–Fock or DFT calculation from molecular \
            coordinates. Compute energies, gradients, optimized structures and harmonic frequencies.",
        availability: "Managed CPU runtime on x64 Linux, Windows and macOS, and ARM64 Linux and macOS. \
            GPU4PySCF uses compatible NVIDIA GPUs on x64 Linux.",
        license_details: "PySCF and GPU4PySCF use the Apache License 2.0.",
        repo_url: Some("https://github.com/pyscf/pyscf"),
        home_url: Some("https://pyscf.org/"),
        docs_url: Some("https://pyscf.org/user/index.html"),
        input_params_url: Some("https://pyscf.org/user/gto.html"),
        examples_url: Some("https://github.com/pyscf/pyscf/tree/master/examples"),
        paper_url: Some("https://doi.org/10.1063/5.0006074"),
        license: License::ApacheV2,
        license_url: Some("https://github.com/pyscf/pyscf/blob/master/LICENSE"),
        tested: true,
    },
};
