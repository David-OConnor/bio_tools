"""PySCF Python scripts and the molecular SCF parameter form."""

from __future__ import annotations

import ast
import json
import tempfile
from pathlib import Path

from . import ToolInputError, catalog_spec, run_command, tool_fields, tool_python
from .field_processing import boolean, choice, document_input, integer, text

FIELDS = {field.name: field for field in tool_fields("pyscf")}
SPEC = catalog_spec("pyscf", fields=list(FIELDS.values()))

# PySCF's composite 3c methods (`dft3c`), and the basis each sets. Building the molecule in that
# basis satisfies dft3c's check that it isn't replacing a chosen one.
COMPOSITE_BASES = {
    "r2scan-3c": "def2mtzvpp",
    "b97-3c": "def2mtzvp",
    "wb97x-3c": "Grimme vDZP",
}


def from_boxes(payload: dict) -> str:
    values = {name: field.default for name, field in FIELDS.items()}
    values.update(payload)

    def selected(name):
        field = FIELDS[name]
        return choice(values, name, (item.value for item in field.options), field.default)

    def count(name):
        field = FIELDS[name]
        if isinstance(values[name], float) and not values[name].is_integer():
            raise ToolInputError(f"{field.label} must be an integer.")
        return integer(
            values, name, default=field.default, minimum=field.minimum, maximum=field.maximum,
        )

    geometry = text(values, "coordinates", max_length=FIELDS["coordinates"].maxlength)
    method, calculation, device = map(selected, ("method", "calculation", "device"))
    composite = method in COMPOSITE_BASES
    if composite:
        basis = COMPOSITE_BASES[method]
    else:
        basis = text(values, "basis", max_length=FIELDS["basis"].maxlength)
    save_molden = boolean(values, "save_molden")
    spin = count("spin")
    if spin and method in ("RHF", "RKS"):
        raise ToolInputError("Select UHF or UKS for nonzero spin.")

    lines = [
        "import json",
        "from pathlib import Path",
        "from pyscf import dft, gto, lib, scf",
    ]
    if device == "auto":
        lines.append("from importlib.util import find_spec")
    if calculation == "optimize":
        lines.append("from pyscf.geomopt import geometric_solver")
    if calculation == "frequency":
        lines.append("from pyscf.hessian import thermo")
    if calculation == "gradient":
        lines.append("import numpy")
    if save_molden:
        lines.append("from pyscf.tools import molden")

    # Adjacent string literals keep the geometry readable and safely quoted.
    atoms = geometry.splitlines(keepends=True)
    lines += [
        "",
        f"lib.num_threads({count('threads')})",
        "mol = gto.M(",
        "    atom=(",
        *(f"        {atom!r}" for atom in atoms),
        "    ),",
        f"    unit={selected('unit')!r},",
        f"    basis={basis!r},",
        f"    charge={count('charge')},",
        f"    spin={spin},",
        f"    max_memory={count('memory_mb')},",
        ")",
        "",
    ]
    if composite:
        # Restricted for a closed shell, else unrestricted.
        lines.append("mf = dft.KS(mol)")
    else:
        module = "dft" if method.endswith("KS") else "scf"
        lines.append(f"mf = {module}.{method}(mol)")
        if module == "dft":
            xc = text(values, "xc", max_length=FIELDS["xc"].maxlength)
            lines.append(f"mf.xc = {xc!r}")
    if boolean(values, "density_fit"):
        lines.append("mf = mf.density_fit()")
    if composite:
        # After density fitting, so the method sets its own auxiliary basis. It rebuilds the molecule.
        lines += [f"mf = mf.dft3c({method!r})", "mol = mf.mol"]

    if device == "auto":
        lines += [
            "backend = 'cpu'",
            "if find_spec('gpu4pyscf') is not None:",
            "    mf = mf.to_gpu()",
            "    backend = 'gpu'",
        ]
    elif device == "gpu":
        lines += ["mf = mf.to_gpu()", "backend = 'gpu'"]
    else:
        lines.append("backend = 'cpu'")

    if calculation == "optimize":
        lines += [
            "",
            "converged, mol = geometric_solver.kernel(mf)",
            "if not converged:",
            "    raise RuntimeError('Geometry optimization did not converge.')",
            "mf = mf.reset(mol)",
        ]
    lines += [
        "",
        "energy = mf.kernel()",
        "if not mf.converged:",
        "    raise RuntimeError('SCF did not converge.')",
        "result = {'energy_hartree': float(energy), 'device': backend}",
    ]
    if calculation == "gradient":
        lines += [
            "gradient = mf.nuc_grad_method().kernel()",
            "if hasattr(gradient, 'get'):",
            "    gradient = gradient.get()",
            "numpy.savetxt('gradient.csv', gradient, delimiter=',',",
            "              header='x_hartree_per_bohr,y_hartree_per_bohr,z_hartree_per_bohr', comments='')",
        ]
    elif calculation == "frequency":
        lines += [
            "hessian = mf.Hessian().kernel()",
            "if hasattr(hessian, 'get'):",
            "    hessian = hessian.get()",
            "modes = thermo.harmonic_analysis(mol, hessian, imaginary_freq=False)",
            "result['frequencies_cm1'] = modes['freq_wavenumber'].tolist()",
        ]
    if save_molden:
        lines += [
            "host = mf.to_cpu() if backend == 'gpu' else mf",
            "molden.from_scf(host, 'orbitals.molden', ignore_h=False)",
        ]
    lines += [
        "mol.tofile('geometry.xyz', format='xyz')",
        "Path('summary.json').write_text(json.dumps(result, allow_nan=False), encoding='utf-8')",
    ]
    return "\n".join(lines) + "\n"


def to_boxes(document: str, values: dict) -> dict[str, str]:
    """Read the form's Python subset without running it."""
    message = "This Python script uses code outside the parameter form. Keep it in Python mode."
    if len(document) > FIELDS["pyscf_input"].maxlength:
        raise ToolInputError("The Python script is too long.")
    try:
        tree = ast.parse(document)
        fields = {}
        calls = set()
        for node in ast.walk(tree):
            if isinstance(node, ast.Call):
                name = ast.unparse(node.func)
                calls.add(name)
                if name == "gto.M":
                    for kw in node.keywords:
                        field = {"atom": "coordinates", "max_memory": "memory_mb"}.get(kw.arg, kw.arg)
                        fields[field] = str(ast.literal_eval(kw.value))
                elif name == "lib.num_threads":
                    fields["threads"] = str(ast.literal_eval(node.args[0]))
                elif name in {"scf.RHF", "scf.UHF", "dft.RKS", "dft.UKS"}:
                    fields["method"] = name.split(".")[1]
                elif name.endswith(".dft3c"):
                    fields["method"] = str(ast.literal_eval(node.args[0]))
            elif isinstance(node, ast.Assign) and ast.unparse(node.targets[0]) == "mf.xc":
                fields["xc"] = str(ast.literal_eval(node.value))

        fields["density_fit"] = str("mf.density_fit" in calls).lower()
        fields["save_molden"] = str("molden.from_scf" in calls).lower()
        fields["device"] = "gpu" if "mf.to_gpu" in calls else "cpu"
        if "find_spec" in calls:
            fields["device"] = "auto"
        fields["calculation"] = next(
            (kind for call, kind in (
                ("geometric_solver.kernel", "optimize"),
                ("mf.Hessian", "frequency"),
                ("mf.nuc_grad_method", "gradient"),
            ) if call in calls),
            "energy",
        )
        if ast.dump(ast.parse(from_boxes(fields))) == ast.dump(tree):
            return fields
    except (SyntaxError, ValueError, TypeError, IndexError, RecursionError):
        pass
    raise ToolInputError(message)


def _summary(path: Path) -> dict:
    if not path.is_file() or path.stat().st_size > 1_000_000:
        return {}
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except (ValueError, OSError, RecursionError):
        return {}
    if not isinstance(data, dict):
        return {}

    def finite(value):
        return type(value) in (int, float) and -1e300 <= value <= 1e300

    summary = {}
    if finite(data.get("energy_hartree")):
        summary["energy_hartree"] = data["energy_hartree"]
    if data.get("device") in ("cpu", "gpu"):
        summary["device"] = data["device"]
    modes = data.get("frequencies_cm1")
    if isinstance(modes, list) and all(finite(mode) for mode in modes):
        summary["frequencies_cm1"] = modes
    return summary


def run(payload: dict, *, launcher=None) -> dict:
    limit = FIELDS["pyscf_input"].maxlength
    payload = document_input(
        payload, "pyscf_input", from_boxes=from_boxes,
        upload_field="pyscf_input_file", max_length=limit,
    )
    document = text(payload, "pyscf_input", max_length=limit)
    python = str(Path(tool_python("pyscf", "PYSCF_PYTHON")).absolute())
    with tempfile.TemporaryDirectory(prefix="bio-tools-pyscf-") as directory:
        work = Path(directory) / "pyscf"
        work.mkdir()
        (work / "input.py").write_text(document + "\n", encoding="utf-8")
        command = launcher(python) if launcher else [python, "-I", "-X", "utf8", "input.py"]
        result = run_command(command, cwd=work, artifacts=[work])
        summary = _summary(work / "summary.json")
        files = sorted(
            path.relative_to(work).as_posix()
            for path in work.rglob("*")
            if path.is_file() and path != work / "input.py"
        )
    return {
        "status": "completed", "tool_slug": "pyscf",
        "generated_files": files, **summary, **result,
    }
