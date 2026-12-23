//! Read-only XMLA metadata and bounded DAX execution.

use std::{process::Command, time::Duration};
use xmla_rs::{AccessToken, ConnectOptions, Connection, Error};

mod build;
mod edits;
mod query;
mod rows;
mod run;

pub use edits::Edits;
pub use query::{Dax, Query};
pub use rows::Catalog;
pub use run::{DEFAULT_BUDGET, Runner, Snapshot, run};
#[cfg(test)]
mod tests;

/// Fail closed on incomplete metadata. Only a compatibility/edition refusal for
/// a versioned feature can be carried forward to the caller as a limitation.
pub struct LiveModel {
    pub model: dax_model::Model,
    pub unavailable: Vec<&'static str>,
}

pub fn load(connection: &mut Connection) -> Result<LiveModel, String> {
    load_catalog(connection, None)
}

fn load_catalog(connection: &mut Connection, expected: Option<&str>) -> Result<LiveModel, String> {
    let catalog = Catalog::read(connection, expected)?;
    let (rows, unavailable) = rows::Rows::read(connection)?;
    catalog.verify(&Catalog::read(connection, expected)?)?;
    catalog.assemble(rows, unavailable)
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
    (!unavailable.is_empty()).then(|| {
        format!(
            "Unavailable at this compatibility level or edition: {}.",
            unavailable.join(", ")
        )
    })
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
        Error::Token(_) => "cannot get a Power BI token; install Azure CLI and run az login".into(),
        Error::Server(_)
        | Error::Http {
            status: 401 | 403, ..
        } => format!("engine refused the request; check model metadata permissions: {error}"),
        _ => error.to_string(),
    };
    format!("{step}: {reason}")
}

/// The workspace is a full powerbi:// XMLA address. The model is its catalog name.
#[derive(Clone, Copy)]
pub enum Target<'a> {
    Service { workspace: &'a str, model: &'a str },
    Desktop(u16),
}

fn token() -> Result<AccessToken, Box<dyn std::error::Error + Send + Sync>> {
    let output = Command::new(if cfg!(windows) { "az.cmd" } else { "az" })
        .args([
            "account",
            "get-access-token",
            "--resource",
            "https://analysis.windows.net/powerbi/api",
            "--query",
            "accessToken",
            "-o",
            "tsv",
        ])
        .output()?;
    let text = std::str::from_utf8(&output.stdout)?.trim();
    if !output.status.success() || text.is_empty() {
        return Err("Azure CLI did not return an access token".into());
    }
    Ok(AccessToken::new(text))
}

impl<'a> Target<'a> {
    fn catalog(self) -> Option<&'a str> {
        match self {
            Self::Service { model, .. } => Some(model),
            Self::Desktop(_) => None,
        }
    }

    pub fn load(self) -> Result<LiveModel, String> {
        let mut connection = self.connect().map_err(|e| failure("XMLA connection", e))?;
        let result = load_catalog(&mut connection, self.catalog());
        let closed = connection.close();
        let model = result?;
        closed.map_err(|e| failure("End XMLA session", e))?;
        Ok(model)
    }

    pub fn connect(self) -> Result<Connection, Error> {
        self.connect_with_timeout(Duration::from_secs(30))
    }

    fn connect_with_timeout(self, timeout: Duration) -> Result<Connection, Error> {
        let options = ConnectOptions::default()
            .application_name("daxwright")
            .timeout(timeout)
            .retry_time(Duration::ZERO);
        match self {
            Self::Service { workspace, model } => {
                Connection::service(workspace, model, token, &options)
            }
            #[cfg(windows)]
            Self::Desktop(port) => Connection::desktop(port, &options),
            #[cfg(not(windows))]
            Self::Desktop(_) => Err(Error::InvalidInput(
                "Power BI Desktop requires Windows".into(),
            )),
        }
    }
}
