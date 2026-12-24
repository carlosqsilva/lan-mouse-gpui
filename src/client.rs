use std::{
    cell::RefCell,
    collections::HashSet,
    net::{IpAddr, SocketAddr},
    rc::Rc,
};

use slab::Slab;
use tokio::sync::Notify;

use lan_mouse_ipc::{
    ClientConfig, ClientHandle, ClientState, DisplayGeometry, EdgeRange, Position,
};

use crate::config::ConfigClient;

#[derive(Clone, Default)]
pub struct ClientManager {
    clients: Rc<RefCell<Slab<(ClientConfig, ClientState)>>>,
    changes: Rc<Changes>,
}

/// clients whose connection state changed since the last [`ClientManager::changed`]
#[derive(Default)]
struct Changes {
    handles: RefCell<HashSet<ClientHandle>>,
    notify: Notify,
}

impl ClientManager {
    /// get all clients
    pub fn clients(&self) -> Vec<(ClientConfig, ClientState)> {
        self.clients
            .borrow()
            .iter()
            .map(|(_, c)| c.clone())
            .collect::<Vec<_>>()
    }

    pub fn add_with_config(&self, config_client: ConfigClient) -> ClientHandle {
        let config = ClientConfig {
            hostname: config_client.hostname,
            fix_ips: config_client.ips.into_iter().collect(),
            port: config_client.port,
            pos: config_client.pos,
            range: config_client.range,
            cmd: config_client.enter_hook,
            leave_cmd: config_client.leave_hook,
        };
        let state = ClientState {
            active: config_client.active,
            ips: HashSet::from_iter(config.fix_ips.iter().cloned()),
            displays: config_client.displays,
            ..Default::default()
        };
        let handle = self.add_client();
        self.set_config(handle, config);
        self.set_state(handle, state);
        handle
    }

    /// add a new client to this manager
    pub fn add_client(&self) -> ClientHandle {
        self.clients.borrow_mut().insert(Default::default()) as ClientHandle
    }

    /// set the config of the given client
    pub fn set_config(&self, handle: ClientHandle, config: ClientConfig) {
        if let Some((c, _)) = self.clients.borrow_mut().get_mut(handle as usize) {
            *c = config;
        }
    }

    /// set the state of the given client
    pub fn set_state(&self, handle: ClientHandle, state: ClientState) {
        if let Some((_, s)) = self.clients.borrow_mut().get_mut(handle as usize) {
            *s = state;
        }
    }

    /// activate the given client
    /// returns, whether the client was activated
    pub fn activate_client(&self, handle: ClientHandle) -> bool {
        let mut clients = self.clients.borrow_mut();
        match clients.get_mut(handle as usize) {
            Some((_, s)) if !s.active => {
                s.active = true;
                true
            }
            _ => false,
        }
    }

    /// deactivate the given client
    /// returns, whether the client was deactivated
    pub fn deactivate_client(&self, handle: ClientHandle) -> bool {
        let mut clients = self.clients.borrow_mut();
        match clients.get_mut(handle as usize) {
            Some((_, s)) if s.active => {
                s.active = false;
                s.connect_error = None;
                true
            }
            _ => false,
        }
    }

    /// find a client by its address
    pub fn get_client(&self, addr: SocketAddr) -> Option<ClientHandle> {
        // since there shouldn't be more than a handful of clients at any given
        // time this is likely faster than using a HashMap
        self.clients
            .borrow()
            .iter()
            .find_map(|(k, (_, s))| {
                if s.active && s.ips.contains(&addr.ip()) {
                    Some(k)
                } else {
                    None
                }
            })
            .map(|p| p as ClientHandle)
    }

    /// get the other active clients that occupy the same part of a side
    pub(crate) fn overlapping(&self, handle: ClientHandle) -> Vec<ClientHandle> {
        let Some((pos, range)) = self.get_pos(handle) else {
            return vec![];
        };
        self.clients
            .borrow()
            .iter()
            .map(|(k, client)| (k as ClientHandle, client))
            .filter(|&(k, (c, s))| {
                k != handle && s.active && c.pos == pos && c.range.overlaps(&range)
            })
            .map(|(k, _)| k)
            .collect()
    }

    pub(crate) fn get_hostname(&self, handle: ClientHandle) -> Option<String> {
        self.clients
            .borrow_mut()
            .get_mut(handle as usize)
            .and_then(|(c, _)| c.hostname.clone())
    }

    /// get the position of the corresponding client and the part of the side it occupies
    pub(crate) fn get_pos(&self, handle: ClientHandle) -> Option<(Position, EdgeRange)> {
        self.clients
            .borrow()
            .get(handle as usize)
            .map(|(c, _)| (c.pos, c.range))
    }

    /// remove a client from the list
    pub fn remove_client(&self, client: ClientHandle) -> Option<(ClientConfig, ClientState)> {
        // remove id from occupied ids
        self.clients.borrow_mut().try_remove(client as usize)
    }

    /// get the config & state of the given client
    pub fn get_state(&self, handle: ClientHandle) -> Option<(ClientConfig, ClientState)> {
        self.clients.borrow().get(handle as usize).cloned()
    }

    /// get the current config & state of all clients
    pub fn get_client_states(&self) -> Vec<(ClientHandle, ClientConfig, ClientState)> {
        self.clients
            .borrow()
            .iter()
            .map(|(k, v)| (k as ClientHandle, v.0.clone(), v.1.clone()))
            .collect()
    }

    /// update the fix ips of the client
    pub fn set_fix_ips(&self, handle: ClientHandle, fix_ips: Vec<IpAddr>) {
        if let Some((c, _)) = self.clients.borrow_mut().get_mut(handle as usize) {
            c.fix_ips = fix_ips
        }
        self.update_ips(handle);
    }

    /// update the dns-ips of the client
    pub fn set_dns_ips(&self, handle: ClientHandle, dns_ips: Vec<IpAddr>) {
        if let Some((_, s)) = self.clients.borrow_mut().get_mut(handle as usize) {
            s.dns_ips = dns_ips
        }
        self.update_ips(handle);
    }

    fn update_ips(&self, handle: ClientHandle) {
        if let Some((c, s)) = self.clients.borrow_mut().get_mut(handle as usize) {
            s.ips = c
                .fix_ips
                .iter()
                .cloned()
                .chain(s.dns_ips.iter().cloned())
                .collect::<HashSet<_>>();
        }
    }

    /// update the hostname of the given client
    /// this automatically clears the active ip address and ips from dns
    pub fn set_hostname(&self, handle: ClientHandle, hostname: Option<String>) -> bool {
        let mut clients = self.clients.borrow_mut();
        let Some((c, s)) = clients.get_mut(handle as usize) else {
            return false;
        };

        // hostname changed
        if c.hostname != hostname {
            c.hostname = hostname;
            s.active_addr = None;
            s.connect_error = None;
            s.dns_ips.clear();
            drop(clients);
            self.update_ips(handle);
            true
        } else {
            false
        }
    }

    /// update the port of the client
    pub(crate) fn set_port(&self, handle: ClientHandle, port: u16) {
        match self.clients.borrow_mut().get_mut(handle as usize) {
            Some((c, s)) if c.port != port => {
                c.port = port;
                s.active_addr = s.active_addr.map(|a| SocketAddr::new(a.ip(), port));
            }
            _ => {}
        };
    }

    /// Update the position and the part of that side the client occupies.
    /// Both at once, as the client could overlap others in between.
    /// returns true, if a change of the capture is required (changed & client is active)
    pub(crate) fn set_placement(
        &self,
        handle: ClientHandle,
        pos: Position,
        range: EdgeRange,
    ) -> bool {
        match self.clients.borrow_mut().get_mut(handle as usize) {
            Some((c, s)) if (c.pos, c.range) != (pos, range) => {
                log::info!(
                    "update placement {handle}: {}, {} -> {pos}, {range}",
                    c.pos,
                    c.range
                );
                (c.pos, c.range) = (pos, range);
                s.active
            }
            _ => false,
        }
    }

    /// update the enter hook command of the client
    pub(crate) fn set_enter_hook(&self, handle: ClientHandle, enter_hook: Option<String>) {
        if let Some((c, _s)) = self.clients.borrow_mut().get_mut(handle as usize) {
            c.cmd = enter_hook;
        }
    }

    /// update the leave hook command of the client
    pub(crate) fn set_leave_hook(&self, handle: ClientHandle, leave_hook: Option<String>) {
        if let Some((c, _s)) = self.clients.borrow_mut().get_mut(handle as usize) {
            c.leave_cmd = leave_hook;
        }
    }

    /// set resolving status of the client
    pub(crate) fn set_resolving(&self, handle: ClientHandle, status: bool) {
        if let Some((_, s)) = self.clients.borrow_mut().get_mut(handle as usize) {
            s.resolving = status;
        }
    }

    /// get the enter hook command
    pub(crate) fn get_enter_cmd(&self, handle: ClientHandle) -> Option<String> {
        self.clients
            .borrow()
            .get(handle as usize)
            .and_then(|(c, _)| c.cmd.clone())
    }

    /// get the leave hook command
    pub(crate) fn get_leave_cmd(&self, handle: ClientHandle) -> Option<String> {
        self.clients
            .borrow()
            .get(handle as usize)
            .and_then(|(c, _)| c.leave_cmd.clone())
    }

    /// returns all clients that are currently registered
    pub(crate) fn registered_clients(&self) -> Vec<ClientHandle> {
        self.clients
            .borrow()
            .iter()
            .map(|(h, _)| h as ClientHandle)
            .collect()
    }

    /// returns all clients that are currently active
    pub(crate) fn active_clients(&self) -> Vec<ClientHandle> {
        self.clients
            .borrow()
            .iter()
            .filter(|(_, (_, s))| s.active)
            .map(|(h, _)| h as ClientHandle)
            .collect()
    }

    pub(crate) fn set_active_addr(&self, handle: ClientHandle, addr: Option<SocketAddr>) {
        self.update_connection(handle, |s| s.active_addr = addr);
    }

    pub(crate) fn set_alive(&self, handle: ClientHandle, alive: bool) {
        self.update_connection(handle, |s| s.alive = alive);
    }

    pub(crate) fn set_peer_commit(&self, handle: ClientHandle, commit: Option<[u8; 8]>) {
        self.update_connection(handle, |s| s.peer_commit = commit);
    }

    pub(crate) fn set_displays(&self, handle: ClientHandle, displays: Vec<DisplayGeometry>) {
        self.update_connection(handle, |s| s.displays = displays);
    }

    pub(crate) fn set_connect_error(&self, handle: ClientHandle, error: Option<String>) {
        self.update_connection(handle, |s| s.connect_error = error);
    }

    /// The connection tasks have no access to the frontends, so changes they make
    /// are reported through [`ClientManager::changed`].
    fn update_connection(&self, handle: ClientHandle, update: impl FnOnce(&mut ClientState)) {
        if let Some((_, s)) = self.clients.borrow_mut().get_mut(handle as usize) {
            let before = s.clone();
            update(s);
            if *s != before {
                self.changes.handles.borrow_mut().insert(handle);
                self.changes.notify.notify_one();
            }
        }
    }

    /// waits until the connection state of at least one client changed
    pub(crate) async fn changed(&self) -> HashSet<ClientHandle> {
        self.changes.notify.notified().await;
        self.changes.handles.take()
    }

    pub(crate) fn active_addr(&self, handle: ClientHandle) -> Option<SocketAddr> {
        self.clients
            .borrow()
            .get(handle as usize)
            .and_then(|(_, s)| s.active_addr)
    }

    pub(crate) fn alive(&self, handle: ClientHandle) -> bool {
        self.clients
            .borrow()
            .get(handle as usize)
            .map(|(_, s)| s.alive)
            .unwrap_or(false)
    }

    pub(crate) fn get_port(&self, handle: ClientHandle) -> Option<u16> {
        self.clients
            .borrow()
            .get(handle as usize)
            .map(|(c, _)| c.port)
    }

    pub(crate) fn get_ips(&self, handle: ClientHandle) -> Option<HashSet<IpAddr>> {
        self.clients
            .borrow()
            .get(handle as usize)
            .map(|(_, s)| s.ips.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::FutureExt;

    #[test]
    fn only_overlapping_clients_conflict() {
        let clients = ClientManager::default();
        let add = |pos, start, end| {
            let handle = clients.add_client();
            clients.set_placement(handle, pos, EdgeRange::new(start, end).unwrap());
            clients.activate_client(handle);
            handle
        };
        let top = add(Position::Left, 0., 0.5);
        let bottom = add(Position::Left, 0.5, 1.);
        add(Position::Right, 0., 1.);
        assert!(clients.overlapping(top).is_empty());

        let middle = add(Position::Left, 0.25, 0.75);
        assert_eq!(clients.overlapping(middle), [top, bottom]);
        clients.deactivate_client(top);
        assert_eq!(clients.overlapping(middle), [bottom]);
    }

    #[test]
    fn only_active_clients_need_a_new_capture_when_moved() {
        let clients = ClientManager::default();
        let handle = clients.add_client();
        let half = EdgeRange::new(0., 0.5).unwrap();
        assert!(!clients.set_placement(handle, Position::Top, half));
        assert_eq!(clients.get_pos(handle), Some((Position::Top, half)));

        clients.activate_client(handle);
        assert!(!clients.set_placement(handle, Position::Top, half));
        assert!(clients.set_placement(handle, Position::Left, half));
        assert!(clients.set_placement(handle, Position::Left, EdgeRange::FULL));
    }

    #[test]
    fn connection_changes_are_reported_once() {
        let clients = ClientManager::default();
        let handle = clients.add_client();
        assert_eq!(clients.changed().now_or_never(), None);

        clients.set_alive(handle, true);
        clients.set_connect_error(handle, Some("timed out".into()));
        assert_eq!(
            clients.changed().now_or_never(),
            Some(HashSet::from([handle]))
        );

        // pongs repeat the same state twice a second
        clients.set_alive(handle, true);
        assert_eq!(clients.changed().now_or_never(), None);
    }

    #[test]
    fn deactivating_clears_the_connection_error() {
        let clients = ClientManager::default();
        let handle = clients.add_client();
        clients.activate_client(handle);
        clients.set_connect_error(handle, Some("timed out".into()));
        clients.deactivate_client(handle);
        assert_eq!(clients.get_state(handle).unwrap().1.connect_error, None);
    }
}
