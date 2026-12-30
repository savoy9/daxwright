use dax_contract::profile::{Cache, Run};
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
    mut issue: impl FnMut(usize) -> Result<Pending, String>,
    mut collect: impl FnMut(Pending) -> Result<Run, String> + Send,
) -> Vec<(usize, Run)> {
    // Only the reader touches the subscription. Queue IDs and row counts,
    // never results or event batches (at most 100 attempts per version).
    thread::scope(|scope| {
        let (send, pending) = mpsc::channel();
        let reader = scope.spawn(move || {
            let mut runs = Vec::new();
            for job in pending {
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
    fn one_delivery_can_cover_both_rounds_and_a_lost_boundary_stops_collection() {
        let (send, delivery) = mpsc::channel();
        let mut issued = Vec::new();
        let mut read = Vec::new();
        let runs = run(
            2,
            2,
            Cache::Warm,
            |index| {
                let id = ActivityId::new_v4();
                issued.push((index, id));
                if issued.len() == 4 {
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
                    if read.is_empty() {
                        delivery.recv_timeout(Duration::from_secs(1)).unwrap();
                    }
                    read.push((pending.rows.unwrap(), pending.id));
                    if read.len() == 2 {
                        return Err("lost boundary".into());
                    }
                    Ok(Run::Failed {
                        cache: Cache::Warm,
                        reason: "invalid metrics".into(),
                    })
                }
            },
        );
        assert_eq!(read, issued[..2]);
        assert_eq!(runs.iter().map(|r| r.0).collect::<Vec<_>>(), [0, 1, 1, 0]);
        assert!(matches!(&runs[0].1, Run::Failed { reason, .. } if reason == "invalid metrics"));
        assert!(matches!(&runs[1].1, Run::Failed { reason, .. } if reason == "lost boundary"));
        assert!(runs[2..].iter().all(
            |(_, r)| matches!(r, Run::Failed { reason, .. } if reason.contains("lost boundary"))
        ));
    }
}
