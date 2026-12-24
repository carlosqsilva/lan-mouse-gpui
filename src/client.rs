use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    net::{IpAddr, SocketAddr},
    rc::Rc,
    time::{SystemTime, UNIX_EPOCH},
};

use slab::Slab;
use tokio::sync::Notify;

use lan_mouse_ipc::{
    ClientConfig, ClientHandle, ClientState, DisplayGeometry, EdgeRange, PlacementReply, Position,
};

use crate::config::ConfigClient;

#[derive(Clone, Default)]
pub struct ClientManager {
    clients: Rc<RefCell<Slab<(ClientConfig, ClientState)>>>,
    changes: Rc<Changes>,
    /// Latest time of any placement, including those of other devices. Later
    /// changes get a later time, even if the clock of this device is slow.
    latest_placement: Rc<Cell<u64>>,
}

/// Far in the future, but can be saved as a (signed) integer and incremented.
const MAX_PLACEMENT_TIME: u64 = 1 << 53;

/// a client that was moved
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Placement {
    pub(crate) pos: Position,
    pub(crate) range: EdgeRange,
    /// see [`ClientConfig::placed_at`]
    pub(crate) time: u64,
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
            placed_at: config_client.placed_at,
            cmd: config_client.enter_hook,
            leave_cmd: config_client.leave_hook,
        };
        let state = ClientState {
            active: config_client.active,
            ips: HashSet::from_iter(config.fix_ips.iter().cloned()),
            displays: config_client.displays,
            fingerprint: config_client.fingerprint,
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
                s.new_fingerprint = None;
                true
            }
            _ => false,
        }
    }

    /// find a client by its address, even if it is inactive
    pub(crate) fn find_client(&self, addr: SocketAddr) -> Option<ClientHandle> {
        self.get_client(addr).or_else(|| {
            self.clients
                .borrow()
                .iter()
                .find(|(_, (_, s))| s.ips.contains(&addr.ip()))
                .map(|(k, _)| k as ClientHandle)
        })
    }

    /// find an active client by its address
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
        self.get_pos(handle)
            .map(|(pos, range)| self.overlapping_at(handle, pos, range))
            .unwrap_or_default()
    }

    /// get the active clients that would overlap the given one at another place
    pub(crate) fn overlapping_at(
        &self,
        handle: ClientHandle,
        pos: Position,
        range: EdgeRange,
    ) -> Vec<ClientHandle> {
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
            // may be another device
            s.fingerprint = None;
            s.new_fingerprint = None;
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
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        self.set_placement_at(handle, pos, range, now)
    }

    fn set_placement_at(
        &self,
        handle: ClientHandle,
        pos: Position,
        range: EdgeRange,
        now: u64,
    ) -> bool {
        if self.get_pos(handle) == Some((pos, range)) {
            return false;
        }
        let latest = self.latest_placement.get().max(self.placed_at(handle));
        let time = now.max(latest + 1).min(MAX_PLACEMENT_TIME);
        self.latest_placement.set(time);
        // still has to be sent
        self.place(handle, Placement { pos, range, time }, None)
    }

    /// Whether a placement sent by the client is newer than the one of this device.
    pub(crate) fn is_newer_placement(&self, handle: ClientHandle, time: u64) -> bool {
        if time > MAX_PLACEMENT_TIME {
            log::warn!("client {handle}: ignoring placement with invalid time {time}");
            return false;
        }
        self.latest_placement
            .set(self.latest_placement.get().max(time));
        time > self.placed_at(handle)
    }

    /// Like [`Self::set_placement`], for a placement sent by the client.
    /// It is not sent back.
    pub(crate) fn apply_placement(&self, handle: ClientHandle, placement: Placement) -> bool {
        self.place(handle, placement, Some(PlacementReply::Applied))
    }

    /// the placement that the client at the given address doesn't know yet
    pub(crate) fn unsent_placement(
        &self,
        handle: ClientHandle,
        addr: SocketAddr,
    ) -> Option<Placement> {
        let clients = self.clients.borrow();
        let (c, s) = clients.get(handle as usize)?;
        // the connection can be older than the client using this handle
        let unsent = c.placed_at != 0 && s.placement_reply.is_none() && s.ips.contains(&addr.ip());
        unsent.then_some(Placement {
            pos: c.pos,
            range: c.range,
            time: c.placed_at,
        })
    }

    /// Whether to connect for sending the placement. Inactive clients get it
    /// with the first connection after they are activated.
    pub(crate) fn has_unsent_placement(&self, handle: ClientHandle) -> bool {
        self.clients
            .borrow()
            .get(handle as usize)
            .is_some_and(|(c, s)| s.active && c.placed_at != 0 && s.placement_reply.is_none())
    }

    pub(crate) fn set_placement_reply(
        &self,
        handle: ClientHandle,
        time: u64,
        reply: PlacementReply,
    ) {
        // it may have been moved again in the meantime
        if self.placed_at(handle) == time {
            self.update_connection(handle, |s| s.placement_reply = Some(reply));
        }
    }

    fn placed_at(&self, handle: ClientHandle) -> u64 {
        self.clients
            .borrow()
            .get(handle as usize)
            .map_or(0, |(c, _)| c.placed_at)
    }

    fn place(
        &self,
        handle: ClientHandle,
        Placement { pos, range, time }: Placement,
        reply: Option<PlacementReply>,
    ) -> bool {
        match self.clients.borrow_mut().get_mut(handle as usize) {
            Some((c, s)) => {
                c.placed_at = time;
                s.placement_reply = reply;
                if (c.pos, c.range) == (pos, range) {
                    return false;
                }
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

    pub(crate) fn set_fingerprint(&self, handle: ClientHandle, fingerprint: String) {
        self.update_connection(handle, |s| s.fingerprint = Some(fingerprint));
    }

    /// the only fingerprint to accept when connecting, if it is known
    pub(crate) fn fingerprint(&self, handle: ClientHandle) -> Option<String> {
        self.clients
            .borrow()
            .get(handle as usize)
            .and_then(|(_, s)| s.fingerprint.clone())
    }

    pub(crate) fn trust_fingerprint(&self, handle: ClientHandle, fingerprint: String) {
        self.update_connection(handle, |s| {
            s.fingerprint = Some(fingerprint);
            s.new_fingerprint = None;
            s.connect_error = None;
        });
    }

    pub(crate) fn set_connect_error(&self, handle: ClientHandle, error: Option<String>) {
        self.update_connection(handle, |s| {
            s.connect_error = error;
            s.new_fingerprint = None;
        });
    }

    /// The device that answered is not the expected one.
    pub(crate) fn set_new_fingerprint(&self, handle: ClientHandle, fingerprint: String) {
        self.update_connection(handle, |s| s.new_fingerprint = Some(fingerprint));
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

    const HALF: (f64, f64) = (0., 0.5);

    fn range((start, end): (f64, f64)) -> EdgeRange {
        EdgeRange::new(start, end).unwrap()
    }

    /// a client with a known address
    fn add_with_ip(clients: &ClientManager) -> (ClientHandle, SocketAddr) {
        let handle = clients.add_client();
        clients.set_fix_ips(handle, vec![[10, 0, 0, 1].into()]);
        clients.activate_client(handle);
        (handle, ([10, 0, 0, 1], 4242).into())
    }

    #[test]
    fn placements_are_sent_until_answered() {
        let clients = ClientManager::default();
        let (handle, addr) = add_with_ip(&clients);
        // never moved
        assert_eq!(clients.unsent_placement(handle, addr), None);

        clients.set_placement_at(handle, Position::Top, range(HALF), 100);
        let sent = clients.unsent_placement(handle, addr).unwrap();
        assert_eq!((sent.pos, sent.time), (Position::Top, 100));
        // a connection to another device
        let other = ([10, 0, 0, 2], 4242).into();
        assert_eq!(clients.unsent_placement(handle, other), None);

        // reply to an earlier one
        clients.set_placement_reply(handle, 99, PlacementReply::Applied);
        assert!(clients.has_unsent_placement(handle));
        clients.set_placement_reply(handle, 100, PlacementReply::Kept);
        assert!(!clients.has_unsent_placement(handle));

        // nothing changed
        clients.set_placement_at(handle, Position::Top, range(HALF), 200);
        assert!(!clients.has_unsent_placement(handle));
        clients.set_placement_at(handle, Position::Left, range(HALF), 200);
        assert!(clients.has_unsent_placement(handle));
    }

    #[test]
    fn the_latest_placement_is_used() {
        let clients = ClientManager::default();
        let (handle, addr) = add_with_ip(&clients);
        clients.set_placement_at(handle, Position::Top, range(HALF), 100);
        assert!(!clients.is_newer_placement(handle, 99));
        assert!(!clients.is_newer_placement(handle, 100));
        assert!(clients.is_newer_placement(handle, 500));
        let received = Placement {
            pos: Position::Left,
            range: EdgeRange::FULL,
            time: 500,
        };
        clients.apply_placement(handle, received);
        assert_eq!(
            clients.get_pos(handle),
            Some((received.pos, received.range))
        );
        // not sent back
        assert!(!clients.has_unsent_placement(handle));

        // later than what it replaces, even though this clock is slow
        clients.set_placement_at(handle, Position::Top, range(HALF), 200);
        assert_eq!(clients.unsent_placement(handle, addr).unwrap().time, 501);
        // also if the other placement was not applied
        assert!(clients.is_newer_placement(handle, 900));
        clients.set_placement_at(handle, Position::Left, range(HALF), 300);
        assert_eq!(clients.unsent_placement(handle, addr).unwrap().time, 901);
    }

    #[test]
    fn invalid_placement_times_are_ignored() {
        let clients = ClientManager::default();
        let (handle, addr) = add_with_ip(&clients);
        assert!(!clients.is_newer_placement(handle, u64::MAX));
        assert!(clients.is_newer_placement(handle, MAX_PLACEMENT_TIME));
        clients.set_placement_at(handle, Position::Top, range(HALF), 100);
        let time = clients.unsent_placement(handle, addr).unwrap().time;
        assert_eq!(time, MAX_PLACEMENT_TIME);
    }

    #[test]
    fn inactive_clients_are_found() {
        let clients = ClientManager::default();
        let (inactive, addr) = add_with_ip(&clients);
        clients.deactivate_client(inactive);
        assert_eq!(clients.get_client(addr), None);
        assert_eq!(clients.find_client(addr), Some(inactive));
        let (active, _) = add_with_ip(&clients);
        clients.activate_client(active);
        assert_eq!(clients.find_client(addr), Some(active));
        assert_eq!(clients.find_client(([10, 0, 0, 2], 1).into()), None);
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

    #[test]
    fn new_fingerprints_are_only_used_once_trusted() {
        let clients = ClientManager::default();
        let handle = clients.add_client();
        let state = || clients.get_state(handle).unwrap().1;
        clients.set_fingerprint(handle, "old".into());
        clients.set_connect_error(handle, Some("unexpected".into()));
        clients.set_new_fingerprint(handle, "new".into());
        assert_eq!(clients.fingerprint(handle), Some("old".into()));
        assert_eq!(state().new_fingerprint, Some("new".into()));

        clients.trust_fingerprint(handle, "new".into());
        assert_eq!(clients.fingerprint(handle), Some("new".into()));
        assert_eq!(
            (state().new_fingerprint, state().connect_error),
            (None, None)
        );

        // may be another device
        clients.set_hostname(handle, Some("other".into()));
        assert_eq!(clients.fingerprint(handle), None);
    }
}
