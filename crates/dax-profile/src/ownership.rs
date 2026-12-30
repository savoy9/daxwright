use crate::measure::CLASSES;
use dax_contract::profile::TraceCleanup;
use dax_live::{Cancellation, Runner};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Instant;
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
    runner: &mut Runner,
    connection: &mut Connection,
    cancellation: &Cancellation,
    run: impl FnOnce(&mut Runner, &mut Connection, &mut Trace) -> Result<T, String>,
) -> Result<T, String> {
    let dir = directory()?;
    runner.profile_remaining()?;
    let deadline = runner.deadline();
    let cutoff = runner.profile_cutoff();
    let cancel = cancellation.clone();
    // A late callback cannot issue Create. Never wait for it on timeout.
    let (save, saved) = mpsc::channel();
    let started = connection.start_trace_with_id_until(CLASSES, deadline, move |id| {
        let lease =
            Lease::create(&dir, id).map_err(|_| xmla_rs::Error::InvalidInput(STATE.into()))?;
        if cancel.is_cancelled() || Instant::now() >= cutoff {
            lease.forget()?;
            return Err(xmla_rs::Error::TraceDeadline { trace_id: None });
        }
        if let Err(late) = save.send(lease) {
            late.0.forget()?;
            return Err(xmla_rs::Error::InvalidInput(STATE.into()));
        }
        Ok(())
    });
    let lease = saved.try_recv().ok();
    let mut trace = match started {
        Ok(trace) => trace,
        Err(xmla_rs::Error::TraceDeadline { trace_id: None }) => {
            if let Some(lease) = lease {
                lease.forget().map_err(|_| STATE)?;
            }
            runner.profile_remaining()?;
            return Err("Trace startup deadline elapsed.".into());
        }
        Err(xmla_rs::Error::TraceDeadline { trace_id: Some(_) }) => {
            return Err(crate::TRACE_DELETE_FAILED.into());
        }
        // The driver reports both Create and Subscribe refusals as Server.
        Err(xmla_rs::Error::Server(error)) => {
            let advice = if lease.is_some() {
                crate::TRACE_DELETE_FAILED
            } else {
                ACCESS
            };
            return Err(format!("Trace startup failed: {error} {advice}"));
        }
        Err(_) if lease.is_some() => return Err(crate::TRACE_DELETE_FAILED.into()),
        Err(xmla_rs::Error::InvalidInput(message)) if message == STATE => return Err(STATE.into()),
        Err(_) => return Err(ACCESS.into()),
    };
    let result = runner
        .profile_remaining()
        .and_then(|_| run(runner, connection, &mut trace));
    release(lease.ok_or(STATE)?, trace.stop_until(deadline))?;
    result
}

fn release(lease: Lease, stopped: xmla_rs::Result<()>) -> Result<(), String> {
    match stopped {
        Ok(()) | Err(xmla_rs::Error::TraceDeadline { trace_id: None }) => {
            lease.forget().map_err(|_| STATE.into())
        }
        Err(_) => Err(crate::TRACE_DELETE_FAILED.into()),
    }
}

fn clean(
    dir: &Path,
    traces: Vec<TraceInfo>,
    requested: Option<&str>,
    report: &mut TraceCleanup,
    mut delete: impl FnMut(&str) -> Result<(), String>,
) -> Result<(), String> {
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
        report.removed.push(trace.id);
        Lease { path, file }.forget().map_err(|_| STATE)?;
    }
    if requested.is_some() && report.removed.is_empty() {
        return Err("Not an abandoned trace owned by this local Daxwright account.".into());
    }
    Ok(())
}

pub fn cleanup(
    runner: &Runner,
    connection: &mut Connection,
    id: Option<&str>,
    report: &mut TraceCleanup,
) -> Result<(), String> {
    let traces = runner.trace_admin(connection, |c| c.traces().map_err(|_| ACCESS.into()))?;
    clean(&directory()?, traces, id, report, |id| {
        runner.remaining()?;
        match connection.delete_trace_until(id, runner.deadline()) {
            Ok(()) => Ok(()),
            Err(xmla_rs::Error::TraceDeadline { .. }) => Err(crate::TRACE_DELETE_FAILED.into()),
            Err(_) => Err(ACCESS.into()),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use xmla_rs::trace::ActivityId;

    #[test]
    fn uncertain_stop_unlocks_the_record_for_recovery_but_confirmed_deletion_forgets_it() {
        let dir = std::env::temp_dir().join(ActivityId::new_v4().to_string());
        fs::create_dir(&dir).unwrap();
        let id = format!("xmla-rs-{}", ActivityId::new_v4());
        let lease = Lease::create(&dir, &id).unwrap();
        let timeout = xmla_rs::Error::TraceDeadline {
            trace_id: Some(id.clone()),
        };
        assert_eq!(
            release(lease, Err(timeout)).unwrap_err(),
            crate::TRACE_DELETE_FAILED
        );
        let mut report = TraceCleanup::default();
        let trace = TraceInfo {
            id: id.clone(),
            name: id.clone(),
        };
        clean(&dir, vec![trace], Some(&id), &mut report, |_| Ok(())).unwrap();
        assert_eq!(report.removed, std::slice::from_ref(&id));
        let lease = Lease::create(&dir, &id).unwrap();
        release(lease, Err(xmla_rs::Error::TraceDeadline { trace_id: None })).unwrap();
        fs::remove_dir(dir).unwrap();
    }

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
        let mut report = TraceCleanup::default();
        assert!(clean(&dir, traces(), Some(&id), &mut report, reject).is_err());
        let lease = Lease::create(&dir, &id).unwrap();
        assert!(clean(&dir, traces(), Some(&id), &mut report, reject).is_err());
        let mut report = TraceCleanup::default();
        clean(&dir, traces(), None, &mut report, reject).unwrap();
        assert_eq!(report.active, std::slice::from_ref(&id));
        drop(lease);
        let mut renamed = traces();
        renamed[0].name = "another tool".into();
        clean(&dir, renamed, None, &mut report, reject).unwrap();
        assert!(report.removed.is_empty());
        let other = format!("xmla-rs-{}", ActivityId::new_v4());
        drop(Lease::create(&dir, &other).unwrap());
        let second = || TraceInfo {
            name: other.clone(),
            id: other.clone(),
        };
        let mut both = traces();
        both.push(second());
        let mut report = TraceCleanup::default();
        let delete = |name: &str| {
            if name == id {
                Ok(())
            } else {
                Err("timeout".into())
            }
        };
        assert!(clean(&dir, both, None, &mut report, delete).is_err());
        assert_eq!(report.removed, [id]);
        let mut retry = TraceCleanup::default();
        clean(&dir, vec![second()], None, &mut retry, |_| Ok(())).unwrap();
        assert_eq!(retry.removed, [other]);
        fs::remove_dir(dir).unwrap();
    }
}
