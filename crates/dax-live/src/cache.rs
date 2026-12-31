use crate::{Execution, Sessions, Target, failure, login::SignIn};
use std::path::PathBuf;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime};
use xmla_rs::{AccessToken, Connection, Error};

const IDLE: Duration = Duration::from_secs(60);
const MAX_IDLE: usize = 8;

/// Never share an impersonated connection or pin a Desktop port across launches.
#[derive(Default)]
pub struct ServiceCache {
    names: Mutex<Vec<Names>>,
    idle: Mutex<Vec<(Key, Instant, Sessions)>>,
    login: Mutex<LoginState>,
    refreshed: Condvar,
    profiles: Mutex<Vec<ProfileTarget>>,
    available: Condvar,
}

struct Names {
    workspace_id: String,
    item_id: String,
    names: (String, String),
}

#[derive(Clone, PartialEq)]
enum ProfileTarget {
    Desktop(u16),
    Service(String),
}

/// Do not overlap measurements or cache clears on the same model.
pub struct ProfileSlot<'a> {
    cache: &'a ServiceCache,
    model: ProfileTarget,
}

impl Drop for ProfileSlot<'_> {
    fn drop(&mut self) {
        self.cache
            .profiles
            .lock()
            .unwrap()
            .retain(|m| *m != self.model);
        self.cache.available.notify_all();
    }
}

struct Login<P> {
    profile: P,
    token: String,
    since: Instant,
    expires: SystemTime,
}

#[derive(Default)]
struct LoginState {
    cached: Option<Login<Profile>>,
    refreshing: bool,
    missing_expiry: bool,
}

// Compare the CLI's account selection, not just its path or a coarse timestamp.
// Do not read the credential store. Unknown profiles always go through az.
#[derive(PartialEq)]
struct Profile(PathBuf, SystemTime, Vec<u8>);

fn profile() -> Option<Profile> {
    let dir = match std::env::var_os("AZURE_CONFIG_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => std::env::home_dir()?.join(".azure"),
    };
    if !dir.is_absolute() {
        return None;
    }
    let path = dir.join("azureProfile.json");
    let modified = path.metadata().ok()?.modified().ok()?;
    let bytes = std::fs::read(&path).ok()?;
    (!bytes.is_empty()).then_some(Profile(path, modified, bytes))
}

fn cached_token<P: PartialEq>(
    cached: &mut Option<Login<P>>,
    before: Option<P>,
    profile: impl FnOnce() -> Option<P>,
    fetch: impl FnOnce() -> Result<(String, Option<SystemTime>), String>,
) -> Result<String, String> {
    if let Some(login) = cached
        && before.as_ref() == Some(&login.profile)
        && login.since.elapsed() < IDLE
        && login
            .expires
            .duration_since(SystemTime::now())
            .is_ok_and(|left| left > Duration::from_secs(120))
    {
        return Ok(login.token.clone());
    }
    *cached = None;
    let (token, expires) = fetch()?;
    if let (Some(profile_before), Some(expires)) = (before, expires) {
        if profile().as_ref() != Some(&profile_before) {
            return Err("Azure CLI profile changed during sign-in. Retry the request.".into());
        }
        *cached = Some(Login {
            profile: profile_before,
            token: token.clone(),
            since: Instant::now(),
            expires,
        });
    }
    Ok(token)
}

#[derive(PartialEq)]
pub(super) struct Key {
    workspace: String,
    model: String,
    token: String,
    timeout_ms: u32,
    login: Instant,
    trace: bool,
}

impl Key {
    fn compatible_timeout(&self, remaining: Duration) -> bool {
        // xmla-rs rounds up to whole seconds for both engine and network
        // timeouts. A shorter effective timeout must never enter this slot.
        let seconds = |d: Duration| d.as_secs() + u64::from(d.subsec_nanos() != 0);
        let keyed = Duration::from_millis(self.timeout_ms.into());
        seconds(remaining) == seconds(keyed)
    }
}

fn checkout<T>(idle: &mut Vec<(Key, Instant, T)>, key: &Key) -> Option<T> {
    let index = idle
        .iter()
        .rposition(|(previous, since, _)| previous == key && since.elapsed() < IDLE)?;
    Some(idle.remove(index).2)
}

fn checkin<T, E>(
    idle: &Mutex<Vec<(Key, Instant, T)>>,
    key: Key,
    session: T,
    close: impl FnOnce(T) -> Result<(), E>,
) {
    let displaced = {
        let mut idle = idle.lock().unwrap();
        idle.push((key, Instant::now(), session));
        (idle.len() > MAX_IDLE).then(|| idle.remove(0).2)
    };
    // The displaced session belonged to another call. Its expiry must not
    // change this outcome, and closing it must not hold the pool lock.
    if let Some(old) = displaced {
        let _ = close(old);
    }
}

impl Execution<'_> {
    fn reusable_service(&self, timeout_ms: u32) -> Option<(&ServiceCache, &str, &str)> {
        // Keep the driver's renewable token source for long-running work.
        match (self.cache, self.target, &self.identity) {
            (
                Some(cache),
                Target::Service { workspace, model }
                | Target::Fabric {
                    workspace, model, ..
                },
                None,
            ) if timeout_ms <= 120_000 && workspace.starts_with("powerbi://") => {
                Some((cache, workspace, model))
            }
            _ => None,
        }
    }

    pub(super) fn acquire(
        &self,
        timeout: Duration,
        timeout_ms: u32,
        trace: bool,
    ) -> Result<(Sessions, Option<Key>), String> {
        let sign_in = SignIn::new(timeout, &self.cancellation);
        let options = |timeout| {
            let options = self.target.options(timeout, None);
            if trace {
                // ExecutionMetrics lacks a session ID. Only one exclusive
                // connection may ever send requests under this name.
                options.application_name(format!(
                    "daxwright-{}",
                    xmla_rs::trace::ActivityId::new_v4()
                ))
            } else {
                options
            }
        };
        if trace && self.identity.is_some() {
            return Err("Engine traces are unavailable under View As.".into());
        }
        let Some((cache, workspace, model)) = self.reusable_service(timeout_ms) else {
            if trace {
                let connection = self
                    .target
                    .connect_options(options(timeout), move || sign_in.clone())
                    .map_err(|e| trace_error(self.target, e))?;
                return Ok((Sessions::new(connection, false), None));
            }
            return self
                .connect(timeout, sign_in)
                .map(|c| (Sessions::new(c, false), None));
        };
        let start = Instant::now();
        let (token, login) = cache.token(&sign_in, profile, || sign_in.login())?;
        let key = Key {
            workspace: workspace.into(),
            model: model.into(),
            token,
            timeout_ms: timeout_ms.div_ceil(1000) * 1000,
            login: login.unwrap_or(start),
            trace,
        };
        let remaining = sign_in.remaining()?;
        let login = login.filter(|_| key.compatible_timeout(remaining));
        let cached = login.and_then(|_| checkout(&mut cache.idle.lock().unwrap(), &key));
        if let Some(mut connection) = cached {
            self.target
                .verify_item(&mut connection.query)
                .map_err(|e| failure("XMLA catalog", e))?;
            return Ok((connection, Some(key)));
        }
        let mut connection = Connection::service(
            workspace,
            model,
            AccessToken::new(&key.token),
            &options(remaining),
        )
        .map_err(|e| {
            if trace {
                trace_error(self.target, e)
            } else {
                failure("XMLA connection", e)
            }
        })?;
        self.target
            .verify_item(&mut connection)
            .map_err(|e| failure("XMLA catalog", e))?;
        Ok((
            Sessions::new(connection, login.is_some()),
            login.map(|_| key),
        ))
    }
}

fn trace_error(target: Target<'_>, e: Error) -> String {
    match e {
        Error::Token(_) => failure("XMLA connection", e),
        #[cfg(not(windows))]
        Error::InvalidInput(_) if matches!(target, Target::Desktop(_)) => {
            "Power BI Desktop requires Windows".into()
        }
        // InvalidInput can include the supplied address. Keep trace errors private.
        Error::InvalidInput(_) if matches!(target, Target::Service { .. } | Target::Fabric { .. }) => "Check the workspace address and model name. If the workspace name is ambiguous, append \" - <workspace object ID>\" to the address.".into(),
        _ => "Cannot connect to the model. Check the address, sign-in and permissions.".into(),
    }
}

impl ServiceCache {
    pub fn service_names(
        &self,
        workspace: &str,
        model: &str,
        timeout: Duration,
        cancel: &crate::Cancellation,
    ) -> Result<(String, String), String> {
        let matches = |entry: &Names| {
            entry.workspace_id.eq_ignore_ascii_case(workspace)
                && entry.item_id.eq_ignore_ascii_case(model)
        };
        if let Some(entry) = self
            .names
            .lock()
            .unwrap()
            .iter()
            .find(|entry| matches(entry))
        {
            return Ok(entry.names.clone());
        }
        let names = crate::login::service_names(workspace, model, timeout, cancel)?;
        let mut entries = self.names.lock().unwrap();
        entries.retain(|entry| !matches(entry));
        if entries.len() == MAX_IDLE {
            entries.remove(0);
        }
        entries.push(Names {
            workspace_id: workspace.into(),
            item_id: model.into(),
            names: names.clone(),
        });
        Ok(names)
    }

    pub fn clear_service_names(&self) {
        self.names.lock().unwrap().clear();
    }

    fn token(
        &self,
        sign_in: &SignIn,
        profile: impl Fn() -> Option<Profile>,
        fetch: impl FnOnce() -> Result<(String, Option<SystemTime>), String>,
    ) -> Result<(String, Option<Instant>), String> {
        sign_in.remaining()?;
        let before = profile();
        if before.is_none() {
            self.login.lock().unwrap().cached = None;
            return fetch().map(|(token, _)| (token, None));
        }
        let mut state = self.login.lock().unwrap();
        let waited = state.refreshing;
        while state.refreshing {
            // An older az without expires_on cannot satisfy another waiter.
            // The owner still probes for a cacheable result on every refresh.
            if state.missing_expiry {
                drop(state);
                sign_in.remaining()?;
                return cached_token(&mut None, profile(), profile, fetch)
                    .map(|token| (token, None));
            }
            let wait = sign_in.remaining()?.min(Duration::from_millis(25));
            state = self.refreshed.wait_timeout(state, wait).unwrap().0;
        }
        sign_in.remaining()?;
        state.refreshing = true;
        let mut cached = state.cached.take();
        drop(state);

        let before = if waited { profile() } else { before };
        let result = cached_token(&mut cached, before, profile, fetch);
        let mut state = self.login.lock().unwrap();
        state.missing_expiry = result.is_ok() && cached.is_none();
        state.cached = cached;
        state.refreshing = false;
        self.refreshed.notify_all();
        Ok((result?, state.cached.as_ref().map(|l| l.since)))
    }

    pub fn profile_slot(
        &self,
        target: Target<'_>,
        runner: &crate::Runner,
    ) -> Result<ProfileSlot<'_>, String> {
        let model = match target {
            Target::Desktop(port) => ProfileTarget::Desktop(port),
            // The driver resolves workspace aliases only after we take the slot.
            // Serialize equal model names, but never share sessions across URLs.
            Target::Service { model, .. } | Target::Fabric { model, .. } => {
                ProfileTarget::Service(model.to_lowercase())
            }
        };
        let mut active = self.profiles.lock().unwrap();
        while active.contains(&model) {
            // Cancellation can arrive without any other profile finishing.
            let wait = runner.remaining()?.min(Duration::from_millis(100));
            active = self.available.wait_timeout(active, wait).unwrap().0;
        }
        runner.remaining()?;
        active.push(model.clone());
        Ok(ProfileSlot { cache: self, model })
    }

    pub(super) fn put(&self, key: Key, sessions: Sessions) {
        checkin(&self.idle, key, sessions, |old| old.query.close());
    }

    pub fn close(self) -> Result<(), String> {
        let mut result = Ok(());
        for (_, _, sessions) in self.idle.into_inner().unwrap() {
            if let Err(e) = sessions.query.close() {
                result = Err(failure("End XMLA session", e));
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_eviction_does_not_block_checkout_or_discard_the_new_session() {
        let idle = Mutex::new(Vec::new());
        let login = Instant::now();
        let key = || Key {
            workspace: "Example".into(),
            model: "DispatchLab".into(),
            token: "synthetic".into(),
            timeout_ms: 30_000,
            login,
            trace: false,
        };
        let mut closed = Vec::new();
        for i in 0..=MAX_IDLE {
            checkin(&idle, key(), i, |old| {
                closed.push(old);
                assert_eq!(
                    checkout(&mut idle.try_lock().unwrap(), &key()),
                    Some(MAX_IDLE)
                );
                Err("expired session")
            });
        }
        assert_eq!(closed, [0]);
    }

    #[test]
    fn queued_profiles_and_slow_logins_neither_extend_nor_poison_the_next_timeout() {
        for trace in [false, true] {
            let key = Key {
                workspace: "Example".into(),
                model: "DispatchLab".into(),
                token: "synthetic".into(),
                timeout_ms: 45_000,
                login: Instant::now(),
                trace,
            };
            let left = Duration::from_secs(1);
            assert!(!key.compatible_timeout(left));
            let almost_full = Duration::from_millis(44_900);
            assert!(key.compatible_timeout(almost_full));
        }
    }

    #[test]
    fn calls_without_a_profile_or_an_expiry_do_not_queue_behind_az() {
        use crate::Cancellation;
        use std::sync::mpsc;
        for known_profile in [false, true] {
            let cache = ServiceCache::default();
            let normal = SignIn::new(Duration::from_secs(5), &Cancellation::default());
            let profile =
                || known_profile.then(|| Profile(PathBuf::new(), SystemTime::UNIX_EPOCH, vec![1]));
            let fetch = || Ok(("synthetic".into(), None));
            cache.token(&normal, profile, fetch).unwrap();
            let (started, ready) = mpsc::channel();
            let (release, wait) = mpsc::channel();
            std::thread::scope(|s| {
                let owner = s.spawn(|| {
                    cache.token(&normal, profile, move || {
                        started.send(()).unwrap();
                        wait.recv_timeout(Duration::from_secs(3)).unwrap();
                        fetch()
                    })
                });
                ready.recv().unwrap();
                let short = SignIn::new(Duration::from_millis(100), &Cancellation::default());
                let result = cache.token(&short, profile, fetch);
                release.send(()).unwrap();
                assert!(owner.join().unwrap().is_ok());
                assert!(matches!(result, Ok((_, None))));
            });
        }
    }

    #[test]
    fn equivalent_workspace_urls_share_one_profile_slot() {
        let cache = ServiceCache::default();
        let target = |workspace| Target::Service {
            workspace,
            model: "DispatchLab",
        };
        let runner = crate::Runner::new(crate::DEFAULT_BUDGET);
        let _slot = cache
            .profile_slot(
                target("powerbi://api.powerbi.com/v1.0/myorg/Sales team"),
                &runner,
            )
            .unwrap();
        let short = crate::Runner::new(dax_contract::Budget {
            time_ms: 5,
            ..crate::DEFAULT_BUDGET
        });
        assert!(matches!(
            cache.profile_slot(target(" powerbi://api.powerbi.com/v1.0/myorg/Sales%20team/ "), &short),
            Err(e) if e == crate::run::TIMEOUT
        ));
    }

    #[test]
    fn trace_connections_keep_the_workspace_fix_without_echoing_input() {
        let target = Target::Service {
            workspace: "private-address",
            model: "M",
        };
        let hint = trace_error(
            target,
            Error::InvalidInput("ambiguous workspace name".into()),
        );
        assert!(hint.contains(" - <workspace object ID>"));
        let invalid = trace_error(
            target,
            Error::InvalidInput("malformed private-address".into()),
        );
        assert!(!invalid.contains("private-address"));
    }

    #[cfg(not(windows))]
    #[test]
    fn desktop_trace_reports_the_platform_requirement() {
        let target = Execution::from(Target::Desktop(1));
        let result = target.acquire(Duration::from_secs(1), 1000, true);
        assert!(matches!(result, Err(why) if why.contains("requires Windows")));
    }

    #[test]
    fn service_open_preserves_local_sign_in_failures_despite_driver_redaction() {
        let target = Execution::from(Target::Service {
            workspace: "powerbi://api.powerbi.com/v1.0/myorg/Example",
            model: "M",
        });
        for trace in [false, true] {
            let result = target.acquire(Duration::ZERO, 0, trace);
            assert!(matches!(result, Err(why) if why.contains(crate::run::TIMEOUT)));
        }
    }

    #[test]
    fn sign_in_waiters_can_stop_independently_and_share_one_refresh() {
        use crate::Cancellation;
        use std::sync::mpsc;
        let cache = ServiceCache::default();
        let normal = SignIn::new(Duration::from_secs(5), &Cancellation::default());
        let profile = || Some(Profile(PathBuf::new(), SystemTime::UNIX_EPOCH, vec![1]));
        let (started, ready) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let get = |limit: &SignIn| cache.token(limit, profile, || panic!("duplicate login"));
        let cancel = Cancellation::default();
        std::thread::scope(|s| {
            let owner = s.spawn(|| {
                cache.token(&normal, profile, move || {
                    started.send(()).unwrap();
                    wait.recv_timeout(Duration::from_secs(3)).unwrap();
                    Ok((
                        "synthetic".into(),
                        Some(SystemTime::now() + Duration::from_secs(600)),
                    ))
                })
            });
            ready.recv().unwrap();
            let waiter = s.spawn(|| get(&SignIn::new(Duration::from_secs(5), &cancel)));
            let other = s.spawn(|| get(&normal));
            let short = SignIn::new(Duration::from_millis(50), &Cancellation::default());
            assert!(matches!(get(&short), Err(e) if e == crate::run::TIMEOUT));
            cancel.cancel();
            assert!(matches!(waiter.join().unwrap(), Err(e) if e.contains("cancelled")));
            release.send(()).unwrap();
            assert!(owner.join().unwrap().is_ok());
            assert!(other.join().unwrap().is_ok());
        });
    }

    #[test]
    fn profiling_waits_only_for_the_same_model_and_respects_the_deadline() {
        let cache = ServiceCache::default();
        let runner = crate::Runner::new(crate::DEFAULT_BUDGET);
        let slot = cache.profile_slot(Target::Desktop(1), &runner).unwrap();
        let _other = cache.profile_slot(Target::Desktop(2), &runner).unwrap();
        let short = crate::Runner::new(dax_contract::Budget {
            time_ms: 5,
            ..crate::DEFAULT_BUDGET
        });
        assert!(
            matches!(cache.profile_slot(Target::Desktop(1), &short), Err(reason) if reason == crate::run::TIMEOUT)
        );
        drop(slot);
        assert!(cache.profile_slot(Target::Desktop(1), &runner).is_ok());
    }

    #[test]
    fn qualified_and_plain_addresses_share_the_profile_slot() {
        let cache = ServiceCache::default();
        let runner = crate::Runner::new(crate::DEFAULT_BUDGET);
        let plain = "powerbi://api.powerbi.com/v1.0/myorg/Example";
        let qualified =
            "powerbi://api.powerbi.com/v1.0/myorg/Example - 00000000-0000-0000-0000-000000000001";
        let target = |workspace, model| Target::Service { workspace, model };
        let _slot = cache.profile_slot(target(plain, "M"), &runner).unwrap();
        let _other = cache
            .profile_slot(target(qualified, "Other"), &runner)
            .unwrap();
        let short = crate::Runner::new(dax_contract::Budget {
            time_ms: 5,
            ..crate::DEFAULT_BUDGET
        });
        assert!(
            matches!(cache.profile_slot(target(qualified, "m"), &short), Err(why) if why == crate::run::TIMEOUT)
        );
    }

    #[test]
    fn changing_profiles_during_sign_in_cannot_seed_the_cache() {
        let mut cached = None;
        let current = std::cell::Cell::new(1);
        let result = cached_token(
            &mut cached,
            Some(current.get()),
            || Some(current.get()),
            || {
                current.set(2);
                Ok((
                    "first".into(),
                    Some(SystemTime::now() + Duration::from_secs(3600)),
                ))
            },
        );
        assert!(result.is_err());
        assert!(cached.is_none());
    }

    #[test]
    fn changing_or_losing_the_cli_profile_invalidates_a_warm_login() {
        let mut cached = None;
        let mut calls = 0;
        let mut get = |profile: Option<u8>, ttl| {
            cached_token(
                &mut cached,
                profile,
                || profile,
                || {
                    calls += 1;
                    Ok((
                        calls.to_string(),
                        Some(SystemTime::now() + Duration::from_secs(ttl)),
                    ))
                },
            )
            .unwrap()
        };
        assert_eq!(get(Some(1), 3600), "1");
        assert_eq!(get(Some(1), 3600), "1");
        assert_eq!(get(Some(2), 3600), "2");
        assert_eq!(get(None, 3600), "3");
        assert_eq!(get(None, 3600), "4");
        assert_eq!(get(Some(2), 10), "5");
        assert_eq!(get(Some(2), 3600), "6");
    }

    #[test]
    fn parallel_sessions_are_checked_out_exclusively_and_returned_independently() {
        let login = Instant::now();
        let key = || Key {
            workspace: "Example".into(),
            model: "DispatchLab".into(),
            token: "first".into(),
            timeout_ms: 30_000,
            login,
            trace: false,
        };
        let mut idle = vec![(key(), Instant::now(), 1), (key(), Instant::now(), 2)];
        assert_eq!(checkout(&mut idle, &key()), Some(2));
        assert_eq!(checkout(&mut idle, &key()), Some(1));
        assert!(checkout(&mut idle, &key()).is_none());
    }

    #[test]
    fn reuse_requires_an_exclusive_fresh_session_for_the_current_login_and_model() {
        let login = Instant::now();
        let key = || Key {
            workspace: "Example".into(),
            model: "DispatchLab".into(),
            token: "first".into(),
            timeout_ms: 30_000,
            login,
            trace: true,
        };
        let mut idle = vec![(key(), Instant::now(), 1)];
        for other in [
            Key {
                trace: false,
                ..key()
            },
            Key {
                login: login + Duration::from_secs(1),
                ..key()
            },
            Key {
                workspace: "Other".into(),
                ..key()
            },
            Key {
                model: "Other".into(),
                ..key()
            },
            Key {
                token: "renewed".into(),
                ..key()
            },
            Key {
                timeout_ms: 90_000,
                ..key()
            },
        ] {
            assert!(checkout(&mut idle, &other).is_none());
        }
        assert_eq!(checkout(&mut idle, &key()), Some(1));
        assert!(checkout(&mut idle, &key()).is_none());
        idle = vec![(key(), Instant::now() - Duration::from_secs(61), 2)];
        assert!(checkout(&mut idle, &key()).is_none());
    }

    #[test]
    fn verified_overrides_never_borrow_the_callers_session() {
        let cache = ServiceCache::default();
        let target = Target::Service {
            workspace: "powerbi://api.powerbi.com/v1.0/myorg/Example",
            model: "DispatchLab",
        };
        for (roles, user, eligible) in [
            (vec![], None, true),
            (vec!["East".into()], None, false),
            (vec![], Some("viewer@example.invalid".into()), false),
        ] {
            let call = target.view_as(roles, user).reuse_service(&cache);
            assert_eq!(call.reusable_service(30_000).is_some(), eligible);
        }
    }
}
