//! Local, read-only projection of Windows socket tables. Never attaches
//! endpoint data to the graph history, AI context or saved scans.

use crate::ports::monitor::NetworkConnection;
use std::borrow::Cow;
use std::sync::Arc;

/// Narrow the table without changing which sockets are collected.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Filter {
    /// All states and both transports.
    #[default]
    All,
    /// Connected peers only.
    Established,
    /// TCP listeners.
    Listening,
    /// Local UDP endpoints, which do not have a peer in this table.
    Udp,
}

impl Filter {
    /// Compact choices in the view.
    pub const OPTIONS: [Self; 4] = [Self::All, Self::Established, Self::Listening, Self::Udp];

    /// Label used on the control and by accessibility clients.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Established => "Established",
            Self::Listening => "Listening",
            Self::Udp => "UDP",
        }
    }

    fn accepts(self, row: &NetworkConnection) -> bool {
        match self {
            Self::All => true,
            Self::Established => row.status == "ESTABLISHED",
            Self::Listening => row.status == "LISTENING",
            Self::Udp => row.protocol.starts_with("UDP"),
        }
    }
}

/// A filtered index into the one immutable snapshot shared with the shell.
/// A second copy of the connection strings is never needed for filtering.
#[derive(Clone, Debug, Default)]
pub struct List {
    rows: Option<Arc<[NetworkConnection]>>,
    visible: Arc<[usize]>,
    query: String,
    filter: Filter,
    revision: u64,
}

impl List {
    /// Replace the source only when the collector published a new table.
    pub fn update(&mut self, rows: Option<&Arc<[NetworkConnection]>>) {
        if match (self.rows.as_ref(), rows) {
            (None, None) => true,
            (Some(old), Some(new)) => Arc::ptr_eq(old, new),
            _ => false,
        } {
            return;
        }
        self.rows = rows.cloned();
        self.rebuild();
    }

    /// Current search field contents.
    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
    }
    /// Current state or protocol selection.
    #[must_use]
    pub const fn filter(&self) -> Filter {
        self.filter
    }
    /// Identity of the virtual row projection.
    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }
    /// Size before filtering, absent until the first successful capture.
    #[must_use]
    pub fn total(&self) -> Option<usize> {
        self.rows.as_deref().map(<[_]>::len)
    }
    /// Number of results after filtering.
    #[must_use]
    pub fn count(&self) -> usize {
        self.visible.len()
    }
    /// Realize a single visible row.
    #[must_use]
    pub fn row(&self, index: usize) -> Option<&NetworkConnection> {
        self.rows.as_ref()?.get(*self.visible.get(index)?)
    }

    /// Apply local search and filtering together.
    pub fn select(&mut self, filter: Filter, query: &str) {
        if filter == self.filter && self.query == query {
            return;
        }
        self.filter = filter;
        query.clone_into(&mut self.query);
        self.rebuild();
    }

    fn rebuild(&mut self) {
        let query = self.query.to_lowercase();
        let terms = query.split_whitespace().collect::<Vec<_>>();
        let rows = self.rows.as_deref().unwrap_or_default();
        let mut visible = Vec::with_capacity(rows.len());
        for (i, row) in rows.iter().enumerate() {
            if self.filter.accepts(row) && (terms.is_empty() || matches(row, &terms)) {
                visible.push(i);
            }
        }
        self.visible = visible.into();
        self.revision = self.revision.wrapping_add(1);
    }
}

fn matches(row: &NetworkConnection, terms: &[&str]) -> bool {
    let process = row
        .process_name
        .as_deref()
        .unwrap_or_default()
        .to_lowercase();
    let pid = row.pid.to_string();
    let protocol = row.protocol.to_ascii_lowercase();
    let state = row.status.to_ascii_lowercase();
    let local = local_address(row).to_ascii_lowercase();
    let remote = row.remote_addr.to_ascii_lowercase();
    terms.iter().all(|term| {
        let term = *term;
        if let Some(id) = term.strip_prefix("pid:") {
            return pid == id;
        }
        if let Some(port) = term.strip_prefix("port:") {
            return !port.is_empty()
                && [local.as_str(), remote.as_str()]
                    .iter()
                    .any(|s| s.rsplit_once(':').is_some_and(|(_, p)| p == port));
        }
        pid == term
            || process.contains(term)
            || local.contains(term)
            || remote.contains(term)
            || state.contains(term)
            || protocol.contains(term)
    })
}

/// Show exact wildcard bindings, retaining the IPv4/IPv6 distinction.
#[must_use]
pub fn local_address(row: &NetworkConnection) -> Cow<'_, str> {
    row.local_addr.strip_prefix("All interfaces:").map_or_else(
        || Cow::Borrowed(row.local_addr.as_str()),
        |port| {
            Cow::Owned(if row.protocol.ends_with("v6") {
                format!("[::]:{port}")
            } else {
                format!("0.0.0.0:{port}")
            })
        },
    )
}

/// The OS can retain a TCP state after its owner exits.
#[must_use]
pub fn owner(row: &NetworkConnection) -> String {
    match (&row.process_name, row.pid) {
        (_, 0) => "—".into(),
        (Some(name), pid) => format!("{name} · {pid}"),
        (None, pid) => format!("PID {pid}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn socket(pid: u32, protocol: &str, status: &str) -> NetworkConnection {
        NetworkConnection {
            protocol: protocol.into(),
            status: status.into(),
            pid,
            process_name: Some("Example.EXE".into()),
            local_addr: format!("All interfaces:{pid}"),
            remote_addr: "[fe80::42%7]:443".into(),
        }
    }

    #[test]
    fn every_row_is_reachable_and_a_refresh_keeps_the_query() {
        let mut list = List::default();
        assert_eq!(list.total(), None);
        let rows = Arc::from(
            (1..=20_000)
                .map(|id| socket(id, "TCPv6", "ESTABLISHED"))
                .collect::<Vec<_>>(),
        );
        list.update(Some(&rows));
        assert_eq!(list.count(), 20_000);
        assert_eq!(list.row(19_999).unwrap().pid, 20_000);
        assert!(list.row(20_000).is_none());
        let before = list.revision();
        list.update(Some(&rows));
        assert_eq!(before, list.revision());
        list.select(Filter::Established, "example tcp pid:1234 port:443");
        assert_eq!(list.count(), 1);
        assert_eq!(list.row(0).unwrap().pid, 1234);
        list.update(Some(&Arc::from([socket(1234, "TCPv6", "LISTENING")])));
        assert_eq!(list.count(), 0);
        assert_eq!(list.query(), "example tcp pid:1234 port:443");
        assert_eq!(list.total(), Some(1));
    }

    #[test]
    fn distinguishes_wildcards_absent_owners_udp_and_listeners() {
        let mut udp = socket(53, "UDPv6", "BOUND");
        udp.process_name = None;
        udp.remote_addr = "—".into();
        assert_eq!(owner(&udp), "PID 53");
        assert_eq!(local_address(&udp), "[::]:53");
        let mut tcp = socket(0, "TCP", "LISTENING");
        tcp.local_addr = "All interfaces:8080".into();
        assert_eq!(owner(&tcp), "—");
        assert_eq!(local_address(&tcp), "0.0.0.0:8080");
        let mut list = List::default();
        list.update(Some(&Arc::from([tcp, udp])));
        for (filter, text, count) in [
            (Filter::Udp, "[::]:53", 1),
            (Filter::Listening, "0.0.0.0", 1),
            (Filter::All, "port:80", 0),
            (Filter::Established, "", 0),
            (Filter::All, "FE80::42", 1),
        ] {
            list.select(filter, text);
            assert_eq!(list.count(), count);
        }
    }
}
