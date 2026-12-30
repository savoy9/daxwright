use dax_contract::profile::{Cache, Run};
use dax_live::Cancellation;
use std::{sync::mpsc, thread, time::Instant};
use xmla_rs::trace::ActivityId;

pub struct Pending {
    pub id: ActivityId,
    pub rows: Option<usize>,
    pub deadline: Instant,
}

pub fn run(
    rounds: u32,
    versions: usize,
    cache: Cache,
    cancel: &Cancellation,
    mut issue: impl FnMut(usize) -> Result<Pending, String>,
    mut collect: impl FnMut(Pending) -> Result<Run, String> + Send,
) -> Vec<(usize, Run)> {
    thread::scope(|scope| {
        // Hand each ID directly to the reader. At most the query being
        // collected and one following query can be unverified.
        let (send, pending) = mpsc::sync_channel(0);
        let reader = scope.spawn(move || {
            let mut runs = Vec::new();
            for job in pending {
                if cancel.is_cancelled() {
                    return (runs, Some("Request cancelled.".into()));
                }
                match collect(job) {
                    Ok(run) => runs.push(run),
                    Err(reason) => return (runs, Some(reason)),
                }
            }
            (runs, None)
        });
        let mut attempts = Vec::new();
        // Reverse each pass to balance drift, rotating larger groups between pairs.
        'series: for round in 0..rounds {
            for side in 0..versions {
                if reader.is_finished() {
                    break 'series;
                }
                let position = if round % 2 == 0 {
                    side
                } else {
                    versions - 1 - side
                };
                let offset = if versions > 2 { round as usize / 2 } else { 0 };
                let index = (position + offset) % versions;
                match issue(index) {
                    Ok(job) => {
                        attempts.push((index, None));
                        if send.send(job).is_err() {
                            break 'series;
                        }
                    }
                    Err(reason) => {
                        attempts.push((index, Some(reason)));
                        break 'series;
                    }
                }
            }
        }
        drop(send);
        let (runs, lost) = reader.join().unwrap();
        let mut runs = runs.into_iter();
        attempts
            .into_iter()
            .map(|(index, failure)| {
                // Once a boundary is lost, even an already-issued suffix is unsafe.
                let run = runs.next().unwrap_or_else(|| Run::Failed {
                    cache,
                    reason: match (&lost, failure) {
                        (Some(trace), Some(issue)) => format!("{trace} {issue}"),
                        (Some(trace), None) => trace.clone(),
                        (None, Some(issue)) => issue,
                        (None, None) => {
                            unreachable!("every issued job has a result or a trace error")
                        }
                    },
                });
                (index, run)
            })
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, time::Duration};

    #[test]
    fn cancellation_during_delivery_does_not_start_another_wait() {
        let cancel = Cancellation::default();
        let (started, waiting) = mpsc::channel();
        let (release, delivery) = mpsc::channel();
        let mut reads = 0;
        let runs = run(
            1,
            2,
            Cache::Warm,
            &cancel,
            |index| {
                if index == 1 {
                    waiting.recv_timeout(Duration::from_secs(1)).unwrap();
                    cancel.cancel();
                    release.send(()).unwrap();
                }
                Ok(Pending {
                    id: ActivityId::new_v4(),
                    rows: None,
                    deadline: Instant::now() + Duration::from_secs(1),
                })
            },
            {
                let reads = &mut reads;
                move |_| {
                    *reads += 1;
                    if *reads == 1 {
                        started.send(()).unwrap();
                        delivery.recv_timeout(Duration::from_secs(1)).unwrap();
                    }
                    Ok(Run::Failed {
                        cache: Cache::Warm,
                        reason: "invalid metrics".into(),
                    })
                }
            },
        );
        assert_eq!(reads, 1);
        assert!(matches!(&runs[1].1, Run::Failed { reason, .. } if reason.contains("cancelled")));
    }

    #[test]
    fn a_silent_trace_allows_only_one_more_cold_query() {
        let (cleared, clears) = mpsc::channel();
        let runs = run(
            100,
            1,
            Cache::Cold,
            &Cancellation::default(),
            |_| {
                let _ = cleared.send(());
                Ok(Pending {
                    id: ActivityId::new_v4(),
                    rows: None,
                    deadline: Instant::now() + Duration::from_secs(1),
                })
            },
            move |_| {
                clears.recv_timeout(Duration::from_secs(1)).unwrap();
                clears.recv_timeout(Duration::from_secs(1)).unwrap();
                let _ = clears.recv_timeout(Duration::from_millis(100));
                Err("lost boundary".into())
            },
        );
        assert_eq!(runs.len(), 2);
        assert!(
            runs.iter()
                .all(|(_, r)| matches!(r, Run::Failed { reason, .. } if reason == "lost boundary"))
        );
    }

    #[test]
    fn paired_deliveries_preserve_order_and_a_lost_boundary_stops_collection() {
        let (send, delivery) = mpsc::channel();
        let mut issued = Vec::new();
        let mut read = Vec::new();
        let runs = run(
            2,
            2,
            Cache::Warm,
            &Cancellation::default(),
            |index| {
                let id = ActivityId::new_v4();
                issued.push((index, id));
                if issued.len() == 2 || issued.len() == 4 {
                    send.send(()).unwrap();
                }
                Ok(Pending {
                    id,
                    rows: Some(index),
                    deadline: Instant::now() + Duration::from_secs(5),
                })
            },
            {
                let read = &mut read;
                move |pending| {
                    if read.is_empty() || read.len() == 2 {
                        delivery.recv_timeout(Duration::from_secs(1)).unwrap();
                    }
                    read.push((pending.rows.unwrap(), pending.id));
                    if read.len() == 3 {
                        return Err("lost boundary".into());
                    }
                    Ok(Run::Failed {
                        cache: Cache::Warm,
                        reason: "invalid metrics".into(),
                    })
                }
            },
        );
        assert_eq!(read, issued[..3]);
        assert_eq!(runs.iter().map(|r| r.0).collect::<Vec<_>>(), [0, 1, 1, 0]);
        assert!(matches!(&runs[0].1, Run::Failed { reason, .. } if reason == "invalid metrics"));
        assert!(matches!(&runs[1].1, Run::Failed { reason, .. } if reason == "invalid metrics"));
        assert!(runs[2..].iter().all(
            |(_, r)| matches!(r, Run::Failed { reason, .. } if reason.contains("lost boundary"))
        ));
    }
}
