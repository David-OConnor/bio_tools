//! The same xTB input, execution hook and results as Molchanica.

use std::{collections::HashMap, io, path::PathBuf, sync::atomic::AtomicBool};

use bio_files_qc::xtb::qc::{XtbJob, XtbParams};
use pyo3::{exceptions::PyValueError, prelude::*};

#[pyclass(name = "XtbJob", module = "bio_tools", frozen, skip_from_py_object)]
pub(crate) struct PyXtbJob {
    job: XtbJob,
    #[pyo3(get)]
    preview: String,
}

#[pymethods]
impl PyXtbJob {
    #[new]
    fn new(parameters: &str) -> PyResult<Self> {
        let params: XtbParams = serde_json::from_str(parameters)
            .map_err(|err| PyValueError::new_err(err.to_string()))?;
        let warnings = params.warnings(None);
        if !warnings.is_empty() {
            return Err(PyValueError::new_err(warnings.join(" ")));
        }

        let job = XtbJob::new(&params, "Molecule")
            .map_err(|err| PyValueError::new_err(err.to_string()))?;

        Ok(Self {
            job,
            preview: params.preview("Molecule", 300),
        })
    }

    /// The caller runs the command in directory, redirects stdout to output and returns its exit code.
    fn run(
        &self,
        py: Python<'_>,
        directory: PathBuf,
        executable: PathBuf,
        execute: Py<PyAny>,
    ) -> PyResult<String> {
        let result = self.job.run_with(
            &directory,
            &executable,
            &AtomicBool::new(false),
            |command, output| {
                let args: Vec<_> = command.get_args().map(|arg| arg.to_owned()).collect();
                let env: HashMap<_, _> = command
                    .get_envs()
                    .filter_map(|(k, v)| Some((k.to_owned(), v?.to_owned())))
                    .collect();
                let code: i32 = execute
                    .call1(py, (args, env, output))
                    .and_then(|value| value.extract(py))
                    .map_err(io::Error::other)?;
                if code != 0 {
                    return Err(io::Error::other(format!("xTB exited with code {code}.")));
                }

                Ok(())
            },
        )?;

        Ok(result.to_string())
    }
}
