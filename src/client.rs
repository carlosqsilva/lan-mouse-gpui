use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    net::{IpAddr, SocketAddr},
    rc::Rc,
    time::{SystemTime, UNIX_EPOCH},
};

use slab::Slab;
use tokio::sync::Notify;

use lan_mouse_ipc::{
    ClientConfig, ClientHandle, ClientState, DisplayGeometry, EdgeRange, PlacementReply, Position,
};

use crate::{config::ConfigClient, layout};

#[derive(Clone, Default)]
pub struct ClientManager {
    clients: Rc<RefCell<Slab<(ClientConfig, ClientState)>>>,
    changes: Rc<Changes>,
    /// Latest time of any placement, including those of other devices. Later
    /// changes get a later time, even if the clock of this device is slow.
    latest_placement: Rc<Cell<u64>>,
    /// displays of this device, empty until they are known
    displays: Rc<RefCell<Vec<DisplayGeometry>>>,
    /// Time of the arrangement that each client answered. Not saved, as it
    /// doesn't matter if a client gets the same one again.
    answered: Rc<RefCell<HashMap<ClientHandle, u64>>>,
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

/// An arrangement of all devices, from the view of the receiving one.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Arrangement {
    /// see [`ClientConfig::arranged_at`]
    pub(crate) time: u64,
    /// the device that was arranged
    pub(crate) sender: layout::Place,
    /// the others, by their fingerprint
    pub(crate) others: Vec<(FingerprintId, layout::Place)>,
}

/// first bytes of a fingerprint
pub(crate) type FingerprintId = [u8; 16];

fn fingerprint_id(fingerprint: &str) -> Option<FingerprintId> {
    let mut id = FingerprintId::default();
    let mut bytes = fingerprint.split(':');
    for byte in &mut id {
        *byte = u8::from_str_radix(bytes.next()?, 16).ok()?;
    }
    Some(id)
}

/// what happened to an arrangement sent by a client
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ArrangementResult {
    /// it was applied, these clients have to be captured at another place
    Applied(Vec<ClientHandle>),
    /// the one of this device is at least as new
    Outdated,
    /// these clients are not part of it and in the way
    Kept(Vec<ClientHandle>),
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
            arranged_at: config_client.arranged_at,
            bounds: config_client.bounds,
            cmd: config_client.enter_hook,
            leave_cmd: config_client.leave_hook,
            clipboard: config_client.clipboard,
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

    /// see [`ClientConfig::clipboard`]
    pub(crate) fn shares_clipboard(&self, handle: ClientHandle) -> bool {
        self.clients
            .borrow()
            .get(handle as usize)
            .is_some_and(|(c, _)| c.clipboard)
    }

    /// see [`ClientConfig::clipboard`]
    pub(crate) fn set_clipboard(&self, handle: ClientHandle, clipboard: bool) {
        if let Some((c, _)) = self.clients.borrow_mut().get_mut(handle as usize) {
            c.clipboard = clipboard;
        }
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
        // the handle may be used again
        self.answered.borrow_mut().remove(&client);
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
        let latest = self
            .latest_placement
            .get()
            .max(self.latest_time(|_, _| true));
        let time = now.max(latest + 1).min(MAX_PLACEMENT_TIME);
        self.latest_placement.set(time);
        // still has to be sent
        self.place(handle, Placement { pos, range, time }, None)
    }

    /// Whether a placement sent by the client is newer than the one of this device.
    pub(crate) fn is_newer_placement(&self, handle: ClientHandle, time: u64) -> bool {
        self.is_valid_time(handle, time) && time > self.placed_at(handle)
    }

    /// Changes of this device get a later time from now on.
    fn is_valid_time(&self, handle: ClientHandle, time: u64) -> bool {
        if time > MAX_PLACEMENT_TIME {
            log::warn!("client {handle}: ignoring placement with invalid time {time}");
            return false;
        }
        self.latest_placement
            .set(self.latest_placement.get().max(time));
        true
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

    pub(crate) fn set_local_displays(&self, displays: Vec<DisplayGeometry>) {
        self.displays.replace(displays);
    }

    /// Must be called after a client was moved or activated. If it was moved, the
    /// arrangement of this device becomes the latest one for all active clients.
    pub(crate) fn share_arrangement(&self) {
        let time = self.latest_time(|_, s| s.active);
        for (_, (c, _)) in self
            .clients
            .borrow_mut()
            .iter_mut()
            .filter(|(_, (_, s))| s.active)
        {
            c.arranged_at = time;
        }
    }

    /// Time of the last arrangement that was shared or received, 0 if there was
    /// none. Placements of versions that didn't share it don't count, as they
    /// may not match those of other devices.
    fn arranged_at(&self) -> u64 {
        self.clients
            .borrow()
            .iter()
            .filter(|(_, (_, s))| s.active)
            .map(|(_, (c, _))| c.arranged_at)
            .max()
            .unwrap_or_default()
    }

    /// time of the last change of the given clients, 0 if there was none
    fn latest_time(&self, filter: impl Fn(&ClientConfig, &ClientState) -> bool) -> u64 {
        self.clients
            .borrow()
            .iter()
            .filter(|(_, (c, s))| filter(c, s))
            .map(|(_, (c, _))| c.placed_at.max(c.arranged_at))
            .max()
            .unwrap_or_default()
    }

    /// Time of the arrangement that a client doesn't know yet.
    pub(crate) fn unsent_arrangement_time(&self, handle: ClientHandle) -> Option<u64> {
        // it can't be calculated without the displays
        let known = !self.displays.borrow().is_empty();
        let active = self.active_clients().contains(&handle);
        let time = self.arranged_at();
        let answered = self.answered.borrow().get(&handle) == Some(&time);
        (known && active && time != 0 && !answered).then_some(time)
    }

    /// The arrangement from the view of the client at the given address, if it
    /// doesn't know it yet.
    pub(crate) fn unsent_arrangement(
        &self,
        handle: ClientHandle,
        addr: SocketAddr,
    ) -> Option<Arrangement> {
        let time = self.unsent_arrangement_time(handle)?;
        let clients = self.get_client_states();
        let clients: Vec<_> = clients.iter().filter(|(_, _, s)| s.active).collect();
        let index = clients.iter().position(|(h, ..)| *h == handle)?;
        // the connection can be older than the client using this handle
        if !clients[index].2.ips.contains(&addr.ip()) {
            return None;
        }
        let places: Vec<_> = clients
            .iter()
            .map(|(_, c, s)| layout_client(c, s))
            .collect();
        let view = layout::view(&self.displays.borrow(), &places, index)?;
        let others = view.others.into_iter();
        Some(Arrangement {
            time,
            sender: view.local,
            others: others
                .filter_map(|(i, place)| {
                    let id = clients[i].2.fingerprint.as_deref().and_then(fingerprint_id);
                    Some((id?, place))
                })
                .collect(),
        })
    }

    pub(crate) fn set_arrangement_reply(
        &self,
        handle: ClientHandle,
        time: u64,
        reply: PlacementReply,
    ) {
        // it may have been changed again in the meantime
        if self.arranged_at() == time {
            self.answered.borrow_mut().insert(handle, time);
            // includes the place of this device
            self.update_connection(handle, |s| s.placement_reply = Some(reply));
        }
    }

    pub(crate) fn is_arranged_after(&self, time: u64) -> bool {
        self.arranged_at() > time
    }

    /// The client has an older arrangement than this device.
    pub(crate) fn resend_arrangement(&self, handle: ClientHandle) {
        self.answered.borrow_mut().remove(&handle);
    }

    /// Applies an arrangement sent by a client, either completely or not at all.
    pub(crate) fn apply_arrangement(
        &self,
        sender: ClientHandle,
        arrangement: Arrangement,
    ) -> ArrangementResult {
        let Arrangement {
            time,
            sender: sender_place,
            others,
        } = arrangement;
        if !self.is_valid_time(sender, time) {
            return ArrangementResult::Outdated;
        }

        let mut clients = self.clients.borrow_mut();
        let mut places = HashMap::from([(sender, sender_place)]);
        for (id, place) in others {
            let known = clients
                .iter()
                .map(|(k, (_, s))| (k as ClientHandle, s))
                .filter(|(k, s)| {
                    !places.contains_key(k)
                        && s.fingerprint.as_deref().and_then(fingerprint_id) == Some(id)
                })
                .max_by_key(|(_, s)| s.active);
            if let Some((handle, _)) = known {
                places.insert(handle, place);
            }
        }

        let times = || {
            places
                .keys()
                .filter_map(|&k| clients.get(k as usize))
                .map(|(c, _)| c.placed_at.max(c.arranged_at))
        };
        if times().any(|t| t > time) || times().all(|t| t == time) {
            return ArrangementResult::Outdated;
        }

        let place_of = |k: usize, c: &ClientConfig| {
            let place = places.get(&(k as ClientHandle));
            place.map_or((c.pos, c.range), |place| (place.pos, place.range))
        };
        let in_the_way: Vec<_> = clients
            .iter()
            .filter(|(k, (c, s))| {
                let (pos, range) = place_of(*k, c);
                let is_included = places.contains_key(&(*k as ClientHandle));
                s.active
                    && clients.iter().any(|(other, (c, s))| {
                        let (other_pos, other_range) = place_of(other, c);
                        // if both are included, the arrangement is invalid
                        let is_other_included = places.contains_key(&(other as ClientHandle));
                        other != *k
                            && s.active
                            && is_other_included
                            && (!is_included || other < *k)
                            && other_pos == pos
                            && other_range.overlaps(&range)
                    })
            })
            .map(|(k, _)| k as ClientHandle)
            .collect();
        if !in_the_way.is_empty() {
            return ArrangementResult::Kept(in_the_way);
        }

        let mut moved = vec![];
        for (&handle, place) in &places {
            let Some((c, s)) = clients.get_mut(handle as usize) else {
                continue;
            };
            c.arranged_at = time;
            c.bounds = Some(place.bounds);
            // the other devices are told by the sender
            s.placement_reply = Some(PlacementReply::Applied);
            if (c.pos, c.range) != (place.pos, place.range) {
                log::info!(
                    "update placement {handle}: {}, {} -> {}, {}",
                    c.pos,
                    c.range,
                    place.pos,
                    place.range
                );
                c.placed_at = time;
                (c.pos, c.range) = (place.pos, place.range);
                if s.active {
                    moved.push(handle);
                }
            }
        }
        moved.sort_unstable();
        self.changes.handles.borrow_mut().extend(places.keys());
        self.changes.notify.notify_one();
        self.answered
            .borrow_mut()
            .extend(places.keys().map(|&handle| (handle, time)));
        ArrangementResult::Applied(moved)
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
                c.bounds = layout::moved(&self.displays.borrow(), layout_client(c, s), pos, range);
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

    /// whether the client told its version, which v0.11.0 doesn't
    pub(crate) fn has_peer_commit(&self, handle: ClientHandle) -> bool {
        self.clients
            .borrow()
            .get(handle as usize)
            .is_some_and(|(_, s)| s.peer_commit.is_some())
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

fn layout_client<'a>(config: &ClientConfig, state: &'a ClientState) -> layout::Client<'a> {
    layout::Client {
        pos: config.pos,
        range: config.range,
        bounds: config.bounds,
        displays: &state.displays,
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

    /// Computers that all have each other as clients.
    /// The second value is the time of the last change.
    struct Devices(Vec<ClientManager>, Cell<u64>);

    impl Devices {
        fn ip(device: usize) -> IpAddr {
            [10, 0, 0, device as u8].into()
        }

        fn fingerprint(device: usize) -> String {
            vec![format!("{device:02X}"); 32].join(":")
        }

        fn new(sizes: &[(u32, u32)]) -> Self {
            let displays = |device: usize| {
                let (width, height) = sizes[device];
                vec![DisplayGeometry {
                    x: 0,
                    y: 0,
                    width,
                    height,
                }]
            };
            let devices = 0..sizes.len();
            let managers = devices.clone().map(|device| {
                let clients = ClientManager::default();
                clients.set_local_displays(displays(device));
                for other in devices.clone().filter(|&other| other != device) {
                    let handle = clients.add_client();
                    clients.set_fix_ips(handle, vec![Self::ip(other)]);
                    clients.set_fingerprint(handle, Self::fingerprint(other));
                    clients.set_displays(handle, displays(other));
                }
                clients
            });
            Self(managers.collect(), Cell::new(1000))
        }

        fn handle(&self, device: usize, other: usize) -> ClientHandle {
            let addr = (Self::ip(other), 4242).into();
            self.0[device].find_client(addr).unwrap()
        }

        fn place(&self, device: usize, other: usize) -> (Position, EdgeRange) {
            let handle = self.handle(device, other);
            self.0[device].get_pos(handle).unwrap()
        }

        fn activate_all(&self) {
            for clients in &self.0 {
                for client in clients.registered_clients() {
                    clients.activate_client(client);
                }
            }
        }

        /// moves `other` on the given device, without telling anyone
        fn arrange(&self, device: usize, other: usize, pos: Position, range: EdgeRange) {
            let handle = self.handle(device, other);
            self.1.set(self.1.get() + 1);
            self.0[device].set_placement_at(handle, pos, range, self.1.get());
            self.0[device].activate_client(handle);
            self.0[device].share_arrangement();
        }

        /// what a device would send to another one now
        fn unsent(&self, from: usize, to: usize) -> Option<Arrangement> {
            let addr = (Self::ip(to), 4242).into();
            self.0[from].unsent_arrangement(self.handle(from, to), addr)
        }

        fn send(&self, from: usize, to: usize) -> Option<ArrangementResult> {
            let arrangement = self.unsent(from, to)?;
            let time = arrangement.time;
            let result = self.0[to].apply_arrangement(self.handle(to, from), arrangement);
            let handle = self.handle(from, to);
            self.0[from].set_arrangement_reply(handle, time, PlacementReply::Applied);
            Some(result)
        }

        /// Exchanges everything. No device must be at the place of another one.
        fn sync(&self) {
            let devices = || 0..self.0.len();
            let pairs = || devices().flat_map(|a| devices().map(move |b| (a, b)));
            for (from, to) in pairs().filter(|(a, b)| a != b) {
                if let Some(ArrangementResult::Kept(clients)) = self.send(from, to) {
                    panic!("{clients:?} are in the way on {to}");
                }
            }
            for (a, b) in pairs().filter(|(a, b)| a != b) {
                assert_eq!(self.unsent(a, b), None, "{a} still has to tell {b}");
                assert!(self.0[a].overlapping(self.handle(a, b)).is_empty());
            }
        }
    }

    fn assert_matching(devices: &Devices, a: usize, b: usize) {
        let ((pos_a, range_a), (pos_b, range_b)) = (devices.place(a, b), devices.place(b, a));
        assert_eq!(pos_a, pos_b.opposite(), "{a} and {b}");
        // the precision depends on how different the sizes are
        let mirrored = range_b.mirrored();
        let difference = |x: f64, y: f64| (x - y).abs();
        assert!(
            difference(range_a.start(), mirrored.start()) < 1e-3
                && difference(range_a.end(), mirrored.end()) < 1e-3,
            "{range_a} != {mirrored}"
        );
    }

    const SIZES: [(u32, u32); 4] = [(1728, 1117), (1600, 1000), (2560, 1440), (1080, 1920)];

    #[test]
    fn all_devices_get_a_matching_arrangement() {
        let devices = Devices::new(&SIZES[..3]);
        for (device, other) in [(1, 0), (1, 2), (2, 0), (2, 1)] {
            let handle = devices.handle(device, other);
            devices.0[device].activate_client(handle);
        }
        devices.arrange(0, 1, Position::Bottom, range((0.325, 1.)));
        devices.arrange(0, 2, Position::Right, EdgeRange::FULL);
        devices.sync();
        assert_eq!(devices.place(1, 0).0, Position::Top);
        assert_eq!(devices.place(2, 0).0, Position::Left);
        // the other two were not touched, but are next to each other now
        assert_eq!(devices.place(1, 2).0, Position::Right);
        // the entire left side belongs to the first device
        assert_eq!(devices.place(2, 1).0, Position::Bottom);
    }

    #[test]
    fn a_device_in_the_way_is_moved_as_well() {
        let devices = Devices::new(&SIZES[..3]);
        devices.arrange(0, 1, Position::Left, EdgeRange::FULL);
        devices.arrange(0, 2, Position::Right, EdgeRange::FULL);
        for (device, other) in [(1, 0), (1, 2), (2, 0), (2, 1)] {
            // all at the left, so only one of them can be active
            devices.0[device].activate_client(devices.handle(device, other));
            let handle = devices.handle(device, other);
            let pos = if other == 0 {
                Position::Left
            } else {
                Position::Right
            };
            devices.0[device].set_placement_at(handle, pos, EdgeRange::FULL, 1);
        }
        // the first device has to be where the third one still is
        assert_eq!(devices.place(1, 2), (Position::Right, EdgeRange::FULL));
        devices.sync();
        assert_eq!(devices.place(1, 0), (Position::Right, EdgeRange::FULL));
        assert_ne!(devices.place(1, 2).0, Position::Right);
    }

    #[test]
    fn a_change_at_one_end_does_not_affect_the_others() {
        let devices = Devices::new(&[(1920, 1080); 3]);
        devices.activate_all();
        // 1 - 0 - 2, arranged in the middle
        devices.arrange(0, 2, Position::Right, EdgeRange::FULL);
        devices.sync();
        // the last device only has a place around the one in the middle
        assert_ne!(devices.place(1, 2).0, Position::Right);

        // the device in the middle is a bit lower, for both of the others
        devices.arrange(1, 0, Position::Right, range((0.1, 1.1)));
        devices.sync();
        assert_eq!(devices.place(0, 2), (Position::Right, range((-0.1, 0.9))));
        devices.arrange(1, 0, Position::Right, EdgeRange::FULL);
        devices.sync();
        assert_eq!(devices.place(0, 2), (Position::Right, EdgeRange::FULL));
        assert_eq!(devices.place(2, 0), (Position::Left, EdgeRange::FULL));
    }

    #[test]
    fn all_devices_agree_after_any_change() {
        // the same numbers each time
        let mut seed = 1u64;
        let mut random = |max: usize| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as usize % max
        };
        for count in [2, 3, 4] {
            let devices = Devices::new(&SIZES[..count]);
            devices.activate_all();
            // a valid start
            for (other, pos) in (1..count).zip([Position::Bottom, Position::Top, Position::Right]) {
                devices.arrange(0, other, pos, EdgeRange::FULL);
            }
            devices.sync();

            let mut changes = 0;
            while changes < 300 {
                let device = random(count);
                let other = (device + 1 + random(count - 1)) % count;
                let pos = [
                    Position::Left,
                    Position::Right,
                    Position::Top,
                    Position::Bottom,
                ][random(4)];
                let length = [0.5, 1., 1.7][random(3)];
                let start = -length + 0.1 + (0.8 + length) * random(1000) as f64 / 1000.;
                let range = range((start, start + length));
                let handle = devices.handle(device, other);
                // the window doesn't allow this
                if !devices.0[device]
                    .overlapping_at(handle, pos, range)
                    .is_empty()
                {
                    continue;
                }
                devices.arrange(device, other, pos, range);
                devices.sync();
                // nothing else moved where the change was made
                assert_eq!(devices.place(device, other), (pos, range));
                assert_matching(&devices, device, other);
                changes += 1;
            }
        }
    }

    #[test]
    fn a_device_that_was_offline_gets_the_latest_arrangement() {
        let devices = Devices::new(&SIZES[..3]);
        devices.activate_all();
        devices.arrange(0, 1, Position::Left, EdgeRange::FULL);
        devices.arrange(0, 2, Position::Right, EdgeRange::FULL);
        devices.sync();

        devices.arrange(0, 1, Position::Top, EdgeRange::FULL);
        devices.send(0, 2);
        // the second device was changed later, but only told the third one
        devices.arrange(1, 0, Position::Left, range(HALF));
        devices.send(1, 2);
        // the third one knows that this is outdated
        devices.0[0].resend_arrangement(devices.handle(0, 2));
        let result = devices.send(0, 2);
        assert_eq!(result, Some(ArrangementResult::Outdated));
        let time = devices.0[0].arranged_at();
        assert!(devices.0[2].is_arranged_after(time));
        devices.0[2].resend_arrangement(devices.handle(2, 0));
        devices.sync();
        assert_eq!(devices.place(1, 0), (Position::Left, range(HALF)));
        assert_matching(&devices, 0, 1);
    }

    #[test]
    fn the_same_arrangement_changes_nothing() {
        let devices = Devices::new(&SIZES[..2]);
        devices.arrange(0, 1, Position::Right, range(HALF));
        devices.0[1].activate_client(devices.handle(1, 0));
        let arrangement = devices.unsent(0, 1).unwrap();
        let apply = || devices.0[1].apply_arrangement(devices.handle(1, 0), arrangement.clone());
        let handle = devices.handle(1, 0);
        assert_eq!(apply(), ArrangementResult::Applied(vec![handle]));
        assert_eq!(apply(), ArrangementResult::Outdated);
        let invalid = Arrangement {
            time: u64::MAX,
            ..arrangement.clone()
        };
        let result = devices.0[1].apply_arrangement(handle, invalid);
        assert_eq!(result, ArrangementResult::Outdated);
    }

    #[test]
    fn devices_unknown_to_the_sender_stay_where_they_are() {
        let devices = Devices::new(&SIZES[..3]);
        for client in devices.0[1].registered_clients() {
            devices.0[1].activate_client(client);
        }
        for (other, pos) in [(0, Position::Top), (2, Position::Right)] {
            let handle = devices.handle(1, other);
            devices.0[1].set_placement_at(handle, pos, EdgeRange::FULL, 1);
        }

        // the third device is not active on the first one, but where it would have to be
        devices.arrange(0, 1, Position::Left, range(HALF));
        let in_the_way = vec![devices.handle(1, 2)];
        let result = devices.send(0, 1);
        assert_eq!(result, Some(ArrangementResult::Kept(in_the_way)));
        assert_eq!(devices.place(1, 0).0, Position::Top);

        devices.arrange(0, 1, Position::Right, EdgeRange::FULL);
        let moved = vec![devices.handle(1, 0)];
        let result = devices.send(0, 1);
        assert_eq!(result, Some(ArrangementResult::Applied(moved)));
        assert_eq!(devices.place(1, 0), (Position::Left, EdgeRange::FULL));
        assert_eq!(devices.place(1, 2), (Position::Right, EdgeRange::FULL));
    }

    #[test]
    fn invalid_arrangements_are_not_applied() {
        let devices = Devices::new(&SIZES[..3]);
        devices.activate_all();
        devices.arrange(0, 1, Position::Left, EdgeRange::FULL);
        devices.arrange(0, 2, Position::Right, EdgeRange::FULL);
        let mut arrangement = devices.unsent(0, 1).unwrap();
        // two devices at the same place
        arrangement.others[0].1 = arrangement.sender;
        let result = devices.0[1].apply_arrangement(devices.handle(1, 0), arrangement);
        assert!(matches!(result, ArrangementResult::Kept(_)));
    }
}
