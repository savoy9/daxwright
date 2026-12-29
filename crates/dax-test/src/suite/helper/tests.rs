use super::*;
use std::cell::{Cell, RefCell};

const READY: &str = r#"{"ready":{"model":"Daxwright_0123456789abcdef0123456789abcdef","marker":"owner"}}
"#;
const DESKTOP: &str = "{\"desktop\":{\"port\":1234,\"marker\":\"owner\"}}\n";
const DONE: &str = "{\"done\":true}\n";
const REQUEST: &[u8] = b"{}\n";

#[derive(Default)]
struct Script {
    sent: RefCell<Vec<u8>>,
    closed: Cell<bool>,
}

struct Pipe<'a>(&'a Script);

impl Write for Pipe<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.sent.borrow_mut().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for Pipe<'_> {
    fn drop(&mut self) {
        self.0.closed.set(true);
    }
}

impl Script {
    fn exchange<'a>(
        &'a self,
        replies: &'a [u8],
        exit: io::Result<bool>,
    ) -> Exchange<Pipe<'a>, &'a [u8], impl FnOnce() -> io::Result<bool>> {
        Exchange {
            pipe: Pipe(self),
            replies,
            wait: || {
                assert!(self.closed.get(), "waiting with stdin open");
                exit
            },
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
            "Query failed. No valid fixture helper reply. {INSTALL} Check the model ledger. Fixture cleanup unknown: wait failed"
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
            format!("No valid fixture helper reply. {INSTALL} Check the model ledger."),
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
            format!("Readback differed. {detail} Unknown deployment outcome: wait failed")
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
    assert_eq!(
        schema_reply(schema, true).unwrap().model.tables[0].name,
        "Items"
    );
    assert!(schema_reply(schema, false).is_err());
    assert!(schema_reply(DONE.as_bytes(), true).is_err());
    cleanup_reply(DONE.as_bytes(), true).unwrap();
    assert!(cleanup_reply(DONE.as_bytes(), false).is_err());
    assert!(cleanup_reply(schema, true).is_err());
    assert!(cleanup_reply(b"{\"done\":false}", true).is_err());
}
