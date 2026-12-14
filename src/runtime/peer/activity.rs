//! The controller reports separate application and inner dialer rows, with
//! no shared connection ID. Report observed paths per upstream endpoint.
//! Never match concurrent streams by order, timestamps or byte counts.
use super::{ADAPTER, TRANSPORT, transport::Target};
use crate::mihomo::{ApiClient, Connection};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

pub(super) const FILE: &str = "peer-flows.json";

#[derive(Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Paths {
    desktop: usize,
    server: usize,
}

impl Paths {
    pub(crate) fn label(self) -> &'static str {
        match (self.desktop, self.server) {
            (0, 0) => "—",
            (_, 0) => "Desktop",
            (0, _) => "Server",
            _ => "Both",
        }
    }

    fn counter(&mut self, desktop: bool) -> &mut usize {
        if desktop {
            &mut self.desktop
        } else {
            &mut self.server
        }
    }
}

pub(crate) type NodePaths = BTreeMap<String, Paths>;

pub(crate) fn read(client: &ApiClient) -> Option<NodePaths> {
    let path = super::workspace(client.managed_runtime()?).ok()?.join(FILE);
    serde_json::from_slice(&super::read_private_profile(&path).ok()?).ok()
}

pub(crate) fn is_transport(conn: &Connection) -> bool {
    conn.metadata.kind.eq_ignore_ascii_case("inner") && conn.chains == [ADAPTER, TRANSPORT]
}

#[derive(Clone, Default)]
pub(super) struct Activity(Arc<Mutex<BTreeMap<Target, Paths>>>);

impl Activity {
    pub fn open(&self, target: Target, desktop: bool) -> Transfer<'_> {
        let mut live = self.0.lock().unwrap_or_else(|e| e.into_inner());
        *live.entry(target.clone()).or_default().counter(desktop) += 1;
        Transfer {
            activity: self,
            target,
            desktop,
        }
    }

    pub fn snapshot(&self, nodes: &BTreeMap<String, Target>) -> NodePaths {
        let live = self.0.lock().unwrap_or_else(|e| e.into_inner());
        nodes
            .iter()
            .map(|(name, target)| (name.clone(), live.get(target).copied().unwrap_or_default()))
            .collect()
    }
}

// Includes cancellation and early I/O errors. No per-flow state on disk.
pub(super) struct Transfer<'a> {
    activity: &'a Activity,
    target: Target,
    desktop: bool,
}

impl Drop for Transfer<'_> {
    fn drop(&mut self) {
        let mut live = self.activity.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(paths) = live.get_mut(&self.target) {
            *paths.counter(self.desktop) -= 1;
            if *paths == Paths::default() {
                live.remove(&self.target);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn held_connections_keep_their_path_across_switches() {
        let activity = Activity::default();
        let entry = ("one.test".into(), 443);
        let nodes = BTreeMap::from([
            ("One".into(), entry.clone()),
            ("Two".into(), ("two.test".into(), 443)),
        ]);
        let paths = || activity.snapshot(&nodes);
        let first = activity.open(entry.clone(), true);
        let second = activity.open(entry, false);
        assert_eq!(paths()["One"].label(), "Both");
        assert_eq!(paths()["Two"].label(), "—");
        drop(second);
        assert_eq!(paths()["One"].label(), "Desktop");
        drop(first);
        assert!(activity.0.lock().unwrap().is_empty());
    }
}
