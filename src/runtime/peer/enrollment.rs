//! A desktop gets names and an opaque revision. It cannot select a different
//! profile or reuse an old confirmation after a session or policy change.
use super::{
    Error, KEY_FILE, Settings, TRANSPORT, check_capture, link, plan_bytes, read_private_profile,
};
use crate::{mihomo::ProxiesResponse, runtime::ManagedSession, state::profile_digest};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    time::Duration,
};

#[derive(serde::Serialize)]
pub struct Inspection {
    version: u8,
    profile: String,
    revision: String,
    nodes: BTreeSet<String>,
    selected: BTreeMap<String, Vec<String>>,
    enrolled: Option<BTreeSet<String>>,
    #[serde(skip)]
    pub(in crate::runtime) live: ProxiesResponse,
    #[serde(skip)]
    previous: Option<Settings>,
    #[serde(skip)]
    digest: String,
}

impl Inspection {
    /// Returns whether the running core needs a reload.
    pub(in crate::runtime) fn apply(
        &self,
        root: &Path,
        revision: &str,
        active_digest: Option<&str>,
        nodes: Vec<String>,
    ) -> Result<bool, Error> {
        if revision != self.revision || active_digest != Some(&self.digest) {
            return Err(Error::PeerChanged);
        }
        let mut scope = Settings::new(self.profile.clone(), nodes);
        if scope.nodes.is_empty() || !scope.nodes.is_subset(&self.nodes) {
            return Err(Error::PeerSettings);
        }
        if let Some(previous) = &self.previous
            && scope.profile == previous.profile
            && scope.nodes == previous.nodes
        {
            scope.guard.clone_from(&previous.guard);
        }
        scope.save(root)?;
        Ok(self.enrolled.as_ref() != Some(&scope.nodes)
            || !self.live.proxies.contains_key(TRANSPORT))
    }

    pub(in crate::runtime) fn restore(&self, root: &Path) -> Result<(), Error> {
        match &self.previous {
            Some(policy) => policy.save(root),
            None => Settings::clear(root),
        }
    }
}

fn selected_groups(
    proxies: &ProxiesResponse,
    nodes: &BTreeSet<String>,
) -> BTreeMap<String, Vec<String>> {
    let mut selected = BTreeMap::<String, Vec<String>>::new();
    for (name, group) in &proxies.proxies {
        if !group.is_group() || name == TRANSPORT || name.chars().any(char::is_control) {
            continue;
        }
        let mut seen = BTreeSet::new();
        let mut next = group.now.as_deref();
        while let Some(item) = next {
            if nodes.contains(item) {
                selected
                    .entry(item.to_owned())
                    .or_default()
                    .push(name.clone());
                break;
            }
            if !seen.insert(item) {
                break;
            }
            next = proxies
                .proxies
                .get(item)
                .and_then(|entry| entry.now.as_deref());
        }
    }
    selected
}

pub async fn inspect(
    root: &Path,
    session: &ManagedSession,
    path: &Path,
) -> Result<Inspection, Error> {
    check_capture(root)?;
    link::private_directory(root)?;
    let existing = Settings::load(root)?;
    if existing
        .as_ref()
        .is_some_and(|s| s.profile != session.profile())
    {
        return Err(Error::SessionProfileConflict);
    }
    let profile = session.profile().to_owned();
    let source = read_private_profile(path)?;
    let (nodes, _) = plan_bytes(&Settings::new(profile.clone(), vec![]), &source)?;
    let digest = profile_digest(&source);
    let revision = serde_json::to_vec(&(
        session.session_id(),
        session.pid(),
        &profile,
        &digest,
        &existing,
    ))
    .map_err(|_| Error::PeerSettings)?;
    let live = session
        .api_client(Duration::from_secs(5))?
        .proxies()
        .await
        .map_err(|_| Error::ControllerUnavailable)?;
    Ok(Inspection {
        version: 1,
        profile,
        revision: profile_digest(&revision),
        selected: selected_groups(&live, &nodes),
        nodes,
        enrolled: existing.as_ref().map(|s| s.nodes.clone()),
        previous: existing,
        digest,
        live,
    })
}

pub(in crate::runtime) async fn wait_for_endpoint(runtime: &Path) -> Result<(), Error> {
    let path = super::workspace(runtime)?.join(KEY_FILE);
    tokio::time::timeout(Duration::from_secs(8), async {
        while !path.is_file() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .map_err(|_| Error::PeerUnavailable)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_groups_follow_nested_selections_and_terminate_on_cycles() {
        let live = serde_json::from_str(
            r#"{"proxies":{
            "Outer":{"type":"Selector","all":["Inner"],"now":"Inner"},
            "Inner":{"type":"Selector","all":["Edge"],"now":"Edge"},
            "Other":{"type":"Selector","all":["Other"],"now":"Other"}
        }}"#,
        )
        .unwrap();
        let selected = selected_groups(&live, &BTreeSet::from(["Edge".to_owned()]));
        assert_eq!(selected["Edge"], ["Inner", "Outer"]);
        assert_eq!(selected.len(), 1);
    }
}
