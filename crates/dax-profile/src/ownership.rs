use crate::measure::CLASSES;
use dax_contract::profile::TraceCleanup;
use dax_live::{Cancellation, Runner};
use dax_test::suite::ProfileError;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use xmla_rs::{
    Connection, Error,
    trace::{Trace, TraceCancellation, TraceInfo},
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

    fn publish(
        self,
        saved: &Mutex<Option<Self>>,
        cancel: &TraceCancellation,
        cutoff: Instant,
    ) -> xmla_rs::Result<()> {
        // Serialize the last check and handoff, not file I/O. A late callback
        // must not publish a lease after the caller has checked the slot.
        let mut slot = saved.lock().unwrap();
        let error = if cancel.is_cancelled() {
            Error::TraceCancelled { trace_id: None }
        } else if Instant::now() >= cutoff {
            Error::TraceDeadline { trace_id: None }
        } else {
            *slot = Some(self);
            return Ok(());
        };
        drop(slot);
        self.forget()
            .map_err(|_| Error::InvalidInput(STATE.into()))?;
        Err(error)
    }
}

pub fn traced<T>(
    runner: &mut Runner,
    connection: &mut Connection,
    cancellation: &Cancellation,
    run: impl FnOnce(&mut Runner, &mut Connection, &mut Trace) -> Result<T, String>,
) -> Result<T, ProfileError> {
    let dir = directory()?;
    runner.profile_remaining()?;
    let deadline = runner.deadline();
    let cutoff = runner.profile_cutoff();
    let signal = cancellation.trace_signal();
    let cancel = signal.clone();
    let saved = Arc::new(Mutex::new(None));
    let save = saved.clone();
    let save_id = move |id: &str| {
        Lease::create(&dir, id)
            .map_err(|_| Error::InvalidInput(STATE.into()))?
            .publish(&save, &cancel, cutoff)
    };
    let started =
        connection.start_trace_with_id_cancellable_until(CLASSES, deadline, &signal, save_id);
    let lease = saved.lock().unwrap().take();
    let mut trace = match started {
        Ok(trace) => trace,
        Err(Error::TraceCreateRefused(engine)) => {
            return Err(create_refused(lease, engine));
        }
        Err(error) => return Err(startup_failure(runner, lease, error).into()),
    };
    let result = runner
        .profile_remaining()
        .and_then(|_| run(runner, connection, &mut trace));
    // The trace has an independent stop handle, even if Cancel made the
    // query connection unusable. Stop it even when startup raced cancellation.
    let stopped = trace.stop_until(deadline);
    release(lease.ok_or_else(|| STATE.to_owned())?, stopped)?;
    result.map_err(ProfileError::from)
}

fn create_refused(lease: Option<Lease>, engine: impl std::fmt::Display) -> ProfileError {
    let reason = format!("Trace permission denied: {engine} {ACCESS}");
    if let Some(lease) = lease
        && lease.forget().is_err()
    {
        return ProfileError::Incomplete(format!("{reason} {STATE}"));
    }
    ProfileError::TraceDenied(reason)
}

fn startup_failure(runner: &Runner, lease: Option<Lease>, error: Error) -> String {
    match error {
        Error::TraceCancelled { trace_id: None } | Error::TraceDeadline { trace_id: None } => {
            if let Some(lease) = lease
                && lease.forget().is_err()
            {
                return STATE.into();
            }
            if matches!(error, Error::TraceCancelled { .. }) {
                return "Request cancelled.".into();
            }
            runner
                .profile_remaining()
                .err()
                .unwrap_or_else(|| "Trace startup deadline elapsed.".into())
        }
        Error::TraceCancelled { trace_id: Some(_) }
        | Error::TraceDeadline { trace_id: Some(_) } => crate::TRACE_DELETE_FAILED.into(),
        Error::Server(error) => {
            let advice = if lease.is_some() {
                crate::TRACE_DELETE_FAILED
            } else {
                ACCESS
            };
            format!("Trace startup failed: {error} {advice}")
        }
        _ if lease.is_some() => crate::TRACE_DELETE_FAILED.into(),
        Error::InvalidInput(message) if message == STATE => STATE.into(),
        _ => ACCESS.into(),
    }
}

fn release(lease: Lease, stopped: xmla_rs::Result<()>) -> Result<(), String> {
    match stopped {
        Ok(()) | Err(Error::TraceDeadline { trace_id: None }) => {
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
            Err(Error::TraceDeadline { .. }) => Err(crate::TRACE_DELETE_FAILED.into()),
            Err(_) => Err(ACCESS.into()),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use xmla_rs::trace::ActivityId;

    #[test]
    fn failed_record_removal_at_cutoff_is_not_a_trace_permission_error() {
        let dir = std::env::temp_dir().join(ActivityId::new_v4().to_string());
        fs::create_dir(&dir).unwrap();
        let mut lease = Lease::create(&dir, "record").unwrap();
        lease.path = dir.join("missing");
        let saved = Mutex::new(None);
        let error = lease
            .publish(&saved, &TraceCancellation::default(), Instant::now())
            .unwrap_err();
        let runner = Runner::new(crate::DEFAULT_BUDGET);
        let reason = startup_failure(&runner, saved.into_inner().unwrap(), error);
        fs::remove_file(dir.join("record")).unwrap();
        fs::remove_dir(dir).unwrap();
        assert_eq!(reason, STATE);
    }

    #[test]
    fn a_late_id_callback_cannot_leave_a_record_after_cancellation() {
        let dir = std::env::temp_dir().join(ActivityId::new_v4().to_string());
        fs::create_dir(&dir).unwrap();
        let cancel = Cancellation::default();
        let signal = cancel.trace_signal();
        let saved = Mutex::new(None);
        let runner = Runner::new(crate::DEFAULT_BUDGET).cancellable(cancel.clone());
        cancel.cancel();
        assert!(saved.lock().unwrap().take().is_none());
        let lease = Lease::create(&dir, "late").unwrap();
        assert!(matches!(
            lease.publish(&saved, &signal, runner.profile_cutoff()),
            Err(Error::TraceCancelled { trace_id: None })
        ));
        assert!(saved.lock().unwrap().is_none());
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn cancellation_before_create_and_explicit_denial_leave_nothing_to_recover() {
        let dir = std::env::temp_dir().join(ActivityId::new_v4().to_string());
        fs::create_dir(&dir).unwrap();
        let id = format!("xmla-rs-{}", ActivityId::new_v4());
        let cancelled = || Error::TraceCancelled { trace_id: None };
        let runner = Runner::new(crate::DEFAULT_BUDGET);
        for lease in [None, Some(Lease::create(&dir, &id).unwrap())] {
            let reason = startup_failure(&runner, lease, cancelled());
            assert!(reason.contains("cancelled") && !reason.contains("cleanup"));
        }
        let lease = Lease::create(&dir, &id).unwrap();
        let ProfileError::TraceDenied(reason) =
            create_refused(Some(lease), "Access denied (0x80070005)")
        else {
            panic!("expected confirmed refusal")
        };
        assert!(reason.contains(ACCESS));
        assert!(reason.contains("Access denied (0x80070005)"));
        assert!(!reason.contains("cleanup"));
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn cancellation_after_dispatch_and_lost_replies_leave_a_recoverable_record() {
        let dir = std::env::temp_dir().join(ActivityId::new_v4().to_string());
        fs::create_dir(&dir).unwrap();
        let id = format!("xmla-rs-{}", ActivityId::new_v4());
        let runner = Runner::new(crate::DEFAULT_BUDGET);
        for error in [
            Error::TraceCancelled {
                trace_id: Some(id.clone()),
            },
            io::Error::from(io::ErrorKind::UnexpectedEof).into(),
        ] {
            let lease = Lease::create(&dir, &id).unwrap();
            let reason = startup_failure(&runner, Some(lease), error);
            assert!(reason.ends_with(crate::TRACE_DELETE_FAILED));
            let trace = TraceInfo {
                id: id.clone(),
                name: id.clone(),
            };
            let mut report = TraceCleanup::default();
            clean(&dir, vec![trace], Some(&id), &mut report, |_| Ok(())).unwrap();
            assert_eq!(report.removed, std::slice::from_ref(&id));
        }
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn uncertain_stop_unlocks_the_record_for_recovery_but_confirmed_deletion_forgets_it() {
        let dir = std::env::temp_dir().join(ActivityId::new_v4().to_string());
        fs::create_dir(&dir).unwrap();
        let id = format!("xmla-rs-{}", ActivityId::new_v4());
        let lease = Lease::create(&dir, &id).unwrap();
        let timeout = Error::TraceDeadline {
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
        release(lease, Err(Error::TraceDeadline { trace_id: None })).unwrap();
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
