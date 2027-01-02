//! The frames of docs/DEVICES.md as Rust values.
use serde_json::{Map, Value, json};

use crate::api::{Device, Notification, NotificationStatus};
use crate::config::{Capability, DeviceInfo, Platform, PushRegistration};
use crate::event::AssistEvent;
use crate::host::{Action, Call, CallAnswer, InputEvent, Mark, MouseButton, ScreenSize, Target};
use crate::screen::wire::u32_at;
use crate::turns::str_field;

pub(crate) const ANSWER_KIND: u8 = 2;
pub(crate) const DEFAULT_EDGE: u32 = 1280;

pub(crate) fn hello(info: &DeviceInfo) -> Value {
    let caps: Vec<Value> = info
        .caps
        .iter()
        .map(|c| serde_json::to_value(c).expect("plain enum"))
        .collect();
    let mut frame = json!({
        "t": "hello", "device": info.id, "name": info.name, "platform": info.platform.as_str(),
        "version": env!("CARGO_PKG_VERSION"), "caps": caps,
        "allowControl": info.allow_control, "allowAgents": info.allow_agents,
    });
    match &info.push {
        PushRegistration::Keep => {}
        PushRegistration::Clear => {
            frame["push"] = Value::Null;
        }
        PushRegistration::Set(target) => {
            frame["push"] = serde_json::to_value(target).expect("plain struct");
        }
    }
    frame
}

/// A text frame from the server.
#[derive(Debug)]
pub(crate) enum Incoming {
    /// `device_control`: the server's master switch (`DEVICE_CONTROL`); absent means on (older servers).
    Welcome {
        devices: Vec<Device>,
        device_control: bool,
    },
    Devices(Vec<Device>),
    Notification(Notification),
    /// Some of the person's notifications changed status elsewhere (read, dismissed, answered).
    NotificationsChanged,
    SessionRequest {
        session: u32,
        from: String,
        control: bool,
    },
    SessionOpened {
        req: u32,
        session: u32,
        control: bool,
        screen: ScreenSize,
    },
    SessionRefused {
        req: u32,
        reason: String,
    },
    SessionScreen {
        session: u32,
        screen: ScreenSize,
    },
    SessionClosed {
        session: u32,
        reason: String,
    },
    Input {
        session: u32,
        events: Vec<InputEvent>,
    },
    Ack {
        session: u32,
        seq: u32,
        lost: bool,
    },
    Call {
        id: u32,
        call: Result<Call, String>,
    },
    CallCancel {
        id: u32,
    },
    Assist {
        req: Option<u32>,
        assist: Option<String>,
        event: AssistEvent,
    },
    Ignored,
}

fn number(frame: &Value, key: &str) -> Option<u32> {
    frame
        .get(key)
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
}

fn flag(frame: &Value, key: &str) -> bool {
    frame.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn screen_size(frame: &Value) -> Option<ScreenSize> {
    let screen = frame.get("screen")?;
    Some(ScreenSize {
        width: number(screen, "width")?,
        height: number(screen, "height")?,
    })
}

pub(crate) fn parse_incoming(text: &str) -> Incoming {
    let Ok(frame) = serde_json::from_str::<Value>(text) else {
        return Incoming::Ignored;
    };
    let kind = frame.get("t").and_then(Value::as_str).unwrap_or_default();
    parse_frame(kind, &frame).unwrap_or(Incoming::Ignored)
}

fn parse_frame(kind: &str, frame: &Value) -> Option<Incoming> {
    let session = || number(frame, "session");
    let reason = || str_field(frame, "reason").unwrap_or_default();
    Some(match kind {
        "welcome" => Incoming::Welcome {
            devices: devices(frame.get("devices")?),
            device_control: frame
                .get("deviceControl")
                .and_then(Value::as_bool)
                .unwrap_or(true),
        },
        "devices" => Incoming::Devices(devices(frame.get("devices")?)),
        "notification" => Incoming::Notification(notification(frame.get("notification")?)),
        "notification.status" => Incoming::NotificationsChanged,
        "session.request" => Incoming::SessionRequest {
            session: session()?,
            from: str_field(frame, "from").unwrap_or_default(),
            control: flag(frame, "control"),
        },
        "session.opened" => Incoming::SessionOpened {
            req: number(frame, "req")?,
            session: session()?,
            control: flag(frame, "control"),
            screen: screen_size(frame)?,
        },
        "session.refused" => Incoming::SessionRefused {
            req: number(frame, "req")?,
            reason: reason(),
        },
        "session.screen" => Incoming::SessionScreen {
            session: session()?,
            screen: screen_size(frame)?,
        },
        "session.closed" => Incoming::SessionClosed {
            session: session()?,
            reason: reason(),
        },
        "input" => Incoming::Input {
            session: session()?,
            events: frame
                .get("events")?
                .as_array()?
                .iter()
                .filter_map(input_event)
                .collect(),
        },
        "ack" => Incoming::Ack {
            session: session()?,
            seq: number(frame, "seq")?,
            lost: flag(frame, "lost"),
        },
        "call" => Incoming::Call {
            id: number(frame, "id")?,
            call: call(
                frame.get("op").and_then(Value::as_str).unwrap_or_default(),
                frame.get("args").unwrap_or(&Value::Null),
            ),
        },
        "call.cancel" => Incoming::CallCancel {
            id: number(frame, "id")?,
        },
        "assist.event" => Incoming::Assist {
            req: number(frame, "req"),
            assist: str_field(frame, "assist"),
            event: assist_event(frame.get("event")?)?,
        },
        _ => return None,
    })
}

fn devices(list: &Value) -> Vec<Device> {
    list.as_array()
        .map(|l| l.iter().filter_map(device).collect())
        .unwrap_or_default()
}

pub(crate) fn device(value: &Value) -> Option<Device> {
    let caps = value
        .get("caps")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    Some(Device {
        id: str_field(value, "id")?,
        name: str_field(value, "name").unwrap_or_default(),
        platform: serde_json::from_value(value.get("platform").cloned().unwrap_or(Value::Null))
            .unwrap_or(Platform::Other),
        caps: caps
            .into_iter()
            .filter_map(|c| serde_json::from_value::<Capability>(c).ok())
            .collect(),
        online: flag(value, "online"),
        allow_control: flag(value, "allowControl"),
        allow_agents: flag(value, "allowAgents"),
        last_seen: value.get("lastSeen").and_then(Value::as_i64),
    })
}

pub(crate) fn notification(value: &Value) -> Notification {
    Notification {
        id: str_field(value, "id").unwrap_or_default(),
        kind: str_field(value, "kind").unwrap_or_default(),
        title: str_field(value, "title").unwrap_or_default(),
        body: str_field(value, "body").unwrap_or_default(),
        project_id: str_field(value, "projectId"),
        conversation_id: str_field(value, "conversationId"),
        turn_id: str_field(value, "turnId"),
        status: NotificationStatus::parse(
            value
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("unread"),
        ),
        created_at: value.get("createdAt").and_then(Value::as_i64).unwrap_or(0),
        revision: crate::revision::Revision::default(),
    }
}

fn assist_event(event: &Value) -> Option<AssistEvent> {
    let text = |key: &str| str_field(event, key);
    Some(match event.get("type")?.as_str()? {
        "started" => AssistEvent::Started {
            account: text("account").unwrap_or_default(),
            model: text("model").unwrap_or_default(),
        },
        "delta" => AssistEvent::Delta {
            text: text("text")?,
        },
        "action" => AssistEvent::Action {
            tool: text("tool").unwrap_or_default(),
            input: event.get("input").map(Value::to_string).unwrap_or_default(),
        },
        "idle" => AssistEvent::Idle {
            error: text("error"),
        },
        "error" => AssistEvent::Error {
            message: text("error")
                .or_else(|| text("message"))
                .unwrap_or_default(),
        },
        "stopped" => AssistEvent::Stopped {
            reason: text("reason"),
        },
        _ => return None,
    })
}

// ------------------------------------------------------------------------------------------------ input

fn int(value: &Value, key: &str) -> Option<i32> {
    value
        .get(key)
        .and_then(Value::as_f64)
        .map(|n| n.round() as i32)
}

pub(crate) fn input_event(value: &Value) -> Option<InputEvent> {
    let (x, y) = (int(value, "x"), int(value, "y"));
    let button = || {
        value
            .get("b")
            .and_then(Value::as_u64)
            .and_then(|b| MouseButton::from_wire_number(b as u8))
    };
    Some(match value.get("k")?.as_str()? {
        "move" => InputEvent::Move { x: x?, y: y? },
        "down" => InputEvent::Down {
            x: x?,
            y: y?,
            button: button()?,
        },
        "up" => InputEvent::Up {
            x: x?,
            y: y?,
            button: button()?,
        },
        "wheel" => InputEvent::Wheel {
            x: x?,
            y: y?,
            dx: value.get("dx").and_then(Value::as_f64).unwrap_or(0.0),
            dy: value.get("dy").and_then(Value::as_f64).unwrap_or(0.0),
        },
        "key" => InputEvent::Key {
            code: str_field(value, "code")?,
            down: flag(value, "down"),
        },
        "text" => InputEvent::Text {
            text: str_field(value, "text")?,
        },
        _ => return None,
    })
}

pub(crate) fn input_json(event: &InputEvent) -> Value {
    match event {
        InputEvent::Move { x, y } => json!({"k": "move", "x": x, "y": y}),
        InputEvent::Down { x, y, button } => {
            json!({"k": "down", "x": x, "y": y, "b": button.wire_number()})
        }
        InputEvent::Up { x, y, button } => {
            json!({"k": "up", "x": x, "y": y, "b": button.wire_number()})
        }
        InputEvent::Wheel { x, y, dx, dy } => {
            json!({"k": "wheel", "x": x, "y": y, "dx": dx, "dy": dy})
        }
        InputEvent::Key { code, down } => json!({"k": "key", "code": code, "down": down}),
        InputEvent::Text { text } => json!({"k": "text", "text": text}),
    }
}

// ------------------------------------------------------------------------------------------------ calls

fn call(op: &str, args: &Value) -> Result<Call, String> {
    let edge = number(args, "edge").unwrap_or(DEFAULT_EDGE);
    match op {
        "look" => Ok(Call::Look { edge }),
        "act" => {
            let list = args
                .get("actions")
                .and_then(Value::as_array)
                .ok_or("act needs actions")?;
            let actions = list.iter().map(action).collect::<Result<Vec<_>, _>>()?;
            Ok(Call::Act {
                edge,
                actions,
                confirm: str_field(args, "confirm"),
            })
        }
        "show" => {
            let marks = args
                .get("marks")
                .and_then(Value::as_array)
                .map(|m| m.iter().filter_map(mark).collect())
                .unwrap_or_default();
            Ok(Call::Show {
                text: str_field(args, "text").unwrap_or_default(),
                marks,
            })
        }
        "approve" => Ok(Call::Approve {
            agent: str_field(args, "agent").unwrap_or_default(),
            task: str_field(args, "task").unwrap_or_default(),
        }),
        other => Err(format!("This device does not know the call {other:?}")),
    }
}

fn target(value: &Value) -> Result<Target, String> {
    if let Some(element) = number(value, "element") {
        return Ok(Target::Element(element));
    }
    match (int(value, "x"), int(value, "y")) {
        (Some(x), Some(y)) => Ok(Target::Point { x, y }),
        _ => Err("an action needs an element or x and y".into()),
    }
}

fn action(value: &Value) -> Result<Action, String> {
    let kind = value
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let text = |key: &str| str_field(value, key).unwrap_or_default();
    Ok(match kind {
        "click" => Action::Click {
            at: target(value)?,
            button: match value.get("button").and_then(Value::as_str) {
                Some("right") => MouseButton::Right,
                Some("middle") => MouseButton::Middle,
                _ => MouseButton::Left,
            },
            count: number(value, "count").unwrap_or(1).clamp(1, 3) as u8,
        },
        "move" => Action::Move { at: target(value)? },
        "drag" => Action::Drag {
            at: target(value)?,
            to_x: int(value, "to_x").ok_or("drag needs to_x")?,
            to_y: int(value, "to_y").ok_or("drag needs to_y")?,
        },
        "scroll" => Action::Scroll {
            at: target(value)?,
            dx: int(value, "dx").unwrap_or(0),
            dy: int(value, "dy").unwrap_or(0),
        },
        "type" => Action::Type { text: text("text") },
        "key" => Action::Key { keys: text("keys") },
        "open" => Action::Open {
            target: text("target"),
        },
        "wait" => Action::Wait {
            ms: number(value, "ms").unwrap_or(500).min(5000),
        },
        other => return Err(format!("unknown action {other:?}")),
    })
}

fn mark(value: &Value) -> Option<Mark> {
    if let Some(element) = number(value, "element") {
        return Some(Mark::Element(element));
    }
    Some(Mark::Rect {
        x: int(value, "x")?,
        y: int(value, "y")?,
        w: number(value, "w").unwrap_or(40),
        h: number(value, "h").unwrap_or(40),
    })
}

/// The binary answer (kind 2) to call `id`.
pub(crate) fn answer_frame(id: u32, answer: Result<CallAnswer, String>) -> Vec<u8> {
    let (json, jpeg): (Value, &[u8]) = match &answer {
        Err(message) => (json!({"error": message}), &[]),
        Ok(CallAnswer::Shown) => (json!({}), &[]),
        Ok(CallAnswer::Approval(allowed)) => (json!({"allowed": allowed}), &[]),
        Ok(CallAnswer::Screen(screen)) => {
            let elements: Vec<Value> = screen
                .elements
                .iter()
                .map(|e| serde_json::to_value(e).expect("plain struct"))
                .collect();
            let mut answer = Map::new();
            answer.insert(
                "screen".into(),
                json!({"width": screen.screen.width, "height": screen.screen.height}),
            );
            answer.insert(
                "picture".into(),
                json!({"width": screen.picture.width, "height": screen.picture.height}),
            );
            answer.insert("app".into(), json!(screen.app));
            answer.insert("title".into(), json!(screen.title));
            answer.insert("elements".into(), Value::Array(elements));
            if let Some(note) = &screen.note {
                answer.insert("note".into(), json!(note));
            }
            (Value::Object(answer), &screen.picture.jpeg)
        }
    };
    let json = json.to_string();
    let mut frame = Vec::with_capacity(12 + json.len() + jpeg.len());
    frame.extend_from_slice(&[ANSWER_KIND, 0, 0, 0]);
    frame.extend_from_slice(&id.to_le_bytes());
    frame.extend_from_slice(&(json.len() as u32).to_le_bytes());
    frame.extend_from_slice(json.as_bytes());
    frame.extend_from_slice(jpeg);
    frame
}

/// The session of a binary picture frame.
pub(crate) fn picture_session(data: &[u8]) -> Option<u32> {
    (data.len() >= crate::screen::wire::HEADER_BYTES
        && data[0] == crate::screen::wire::PICTURE_KIND)
        .then(|| u32_at(data, 4))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::PushTarget;
    use crate::host::{Element, Picture, ScreenAnswer};

    fn info(push: PushRegistration) -> DeviceInfo {
        DeviceInfo {
            id: "device-1234".into(),
            name: "Mac".into(),
            platform: Platform::Mac,
            caps: vec![Capability::Screen, Capability::Input],
            allow_control: true,
            allow_agents: false,
            push,
        }
    }

    #[test]
    fn hello_leaves_out_sets_or_clears_the_push_registration() {
        assert!(hello(&info(PushRegistration::Keep)).get("push").is_none());
        assert_eq!(hello(&info(PushRegistration::Clear))["push"], Value::Null);
        let set = hello(&info(PushRegistration::Set(PushTarget::Apns {
            token: "ab".into(),
            sandbox: true,
        })));
        assert_eq!(
            set["push"],
            json!({"kind": "apns", "token": "ab", "sandbox": true})
        );
        assert_eq!(set["caps"], json!(["screen", "input"]));
        assert_eq!(
            (set["allowControl"].clone(), set["allowAgents"].clone()),
            (json!(true), json!(false))
        );
    }

    #[test]
    fn reads_an_act_call_with_elements_and_points() {
        let frame = r#"{"t":"call","id":7,"op":"act","args":{"edge":1280,"confirm":null,"actions":[
            {"type":"click","element":3,"button":"right","count":2},{"type":"drag","x":1,"y":2,"to_x":3,"to_y":4},
            {"type":"wait","ms":99999}]}}"#;
        let Incoming::Call {
            id: 7,
            call:
                Ok(Call::Act {
                    edge: 1280,
                    actions,
                    confirm: None,
                }),
        } = parse_incoming(frame)
        else {
            panic!()
        };
        assert_eq!(
            actions,
            vec![
                Action::Click {
                    at: Target::Element(3),
                    button: MouseButton::Right,
                    count: 2
                },
                Action::Drag {
                    at: Target::Point { x: 1, y: 2 },
                    to_x: 3,
                    to_y: 4
                },
                Action::Wait { ms: 5000 },
            ]
        );
        let Incoming::Call { call: Err(_), .. } =
            parse_incoming(r#"{"t":"call","id":1,"op":"act","args":{"actions":[{"type":"fly"}]}}"#)
        else {
            panic!()
        };
    }

    #[test]
    fn input_events_survive_the_round_trip() {
        let events = [
            InputEvent::Down {
                x: 5,
                y: 6,
                button: MouseButton::Middle,
            },
            InputEvent::Wheel {
                x: 1,
                y: 2,
                dx: 0.5,
                dy: -3.0,
            },
            InputEvent::Key {
                code: "KeyA".into(),
                down: true,
            },
            InputEvent::Text { text: "hé".into() },
        ];
        for event in events {
            assert_eq!(input_event(&input_json(&event)), Some(event));
        }
    }

    #[test]
    fn writes_an_answer_with_its_picture() {
        let screen = ScreenAnswer {
            app: Some("Finder".into()),
            title: None,
            screen: ScreenSize {
                width: 2560,
                height: 1600,
            },
            elements: vec![Element {
                id: 1,
                role: "button".into(),
                label: Some("OK".into()),
                value: None,
                focused: false,
                x: 1,
                y: 2,
                w: 3,
                h: 4,
            }],
            note: None,
            picture: Picture {
                width: 1280,
                height: 800,
                jpeg: vec![0xFF, 0xD8],
            },
        };
        let frame = answer_frame(9, Ok(CallAnswer::Screen(screen)));
        assert_eq!(&frame[..8], &[2, 0, 0, 0, 9, 0, 0, 0]);
        let length = u32_at(&frame, 8) as usize;
        let json: Value = serde_json::from_slice(&frame[12..12 + length]).unwrap();
        assert_eq!(json["picture"], json!({"width": 1280, "height": 800}));
        assert_eq!(json["elements"][0]["w"], json!(3));
        assert_eq!(&frame[12 + length..], &[0xFF, 0xD8]);
        let error = answer_frame(1, Err("Refused".into()));
        assert_eq!(&error[12..], br#"{"error":"Refused"}"#);
    }
}
