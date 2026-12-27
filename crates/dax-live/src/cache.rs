use crate::{Execution, Sessions, Target, failure, login};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};
use xmla_rs::{AccessToken, Connection, Error};

const IDLE: Duration = Duration::from_secs(60);
const MAX_IDLE: usize = 8;

/// Never share an impersonated connection or pin a Desktop port across launches.
#[derive(Default)]
pub struct ServiceCache {
    idle: Mutex<Vec<(Key, Instant, Sessions)>>,
    login: Mutex<Option<Login<Profile>>>,
}

struct Login<P> {
    profile: P,
    token: String,
    since: Instant,
    expires: SystemTime,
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
    profile: impl Fn() -> Option<P>,
    fetch: impl FnOnce() -> Result<(String, Option<SystemTime>), String>,
) -> Result<String, String> {
    let before = profile();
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
}

fn checkout<T>(idle: &mut Vec<(Key, Instant, T)>, key: &Key) -> Option<T> {
    let index = idle
        .iter()
        .rposition(|(previous, since, _)| previous == key && since.elapsed() < IDLE)?;
    Some(idle.remove(index).2)
}

impl Execution<'_> {
    fn reusable_service(&self, timeout_ms: u32) -> Option<(&ServiceCache, &str, &str)> {
        // Keep the driver's renewable token source for long-running work.
        match (self.cache, self.target, &self.identity) {
            (Some(cache), Target::Service { workspace, model }, None)
                if timeout_ms <= 120_000 && workspace.starts_with("powerbi://") =>
            {
                Some((cache, workspace, model))
            }
            _ => None,
        }
    }

    pub(super) fn acquire(
        &self,
        timeout: Duration,
        timeout_ms: u32,
    ) -> Result<(Sessions, Option<Key>), String> {
        let Some((cache, workspace, model)) = self.reusable_service(timeout_ms) else {
            return self
                .connect(timeout)
                .map(|c| (Sessions::new(c, false), None));
        };
        let start = Instant::now();
        let token = {
            let mut cached = cache.login.lock().unwrap();
            self.cancellation.check()?;
            if start.elapsed() >= timeout {
                return Err(crate::run::TIMEOUT.into());
            }
            cached_token(&mut cached, profile, || {
                login().map_err(|e| failure("XMLA connection", Error::Token(e)))
            })?
        };
        let key = Key {
            workspace: workspace.into(),
            model: model.into(),
            token,
            timeout_ms,
        };
        self.cancellation.check()?;
        if start.elapsed() >= timeout {
            return Err(crate::run::TIMEOUT.into());
        }
        if let Some(connection) = checkout(&mut cache.idle.lock().unwrap(), &key) {
            return Ok((connection, Some(key)));
        }
        let connection = Connection::service(
            workspace,
            model,
            AccessToken::new(&key.token),
            &self.target.options(timeout, None),
        )
        .map_err(|e| failure("XMLA connection", e))?;
        Ok((Sessions::new(connection, true), Some(key)))
    }
}

impl ServiceCache {
    pub(super) fn put(&self, key: Key, sessions: Sessions) -> Option<Connection> {
        let mut idle = self.idle.lock().unwrap();
        idle.push((key, Instant::now(), sessions));
        (idle.len() > MAX_IDLE).then(|| idle.remove(0).2.query)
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
    fn changing_profiles_during_sign_in_cannot_seed_the_cache() {
        let mut cached = None;
        let current = std::cell::Cell::new(1);
        let result = cached_token(
            &mut cached,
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
        let key = || Key {
            workspace: "Example".into(),
            model: "DispatchLab".into(),
            token: "first".into(),
            timeout_ms: 30_000,
        };
        let mut idle = vec![(key(), Instant::now(), 1), (key(), Instant::now(), 2)];
        assert_eq!(checkout(&mut idle, &key()), Some(2));
        assert_eq!(checkout(&mut idle, &key()), Some(1));
        assert!(checkout(&mut idle, &key()).is_none());
    }

    #[test]
    fn reuse_requires_an_exclusive_fresh_session_for_the_current_login_and_model() {
        let key = || Key {
            workspace: "Example".into(),
            model: "DispatchLab".into(),
            token: "first".into(),
            timeout_ms: 30_000,
        };
        let mut idle = vec![(key(), Instant::now(), 1)];
        for other in [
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
