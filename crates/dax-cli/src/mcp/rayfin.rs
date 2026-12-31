use super::files;
use dax_live::Cancellation;
use serde::Deserialize;
use std::{
    num::NonZeroU32,
    path::Path,
    time::{Duration, Instant},
};

#[derive(Deserialize)]
struct Project {
    connectors: Vec<Connector>,
}

#[derive(Deserialize)]
struct Connector {
    name: String,
    r#type: String,
    config: serde_yaml_ng::Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Ids {
    workspace_id: String,
    item_id: String,
}

fn ids(text: &str, name: &str) -> Result<Ids, String> {
    let project: Project = serde_yaml_ng::from_str(text)
        .map_err(|_| "Expected a connectors array in rayfin/rayfin.yml.")?;
    let mut entries = project.connectors.into_iter().filter(|c| c.name == name);
    let Some(entry) = entries.next() else {
        return Err("No Rayfin connector with this name.".into());
    };
    if name.trim().is_empty() || entries.next().is_some() || entry.r#type != "fabric-semanticmodel"
    {
        return Err("Name exactly one fabric-semanticmodel connector.".into());
    }

    serde_yaml_ng::from_value(entry.config)
        .map_err(|_| "Expected config.workspaceId and config.itemId on the named connector.".into())
}

pub(super) fn resolve(
    root: Option<&Path>,
    name: &str,
    cache: &dax_live::ServiceCache,
    timeout: &mut Option<NonZeroU32>,
    default_ms: u32,
    cancel: &Cancellation,
) -> Result<(String, String, String), String> {
    let deadline =
        Instant::now() + Duration::from_millis(timeout.map_or(default_ms, NonZeroU32::get).into());
    let path = files::resolve(root.ok_or(files::ROOT)?, "rayfin/rayfin.yml")?;
    let ids = ids(&files::read(&path, || Ok(()))?, name)?;
    let (workspace, model) = cache.service_names(
        &ids.workspace_id,
        &ids.item_id,
        deadline.saturating_duration_since(Instant::now()),
        cancel,
    )?;
    let remaining = deadline
        .saturating_duration_since(Instant::now())
        .as_millis();
    *timeout =
        Some(NonZeroU32::new(remaining as u32).ok_or("Timeout resolving the Rayfin target.")?);
    Ok((xmla(&workspace, &ids.workspace_id), model, ids.item_id))
}

fn xmla(workspace: &str, workspace_id: &str) -> String {
    let workspace =
        percent_encoding::utf8_percent_encode(workspace, percent_encoding::NON_ALPHANUMERIC);
    format!("powerbi://api.powerbi.com/v1.0/myorg/{workspace} - {workspace_id}")
}

#[test]
fn only_a_unique_named_semantic_model_selects_ids() {
    let config = "connectors:
  - {name: other, type: fabric-warehouse, config: {}}
  - {name: first, type: fabric-semanticmodel, config: {workspaceId: a, itemId: b}}
  - {name: second, type: fabric-semanticmodel, config: {workspaceId: c, itemId: d}}";
    let selected = ids(config, "second").unwrap();
    assert_eq!(
        (selected.workspace_id.as_str(), selected.item_id.as_str()),
        ("c", "d")
    );
    for name in ["", "other", "SECOND", "missing"] {
        assert!(ids(config, name).is_err());
    }
    assert!(ids(&config.replace("first", "second"), "second").is_err());
}
