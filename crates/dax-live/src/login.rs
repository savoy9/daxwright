use crate::{Cancellation, run::TIMEOUT};
use command_group::CommandGroup;
use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

pub(super) const FAILED: &str = "cannot get a Power BI token; install Azure CLI and run az login";
const LOOKUP: &str = "Cannot resolve Fabric workspace and semantic model IDs. Check az login and read access, or supply the XMLA workspace URL and model name.";

/// Resolve explicit Fabric IDs to the display names used by XMLA.
pub(super) fn service_names(
    workspace: &str,
    model: &str,
    timeout: Duration,
    cancel: &Cancellation,
) -> Result<(String, String), String> {
    let login = SignIn::new(timeout, cancel);
    resolve(workspace, model, |url| {
        let mut command = Command::new(if cfg!(windows) { "az.cmd" } else { "az" });
        command.args([
            "rest",
            "--method",
            "get",
            "--url",
            url,
            "--resource",
            "https://api.fabric.microsoft.com",
            "-o",
            "json",
        ]);
        let text = login
            .output(&mut command)
            .map_err(|e| if e == FAILED { LOOKUP.into() } else { e })?;
        serde_json::from_str(&text).map_err(|_| LOOKUP.into())
    })
}

fn resolve(
    workspace: &str,
    model: &str,
    get: impl Fn(&str) -> Result<serde_json::Value, String>,
) -> Result<(String, String), String> {
    let guid = |id: &str| {
        id.len() == 36
            && id.bytes().enumerate().all(|(i, c)| {
                if matches!(i, 8 | 13 | 18 | 23) {
                    c == b'-'
                } else {
                    c.is_ascii_hexdigit()
                }
            })
    };
    if !guid(workspace) || !guid(model) {
        return Err("Expected literal workspaceId and itemId GUIDs.".into());
    }
    let url = format!("https://api.fabric.microsoft.com/v1/workspaces/{workspace}");
    let group = get(&url)?;
    let matches_id =
        |v: &serde_json::Value, id| v.as_str().is_some_and(|s| s.eq_ignore_ascii_case(id));
    if !matches_id(&group["id"], workspace) {
        return Err(LOOKUP.into());
    }
    const LIST: &str = "Cannot read the complete Fabric semantic model list. Check workspace access or supply the XMLA workspace URL and model name directly.";
    let list = get(&format!("{url}/semanticModels"))
        .map_err(|e| if e == LOOKUP { LIST.to_owned() } else { e })?;
    if !list["continuationToken"].is_null() || !list["continuationUri"].is_null() {
        return Err(LIST.into());
    }
    let items = list["value"].as_array().ok_or(LIST)?;
    let item = items
        .iter()
        .find(|v| matches_id(&v["id"], model))
        .ok_or(LOOKUP)?;
    if !matches_id(&item["workspaceId"], workspace)
        || !matches_id(&item["id"], model)
        || item["type"] != "SemanticModel"
    {
        return Err(LOOKUP.into());
    }
    let name = |v: &serde_json::Value| {
        v["displayName"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .ok_or(LOOKUP)
    };
    let catalog = name(item)?;
    let key = catalog.to_lowercase();
    if items
        .iter()
        .filter(|v| {
            v["displayName"]
                .as_str()
                .is_none_or(|n| n.to_lowercase() == key)
        })
        .count()
        != 1
    {
        return Err(
            "Ambiguous Fabric semantic model name. Supply a disambiguated XMLA target directly."
                .into(),
        );
    }
    Ok((name(&group)?, catalog))
}

#[derive(Debug)]
pub(super) struct SignInError(pub String);

impl std::fmt::Display for SignInError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SignInError {}

#[derive(Clone)]
pub(super) struct SignIn {
    deadline: Instant,
    pub(super) cancellation: Cancellation,
}

impl SignIn {
    pub(super) fn standalone(timeout: Duration) -> impl Fn() -> SignIn {
        move || Self::new(timeout, &Cancellation::default())
    }

    pub(super) fn new(timeout: Duration, cancellation: &Cancellation) -> Self {
        Self {
            deadline: Instant::now() + timeout,
            cancellation: cancellation.clone(),
        }
    }

    pub(super) fn remaining(&self) -> Result<Duration, String> {
        self.cancellation.check()?;
        self.deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| TIMEOUT.into())
    }

    pub(super) fn login(&self) -> Result<(String, Option<SystemTime>), String> {
        let mut command = Command::new(if cfg!(windows) { "az.cmd" } else { "az" });
        command.args([
            "account",
            "get-access-token",
            "--resource",
            "https://analysis.windows.net/powerbi/api",
            "--query",
            "[accessToken,expires_on]",
            "-o",
            "tsv",
        ]);
        let output = self.output(&mut command)?;
        let mut fields = output.trim().lines();
        let token = fields.next().ok_or(FAILED)?;
        let expires = fields
            .next()
            .and_then(|s| s.parse().ok())
            .and_then(|seconds| SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(seconds)));
        Ok((token.to_owned(), expires))
    }

    fn output(&self, command: &mut Command) -> Result<String, String> {
        self.remaining()?;
        // az.cmd starts Python. Kill the whole job/process group, not just
        // the wrapper, and drain stdout concurrently so a full pipe can't stall it.
        let mut child = command
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(Stdio::piped())
            .group_spawn()
            .map_err(|_| FAILED)?;
        let stdout = child.inner().stdout.take().unwrap();
        std::thread::scope(|scope| {
            const LIMIT: u64 = 1024 * 1024;
            let reader = scope.spawn(move || std::io::read_to_string(stdout.take(LIMIT)));
            let result = (|| {
                loop {
                    let left = self.remaining()?;
                    if reader.is_finished()
                        && let Some(status) = child.try_wait().map_err(|_| FAILED)?
                    {
                        return Ok::<_, String>(status);
                    }
                    std::thread::sleep(left.min(Duration::from_millis(25)));
                }
            })();
            if let Err(reason) = result {
                let killed = child.kill();
                if child.wait().is_err() || killed.is_err() {
                    return Err(format!("{reason} Could not confirm Azure CLI cleanup."));
                }
                return Err(reason);
            }
            let output = reader.join().map_err(|_| FAILED)?.map_err(|_| FAILED)?;
            if !result?.success() || output.len() >= LIMIT as usize {
                return Err(FAILED.into());
            }
            Ok(output)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_target_uses_only_verified_fabric_ids_and_display_names() {
        let ws = "00000000-0000-0000-0000-000000000001";
        let model = "00000000-0000-0000-0000-000000000002";
        let get = |url: &str| {
            let base = format!("https://api.fabric.microsoft.com/v1/workspaces/{ws}");
            if url == base {
                return Ok(serde_json::json!({"id":ws,"displayName":"Example"}));
            }
            assert_eq!(url, format!("{base}/semanticModels"));
            Ok(
                serde_json::json!({"value":[{"id":model,"workspaceId":ws,"displayName":"Sales","type":"SemanticModel"}]}),
            )
        };
        assert_eq!(
            resolve(ws, model, get).unwrap(),
            ("Example".into(), "Sales".into())
        );
        assert!(resolve(ws, "${MODEL}", |_| panic!("No request for placeholders")).is_err());
        assert!(
            resolve(ws, model, |url| {
                let mut item = get(url)?;
                if let Some(items) = item["value"].as_array_mut() {
                    items[0]["workspaceId"] = serde_json::json!(model);
                }
                Ok(item)
            })
            .is_err()
        );
        assert!(
            resolve(ws, model, |url| {
                let mut list = get(url)?;
                if let Some(items) = list["value"].as_array_mut() {
                    items.push(serde_json::json!({"id":ws,"displayName":"SALES"}));
                }
                Ok(list)
            })
            .unwrap_err()
            .contains("Ambiguous")
        );
        assert!(
            resolve(ws, model, |url| {
                if url.ends_with("/semanticModels") {
                    Err(LOOKUP.into())
                } else {
                    get(url)
                }
            })
            .unwrap_err()
            .contains("semantic model list")
        );
    }

    #[test]
    fn standalone_token_renewal_gets_a_fresh_window() {
        let request = SignIn::standalone(Duration::from_secs(30));
        let first = request();
        std::thread::sleep(Duration::from_millis(2));
        let renewed = request();
        assert!(renewed.deadline > first.deadline);
    }

    #[test]
    fn delayed_provider_cannot_outlive_timeout_or_cancellation() {
        if std::env::var_os("DAXWRIGHT_SLOW_PROVIDER").is_some() {
            std::thread::sleep(Duration::from_secs(6));
            return;
        }
        for cancel in [false, true] {
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .args([
                    "--exact",
                    "login::tests::delayed_provider_cannot_outlive_timeout_or_cancellation",
                ])
                .env("DAXWRIGHT_SLOW_PROVIDER", "1");
            let stop = Cancellation::default();
            let timeout = if cancel {
                Duration::from_secs(5)
            } else {
                Duration::from_millis(150)
            };
            let start = Instant::now();
            let login = SignIn::new(timeout, &stop);
            let timer = std::thread::spawn(move || {
                if cancel {
                    std::thread::sleep(Duration::from_millis(150));
                    stop.cancel();
                }
            });
            let result = login.output(&mut command);
            timer.join().unwrap();
            let expected = if cancel {
                "Request cancelled."
            } else {
                TIMEOUT
            };
            assert!(matches!(result, Err(reason) if reason == expected));
            assert!(start.elapsed() < Duration::from_secs(3));
        }
    }
}
