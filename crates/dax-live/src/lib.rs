//! Read-only XMLA metadata and bounded DAX execution.

use dax_contract::Identity;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use xmla_rs::{AccessToken, ConnectOptions, Connection, Encoding, Error};

mod build;
mod cache;
#[cfg(feature = "live-tests")]
pub mod drift;
mod edits;
mod login;
mod parameters;
mod preview;
mod query;
mod rows;
mod run;
mod schema;
mod visible;

pub use cache::ServiceCache;
pub use edits::Edits;
pub use parameters::Parameters;
pub use query::{Dax, Query};
pub use rows::Catalog;
pub use run::{Cancellation, DEFAULT_BUDGET, Replays, Runner, Sessions, TypedResult, run};
pub use schema::Schema;
pub use visible::data_type;
#[cfg(test)]
mod tests;

/// Check `unavailable` before using the absence of an object or definition.
#[derive(Clone)]
pub struct LiveModel {
    pub model: dax_model::Model,
    pub unavailable: Vec<&'static str>,
}

impl LiveModel {
    /// Only the names visible to the caller are known, not model definitions.
    pub fn visible_only(&self) -> bool {
        self.unavailable.contains(&visible::DENIED)
    }

    pub fn functions_available(&self) -> bool {
        use xmla_rs::tmschema::{Function, MetadataRow};
        !self.visible_only() && !self.unavailable.contains(&Function::ROWSET)
    }
}

pub fn load(connection: &mut Connection) -> Result<LiveModel, String> {
    load_catalog(connection, None, false)
}

const LOAD_CHANGED: &str = "The model changed while loading metadata. Load the model again.";

fn load_catalog(
    connection: &mut Connection,
    expected: Option<&str>,
    edits: bool,
) -> Result<LiveModel, String> {
    let catalog = Catalog::read(connection, expected)?;
    let before = run::Version::read(connection, edits, || Ok(()))?;
    let live = before.load(connection, &catalog, edits, || Ok(()))?;
    before.verify(connection, LOAD_CHANGED, || Ok(()))?;
    catalog.verify(&Catalog::read(connection, expected)?)?;
    Ok(live)
}

fn assemble(rows: rows::Rows, unavailable: Vec<&'static str>) -> Result<LiveModel, String> {
    let model = rows.build().map_err(|mut reason| {
        if let Some(note) = availability_note(&unavailable) {
            reason.push(' ');
            reason.push_str(&note);
        }
        reason
    })?;
    Ok(LiveModel { model, unavailable })
}

pub fn availability_note(unavailable: &[&str]) -> Option<String> {
    if unavailable.contains(&visible::DENIED) {
        return Some(visible::NOTE.into());
    }
    (!unavailable.is_empty()).then(|| {
        format!(
            "Unavailable at this compatibility level or edition: {}.",
            unavailable.join(", ")
        )
    })
}

fn refusal_hint(step: &str, code: Option<u32>) -> &'static str {
    match (step, code) {
        ("XMLA connection" | "Metadata connection", Some(0xc114_004c)) => {
            "could not open the model; check the model name, workspace, and your Read and Build permissions"
        }
        _ => "engine refused the request; check model metadata permissions",
    }
}

fn failure(step: &str, error: Error) -> String {
    let reason = match &error {
        Error::Server(e) if e.is_session_lost() => {
            "session lost; reconnect and reload the whole model".into()
        }
        Error::Server(e) if e.is_throttled() => {
            "capacity throttled or out of memory; wait before retrying".into()
        }
        Error::Http { status: 429, .. } => "capacity throttled; wait before retrying".into(),
        Error::Server(e) if e.is_unavailable() => {
            "unsupported engine edition or model compatibility level".into()
        }
        Error::Token(e) => e.downcast_ref::<login::SignInError>()
            .map_or_else(|| login::FAILED.into(), ToString::to_string),
        Error::WorkspaceNotFound(_) => "workspace not found; check the XMLA URL in workspace settings and the account used by az login".into(),
        Error::Http {
            status: 401 | 403, ..
        } => "access denied; check az login, the XMLA URL, model name and metadata permissions".into(),
        Error::Server(e) => {
            let hint = refusal_hint(step, e.primary().and_then(|m| m.code));
            format!("{hint}: {error}")
        }
        _ => error.to_string(),
    };
    format!("{step}: {reason}")
}

/// The workspace is a full powerbi:// XMLA address. The model is its catalog name.
#[derive(Clone, Copy)]
pub enum Target<'a> {
    Service {
        workspace: &'a str,
        model: &'a str,
    },
    Fabric {
        workspace: &'a str,
        model: &'a str,
        item_id: &'a str,
    },
    Desktop(u16),
}

/// One query identity for the entire invocation. Metadata always uses the caller.
pub struct Execution<'a> {
    target: Target<'a>,
    trace: bool,
    parameters: Parameters,
    identity: Option<Identity>,
    cancellation: Cancellation,
    cache: Option<&'a ServiceCache>,
}

impl<'a> From<Target<'a>> for Execution<'a> {
    fn from(target: Target<'a>) -> Self {
        Self {
            target,
            trace: false,
            parameters: Parameters::default(),
            identity: None,
            cancellation: Cancellation::default(),
            cache: None,
        }
    }
}

impl<'a> Execution<'a> {
    /// Reserve an isolated application name for a suite containing traced queries.
    pub fn for_tracing(mut self) -> Self {
        self.trace = true;
        self
    }

    pub fn parameters(&self) -> &Parameters {
        &self.parameters
    }

    pub fn with_parameters(mut self, parameters: Parameters) -> Self {
        self.parameters = parameters;
        self
    }

    pub fn reuse_service(mut self, cache: &'a ServiceCache) -> Self {
        self.cache = Some(cache);
        self
    }

    pub fn cancellable(mut self, cancellation: Cancellation) -> Self {
        self.cancellation = cancellation;
        self
    }

    fn connect(&self, timeout: Duration, sign_in: login::SignIn) -> Result<Connection, String> {
        self.target
            .connect_options(
                self.target.options(timeout, self.identity.as_ref()),
                move || sign_in.clone(),
            )
            .map_err(|error| {
                if self.identity.is_none() {
                    return failure("XMLA connection", error);
                }
                if let Error::Server(server) = &error
                    && !server.is_throttled()
                    && !server.is_session_lost()
                {
                    let code = server.primary().and_then(|m| m.code);
                    let hint = match code {
                        Some(0xc114_004c) => "Check that the effective user exists in the tenant.",
                        Some(0xc118_0096) => "Check role names and the user's role membership.",
                        _ => "Check the user, role names and permissions.",
                    };
                    let suffix = code.map(|n| format!(" ({n:#010x})")).unwrap_or_default();
                    return format!(
                        "XMLA impersonation: engine refused the requested identity{suffix}. {hint}"
                    );
                }
                failure("XMLA impersonation", error)
            })
    }
}

impl<'a> Target<'a> {
    pub fn view_as(self, roles: Vec<String>, user: Option<String>) -> Execution<'a> {
        Execution {
            identity: (!roles.is_empty() || user.is_some()).then_some(Identity { roles, user }),
            ..self.into()
        }
    }

    fn catalog(self) -> Option<&'a str> {
        match self {
            Self::Service { model, .. } | Self::Fabric { model, .. } => Some(model),
            Self::Desktop(_) => None,
        }
    }

    pub fn load(self) -> Result<LiveModel, String> {
        self.load_for(false)
    }

    /// Request supplemental metadata when the caller will use `Edits::between`.
    pub fn load_for(self, edits: bool) -> Result<LiveModel, String> {
        let mut connection = self.connect().map_err(|e| failure("XMLA connection", e))?;
        let result = load_catalog(&mut connection, self.catalog(), edits);
        let closed = connection.close();
        let model = result?;
        closed.map_err(|e| failure("End XMLA session", e))?;
        Ok(model)
    }

    pub fn connect(self) -> Result<Connection, Error> {
        let timeout = Duration::from_secs(30);
        self.connect_options(
            self.options(timeout, None),
            login::SignIn::standalone(timeout),
        )
    }

    fn encoding(self, disable_binary: bool) -> Encoding {
        if disable_binary {
            Encoding::Xpress
        } else {
            Encoding::SxXpress
        }
    }

    fn options(self, timeout: Duration, identity: Option<&Identity>) -> ConnectOptions {
        // Share only the driver's short-lived resolution and HTTPS pool.
        // A clone opens its own session, including for a unique trace application.
        static SERVICE: std::sync::LazyLock<ConnectOptions> =
            std::sync::LazyLock::new(ConnectOptions::default);
        let disable_binary = std::env::var_os("DAXWRIGHT_NO_BINARY_XML").is_some();
        let base = match (self, identity) {
            (Self::Service { .. } | Self::Fabric { .. }, None) => SERVICE.clone(),
            _ => ConnectOptions::default(),
        };
        let mut options = base
            .encoding(self.encoding(disable_binary))
            .application_name("daxwright")
            .timeout(timeout)
            .retry_time(Duration::ZERO);
        if let Some(identity) = identity {
            if !identity.roles.is_empty() {
                options = options.roles(&identity.roles);
            }
            if let Some(user) = &identity.user {
                options = options.effective_user(user);
            }
        }
        options
    }

    fn connect_with_timeout(
        self,
        timeout: Duration,
        cancellation: &Cancellation,
    ) -> Result<Connection, Error> {
        let sign_in = login::SignIn::new(timeout, cancellation);
        self.connect_options(self.options(timeout, None), move || sign_in.clone())
    }

    fn connect_options(
        self,
        options: ConnectOptions,
        sign_in: impl Fn() -> login::SignIn + Send + Sync + 'static,
    ) -> Result<Connection, Error> {
        match self {
            Self::Service { workspace, model }
            | Self::Fabric {
                workspace, model, ..
            } => {
                // The driver redacts provider errors. Retain only our local
                // sign-in diagnostic for this open, never Azure CLI output.
                let reason = Arc::new(OnceLock::new());
                let local_error = reason.clone();
                let deadline = sign_in();
                let token = move || match sign_in().login() {
                    Ok((token, _)) => Ok(AccessToken::new(token)),
                    Err(why) => {
                        local_error.get_or_init(|| why);
                        Err(login::FAILED)
                    }
                };
                let connection = Connection::service(workspace, model, token, &options).map_err(
                    |error| match (error, reason.get()) {
                        (Error::Token(_), Some(why)) => {
                            Error::Token(Box::new(login::SignInError(why.clone())))
                        }
                        (error, _) => error,
                    },
                )?;
                self.verified(connection, &deadline)
                    .map_err(Error::InvalidInput)
            }
            #[cfg(windows)]
            Self::Desktop(port) => Connection::desktop(port, &options),
            #[cfg(not(windows))]
            Self::Desktop(_) => Err(Error::InvalidInput(
                "Power BI Desktop requires Windows".into(),
            )),
        }
    }

    fn verified(
        self,
        mut connection: Connection,
        deadline: &login::SignIn,
    ) -> Result<Connection, String> {
        let Self::Fabric { model, item_id, .. } = self else {
            return Ok(connection);
        };
        let request =
            xmla_rs::DiscoverRequest::new("DBSCHEMA_CATALOGS").restrict("CATALOG_NAME", model);
        let verification = deadline.remaining().and_then(|remaining| {
            deadline.cancellation.timed(&mut connection, remaining, |c| {
                let result = c.discover(&request).map_err(|e| failure("XMLA catalog", e))?;
                if !matches_item(&result.rows, result.column_index("DATABASE_ID"), item_id) {
                    return Err("XMLA catalog does not match the requested Fabric item ID. Retry to refresh the target.".into());
                }
                Ok(())
            })
        });
        if let Err(mut reason) = verification {
            if let Err(e) = connection.close() {
                reason.push_str(&format!(" {}", failure("End XMLA session", e)));
            }
            return Err(reason);
        }
        Ok(connection)
    }
}

fn matches_item(rows: &[Vec<xmla_rs::Value>], column: Option<usize>, expected: &str) -> bool {
    let ([row], Some(index)) = (rows, column) else {
        return false;
    };
    matches!(row.get(index), Some(xmla_rs::Value::Text(id)) if id.eq_ignore_ascii_case(expected))
}

#[test]
fn cached_name_swapped_to_a_different_item_is_not_a_match() {
    let row = |id: &str| {
        vec![
            xmla_rs::Value::Text("Sales".into()),
            xmla_rs::Value::Text(id.into()),
        ]
    };
    assert!(matches_item(&[row("a")], Some(1), "A"));
    assert!(!matches_item(&[row("b")], Some(1), "a"));
    assert!(!matches_item(&[row("a"), row("b")], Some(1), "a"));
    assert!(!matches_item(&[row("a")], None, "a"));
}
