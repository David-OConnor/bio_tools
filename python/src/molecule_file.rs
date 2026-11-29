//! Atoms from an uploaded small-molecule file: XYZ, Mol2 or SDF.

use bio_files::{AtomGeneric, Mol2, Sdf, new_xyz_trajectory};
use na_seq::Element;
use pyo3::{exceptions::PyValueError, prelude::*};

const MOL2_HEADER: &str = "@<TRIPOS>MOLECULE";

/// Element symbol and Cartesian position (Å) of each atom in one molecule. The format is read
/// from the text.
#[pyfunction]
pub fn molecule_atoms(py: Python<'_>, text: &str) -> PyResult<Vec<(String, [f64; 3])>> {
    py.detach(|| atoms(text)).map_err(PyValueError::new_err)
}

fn atoms(text: &str) -> Result<Vec<(String, [f64; 3])>, String> {
    let atoms = if text.contains(MOL2_HEADER) {
        if text.matches(MOL2_HEADER).count() > 1 {
            return Err("Upload one molecule; this Mol2 file holds several.".into());
        }
        let mol2 = Mol2::new(text).map_err(|e| format!("Could not read the Mol2 file: {e}"))?;

        mol2.atoms
            .into_iter()
            .map(|atom| AtomGeneric {
                element: mol2_element(&atom),
                ..atom
            })
            .collect()
    } else if is_sdf(text) {
        let mut records =
            Sdf::new_multi(text).map_err(|e| format!("Could not read the SDF file: {e}"))?;
        if records.len() > 1 {
            return Err(format!(
                "Upload one molecule; this SDF file holds {}.",
                records.len()
            ));
        }
        records.remove(0).atoms
    } else {
        let mut frames =
            new_xyz_trajectory(text).map_err(|e| format!("Could not read the XYZ file: {e}"))?;
        if frames.len() != 1 {
            return Err(format!(
                "Upload one molecule; this XYZ file holds {} frames.",
                frames.len()
            ));
        }
        frames.remove(0).atoms
    };

    if atoms.is_empty() {
        return Err("The molecule file has no atoms.".into());
    }
    if let Some(i) = atoms.iter().position(|a| a.element == Element::Other) {
        return Err(format!("Atom {} has an unsupported element.", i + 1));
    }

    Ok(atoms
        .into_iter()
        .map(|a| (a.element.to_letter(), [a.posit.x, a.posit.y, a.posit.z]))
        .collect())
}

/// A molfile's counts line is stamped V2000 or V3000, near the top.
fn is_sdf(text: &str) -> bool {
    text.lines()
        .take(8)
        .any(|line| line.contains("V2000") || line.contains("V3000"))
        || text.lines().any(|line| line.trim_end() == "M  END")
}

/// The element from a Mol2 atom's SYBYL type, e.g. "C.ar", "Cl" or "Na". Amber Mol2 files use
/// lowercase GAFF types instead; for those, keep bio_files' reading of the atom name.
fn mol2_element(atom: &AtomGeneric) -> Element {
    atom.force_field_type
        .as_deref()
        .and_then(|type_| type_.split('.').next())
        .filter(|symbol| symbol.starts_with(|c: char| c.is_ascii_uppercase()))
        .and_then(|symbol| Element::from_letter(symbol).ok())
        .unwrap_or(atom.element)
}
