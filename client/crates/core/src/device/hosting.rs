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
use super::stop::PendingStop;
use crate::config::{Capability, DeviceInfo};
use crate::error::{Error, Result};
use crate::event::{Event, SessionEvent};
use crate::host::{
    APPROVAL_TIMEOUT, Call, CallAnswer, CancelToken, DeviceHost, FrameSink, FrameTarget,
    InputEvent, ScreenSize, SessionInfo, SessionKind,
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
/// `look` and `show` are answered by then, so the agent hears why before the server's 10 s run out.
const QUICK_CALL_DEADLINE: Duration = Duration::from_secs(9);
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
    /// A Stop not yet sent: every call is refused here meanwhile.
    stop: Arc<PendingStop>,
    /// Why this device cannot be shown or used now (another person at the screen, it is locked, …).
    blocked: Mutex<Option<String>>,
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
                if known.len() > MAX_MISSED_RECTS {
                    Missed::Everything
                } else {
                    Missed::Rects(known)
                }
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
    /// Keeps `frame` as the newest one. With the OS's dirty rectangles only those are copied, so a 5K screen at
    /// 120 Hz is not copied whole 120 times a second.
    fn store(slot: &mut Option<OwnedFrame>, frame: &Frame<'_>) {
        match (slot.as_mut(), frame.dirty) {
            (Some(owned), Some(dirty))
                if (owned.width, owned.height) == (frame.width, frame.height) =>
            {
                owned.copy_rects(frame, dirty)
            }
            _ => *slot = Some(OwnedFrame::copy(frame)),
        }
    }

    fn copy(frame: &Frame<'_>) -> Self {
        let mut bgra = Vec::with_capacity(frame.width as usize * frame.height as usize * 4);
        for y in 0..frame.height {
            bgra.extend_from_slice(frame.row(y, 0, frame.width));
        }
        OwnedFrame {
            width: frame.width,
            height: frame.height,
            bgra,
        }
    }

    fn copy_rects(&mut self, frame: &Frame<'_>, dirty: &[Rect]) {
        for rect in dirty
            .iter()
            .map(|r| r.clamp_to(self.width, self.height))
            .filter(|r| !r.is_empty())
        {
            for y in rect.y..rect.bottom() {
                let start = (y as usize * self.width as usize + rect.x as usize) * 4;
                self.bgra[start..start + rect.w as usize * 4]
                    .copy_from_slice(frame.row(y, rect.x, rect.w));
            }
        }
    }

    fn frame<'a>(&'a self, dirty: Option<&'a [Rect]>) -> Frame<'a> {
        Frame {
            width: self.width,
            height: self.height,
            stride: self.width as usize * 4,
            bgra: &self.bgra,
            dirty,
        }
    }
}

impl HostedSession {
    fn in_flight(&self) -> u32 {
        self.seq.wrapping_sub(self.acked)
    }

    /// Encodes `frame` with what was missed before it and sends what changed.
    fn send(&mut self, id: u32, frame: &Frame<'_>, outbox: &Outbox) -> Result<()> {
        let size = ScreenSize {
            width: frame.width,
            height: frame.height,
        };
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
        let Some(rects) = self.encoder.encode(&Frame {
            dirty: dirty.as_deref(),
            ..*frame
        })?
        else {
            return Ok(());
        };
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
        let sessions: Vec<(u32, Arc<Mutex<HostedSession>>)> = lock(&self.sessions)
            .iter()
            .map(|(id, s)| (*id, s.clone()))
            .collect();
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
    pub(crate) fn new(
        outbox: Outbox,
        events: EventSink,
        runtime: Handle,
        device: Arc<Mutex<DeviceInfo>>,
        stop: Arc<PendingStop>,
    ) -> Self {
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
                stop,
                blocked: Mutex::new(None),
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
                let _ = this.inner.outbox.send_json(
                    &json!({"t": "session.refuse", "session": session, "reason": e.to_string()}),
                );
            }
        });
    }

    fn accept(&self, id: u32, from: String, control: bool) -> Result<()> {
        if let Some(reason) = self.blocked() {
            return Err(Error::Refused(reason));
        }
        let host = self
            .host()
            .ok_or_else(|| Error::Refused("This device is not sharing its screen".into()))?;
        let device = lock(&self.inner.device).clone();
        if !device.allow_control || !device.caps.contains(&Capability::Screen) {
            return Err(Error::Refused(format!(
                "Allow control is off on {}",
                device.name
            )));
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
        // The device may have been blocked while the screen's size was asked for: `set_blocked` ended the sessions
        // it saw, not this one.
        if let Some(reason) = self.blocked() {
            lock(&self.inner.sessions).remove(&id);
            return Err(Error::Refused(reason));
        }
        self.inner
            .outbox
            .send_json(&json!({"t": "session.accept", "session": id, "screen": screen}))?;
        if first {
            *lock(&self.inner.latest) = None;
            if let Err(e) = host.start_capture(FrameSink::new(self.inner.clone())) {
                lock(&self.inner.sessions).remove(&id);
                let _ = self
                    .inner
                    .outbox
                    .send_json(&json!({"t": "session.close", "session": id}));
                return Err(e);
            }
            // Starting may wait for the person (Android's consent): a viewer who left meanwhile found nothing to
            // stop, so capture must not go on for nobody.
            if lock(&self.inner.sessions).is_empty() {
                host.stop_capture();
                return Ok(());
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
        if session.in_flight() >= MAX_IN_FLIGHT
            || matches!(session.missed, Missed::Nothing) && session.seq > 0
        {
            return;
        }
        let latest = lock(&self.inner.latest);
        if let Some(frame) = latest.as_ref() {
            let _ = session.send(id, &frame.frame(None), &self.inner.outbox);
        }
    }

    pub(crate) fn on_ack(&self, id: u32, seq: u32, lost: bool) {
        let Some(session) = lock(&self.inner.sessions).get(&id).cloned() else {
            return;
        };
        let this = self.clone();
        self.inner.runtime.spawn_blocking(move || {
            {
                let mut state = lock(&session);
                if seq.wrapping_sub(state.acked) as i32 > 0
                    && seq.wrapping_sub(state.seq) as i32 <= 0
                {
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

    /// Input counts only once the session's first picture went out: before that, capture may not run yet (Android
    /// still shows its screen-sharing consent, which input must never reach).
    pub(crate) fn on_input(&self, id: u32, events: Vec<InputEvent>) {
        if self.blocked().is_some() {
            return;
        }
        let allowed = lock(&self.inner.sessions).get(&id).is_some_and(|s| {
            let session = lock(s);
            session.control && session.seq > 0
        });
        let Some(host) = self.host().filter(|_| allowed) else {
            return;
        };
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
        if now_empty {
            self.forget_screen();
        }
        self.tell_sessions();
    }

    /// Nobody watches any more: capture stops, and the last picture is not kept for whoever comes next.
    fn forget_screen(&self) {
        *lock(&self.inner.latest) = None;
        if let Some(host) = self.host() {
            self.inner
                .runtime
                .spawn_blocking(move || host.stop_capture());
        }
    }

    /// Ends a session from this device: here at once, on the server when connected (a lost connection ends it
    /// there anyway).
    pub(crate) fn end_session(&self, id: u32) -> Result<()> {
        self.on_closed(id);
        self.inner
            .outbox
            .send_json(&json!({"t": "session.close", "session": id}))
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
        if had_sessions {
            self.forget_screen();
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
            _ if self.inner.stop.is_pending() => Some(STOPPED_HERE.to_string()),
            _ if self.blocked().is_some() => self.blocked(),
            (_, None) => Some("This device cannot be used by agents now".to_string()),
            _ => None,
        };
        let (Ok(call), Some(host), None) = (call, host, refusal.clone()) else {
            let answer = if is_approval {
                Ok(CallAnswer::Approval(false))
            } else {
                Err(refusal.unwrap_or_default())
            };
            return self.answer(id, answer);
        };
        let token = CancelToken::new();
        lock(&self.inner.calls).insert(id, token.clone());
        if is_approval {
            self.refuse_approval_after_timeout(id, token.clone());
        }
        // Every call counts, the first approval question too: the device listens for Esc twice while one runs.
        self.agent_started(id);
        if matches!(call, Call::Look { .. } | Call::Show { .. }) {
            self.answer_late_calls(id, token.clone());
        }
        let this = self.clone();
        self.inner.runtime.spawn_blocking(move || {
            // A host that panics (a Rust one, or a phone's through the bindings) still gets the call answered.
            let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                host.call(call, token.clone())
            }))
            .unwrap_or_else(|_| Err(Error::Device("The device failed while answering".into())));
            let answer = if is_approval {
                Ok(approval(answer, &token))
            } else {
                answer.map_err(|e| e.to_string())
            };
            let still_wanted = lock(&this.inner.calls).remove(&id).is_some();
            if still_wanted && !token.is_cancelled() {
                this.answer(id, answer);
            }
            this.agent_finished();
        });
    }

    /// A look or show that hangs on the device is answered before the server gives up on it (10 s).
    fn answer_late_calls(&self, id: u32, token: CancelToken) {
        let this = self.clone();
        self.inner.runtime.spawn(async move {
            tokio::time::sleep(QUICK_CALL_DEADLINE).await;
            if lock(&this.inner.calls).remove(&id).is_some() {
                token.cancel();
                this.answer(id, Err("The device did not answer in time".into()));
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
    pub(crate) fn end_agent_calls(&self) {
        self.end_calls(STOPPED_HERE);
    }

    fn end_calls(&self, reason: &str) {
        let calls: Vec<(u32, CancelToken)> = lock(&self.inner.calls).drain().collect();
        for (id, token) in calls {
            token.cancel();
            self.answer(id, Err(reason.into()));
        }
    }

    fn blocked(&self) -> Option<String> {
        lock(&self.inner.blocked).clone()
    }

    /// While `reason` is set, this device takes no sessions, calls or input; becoming blocked ends what runs.
    pub(crate) fn set_blocked(&self, reason: Option<String>) {
        let was_blocked =
            std::mem::replace(&mut *lock(&self.inner.blocked), reason.clone()).is_some();
        let Some(reason) = reason.filter(|_| !was_blocked) else {
            return;
        };
        self.end_calls(&reason);
        for session in self
            .sessions()
            .iter()
            .filter(|s| s.kind != SessionKind::Agent)
        {
            if let Err(e) = self.end_session(session.id) {
                log::info!("session {} ended here only ({e})", session.id);
            }
        }
    }

    pub(crate) fn on_call_cancel(&self, id: u32) {
        if let Some(token) = lock(&self.inner.calls).remove(&id) {
            token.cancel();
        }
    }

    fn answer(&self, id: u32, answer: std::result::Result<CallAnswer, String>) {
        let _ = self
            .inner
            .outbox
            .send_binary(protocol::answer_frame(id, answer));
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
                let quiet = agent.running == 0
                    && this.inner.agent_generation.load(Ordering::SeqCst) == generation;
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
                let kind = if session.control {
                    SessionKind::Control
                } else {
                    SessionKind::View
                };
                SessionInfo {
                    id: *id,
                    from: session.from.clone(),
                    kind,
                }
            })
            .collect();
        list.sort_by_key(|s| s.id);
        if let Some(id) = lock(&self.inner.agent).visible {
            list.push(SessionInfo {
                id,
                from: AGENT_NAME.into(),
                kind: SessionKind::Agent,
            });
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Platform, PushRegistration};
    use crate::screen::{ScreenImage, read_picture_frame};
    use std::sync::atomic::AtomicBool;
    use tokio::sync::mpsc;
    use tokio_tungstenite::tungstenite::Message;

    const W: u32 = 192;
    const H: u32 = 64;

    #[derive(Default)]
    struct CapturingHost {
        sink: Mutex<Option<FrameSink>>,
        inputs: Mutex<Vec<InputEvent>>,
    }

    impl DeviceHost for CapturingHost {
        fn screen(&self) -> Result<ScreenSize> {
            Ok(ScreenSize {
                width: W,
                height: H,
            })
        }
        fn start_capture(&self, sink: FrameSink) -> Result<()> {
            *lock(&self.sink) = Some(sink);
            Ok(())
        }
        fn stop_capture(&self) {}
        fn input(&self, events: &[InputEvent]) -> Result<()> {
            lock(&self.inputs).extend_from_slice(events);
            Ok(())
        }
        fn call(&self, _: Call, _: CancelToken) -> Result<CallAnswer> {
            Err(Error::Unsupported("calls".into()))
        }
        fn session_changed(&self, _: &[SessionInfo]) {}
    }

    /// A grey screen with the 64-px tiles in `lit` white.
    fn screen(lit: &[u32]) -> Vec<u8> {
        let mut pixels = vec![60u8; (W * H * 4) as usize];
        for &tile in lit {
            for y in 0..H {
                let start = ((y * W + tile * 64) * 4) as usize;
                pixels[start..start + 64 * 4].fill(250);
            }
        }
        pixels
    }

    fn push(sink: &FrameSink, pixels: &[u8], dirty: &[Rect]) {
        sink.push(&Frame {
            width: W,
            height: H,
            stride: (W * 4) as usize,
            bgra: pixels,
            dirty: Some(dirty),
        });
    }

    fn tile(n: u32) -> Rect {
        Rect::new(n * 64, 0, 64, 64)
    }

    async fn next_picture(
        messages: &mut mpsc::UnboundedReceiver<Message>,
    ) -> crate::screen::PictureFrame {
        loop {
            let message = tokio::time::timeout(Duration::from_secs(5), messages.recv())
                .await
                .expect("a picture")
                .expect("open");
            if let Message::Binary(data) = message {
                return read_picture_frame(&data).unwrap();
            }
        }
    }

    /// A hosting with one session (id 7) on a host that captures nothing by itself.
    /// A hosting that allows control and agents, with no host yet; what it sends arrives in the receiver.
    fn bare_hosting() -> (Hosting, mpsc::UnboundedReceiver<Message>) {
        let outbox = Outbox::default();
        let (sender, messages) = mpsc::unbounded_channel();
        outbox.connect(sender);
        let device = DeviceInfo {
            id: "test-device".into(),
            name: "Test".into(),
            platform: Platform::Mac,
            caps: vec![Capability::Screen, Capability::Input],
            allow_control: true,
            allow_agents: true,
            push: PushRegistration::Keep,
        };
        let secrets = Arc::new(crate::secret::FileSecretStore::new(
            std::env::temp_dir().join(format!("agenthub-hosting-{}", std::process::id())),
        ));
        let stop = Arc::new(PendingStop::load(Arc::new(
            crate::net::credentials::Credentials::load(secrets).unwrap(),
        )));
        (
            Hosting::new(
                outbox,
                Arc::new(|_| {}),
                Handle::current(),
                Arc::new(Mutex::new(device)),
                stop,
            ),
            messages,
        )
    }

    fn hosting_with_session(
        control: bool,
    ) -> (
        Hosting,
        Arc<CapturingHost>,
        FrameSink,
        mpsc::UnboundedReceiver<Message>,
    ) {
        let (hosting, messages) = bare_hosting();
        let host = Arc::new(CapturingHost::default());
        hosting.set_host(Some(host.clone()));
        hosting.accept(7, "Viewer".into(), control).unwrap();
        let sink = lock(&host.sink).clone().expect("capture started");
        (hosting, host, sink, messages)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_control_session_takes_no_input_before_its_first_picture() {
        let (hosting, host, sink, mut messages) = hosting_with_session(true);
        let click = InputEvent::Down {
            x: 5,
            y: 5,
            button: crate::host::MouseButton::Left,
        };
        hosting.on_input(7, vec![click.clone()]);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            lock(&host.inputs).is_empty(),
            "input before capture runs is dropped"
        );

        push(&sink, &screen(&[]), &[Rect::new(0, 0, W, H)]);
        next_picture(&mut messages).await;
        hosting.on_input(7, vec![click.clone()]);
        for _ in 0..100 {
            if !lock(&host.inputs).is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(*lock(&host.inputs), vec![click]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn frames_left_out_keep_their_rectangles_for_the_next_picture() {
        let (hosting, _host, sink, mut messages) = hosting_with_session(false);
        let mut viewer = ScreenImage::new(W, H).unwrap();

        push(&sink, &screen(&[]), &[Rect::new(0, 0, W, H)]);
        let first = next_picture(&mut messages).await;
        push(&sink, &screen(&[0]), &[tile(0)]);
        let second = next_picture(&mut messages).await;
        // Two pictures in flight: these two frames are left out, each with its own changed tile.
        push(&sink, &screen(&[0, 1]), &[tile(1)]);
        push(&sink, &screen(&[0, 1, 2]), &[tile(2)]);
        assert!(
            messages.try_recv().is_err(),
            "nothing is sent while two pictures are in flight"
        );

        hosting.on_ack(7, first.seq, false);
        let third = next_picture(&mut messages).await;
        assert_eq!(
            third.rects.iter().map(|r| r.rect).collect::<Vec<_>>(),
            vec![Rect::new(64, 0, 128, 64)]
        );
        for picture in [first, second, third] {
            viewer.apply(&picture.rects).unwrap();
        }
        let expected = screen(&[0, 1, 2]);
        let worst = viewer
            .bgra()
            .iter()
            .zip(&expected)
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap();
        assert!(
            worst <= 8,
            "the viewer ends with the last frame (worst error {worst})"
        );
    }

    /// The longest a test host waits for its release before the test fails (instead of hanging the runner).
    const RELEASE_DEADLINE: Duration = Duration::from_secs(10);

    /// Waits until the test releases the host, drops its sender (the test ended), or `cancel` fires.
    fn wait_for_release(release: &std::sync::mpsc::Receiver<()>, cancel: Option<&CancelToken>) {
        let deadline = std::time::Instant::now() + RELEASE_DEADLINE;
        loop {
            match release.recv_timeout(Duration::from_millis(10)) {
                Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            }
            if cancel.is_some_and(CancelToken::is_cancelled) {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the test never released the host within {RELEASE_DEADLINE:?}"
            );
        }
    }

    /// A platform whose `start_capture` waits until released (Android asks the person first) and whose calls run
    /// until released or cancelled.
    #[derive(Default)]
    struct WaitingHost {
        screen_asked: AtomicBool,
        screen_release: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
        start_called: AtomicBool,
        capturing: AtomicBool,
        start_release: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
        call_release: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    }

    impl DeviceHost for WaitingHost {
        fn screen(&self) -> Result<ScreenSize> {
            self.screen_asked.store(true, Ordering::SeqCst);
            if let Some(wait) = lock(&self.screen_release).take() {
                wait_for_release(&wait, None);
            }
            Ok(ScreenSize {
                width: W,
                height: H,
            })
        }
        fn start_capture(&self, _: FrameSink) -> Result<()> {
            self.start_called.store(true, Ordering::SeqCst);
            if let Some(wait) = lock(&self.start_release).take() {
                wait_for_release(&wait, None);
            }
            self.capturing.store(true, Ordering::SeqCst);
            Ok(())
        }
        fn stop_capture(&self) {
            self.capturing.store(false, Ordering::SeqCst);
        }
        fn input(&self, _: &[InputEvent]) -> Result<()> {
            Ok(())
        }
        fn call(&self, call: Call, cancel: CancelToken) -> Result<CallAnswer> {
            if let Some(wait) = lock(&self.call_release).take() {
                wait_for_release(&wait, Some(&cancel));
            }
            match call {
                Call::Approve { .. } => Ok(CallAnswer::Approval(!cancel.is_cancelled())),
                _ => Err(Error::Cancelled),
            }
        }
        fn session_changed(&self, _: &[SessionInfo]) {}
    }

    async fn until(what: &str, check: impl Fn() -> bool) {
        for _ in 0..300 {
            if check() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("timed out waiting for {what}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_viewer_who_leaves_while_capture_starts_leaves_no_capture_running() {
        let (hosting, _messages) = bare_hosting();
        let (release, wait) = std::sync::mpsc::channel();
        let host = Arc::new(WaitingHost {
            start_release: Mutex::new(Some(wait)),
            ..WaitingHost::default()
        });
        hosting.set_host(Some(host.clone()));
        let accepting = hosting.clone();
        let accepted =
            tokio::task::spawn_blocking(move || accepting.accept(7, "Viewer".into(), false));
        until("capture to be asked for", || {
            host.start_called.load(Ordering::SeqCst)
        })
        .await;
        hosting.on_closed(7);
        tokio::time::sleep(Duration::from_millis(100)).await;
        release.send(()).unwrap();
        tokio::time::timeout(RELEASE_DEADLINE, accepted)
            .await
            .expect("accept ended")
            .unwrap()
            .unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            !host.capturing.load(Ordering::SeqCst),
            "nobody watches: capture must not run"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_first_approval_question_counts_as_an_agent_on_the_device() {
        let (hosting, _messages) = bare_hosting();
        let (release, wait) = std::sync::mpsc::channel();
        let host = Arc::new(WaitingHost {
            call_release: Mutex::new(Some(wait)),
            ..WaitingHost::default()
        });
        hosting.set_host(Some(host));
        hosting.on_call(
            1,
            Ok(Call::Approve {
                agent: "a".into(),
                task: "t".into(),
            }),
        );
        let mut shown = false;
        for _ in 0..100 {
            shown = hosting
                .sessions()
                .iter()
                .any(|s| s.kind == SessionKind::Agent);
            if shown {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        release.send(()).unwrap();
        assert!(
            shown,
            "while the question is open, an agent is on the device"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_blocked_device_ends_what_runs_and_refuses_what_comes() {
        let (hosting, mut messages) = bare_hosting();
        let (_keep_running, wait) = std::sync::mpsc::channel::<()>();
        hosting.set_host(Some(Arc::new(WaitingHost {
            call_release: Mutex::new(Some(wait)),
            ..WaitingHost::default()
        })));
        hosting.accept(7, "Viewer".into(), true).unwrap();
        hosting.on_call(3, Ok(Call::Look { edge: 100 }));
        until("the call to run", || {
            lock(&hosting.inner.calls).contains_key(&3)
        })
        .await;

        let reason = "Another person is using this computer";
        hosting.set_blocked(Some(reason.into()));
        assert!(
            hosting
                .sessions()
                .iter()
                .all(|s| s.kind == SessionKind::Agent),
            "the viewer's session ended"
        );
        let mut sent = Vec::new();
        while let Ok(message) = messages.try_recv() {
            sent.push(message.into_data());
        }
        let said = |what: &str| {
            sent.iter()
                .any(|m| String::from_utf8_lossy(m).contains(what))
        };
        assert!(
            said("session.close") && said(reason),
            "the session closed and the call answered with the reason"
        );

        hosting.on_call(
            4,
            Ok(Call::Approve {
                agent: "a".into(),
                task: "t".into(),
            }),
        );
        let refused = tokio::time::timeout(Duration::from_secs(2), messages.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(String::from_utf8_lossy(&refused.into_data()).contains(r#""allowed":false"#));
        assert!(
            matches!(hosting.accept(9, "Viewer".into(), false), Err(Error::Refused(r)) if r == reason)
        );

        hosting.set_blocked(None);
        hosting.accept(10, "Viewer".into(), false).unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_last_picture_is_forgotten_when_the_last_viewer_leaves() {
        let (hosting, _host, sink, mut messages) = hosting_with_session(false);
        push(&sink, &screen(&[1]), &[Rect::new(0, 0, W, H)]);
        next_picture(&mut messages).await;
        assert!(lock(&hosting.inner.latest).is_some());
        hosting.on_closed(7);
        assert!(
            lock(&hosting.inner.latest).is_none(),
            "no old picture waits for the next viewer"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_viewer_accepted_while_the_device_was_being_blocked_is_refused() {
        let (hosting, _messages) = bare_hosting();
        let (release, wait) = std::sync::mpsc::channel();
        let host = Arc::new(WaitingHost {
            screen_release: Mutex::new(Some(wait)),
            ..WaitingHost::default()
        });
        hosting.set_host(Some(host.clone()));
        let accepting = hosting.clone();
        let accepted =
            tokio::task::spawn_blocking(move || accepting.accept(7, "Viewer".into(), false));
        until("the screen's size to be asked for", || {
            host.screen_asked.load(Ordering::SeqCst)
        })
        .await;
        hosting.set_blocked(Some("This phone is locked".into()));
        release.send(()).unwrap();
        let refused = tokio::time::timeout(RELEASE_DEADLINE, accepted)
            .await
            .expect("accept ended")
            .unwrap();
        assert!(
            matches!(&refused, Err(Error::Refused(reason)) if reason == "This phone is locked"),
            "{refused:?}"
        );
        assert!(hosting.sessions().is_empty());
        assert!(
            !host.start_called.load(Ordering::SeqCst),
            "capture never started"
        );
    }
}
