//! The net thread: owns the transport, routes each channel, keeps the people
//! and the level table. It never touches the UI or the project's files (the
//! sync thread does the latter).

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use collab::Lane;
use engine_fs::sync_status::SyncStatusStore;

use crate::health::{Health, SILENT};
use crate::level::{LevelPort, Table};
use crate::link::{Conn, Event, Transport, HOST};
use crate::protocol::{self, Ctrl, Person};
use crate::sync::SyncCmd;
use crate::{LinkState, ShareIn, Shared};

/// Sync messages wait here while a connection has this much unsent.
const SYNC_BACKLOG: usize = 4 << 20;
const HOT: Duration = Duration::from_millis(30);
const BUSY_TICK: Duration = Duration::from_millis(1);
const IDLE_TICK: Duration = Duration::from_millis(5);

pub(crate) enum Cmd {
    Share {
        to: Option<u32>,
        lane: Lane,
        bytes: Vec<u8>,
    },
    LevelOpen(String),
    LevelClose(String),
    LevelSend {
        channel: u16,
        generation: u32,
        to: u32,
        lane: Lane,
        bytes: Vec<u8>,
    },
    SyncOut(u32, Vec<u8>),
    SyncReject(u32, String),
    SyncOpened,
    SyncFailed(String),
    /// Our participant's colour changed.
    Color(u32),
    /// Host: let a participant only look, or edit again.
    ViewOnly {
        id: u32,
        view_only: bool,
    },
    /// Host: the same for those who join from now on.
    NewcomersViewOnly(bool),
    Stop,
}

pub(crate) struct Net {
    shared: Arc<Shared>,
    transport: Box<dyn Transport>,
    host: bool,
    /// Our participant number: 0 as the host, assigned by it otherwise.
    me: u32,
    name: String,
    color: u32,
    key: u64,
    commands: Sender<Cmd>,
    sync: Sender<SyncCmd>,
    /// A participant's connection is up and greeted.
    welcomed: bool,
    /// Host: each connection's participant, once it said hello.
    conns: HashMap<Conn, Option<u32>>,
    by_id: HashMap<u32, Conn>,
    keys: HashMap<u64, u32>,
    next_id: u32,
    /// Also who may only look, by participant number (which stays with `key`).
    table: Table,
    /// A participant: the host's choice for us, for the status store.
    view_only: bool,
    store: Arc<SyncStatusStore>,
    /// Host: how each participant's connection is doing.
    health: Health,
    /// A participant: when the host last asked.
    host_asked: Instant,
    backlog: HashMap<Conn, VecDeque<Vec<u8>>>,
    stopping: bool,
}

pub(crate) struct NetArgs {
    pub shared: Arc<Shared>,
    pub transport: Box<dyn Transport>,
    pub host: bool,
    pub name: String,
    pub color: u32,
    pub key: u64,
    pub commands: Sender<Cmd>,
    pub sync: Sender<SyncCmd>,
    pub store: Arc<SyncStatusStore>,
}

impl Net {
    pub fn new(args: NetArgs) -> Self {
        let NetArgs {
            shared,
            transport,
            host,
            name,
            color,
            key,
            commands,
            sync,
            store,
        } = args;
        let net = Self {
            shared,
            transport,
            host,
            me: 0,
            name,
            color,
            key,
            commands,
            sync,
            welcomed: false,
            conns: HashMap::new(),
            by_id: HashMap::new(),
            keys: HashMap::new(),
            next_id: 1,
            table: Table::default(),
            view_only: false,
            store,
            health: Health::new(Instant::now()),
            host_asked: Instant::now(),
            backlog: HashMap::new(),
            stopping: false,
        };
        if host {
            let me = Person {
                id: 0,
                name: net.name.clone(),
                color: net.color,
                connected: true,
                view_only: false,
                lag_ms: None,
                stalled: false,
            };
            net.shared.update(|s| {
                s.me = 0;
                s.people = vec![me];
            });
        }
        net
    }

    pub fn run(mut self, commands: Receiver<Cmd>, ctx: &editor_task_queue::TaskContext) {
        let mut events = Vec::new();
        let mut hot_until = Instant::now();
        while !self.stopping && !ctx.is_cancelled() {
            ctx.heartbeat();
            let tick = if Instant::now() < hot_until {
                BUSY_TICK
            } else {
                IDLE_TICK
            };
            match commands.recv_timeout(tick) {
                Ok(cmd) => {
                    hot_until = Instant::now() + HOT;
                    self.command(cmd);
                    for _ in 0..1024 {
                        match commands.try_recv() {
                            Ok(cmd) => self.command(cmd),
                            Err(_) => break,
                        }
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            self.transport.poll(&mut events);
            if !events.is_empty() {
                hot_until = Instant::now() + HOT;
            }
            for event in events.drain(..) {
                self.event(event);
            }
            self.flush_backlog();
            self.watch_health(Instant::now());
        }
        self.finish();
    }

    fn finish(&mut self) {
        if !self.host && self.welcomed {
            self.send(HOST, Lane::Reliable, &protocol::ctrl(&Ctrl::Bye));
        }
        // Let what is queued (the goodbye) leave.
        let mut events = Vec::new();
        self.transport.poll(&mut events);
        for held in self.shared.levels.lock().values_mut() {
            held.close();
        }
        let _ = self.sync.send(SyncCmd::Stop);
    }

    fn send(&mut self, conn: Conn, lane: Lane, bytes: &[u8]) {
        self.transport.send(conn, lane, bytes);
    }

    fn send_to(&mut self, participant: u32, lane: Lane, bytes: &[u8]) {
        let conn = if self.host {
            self.by_id.get(&participant).copied()
        } else {
            Some(HOST)
        };
        if let Some(conn) = conn {
            self.send(conn, lane, bytes);
        }
    }

    fn broadcast(&mut self, lane: Lane, bytes: &[u8]) {
        let conns: Vec<Conn> = self.by_id.values().copied().collect();
        for conn in conns {
            self.send(conn, lane, bytes);
        }
    }

    fn command(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Share { to, lane, bytes } => {
                let frame = protocol::framed(protocol::CH_SHARE, &bytes);
                match to {
                    Some(to) => self.send_to(to, lane, &frame),
                    None if self.host => self.broadcast(lane, &frame),
                    None if self.welcomed => self.send(HOST, lane, &frame),
                    None => {}
                }
            }
            Cmd::LevelOpen(path) => {
                if self.host {
                    // Told even when nothing changed: a new lease waits for it.
                    self.table.open(&path, 0);
                    self.notify_level(&path);
                } else if self.welcomed {
                    self.send(
                        HOST,
                        Lane::Reliable,
                        &protocol::ctrl(&Ctrl::LevelOpen { path }),
                    );
                }
            }
            Cmd::LevelClose(path) => {
                if self.host {
                    if self.table.close(&path, 0) {
                        self.notify_level(&path);
                    }
                } else if self.welcomed {
                    self.send(
                        HOST,
                        Lane::Reliable,
                        &protocol::ctrl(&Ctrl::LevelClose { path }),
                    );
                }
            }
            Cmd::LevelSend {
                channel,
                generation,
                to,
                lane,
                bytes,
            } => {
                if self.host {
                    self.route_level(0, channel, generation, to, lane, &bytes);
                } else if self.welcomed {
                    self.send(
                        HOST,
                        lane,
                        &protocol::level_frame(channel, generation, to, &bytes, lane),
                    );
                }
            }
            Cmd::SyncOut(peer, bytes) => {
                let conn = if self.host {
                    self.by_id.get(&peer).copied()
                } else {
                    self.welcomed.then_some(HOST)
                };
                if let Some(conn) = conn {
                    self.backlog
                        .entry(conn)
                        .or_default()
                        .push_back(protocol::framed(protocol::CH_SYNC, &bytes));
                }
                self.flush_backlog();
            }
            Cmd::SyncReject(peer, why) => {
                tracing::warn!("session: dropping participant {peer}: {why}");
                let conn = if self.host {
                    self.by_id.get(&peer).copied()
                } else {
                    Some(HOST)
                };
                if let Some(conn) = conn {
                    self.transport.kick(conn);
                    self.event(Event::Down(conn));
                }
            }
            Cmd::SyncOpened => {
                // Opening the project began the store anew.
                self.store.set_view_only(self.view_only);
                self.shared.update(|s| s.sync_open = true);
            }
            Cmd::SyncFailed(why) => self.fail(why),
            Cmd::Color(color) => {
                // Also what the next hello says.
                self.color = color;
                if self.host {
                    self.recolor(0, color);
                } else if self.welcomed {
                    self.send(
                        HOST,
                        Lane::Reliable,
                        &protocol::ctrl(&Ctrl::Color { color }),
                    );
                }
            }
            Cmd::ViewOnly { id, view_only } => {
                if self.host && id != 0 {
                    self.set_view_only(id, view_only);
                }
            }
            Cmd::NewcomersViewOnly(view_only) => {
                if self.host {
                    self.shared.update(|s| s.newcomers_view_only = view_only);
                }
            }
            Cmd::Stop => self.stopping = true,
        }
    }

    fn fail(&mut self, why: String) {
        tracing::warn!("session: {why}");
        self.shared.update(|s| {
            s.link = LinkState::Failed;
            s.error = Some(why);
        });
    }

    fn flush_backlog(&mut self) {
        for (conn, queue) in &mut self.backlog {
            while !queue.is_empty() && self.transport.queued(*conn) < SYNC_BACKLOG {
                if let Some(frame) = queue.pop_front() {
                    self.transport.send(*conn, Lane::Reliable, &frame);
                }
            }
        }
    }

    fn event(&mut self, event: Event) {
        match event {
            Event::Up(conn) => {
                if self.host {
                    self.conns.insert(conn, None);
                } else {
                    let hello = Ctrl::Hello {
                        protocol: protocol::PROTOCOL,
                        name: self.name.clone(),
                        color: self.color,
                        key: self.key,
                    };
                    self.send(HOST, Lane::Reliable, &protocol::ctrl(&hello));
                }
            }
            Event::Down(conn) => {
                self.backlog.remove(&conn);
                if self.host {
                    if let Some(Some(id)) = self.conns.remove(&conn) {
                        self.participant_left(id);
                    }
                } else {
                    self.host_lost();
                }
            }
            Event::Frame(conn, bytes) => {
                let Some((&channel, body)) = bytes.split_first() else {
                    return;
                };
                if self.host {
                    self.host_frame(conn, channel, body);
                } else {
                    self.guest_frame(channel, body);
                }
            }
            Event::Failed(why) => {
                if !self.host {
                    self.host_lost();
                }
                self.fail(why);
            }
        }
    }

    /// The host asks everybody and tells how they answer; a participant
    /// notices a host that has stopped asking.
    fn watch_health(&mut self, now: Instant) {
        if self.host {
            if let Some(stamp) = self.health.ask(now) {
                let message = protocol::ctrl(&Ctrl::Ping { stamp });
                self.broadcast(Lane::Reliable, &message);
                let mut people = self.people();
                if self.health.update(&mut people, now) {
                    self.publish_people(people);
                }
            }
        } else if self.welcomed {
            self.mark_host(now.duration_since(self.host_asked) >= SILENT);
        }
    }

    /// A participant: whether the host's row says it is not responding.
    fn mark_host(&mut self, stalled: bool) {
        let mut people = self.people();
        let host = people.iter_mut().find(|p| p.id == 0);
        if let Some(host) = host.filter(|p| p.stalled != stalled) {
            host.stalled = stalled;
            self.shared.update(|s| s.people = people);
        }
    }

    fn people(&self) -> Vec<Person> {
        self.shared.status.lock().people.clone()
    }

    fn publish_people(&mut self, people: Vec<Person>) {
        let message = protocol::ctrl(&Ctrl::People {
            people: people.clone(),
        });
        self.shared.update(|s| s.people = people);
        self.broadcast(Lane::Reliable, &message);
    }

    fn participant_left(&mut self, id: u32) {
        self.by_id.remove(&id);
        self.health.left(id);
        let _ = self.sync.send(SyncCmd::Disconnect { peer: id });
        self.shared.share_in(ShareIn::Left(id));
        for path in self.table.held_by(id) {
            if self.table.close(&path, id) {
                self.notify_level(&path);
            }
        }
        let mut people = self.people();
        people.retain(|p| p.id != id);
        self.publish_people(people);
    }

    fn host_lost(&mut self) {
        let was = std::mem::take(&mut self.welcomed);
        if was {
            let _ = self.sync.send(SyncCmd::Disconnect { peer: 0 });
            self.shared.share_in(ShareIn::Left(0));
        }
        self.backlog.clear();
        for held in self.shared.levels.lock().values_mut() {
            held.close();
        }
        self.shared.update(|s| {
            s.link = LinkState::Reconnecting;
            s.people.clear();
        });
    }

    fn unique_name(&self, wanted: &str, id: u32) -> String {
        let taken = self.people();
        let free = |name: &str| !taken.iter().any(|p| p.id != id && p.name == name);
        let mut name = wanted.to_string();
        let mut n = 2;
        while !free(&name) {
            name = format!("{wanted} {n}");
            n += 1;
        }
        name
    }

    /// `wanted`, or a free colour of the palette when another participant has it:
    /// a colour names a person in the viewport.
    fn free_color(&self, wanted: u32, id: u32) -> u32 {
        let taken: Vec<u32> = self
            .people()
            .iter()
            .filter(|p| p.id != id)
            .map(|p| p.color)
            .collect();
        if !taken.contains(&wanted) {
            return wanted;
        }
        let mut palette = pulsar_settings::editor::multiuser::COLORS
            .iter()
            .map(|c| c.2);
        palette.find(|c| !taken.contains(c)).unwrap_or(wanted)
    }

    /// Host: give `id` the colour it asked for, if nobody else has it.
    fn recolor(&mut self, id: u32, wanted: u32) {
        let color = self.free_color(wanted, id);
        let mut people = self.people();
        if let Some(person) = people.iter_mut().find(|p| p.id == id) {
            person.color = color;
            self.publish_people(people);
        }
    }

    /// Host: `id` may only look, or may edit again.
    fn set_view_only(&mut self, id: u32, view_only: bool) {
        let mut people = self.people();
        let Some(person) = people.iter_mut().find(|p| p.id == id) else {
            return;
        };
        person.view_only = view_only;
        let moved = self.table.set_view_only(id, view_only);
        // Before the participant hears of it, so what they send next is judged
        // by it.
        let _ = self.sync.send(SyncCmd::ViewOnly {
            peer: id,
            view_only,
        });
        self.publish_people(people);
        for path in moved {
            self.notify_level(&path);
        }
    }

    /// A participant: take the host's choice for us from the people list.
    fn follow_view_only(&mut self, people: &[Person]) {
        if let Some(me) = people.iter().find(|p| p.id == self.me) {
            self.view_only = me.view_only;
            self.store.set_view_only(me.view_only);
        }
    }

    fn host_frame(&mut self, conn: Conn, channel: u8, body: &[u8]) {
        let Some(&id) = self.conns.get(&conn) else {
            return;
        };
        if channel == protocol::CH_CTRL {
            let Ok(message) = serde_json::from_slice::<Ctrl>(body) else {
                return;
            };
            match (message, id) {
                (
                    Ctrl::Hello {
                        protocol: theirs,
                        name,
                        color,
                        key,
                    },
                    None,
                ) => self.greet(conn, theirs, &name, color, key),
                (Ctrl::LevelOpen { path }, Some(id)) if protocol::valid_level_path(&path) => {
                    self.table.open(&path, id);
                    self.notify_level(&path);
                }
                (Ctrl::LevelClose { path }, Some(id)) => {
                    if self.table.close(&path, id) {
                        self.notify_level(&path);
                    }
                }
                (Ctrl::Color { color }, Some(id)) => self.recolor(id, color),
                (Ctrl::Pong { stamp }, Some(id)) => {
                    self.health.answered(id, stamp, Instant::now());
                }
                (Ctrl::Bye, _) => {
                    self.transport.kick(conn);
                    self.event(Event::Down(conn));
                }
                _ => {}
            }
            return;
        }
        let Some(id) = id else { return };
        match channel {
            protocol::CH_SYNC => {
                let _ = self.sync.send(SyncCmd::Receive {
                    peer: id,
                    bytes: body.to_vec(),
                });
            }
            // Shared fields are written by whoever sends the change, so a
            // view-only participant's changes stop here.
            protocol::CH_SHARE
                if self.table.view_only.contains(&id) && protocol::is_share_edit(body) => {}
            protocol::CH_SHARE => self.shared.share_in(ShareIn::Data {
                from: id,
                bytes: body.to_vec(),
            }),
            protocol::CH_LEVEL | protocol::CH_LEVEL_LOSSY => {
                let Some((level, generation, to, payload)) = protocol::level_parts(body) else {
                    return;
                };
                let lane = if channel == protocol::CH_LEVEL_LOSSY {
                    Lane::Lossy
                } else {
                    Lane::Reliable
                };
                self.route_level(id, level, generation, to, lane, payload);
            }
            _ => {}
        }
    }

    fn greet(&mut self, conn: Conn, theirs: u32, name: &str, color: u32, key: u64) {
        if theirs != protocol::PROTOCOL {
            let reason = format!(
                "the host speaks session protocol {}, this editor {theirs}",
                protocol::PROTOCOL
            );
            self.send(
                conn,
                Lane::Reliable,
                &protocol::ctrl(&Ctrl::Reject { reason }),
            );
            return;
        }
        let newcomer = !self.keys.contains_key(&key);
        let id = *self.keys.entry(key).or_insert_with(|| {
            let id = self.next_id;
            self.next_id += 1;
            id
        });
        // Someone who was here before keeps what was chosen for them.
        if newcomer && self.shared.status.lock().newcomers_view_only {
            self.table.set_view_only(id, true);
        }
        let view_only = self.table.view_only.contains(&id);
        // The same participant again, before its old connection timed out.
        if let Some(old) = self.by_id.get(&id).copied() {
            self.transport.kick(old);
            self.conns.remove(&old);
            self.participant_left(id);
        }
        let name = self.unique_name(&protocol::clean_name(name), id);
        let color = self.free_color(color, id);
        self.conns.insert(conn, Some(id));
        self.by_id.insert(id, conn);
        let mut people = self.people();
        people.retain(|p| p.id != id);
        people.push(Person {
            id,
            name,
            color,
            connected: true,
            view_only,
            lag_ms: None,
            stalled: false,
        });
        self.health.joined(id, Instant::now());
        let welcome = Ctrl::Welcome {
            id,
            people: people.clone(),
        };
        self.send(conn, Lane::Reliable, &protocol::ctrl(&welcome));
        let _ = self.sync.send(SyncCmd::Connect {
            peer: id,
            authority: false,
            view_only,
        });
        self.publish_people(people);
        self.shared.share_in(ShareIn::Joined(id));
    }

    fn guest_frame(&mut self, channel: u8, body: &[u8]) {
        match channel {
            protocol::CH_CTRL => {
                let Ok(message) = serde_json::from_slice::<Ctrl>(body) else {
                    return;
                };
                match message {
                    Ctrl::Welcome { id, people } => self.welcomed_as(id, people),
                    Ctrl::People { people } => {
                        self.follow_view_only(&people);
                        self.shared.update(|s| s.people = people);
                    }
                    Ctrl::Ping { stamp } => {
                        self.host_asked = Instant::now();
                        self.mark_host(false);
                        let answer = protocol::ctrl(&Ctrl::Pong { stamp });
                        self.send(HOST, Lane::Reliable, &answer);
                    }
                    Ctrl::Level {
                        path,
                        channel,
                        generation,
                        authority,
                        members,
                    } => self.apply_level(&path, channel, generation, authority, members),
                    Ctrl::Reject { reason } => {
                        self.transport.kick(HOST);
                        self.fail(reason);
                        self.stopping = true;
                    }
                    _ => {}
                }
            }
            protocol::CH_SYNC => {
                let _ = self.sync.send(SyncCmd::Receive {
                    peer: 0,
                    bytes: body.to_vec(),
                });
            }
            protocol::CH_SHARE => self.shared.share_in(ShareIn::Data {
                from: 0,
                bytes: body.to_vec(),
            }),
            protocol::CH_LEVEL | protocol::CH_LEVEL_LOSSY => {
                let Some((channel, generation, source, payload)) = protocol::level_parts(body)
                else {
                    return;
                };
                let port = self.port_of(channel, generation);
                if let Some(port) = port {
                    port.push(source, payload.to_vec());
                }
            }
            _ => {}
        }
    }

    fn welcomed_as(&mut self, id: u32, people: Vec<Person>) {
        self.me = id;
        self.welcomed = true;
        self.host_asked = Instant::now();
        self.follow_view_only(&people);
        self.shared.update(|s| {
            s.me = id;
            s.people = people;
            s.link = LinkState::Connected;
            s.error = None;
        });
        let _ = self.sync.send(SyncCmd::Connect {
            peer: 0,
            authority: true,
            view_only: false,
        });
        self.shared.share_in(ShareIn::Joined(0));
        let open: Vec<String> = self.shared.levels.lock().keys().cloned().collect();
        for path in open {
            self.send(
                HOST,
                Lane::Reliable,
                &protocol::ctrl(&Ctrl::LevelOpen { path }),
            );
        }
    }

    fn port_of(&self, channel: u16, generation: u32) -> Option<Arc<LevelPort>> {
        let levels = self.shared.levels.lock();
        levels
            .values()
            .find(|h| h.channel == channel && h.generation == generation)
            .and_then(|h| h.port.clone())
    }

    /// Host: deliver a level frame from `source`. The authority's frames go to
    /// `to`; everyone else's go to the authority.
    fn route_level(
        &mut self,
        source: u32,
        channel: u16,
        generation: u32,
        to: u32,
        lane: Lane,
        payload: &[u8],
    ) {
        let Some(entry) = self.table.by_channel(channel) else {
            return;
        };
        if entry.generation != generation || !entry.members.contains(&source) {
            return;
        }
        let to = if source == entry.authority {
            to
        } else {
            entry.authority
        };
        if !entry.members.contains(&to) {
            return;
        }
        if to == 0 {
            if let Some(port) = self.port_of(channel, generation) {
                port.push(source, payload.to_vec());
            }
        } else {
            self.send_to(
                to,
                lane,
                &protocol::level_frame(channel, generation, source, payload, lane),
            );
        }
    }

    /// Host: tell everyone holding `path` who holds it.
    fn notify_level(&mut self, path: &str) {
        let Some(entry) = self.table.levels.get(path) else {
            return;
        };
        let (channel, generation, authority) = (entry.channel, entry.generation, entry.authority);
        let members: Vec<u32> = entry.members.iter().copied().collect();
        let message = protocol::ctrl(&Ctrl::Level {
            path: path.to_string(),
            channel,
            generation,
            authority,
            members: members.clone(),
        });
        for &member in &members {
            if member == 0 {
                self.apply_level(path, channel, generation, authority, members.clone());
            } else {
                self.send_to(member, Lane::Reliable, &message);
            }
        }
    }

    fn apply_level(
        &mut self,
        path: &str,
        channel: u16,
        generation: u32,
        authority: u32,
        members: Vec<u32>,
    ) {
        {
            let mut levels = self.shared.levels.lock();
            let Some(held) = levels.get_mut(path) else {
                return;
            };
            if held.port.is_none() || held.channel != channel || held.generation != generation {
                held.close();
                held.port = Some(LevelPort::new(channel, generation, self.commands.clone()));
            } else if let Some(port) = &held.port {
                for gone in held.members.iter().filter(|m| !members.contains(m)) {
                    port.left(*gone);
                }
            }
            held.channel = channel;
            held.generation = generation;
            held.authority = authority;
            held.members = members;
        }
        self.shared.changed();
    }
}
