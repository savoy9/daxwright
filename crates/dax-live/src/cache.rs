use crate::{Execution, Target, failure, token};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use xmla_rs::{AccessToken, Connection, Error};

/// One idle service session. Never share an impersonated connection, pin a
/// Desktop port across launches, or reuse a session after az changes accounts.
#[derive(Default)]
pub struct ServiceCache(Mutex<Option<(Key, Instant, Connection)>>);

#[derive(PartialEq)]
pub(super) struct Key {
    workspace: String,
    model: String,
    token: String,
    timeout_ms: u32,
}

fn checkout<T>(idle: &mut Option<(Key, Instant, T)>, key: &Key) -> Option<T> {
    idle.take_if(|(previous, since, _)| {
        previous == key && since.elapsed() < Duration::from_secs(60)
    })
    .map(|(_, _, connection)| connection)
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
    ) -> Result<(Connection, Option<Key>), String> {
        let Some((cache, workspace, model)) = self.reusable_service(timeout_ms) else {
            return self.connect(timeout).map(|c| (c, None));
        };
        let key = Key {
            workspace: workspace.into(),
            model: model.into(),
            token: token().map_err(|e| failure("XMLA connection", Error::Token(e)))?,
            timeout_ms,
        };
        self.cancellation.check()?;
        if let Some(connection) = checkout(&mut cache.0.lock().unwrap(), &key) {
            return Ok((connection, Some(key)));
        }
        let connection = Connection::service(
            workspace,
            model,
            AccessToken::new(&key.token),
            &self.target.options(timeout, None),
        )
        .map_err(|e| failure("XMLA connection", e))?;
        Ok((connection, Some(key)))
    }
}

impl ServiceCache {
    pub(super) fn put(&self, key: Key, connection: Connection) -> Option<Connection> {
        self.0
            .lock()
            .unwrap()
            .replace((key, Instant::now(), connection))
            .map(|(_, _, c)| c)
    }

    pub fn close(self) -> Result<(), String> {
        if let Some((_, _, connection)) = self.0.into_inner().unwrap() {
            connection
                .close()
                .map_err(|e| failure("End XMLA session", e))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reuse_requires_an_exclusive_fresh_session_for_the_current_login_and_model() {
        let key = || Key {
            workspace: "Example".into(),
            model: "DispatchLab".into(),
            token: "first".into(),
            timeout_ms: 30_000,
        };
        let mut idle = Some((key(), Instant::now(), 1));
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
        idle = Some((key(), Instant::now() - Duration::from_secs(61), 2));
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
