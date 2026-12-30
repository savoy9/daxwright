use super::{Cancellation, Event, Exchange, INSTALL, event, valid_run};
use std::io::{self, BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

pub(super) struct Limits {
    pub reply: Duration,
    pub grace: Duration,
    pub exit: Duration,
}

pub(super) fn spawn(command: &mut Command, reply: Duration) -> Result<Process, String> {
    let limits = Limits {
        reply,
        grace: Duration::from_secs(5 * 60),
        exit: Duration::from_secs(30),
    };
    let child = command
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{INSTALL} {e}"))?;
    Ok(Process::new(child, limits))
}

enum Notice {
    Reply(io::Result<String>),
    Progress,
}

pub(super) struct Process {
    child: Child,
    replies: Receiver<Notice>,
    run: Receiver<String>,
    limits: Limits,
    stalled: bool,
    cancel: Option<Cancellation>,
}

impl Process {
    pub(super) fn new(mut child: Child, limits: Limits) -> Self {
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let stderr = BufReader::new(child.stderr.take().unwrap());
        let (send, replies) = mpsc::sync_channel(8);
        let progress = send.clone();
        let (id, run) = mpsc::channel();
        thread::spawn(move || {
            for line in stdout.lines() {
                if send.send(Notice::Reply(line)).is_err() {
                    return;
                }
            }
            let _ = send.send(Notice::Reply(Ok(String::new())));
        });
        thread::spawn(move || {
            for line in stderr.lines() {
                let Ok(line) = line else {
                    eprintln!("Could not read fixture helper diagnostics.");
                    break;
                };
                // Both targets announce the ledger ID before modifying a model,
                // even when setup never reaches the first stdout reply.
                if let Some(run) = line.strip_prefix("fixture run: ").filter(|s| valid_run(s)) {
                    let _ = id.send(run.to_owned());
                }
                if line.starts_with("fixture ") && line.ends_with(" ms") {
                    let _ = progress.send(Notice::Progress);
                }
                eprintln!("{line}");
            }
        });
        Self {
            child,
            replies,
            run,
            limits,
            stalled: false,
            cancel: None,
        }
    }

    pub(super) fn cancellable(mut self, cancel: &Cancellation) -> Self {
        self.cancel = Some(cancel.clone());
        self
    }

    fn exited(&mut self, limit: Duration) -> io::Result<Option<bool>> {
        let start = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait()? {
                return Ok(Some(status.success()));
            }
            let left = limit.saturating_sub(start.elapsed());
            if left.is_zero() {
                return Ok(None);
            }
            thread::sleep(left.min(Duration::from_millis(10)));
        }
    }

    fn stop(&mut self) -> io::Result<()> {
        self.child.kill()?;
        if self.exited(Duration::from_secs(5))?.is_none() {
            return Err(io::Error::other(
                "Could not confirm fixture helper termination.",
            ));
        }
        Ok(())
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_)))
            && let Err(e) = self.stop()
        {
            eprintln!("Could not stop the fixture helper: {e}");
        }
    }
}

impl Exchange for Process {
    fn cancelled(&self) -> bool {
        self.cancel.as_ref().is_some_and(Cancellation::is_cancelled)
    }

    fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
        // A large request can fill the pipe before the helper starts reading.
        let mut pipe = self.child.stdin.take().unwrap();
        let bytes = bytes.to_owned();
        let (send, written) = mpsc::channel();
        thread::spawn(move || {
            let _ = send.send(pipe.write_all(&bytes).map(|()| pipe));
        });
        match written.recv_timeout(self.limits.exit) {
            Ok(result) => {
                self.child.stdin = Some(result?);
                Ok(())
            }
            Err(_) => {
                self.stalled = true;
                Err(io::Error::other(
                    "Fixture helper did not accept input in time.",
                ))
            }
        }
    }

    fn release(&mut self) {
        self.child.stdin.take();
    }

    fn next(&mut self) -> Result<Event, String> {
        // Restart the idle clock at phase boundaries, but even repeated
        // progress without a protocol reply must eventually time out.
        let start = Instant::now();
        let maximum = self.limits.reply * 3;
        let mut idle = start;
        loop {
            // Only the parent may have received Ctrl+C. EOF cancels setup;
            // keep reading so the helper can report the cleanup outcome.
            if self.child.stdin.is_some() && self.cancelled() {
                self.release();
                idle = Instant::now();
            }
            let left = maximum.saturating_sub(start.elapsed());
            let remaining = self.limits.reply.saturating_sub(idle.elapsed()).min(left);
            let wait = if self.child.stdin.is_some() && self.cancel.is_some() {
                remaining.min(Duration::from_millis(50))
            } else {
                remaining
            };
            match self.replies.recv_timeout(wait) {
                Err(RecvTimeoutError::Timeout) if wait < remaining => continue,
                Ok(Notice::Progress) if start.elapsed() < maximum => idle = Instant::now(),
                Ok(Notice::Reply(line)) => return event(&line.map_err(|e| e.to_string())?),
                Err(RecvTimeoutError::Disconnected) => {
                    return Err("Fixture helper output unavailable.".into());
                }
                Ok(Notice::Progress) | Err(RecvTimeoutError::Timeout) => {
                    self.stalled = true;
                    return Err("Timed out waiting for a fixture helper reply.".into());
                }
            }
        }
    }

    fn wait(&mut self) -> io::Result<bool> {
        // Exchange has closed stdin: setup can now unwind and delete its model.
        let limit = if self.stalled {
            self.limits.grace
        } else {
            self.limits.exit
        };
        if let Some(success) = self.exited(limit)? {
            // Drain the last diagnostics (including a retained Desktop ID).
            // An inherited pipe must not keep the parent waiting forever.
            let start = Instant::now();
            let drain = Duration::from_secs(1);
            while start.elapsed() < drain {
                match self
                    .replies
                    .recv_timeout(drain.saturating_sub(start.elapsed()))
                {
                    Ok(Notice::Progress) => (),
                    Ok(Notice::Reply(Ok(line))) if line.is_empty() => (),
                    Ok(Notice::Reply(_)) if !self.stalled && success => {
                        return Err(io::Error::other(
                            "Unexpected additional fixture helper output.",
                        ));
                    }
                    Ok(Notice::Reply(_)) => (),
                    Err(_) => break,
                }
            }
            return Ok(success);
        }
        self.stop()?;
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "Timed out waiting for the fixture helper to exit. Stopped the helper.",
        ))
    }

    fn run_id(&self) -> Option<String> {
        // stderr and stdout can reach EOF in either order.
        self.run.recv_timeout(Duration::from_secs(1)).ok()
    }
}
