use super::*;
use std::cell::{Cell, RefCell};
use std::io::{BufRead, BufReader};
use std::time::{Duration, Instant};

const READY: &str = r#"{"ready":{"model":"Daxwright_0123456789abcdef0123456789abcdef","marker":"owner"}}
"#;
const DESKTOP: &str = "{\"desktop\":{\"port\":1234,\"marker\":\"owner\"}}\n";
const DONE: &str = "{\"done\":true}\n";
const REQUEST: &[u8] = b"{}\n";

#[test]
fn helper_child() {
    let Ok(mode) = std::env::var("DAXWRIGHT_TEST_CHILD") else {
        return;
    };
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(2));
        std::process::exit(3);
    });
    println!("started");
    let mut line = String::new();
    if mode == "write" {
        loop {
            std::thread::park();
        }
    }
    if mode != "kept" && mode != "cleanup" {
        io::stdin().read_line(&mut line).unwrap();
    }
    if mode == "healthy" {
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(220) {
            std::thread::sleep(Duration::from_millis(40));
            eprintln!("fixture create: 40 ms");
        }
    }
    match mode.as_str() {
        "setup" | "setup-eof" | "setup-ready" | "desktop" => {
            eprintln!("fixture run: 0123456789abcdef0123456789abcdef");
            if mode == "desktop" {
                print!("{DESKTOP}");
            }
        }
        "kept" => print!("{VERIFY}"),
        "cleanup" => (),
        _ => print!("{READY}"),
    }
    assert_eq!(io::stdin().read_line(&mut line).unwrap(), 0);
    if mode == "setup-ready" {
        print!("{READY}");
    }
    if matches!(mode.as_str(), "setup" | "setup-ready" | "healthy") {
        print!("{DONE}");
        std::process::exit(0);
    }
    if mode == "exit" {
        print!("{DONE}");
    }
    if mode == "eof" || mode == "setup-eof" {
        std::process::exit(0);
    }
    loop {
        std::thread::park();
    }
}

#[test]
fn stalled_cleanup_is_stopped_on_both_targets() {
    for mode in ["reply", "desktop"] {
        let reason = check_child(mode);
        assert!(reason.contains("Stopped the helper"), "{reason}");
    }
}

#[test]
fn stalled_exit_is_bounded() {
    let reason = check_child("exit");
    assert!(reason.contains("Stopped the helper"), "{reason}");
    assert!(
        !reason.contains("waiting for a fixture helper reply"),
        "{reason}"
    );
}

#[test]
fn early_exit_reports_recovery() {
    let reason = check_child("eof");
    assert!(reason.contains("without a reply"), "{reason}");
}

#[test]
fn stalled_setup_gets_eof_and_time_to_clean_up_before_forced_stop() {
    let reason = check_child("setup");
    assert!(
        reason.contains("waiting for a fixture helper reply"),
        "{reason}"
    );
    assert!(!reason.contains("Stopped the helper"), "{reason}");
}

#[test]
fn cancelling_setup_releases_the_lease_and_requires_confirmed_cleanup() {
    for mode in ["setup", "setup-ready", "setup-eof"] {
        let cancel = Cancellation::default();
        let helper = child_with_reply(mode, Duration::from_secs(1)).cancellable(&cancel);
        let signal = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(25));
            cancel.cancel();
        });
        let reason = helper
            .temporary(Some("test"), false, REQUEST, |_, _| panic!("cancelled"))
            .unwrap_err();
        signal.join().unwrap();
        if mode == "setup-eof" {
            assert!(reason.contains("without a reply"), "{reason}");
            assert!(reason.contains("cleanup --fixture"), "{reason}");
        } else {
            assert_eq!(reason, "Fixture setup cancelled.");
        }
    }
}

#[test]
fn progress_extends_setup_and_queries_do_not_consume_the_cleanup_deadline() {
    child("healthy")
        .cancellable(&Cancellation::default())
        .temporary(Some("test"), false, REQUEST, |_, _| {
            std::thread::sleep(Duration::from_millis(200));
            Ok(())
        })
        .unwrap();
}

#[test]
fn blocked_request_write_is_bounded() {
    let reason = child("write")
        .temporary(
            Some("test"),
            false,
            &vec![0; 4 * 1024 * 1024],
            |_, _| panic!(),
        )
        .unwrap_err();
    assert!(reason.contains("did not accept input in time"), "{reason}");
    assert!(reason.contains("Stopped the helper"), "{reason}");
}

#[test]
fn stalled_kept_and_one_shot_helpers_are_stopped() {
    let reason = child("kept")
        .kept(runner(), |_, _, _, _| Err("Readback failed.".into()))
        .unwrap_err();
    assert!(reason.starts_with("Readback failed."), "{reason}");
    assert!(reason.contains("Stopped the helper"), "{reason}");
    assert!(reason.contains("daxwright fixture remove"), "{reason}");
    assert!(!reason.contains("cleanup --fixture"), "{reason}");
    let reason = cleanup_reply(child("cleanup"), "0123456789abcdef0123456789abcdef").unwrap_err();
    assert!(reason.contains("Stopped the helper"), "{reason}");
    assert!(
        reason.contains("daxwright cleanup --fixture 0123456789abcdef0123456789abcdef"),
        "{reason}"
    );
}

fn child(mode: &str) -> process::Process {
    child_with_reply(mode, Duration::from_millis(150))
}

fn child_with_reply(mode: &str, reply: Duration) -> process::Process {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "suite::helper::tests::helper_child",
            "--nocapture",
        ])
        .env("DAXWRIGHT_TEST_CHILD", mode)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    assert!(
        BufReader::with_capacity(1, child.stdout.as_mut().unwrap())
            .lines()
            .any(|s| s.unwrap() == "started")
    );
    process::Process::new(
        child,
        process::Limits {
            reply,
            grace: Duration::from_millis(150),
            exit: Duration::from_millis(150),
        },
    )
}

fn check_child(mode: &str) -> String {
    let exchange = child(mode).cancellable(&Cancellation::default());
    let start = Instant::now();
    let workspace = (mode != "desktop").then_some("test");
    let reason = exchange
        .temporary(workspace, false, REQUEST, |_, _| Ok(()))
        .unwrap_err();
    assert!(start.elapsed() < Duration::from_secs(1), "{mode}: {reason}");
    assert!(reason.contains("may remain"), "{reason}");
    assert!(
        reason.contains("daxwright cleanup --fixture 0123456789abcdef0123456789abcdef"),
        "{reason}"
    );
    reason
}

#[derive(Default)]
struct Script {
    sent: RefCell<Vec<u8>>,
    closed: Cell<bool>,
}

struct Transcript<'a> {
    script: &'a Script,
    replies: &'a [u8],
    exit: Option<io::Result<bool>>,
}

impl Exchange for Transcript<'_> {
    fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.script.sent.borrow_mut().extend_from_slice(bytes);
        Ok(())
    }

    fn release(&mut self) {
        self.script.closed.set(true);
    }

    fn next(&mut self) -> Result<Event, String> {
        let mut line = String::new();
        self.replies
            .read_line(&mut line)
            .map_err(|e| e.to_string())?;
        event(&line)
    }

    fn wait(&mut self) -> io::Result<bool> {
        assert!(self.script.closed.get(), "waiting with stdin open");
        self.exit.take().unwrap()
    }

    fn run_id(&self) -> Option<String> {
        None
    }
}

impl Script {
    fn exchange<'a>(&'a self, replies: &'a [u8], exit: io::Result<bool>) -> Transcript<'a> {
        Transcript {
            script: self,
            replies,
            exit: Some(exit),
        }
    }
}

#[test]
fn release_follows_query_sessions_and_only_successful_reuse_sends_keep() {
    for (workspace, ready, reuse, succeeds, sent) in [
        (None, DESKTOP, true, true, b"{}\nkeep\n".as_slice()),
        (None, DESKTOP, true, false, REQUEST),
        (None, DESKTOP, false, true, REQUEST),
        (Some("test"), READY, true, true, REQUEST),
    ] {
        let script = Script::default();
        let transcript = format!("{ready}{DONE}");
        let result = script.exchange(transcript.as_bytes(), Ok(true)).temporary(
            workspace,
            reuse,
            REQUEST,
            |target, marker| {
                assert_eq!(marker, "owner");
                if let Some(expected) = workspace {
                    assert!(
                        matches!(target, Target::Service { workspace, .. } if workspace == expected)
                    );
                } else {
                    assert!(matches!(target, Target::Desktop(1234)));
                }
                assert_eq!(script.sent.borrow().as_slice(), REQUEST);
                assert!(!script.closed.get(), "fixture released during query");
                succeeds.then_some(()).ok_or("Query failed.".into())
            },
        );
        assert_eq!(result, succeeds.then_some(()).ok_or("Query failed.".into()));
        assert!(script.closed.get());
        assert_eq!(script.sent.borrow().as_slice(), sent);
    }
}

#[test]
fn wrong_target_never_runs_queries_or_retains_desktop() {
    for (workspace, ready) in [(None, READY), (Some("test"), DESKTOP)] {
        let script = Script::default();
        let transcript = format!("{ready}{DONE}");
        let result = script.exchange(transcript.as_bytes(), Ok(true)).temporary(
            workspace,
            true,
            REQUEST,
            |_, _| panic!("wrong target"),
        );
        assert_eq!(
            result.unwrap_err(),
            "Fixture setup cancelled or invalid helper reply."
        );
        assert_eq!(script.sent.borrow().as_slice(), REQUEST);
    }
}

#[test]
fn readiness_alone_or_done_without_a_successful_exit_is_not_success() {
    for (reply, exit) in [("", false), ("", true), ("broken", true), (DONE, false)] {
        let transcript = format!("{READY}{reply}");
        let script = Script::default();
        let result = script.exchange(transcript.as_bytes(), Ok(exit)).temporary(
            Some("test"),
            false,
            REQUEST,
            |_, _| Ok(()),
        );
        assert!(result.is_err(), "reply {reply:?}, exit {exit}");
    }
}

fn failed_work(final_reply: &[u8], exit: io::Result<bool>) -> String {
    let transcript = [DESKTOP.as_bytes(), final_reply].concat();
    Script::default()
        .exchange(&transcript, exit)
        .temporary(None, false, REQUEST, |_, _| Err("Query failed.".into()))
        .unwrap_err()
}

#[test]
fn confirmed_cleanup_preserves_work_failure() {
    assert_eq!(failed_work(DONE.as_bytes(), Ok(true)), "Query failed.");
}

#[test]
fn work_failure_survives_unconfirmed_cleanup() {
    assert_eq!(
        failed_work(b"{\"done\":false}\n", Ok(true)),
        "Query failed. Fixture cleanup not confirmed. Check the model ledger."
    );
    assert_eq!(
        failed_work(
            br#"{"error":"Cleanup unconfirmed. Run cleanup --fixture example."}"#,
            Ok(false)
        ),
        "Query failed. Cleanup unconfirmed. Run cleanup --fixture example."
    );
}

#[test]
fn work_failure_survives_wait_error() {
    assert_eq!(
        failed_work(b"", Err(io::Error::other("wait failed"))),
        format!(
            "Query failed. Fixture helper closed stdout without a reply. {INSTALL} Fixture cleanup unknown: wait failed"
        )
    );
    assert_eq!(
        failed_work(
            br#"{"error":"Run cleanup --fixture example."}"#,
            Err(io::Error::other("wait failed"))
        ),
        "Query failed. Run cleanup --fixture example. Fixture cleanup unknown: wait failed"
    );
}

#[test]
fn work_failure_survives_read_error() {
    let reason = failed_work(b"\xff", Ok(true));
    assert!(reason.starts_with("Query failed. "), "{reason}");
}

const VERIFY: &str = r#"{"verify":{"model":"Daxwright_Kept_example","marker":"owner","checks":[{"Dax":"EVALUATE {1}","Expected":[{"kind":"integer","value":"1"}]}]}}
"#;

fn runner() -> Runner {
    Runner::new(Budget {
        queries: 1,
        rows: 1,
        time_ms: 1000,
    })
}

#[test]
fn failed_readback_survives_wait_error() {
    for (reply, detail) in [
        (
            "",
            format!("Fixture helper closed stdout without a reply. {INSTALL}"),
        ),
        (
            r#"{"error":"Use fixture remove example."}"#,
            "Use fixture remove example.".into(),
        ),
    ] {
        let transcript = format!("{VERIFY}{reply}");
        let reason = Script::default()
            .exchange(transcript.as_bytes(), Err(io::Error::other("wait failed")))
            .kept(runner(), |_, _, _, _| Err("Readback differed.".into()))
            .unwrap_err();
        assert_eq!(
            reason,
            format!(
                "Readback differed. {detail} Unknown deployment outcome: wait failed {KEPT_RECOVERY}"
            )
        );
    }
}

#[test]
fn failed_readback_withholds_verified_even_if_models_follow() {
    for (reply, reason) in [
        (r#"{"models":[]}"#, "Readback differed."),
        (
            r#"{"error":"Use fixture remove example."}"#,
            "Readback differed. Use fixture remove example.",
        ),
    ] {
        let script = Script::default();
        let transcript = format!("{VERIFY}{reply}");
        let result = script
            .exchange(transcript.as_bytes(), Ok(true))
            .kept(runner(), |_, _, _, _| Err("Readback differed.".into()))
            .unwrap();
        assert!(
            matches!(result.outcome, Outcome::Refused {reason: actual, ..} if actual == reason)
        );
        assert!(script.sent.borrow().is_empty());
    }
}

#[test]
fn verified_follows_readback_and_needs_models_and_successful_exit() {
    for (reply, exit, success) in [
        (r#"{"models":[]}"#, true, true),
        (r#"{"models":[]}"#, false, false),
        (DONE, true, false),
        ("", true, false),
    ] {
        let script = Script::default();
        let transcript = format!("{VERIFY}{reply}");
        let result = script
            .exchange(transcript.as_bytes(), Ok(exit))
            .kept(runner(), |_, model, marker, checks| {
                assert_eq!(model, "Daxwright_Kept_example");
                assert_eq!(marker, "owner");
                assert_eq!(checks[0].dax, "EVALUATE {1}");
                assert_eq!(checks[0].expected, [Value::Integer(1)]);
                assert!(script.sent.borrow().is_empty());
                assert!(!script.closed.get());
                Ok(())
            })
            .unwrap();
        assert_eq!(script.sent.borrow().as_slice(), b"verified\n");
        assert_eq!(matches!(result.outcome, Outcome::Ok { .. }), success);
    }
}

#[test]
fn kept_can_return_models_without_readback() {
    let script = Script::default();
    let result = script
        .exchange(br#"{"models":[]}"#, Ok(true))
        .kept(runner(), |_, _, _, _| panic!("unexpected readback"))
        .unwrap();
    let Outcome::Ok {
        engine: Some(report),
    } = result.outcome
    else {
        panic!("expected models")
    };
    assert!(report.fixtures.unwrap().is_empty());
    assert!(script.sent.borrow().is_empty());
}

#[test]
fn one_shot_replies_require_the_expected_event_and_successful_exit() {
    let schema = br#"{"schema":"table Items\n"}"#;
    let script = Script::default();
    let run = "0123456789abcdef0123456789abcdef";
    assert_eq!(
        schema_reply(script.exchange(schema, Ok(true)))
            .unwrap()
            .model
            .tables[0]
            .name,
        "Items"
    );
    assert!(schema_reply(script.exchange(schema, Ok(false))).is_err());
    assert!(schema_reply(script.exchange(DONE.as_bytes(), Ok(true))).is_err());
    cleanup_reply(script.exchange(DONE.as_bytes(), Ok(true)), run).unwrap();
    assert!(cleanup_reply(script.exchange(DONE.as_bytes(), Ok(false)), run).is_err());
    assert!(cleanup_reply(script.exchange(schema, Ok(true)), run).is_err());
    assert!(cleanup_reply(script.exchange(b"{\"done\":false}", Ok(true)), run).is_err());
}
