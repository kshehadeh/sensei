//! Changes to stored items that leave their content alone.

use super::{
    provider::{Detail, Provider},
    tags,
};
use anyhow::{Result, ensure};

/// Check a name for an item, dropping space around it.
pub fn valid_name(name: &str) -> Result<&str> {
    let name = name.trim();
    ensure!(!name.is_empty(), "An item name is required");
    ensure!(
        !name.chars().any(char::is_control),
        "An item name cannot contain line breaks or control characters"
    );
    Ok(name)
}

/// Read an item again before changing it, in case it changed elsewhere.
fn current(vault: &dyn Provider, id: &str) -> Result<Detail> {
    let detail = vault.get_item(id)?;
    // A vault may also accept a name here, which could mean another item.
    ensure!(detail.item.id == id, "No stored item has ID {id:?}");
    ensure!(
        tags::discoverable(&detail.item.tags),
        "Item {id} no longer has a {}/ tag, so it was not changed",
        tags::ROOT
    );
    Ok(detail)
}

pub fn rename(vault: &dyn Provider, id: &str, name: &str) -> Result<()> {
    let name = valid_name(name)?;
    if current(vault, id)?.item.title == name {
        return Ok(());
    }
    vault.rename_item(id, name)
}

/// Rename an item only if it still has the name the user saw.
pub fn rename_from(vault: &dyn Provider, id: &str, from: &str, name: &str) -> Result<()> {
    let name = valid_name(name)?;
    let title = current(vault, id)?.item.title;
    ensure!(title == from, "it was renamed to {title:?} in the meantime");
    vault.rename_item(id, name)
}

/// Replace an item's labels, and its description when given. Automatic tags
/// and tags outside `store/` are kept.
pub fn update(
    vault: &dyn Provider,
    id: &str,
    description: Option<&str>,
    labels: &[String],
) -> Result<()> {
    let labels = tags::normalize_labels(labels)?;
    let detail = current(vault, id)?;
    let mut existing = detail.item.tags;
    existing.sort_unstable();
    existing.dedup();
    let mut updated: Vec<String> = existing
        .iter()
        .filter(|tag| *tag == tags::ROOT || !tags::is_store(tag) || tags::is_meta(tag))
        .cloned()
        .chain(labels)
        .collect();
    updated.sort_unstable();
    updated.dedup();
    ensure!(
        tags::discoverable(&updated),
        "Keep at least one tag; without any, the item would disappear from this list"
    );
    let description = description.filter(|text| *text != detail.description);
    if description.is_none() && updated == existing {
        return Ok(());
    }
    vault.update_metadata(id, description, &updated)
}

pub fn delete(vault: &dyn Provider, id: &str) -> Result<()> {
    current(vault, id)?;
    vault.delete_item(id)
}
