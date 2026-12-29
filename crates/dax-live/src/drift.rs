//! Read-only adapter for opt-in service tests. Change only the second and
//! subsequent full reads on this test thread; never write to the engine.
use std::cell::Cell;
use xmla_rs::tmschema::{Measure, Partition};

#[derive(Clone, Copy)]
pub enum Change {
    Measure,
    Refresh,
    NoModel,
}

thread_local! {
    static READS: Cell<Option<(Change, usize)>> = const { Cell::new(None) };
}

pub fn during<T>(change: Change, run: impl FnOnce() -> T) -> T {
    READS.set(Some((change, 0)));
    let result = run();
    let (_, reads) = READS.take().unwrap();
    match change {
        Change::NoModel => assert_eq!(reads, 0, "unexpected metadata reads"),
        _ => assert_eq!(reads, 2, "expected just the opening and closing full reads"),
    }
    result
}

pub(super) fn project(partitions: &mut [Partition], measures: &mut [Measure]) {
    let Some((change, reads)) = READS.get() else {
        return;
    };
    READS.set(Some((change, reads + 1)));
    partitions[0].refresh_bookmark = Some("initial".into());
    match change {
        Change::Measure if reads > 0 => measures[0].expression = Some("12345".into()),
        Change::Refresh if reads > 0 => partitions[0].refresh_bookmark = Some("refreshed".into()),
        _ => {}
    }
}
