//! This device's side: sessions of viewers watching or controlling it, and calls from agents, both answered by the
//! app's [`DeviceHost`].
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;
use tokio::runtime::Handle;

use super::outbox::Outbox;
use super::protocol;
use crate::config::{Capability, DeviceInfo};
use crate::error::{Error, Result};
use crate::event::{Event, SessionEvent};
use crate::host::{
    APPROVAL_TIMEOUT, Call, CallAnswer, CancelToken, DeviceHost, FrameSink, FrameTarget, InputEvent, ScreenSize, SessionInfo,
    SessionKind,
};
use crate::net::http::EventSink;
use crate::screen::{DEFAULT_QUALITY, Frame, Rect, ScreenEncoder, write_picture_frame};
use crate::sync::lock;

/// Pictures a viewer has not acknowledged yet; more are left out.
const MAX_IN_FLIGHT: u32 = 2;
/// More remembered rectangles than this: compare the whole screen instead.
const MAX_MISSED_RECTS: usize = 64;
/// The agent stays on the indicator this long after its last call, so it does not flicker between steps.
const AGENT_LINGER: Duration = Duration::from_secs(8);
const AGENT_NAME: &str = "Agent";
const STOPPED_HERE: &str = "The person stopped the agent on the device";

/// Only an explicit, timely "allowed" lets an agent in.
fn approval(answer: Result<CallAnswer>, token: &CancelToken) -> CallAnswer {
    match answer {
        Ok(CallAnswer::Approval(allowed)) => CallAnswer::Approval(allowed && !token.is_cancelled()),
        _ => CallAnswer::Approval(false),
    }
}

#[derive(Clone)]
pub(crate) struct Hosting {
    inner: Arc<HostingInner>,
}

struct HostingInner {
    outbox: Outbox,
    events: EventSink,
    runtime: Handle,
    device: Arc<Mutex<DeviceInfo>>,
    host: Mutex<Option<Arc<dyn DeviceHost>>>,
    sessions: Mutex<HashMap<u32, Arc<Mutex<HostedSession>>>>,
    /// The newest captured frame, for a viewer that was behind or has just come.
    latest: Mutex<Option<OwnedFrame>>,
    calls: Mutex<HashMap<u32, CancelToken>>,
    agent: Mutex<AgentPresence>,
    agent_generation: AtomicU64,
}

#[derive(Default)]
struct AgentPresence {
    running: u32,
    /// Shown on the indicator (calls running, or recently).
    visible: Option<u32>,
}

struct HostedSession {
    from: String,
    control: bool,
    encoder: ScreenEncoder,
    /// The screen size the viewer was told.
    screen: ScreenSize,
    seq: u32,
    acked: u32,
    missed: Missed,
}

/// What changed in frames that were left out.
enum Missed {
    Nothing,
    Rects(Vec<Rect>),
    Everything,
}

impl Missed {
    fn add(&mut self, dirty: Option<&[Rect]>) {
        *self = match (std::mem::replace(self, Missed::Nothing), dirty) {
            (Missed::Everything, _) | (_, None) => Missed::Everything,
            (Missed::Nothing, Some(rects)) => Missed::Rects(rects.to_vec()),
            (Missed::Rects(mut known), Some(rects)) => {
                known.extend_from_slice(rects);
                if known.len() > MAX_MISSED_RECTS { Missed::Everything } else { Missed::Rects(known) }
            }
        };
    }
}

struct OwnedFrame {
    width: u32,
    height: u32,
    bgra: Vec<u8>,
}

impl OwnedFrame {
    fn store(slot: &mut Option<OwnedFrame>, frame: &Frame<'_>) {
        let owned = slot.get_or_insert_with(|| OwnedFrame { width: 0, height: 0, bgra: Vec::new() });
        owned.width = frame.width;
        owned.height = frame.height;
        owned.bgra.clear();
        for y in 0..frame.height {
            owned.bgra.extend_from_slice(frame.row(y, 0, frame.width));
        }
    }

    fn frame<'a>(&'a self, dirty: Option<&'a [Rect]>) -> Frame<'a> {
        Frame { width: self.width, height: self.height, stride: self.width as usize * 4, bgra: &self.bgra, dirty }
    }
}

impl HostedSession {
    fn in_flight(&self) -> u32 {
        self.seq.wrapping_sub(self.acked)
    }

    /// Encodes `frame` with what was missed before it and sends what changed.
    fn send(&mut self, id: u32, frame: &Frame<'_>, outbox: &Outbox) -> Result<()> {
        let size = ScreenSize { width: frame.width, height: frame.height };
        if size != self.screen {
            self.screen = size;
            outbox.send_json(&json!({"t": "session.screen", "session": id, "screen": size}))?;
        }
        let missed = std::mem::replace(&mut self.missed, Missed::Nothing);
        let dirty: Option<Vec<Rect>> = match (missed, frame.dirty) {
            (Missed::Nothing, dirty) => dirty.map(<[Rect]>::to_vec),
            (Missed::Rects(mut rects), Some(dirty)) => {
                rects.extend_from_slice(dirty);
                Some(rects)
            }
            _ => None,
        };
        let Some(rects) = self.encoder.encode(&Frame { dirty: dirty.as_deref(), ..*frame })? else { return Ok(()) };
        self.seq = self.seq.wrapping_add(1);
        outbox.send_binary(write_picture_frame(id, self.seq, &rects))
    }
}

impl FrameTarget for HostingInner {
    fn push(&self, frame: &Frame<'_>) {
        if !frame.is_well_formed() {
            return;
        }
        OwnedFrame::store(&mut lock(&self.latest), frame);
        let sessions: Vec<(u32, Arc<Mutex<HostedSession>>)> = lock(&self.sessions).iter().map(|(id, s)| (*id, s.clone())).collect();
        for (id, session) in sessions {
            let mut session = lock(&session);
            if session.in_flight() >= MAX_IN_FLIGHT {
                session.missed.add(frame.dirty);
                continue;
            }
            // A failed send means the connection is gone; the sessions end with it.
            let _ = session.send(id, frame, &self.outbox);
        }
    }
}

impl Hosting {
    pub(crate) fn new(outbox: Outbox, events: EventSink, runtime: Handle, device: Arc<Mutex<DeviceInfo>>) -> Self {
        Self {
            inner: Arc::new(HostingInner {
                outbox,
                events,
                runtime,
                device,
                host: Mutex::new(None),
                sessions: Mutex::new(HashMap::new()),
                latest: Mutex::new(None),
                calls: Mutex::new(HashMap::new()),
                agent: Mutex::new(AgentPresence::default()),
                agent_generation: AtomicU64::new(0),
            }),
        }
    }

    pub(crate) fn set_host(&self, host: Option<Arc<dyn DeviceHost>>) {
        let previous = std::mem::replace(&mut *lock(&self.inner.host), host);
        if previous.is_some() {
            self.end_everything();
        }
    }

    fn host(&self) -> Option<Arc<dyn DeviceHost>> {
        lock(&self.inner.host).clone()
    }

    /// A viewer asks to open this device.
    pub(crate) fn on_request(&self, session: u32, from: String, control: bool) {
        let this = self.clone();
        self.inner.runtime.spawn_blocking(move || {
            if let Err(e) = this.accept(session, from, control) {
                let _ = this.inner.outbox.send_json(&json!({"t": "session.refuse", "session": session, "reason": e.to_string()}));
            }
        });
    }

    fn accept(&self, id: u32, from: String, control: bool) -> Result<()> {
        let host = self.host().ok_or_else(|| Error::Refused("This device is not sharing its screen".into()))?;
        let device = lock(&self.inner.device).clone();
        if !device.allow_control || !device.caps.contains(&Capability::Screen) {
            return Err(Error::Refused(format!("Allow control is off on {}", device.name)));
        }
        let screen = host.screen()?;
        let control = control && device.caps.contains(&Capability::Input);
        let session = HostedSession {
            from,
            control,
            encoder: ScreenEncoder::new(DEFAULT_QUALITY),
            screen,
            seq: 0,
            acked: 0,
            missed: Missed::Nothing,
        };
        let session = Arc::new(Mutex::new(session));
        let first = {
            let mut sessions = lock(&self.inner.sessions);
            sessions.insert(id, session.clone());
            sessions.len() == 1
        };
        self.inner.outbox.send_json(&json!({"t": "session.accept", "session": id, "screen": screen}))?;
        if first {
            *lock(&self.inner.latest) = None;
            if let Err(e) = host.start_capture(FrameSink::new(self.inner.clone())) {
                lock(&self.inner.sessions).remove(&id);
                let _ = self.inner.outbox.send_json(&json!({"t": "session.close", "session": id}));
                return Err(e);
            }
        } else {
            self.send_latest(id, &session);
        }
        self.tell_sessions();
        Ok(())
    }

    /// Sends the newest frame to a viewer that has room for it.
    fn send_latest(&self, id: u32, session: &Mutex<HostedSession>) {
        let mut session = lock(session);
        if session.in_flight() >= MAX_IN_FLIGHT || matches!(session.missed, Missed::Nothing) && session.seq > 0 {
            return;
        }
        let latest = lock(&self.inner.latest);
        if let Some(frame) = latest.as_ref() {
            let _ = session.send(id, &frame.frame(None), &self.inner.outbox);
        }
    }

    pub(crate) fn on_ack(&self, id: u32, seq: u32, lost: bool) {
        let Some(session) = lock(&self.inner.sessions).get(&id).cloned() else { return };
        let this = self.clone();
        self.inner.runtime.spawn_blocking(move || {
            {
                let mut state = lock(&session);
                if seq.wrapping_sub(state.acked) as i32 > 0 && seq.wrapping_sub(state.seq) as i32 <= 0 {
                    state.acked = seq;
                }
                if lost {
                    state.encoder.reset();
                    state.missed = Missed::Everything;
                }
            }
            this.send_latest(id, &session);
        });
    }

    pub(crate) fn on_input(&self, id: u32, events: Vec<InputEvent>) {
        let allowed = lock(&self.inner.sessions).get(&id).is_some_and(|s| lock(s).control);
        let Some(host) = self.host().filter(|_| allowed) else { return };
        self.inner.runtime.spawn_blocking(move || {
            if let Err(e) = host.input(&events) {
                log::warn!("input on this device failed: {e}");
            }
        });
    }

    /// The session ended (closed by the server, the viewer, or here).
    pub(crate) fn on_closed(&self, id: u32) {
        let (removed, now_empty) = {
            let mut sessions = lock(&self.inner.sessions);
            (sessions.remove(&id).is_some(), sessions.is_empty())
        };
        if !removed {
            return;
        }
        if now_empty && let Some(host) = self.host() {
            self.inner.runtime.spawn_blocking(move || host.stop_capture());
        }
        self.tell_sessions();
    }

    /// Ends a session from this device.
    pub(crate) fn end_session(&self, id: u32) -> Result<()> {
        self.inner.outbox.send_json(&json!({"t": "session.close", "session": id}))?;
        self.on_closed(id);
        Ok(())
    }

    /// The connection is gone or the host changed: every session and call ends.
    pub(crate) fn end_everything(&self) {
        let had_sessions = {
            let mut sessions = lock(&self.inner.sessions);
            let had = !sessions.is_empty();
            sessions.clear();
            had
        };
        for token in lock(&self.inner.calls).drain().map(|(_, token)| token) {
            token.cancel();
        }
        if had_sessions && let Some(host) = self.host() {
            self.inner.runtime.spawn_blocking(move || host.stop_capture());
        }
        lock(&self.inner.agent).visible = None;
        self.tell_sessions();
    }

    pub(crate) fn on_call(&self, id: u32, call: std::result::Result<Call, String>) {
        let allowed = lock(&self.inner.device).allow_agents;
        let host = self.host();
        let is_approval = matches!(call, Ok(Call::Approve { .. }));
        let refusal = match (&call, &host) {
            (Err(message), _) => Some(message.clone()),
            _ if !allowed => Some("Allow agents is off on this device".to_string()),
            (_, None) => Some("This device cannot be used by agents now".to_string()),
            _ => None,
        };
        let (Ok(call), Some(host), None) = (call, host, refusal.clone()) else {
            let answer = if is_approval { Ok(CallAnswer::Approval(false)) } else { Err(refusal.unwrap_or_default()) };
            return self.answer(id, answer);
        };
        let token = CancelToken::new();
        lock(&self.inner.calls).insert(id, token.clone());
        if is_approval {
            self.refuse_approval_after_timeout(id, token.clone());
        } else {
            self.agent_started(id);
        }
        let this = self.clone();
        self.inner.runtime.spawn_blocking(move || {
            let answer = host.call(call, token.clone());
            let answer = if is_approval { Ok(approval(answer, &token)) } else { answer.map_err(|e| e.to_string()) };
            let still_wanted = lock(&this.inner.calls).remove(&id).is_some();
            if still_wanted && !token.is_cancelled() {
                this.answer(id, answer);
            }
            if !is_approval {
                this.agent_finished();
            }
        });
    }

    /// Nobody answered in time: the agent may not use this device.
    fn refuse_approval_after_timeout(&self, id: u32, token: CancelToken) {
        let this = self.clone();
        self.inner.runtime.spawn(async move {
            tokio::time::sleep(APPROVAL_TIMEOUT).await;
            if lock(&this.inner.calls).remove(&id).is_some() {
                token.cancel();
                this.answer(id, Ok(CallAnswer::Approval(false)));
            }
        });
    }

    /// The person stopped the agents on this device: every call under way ends with an error now.
    pub(crate) fn stop_agent_calls(&self) {
        let calls: Vec<(u32, CancelToken)> = lock(&self.inner.calls).drain().collect();
        for (id, token) in calls {
            token.cancel();
            self.answer(id, Err(STOPPED_HERE.into()));
        }
    }

    pub(crate) fn on_call_cancel(&self, id: u32) {
        if let Some(token) = lock(&self.inner.calls).remove(&id) {
            token.cancel();
        }
    }

    fn answer(&self, id: u32, answer: std::result::Result<CallAnswer, String>) {
        let _ = self.inner.outbox.send_binary(protocol::answer_frame(id, answer));
    }

    fn agent_started(&self, id: u32) {
        self.inner.agent_generation.fetch_add(1, Ordering::SeqCst);
        let changed = {
            let mut agent = lock(&self.inner.agent);
            agent.running += 1;
            let changed = agent.visible.is_none();
            agent.visible.get_or_insert(id);
            changed
        };
        if changed {
            self.tell_sessions();
        }
    }

    fn agent_finished(&self) {
        let idle = {
            let mut agent = lock(&self.inner.agent);
            agent.running = agent.running.saturating_sub(1);
            agent.running == 0
        };
        if !idle {
            return;
        }
        let generation = self.inner.agent_generation.load(Ordering::SeqCst);
        let this = self.clone();
        self.inner.runtime.spawn(async move {
            tokio::time::sleep(AGENT_LINGER).await;
            let gone = {
                let mut agent = lock(&this.inner.agent);
                let quiet = agent.running == 0 && this.inner.agent_generation.load(Ordering::SeqCst) == generation;
                quiet && agent.visible.take().is_some()
            };
            if gone {
                this.tell_sessions();
            }
        });
    }

    pub(crate) fn sessions(&self) -> Vec<SessionInfo> {
        let mut list: Vec<SessionInfo> = lock(&self.inner.sessions)
            .iter()
            .map(|(id, session)| {
                let session = lock(session);
                let kind = if session.control { SessionKind::Control } else { SessionKind::View };
                SessionInfo { id: *id, from: session.from.clone(), kind }
            })
            .collect();
        list.sort_by_key(|s| s.id);
        if let Some(id) = lock(&self.inner.agent).visible {
            list.push(SessionInfo { id, from: AGENT_NAME.into(), kind: SessionKind::Agent });
        }
        list
    }

    fn tell_sessions(&self) {
        let sessions = self.sessions();
        if let Some(host) = self.host() {
            host.session_changed(&sessions);
        }
        self.inner.events.as_ref()(Event::Session(SessionEvent::Hosting(sessions)));
    }
}
