use crate::measure::CLASSES;
use dax_contract::profile::{Cleanup, TraceCleanup};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use xmla_rs::{
    Connection,
    trace::{Trace, TraceInfo},
};

const ACCESS: &str = "Cannot manage engine traces. Check trace permissions; Read and Build alone may not be enough. Tracing is unavailable under View As.";
const STATE: &str = "Cannot access the local trace ownership record in ~/.daxwright/traces.";

fn directory() -> Result<PathBuf, String> {
    let path = std::env::home_dir()
        .ok_or(STATE)?
        .join(".daxwright")
        .join("traces");
    fs::create_dir_all(&path).map_err(|_| STATE)?;
    Ok(path)
}

// The kernel releases this lock even on process termination. A matching name,
// an old timestamp or a missing PID alone says nothing about ownership.
struct Lease {
    path: PathBuf,
    file: File,
}

impl Lease {
    fn create(dir: &Path, id: &str) -> io::Result<Self> {
        let path = dir.join(id);
        let mut file = File::create_new(&path)?;
        file.lock()?;
        file.write_all(id.as_bytes())?;
        file.sync_all()?;
        Ok(Self { path, file })
    }

    fn forget(self) -> io::Result<()> {
        drop(self.file);
        fs::remove_file(self.path)
    }
}

pub fn traced<T>(
    connection: &mut Connection,
    run: impl FnOnce(&mut Connection, &mut Trace) -> Result<T, String>,
) -> Result<T, String> {
    let dir = directory()?;
    let mut lease = None;
    let mut trace = connection
        .start_trace_with_id(CLASSES, |id| {
            lease = Some(
                Lease::create(&dir, id).map_err(|_| xmla_rs::Error::InvalidInput(STATE.into()))?,
            );
            Ok(())
        })
        .map_err(|e| match e {
            xmla_rs::Error::InvalidInput(message) if message == STATE => STATE,
            _ => ACCESS,
        })?;
    let lease = lease.ok_or(STATE)?;
    let result = run(connection, &mut trace);
    trace
        .stop()
        .map_err(|_| "Trace deletion failed. Run daxwright cleanup on this model.")?;
    lease.forget().map_err(|_| STATE)?;
    result
}

fn clean(
    dir: &Path,
    traces: Vec<TraceInfo>,
    requested: Option<&str>,
    mut delete: impl FnMut(&str) -> Result<(), String>,
) -> Result<TraceCleanup, String> {
    let mut report = TraceCleanup::default();
    for trace in traces {
        let id = &trace.id;
        if !trace.is_driver_trace() || requested.is_some_and(|s| s != id) {
            continue;
        }
        let path = dir.join(id);
        let mut file = match File::options().read(true).write(true).open(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => return Err(STATE.into()),
        };
        match file.try_lock() {
            Err(std::fs::TryLockError::WouldBlock) => {
                report.active.push(trace.id);
                continue;
            }
            Err(_) => return Err(STATE.into()),
            Ok(()) => {}
        }
        let mut saved = String::new();
        (&mut file)
            .take(128)
            .read_to_string(&mut saved)
            .map_err(|_| STATE)?;
        if saved != *id {
            continue;
        }
        delete(id)?;
        Lease { path, file }.forget().map_err(|_| STATE)?;
        report.removed.push(trace.id);
    }
    if requested.is_some() && report.removed.is_empty() {
        return Err("Not an abandoned trace owned by this local Daxwright account.".into());
    }
    Ok(report)
}

pub fn cleanup(connection: &mut Connection, id: Option<&str>) -> Result<Cleanup, String> {
    let traces = connection.traces().map_err(|_| ACCESS)?;
    let traces = clean(&directory()?, traces, id, |id| {
        connection.delete_trace(id).map_err(|_| ACCESS.into())
    })?;
    Ok(Cleanup {
        traces,
        models: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use xmla_rs::trace::ActivityId;

    #[test]
    fn explicit_id_does_not_bypass_ownership_or_an_active_lock() {
        let dir = std::env::temp_dir().join(ActivityId::new_v4().to_string());
        fs::create_dir(&dir).unwrap();
        let id = format!("xmla-rs-{}", ActivityId::new_v4());
        let traces = || {
            vec![TraceInfo {
                name: id.clone(),
                id: id.clone(),
            }]
        };
        let reject = |_: &str| panic!("unexpected delete");
        assert!(clean(&dir, traces(), Some(&id), reject).is_err());
        let lease = Lease::create(&dir, &id).unwrap();
        assert!(clean(&dir, traces(), Some(&id), reject).is_err());
        assert_eq!(
            clean(&dir, traces(), None, reject).unwrap().active,
            std::slice::from_ref(&id)
        );
        drop(lease);
        let mut renamed = traces();
        renamed[0].name = "another tool".into();
        assert!(
            clean(&dir, renamed, None, reject)
                .unwrap()
                .removed
                .is_empty()
        );
        assert!(clean(&dir, traces(), None, |_| Err("delete failed".into())).is_err());
        assert_eq!(
            clean(&dir, traces(), None, |_| Ok(())).unwrap().removed,
            [id]
        );
        fs::remove_dir(dir).unwrap();
    }
}
