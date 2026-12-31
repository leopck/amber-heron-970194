//! One short line per tool the live assistant used, from its JSON input (`look`, `act`, `show` of docs/DEVICES.md).
//! Text the agent typed or showed is cut to one line: it may come from a web page the agent read.
use agenthub_device::prompts::one_line;
use serde_json::Value;

const TYPED_MAX_CHARS: usize = 60;
const SHOWN_MAX_CHARS: usize = 200;

/// What a tool call looks like in the assistant bar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolStep {
    /// Looked at the screen or acted on it: one line per action.
    Did(Vec<String>),
    /// `show`: its text, and how many places it framed on the screen.
    Showed { text: String, frames: usize },
}

pub fn summarise(tool: &str, input: &str) -> ToolStep {
    let input: Value = serde_json::from_str(input).unwrap_or(Value::Null);
    match tool {
        "look" => ToolStep::Did(vec!["Looked at the screen".to_owned()]),
        "act" => ToolStep::Did(
            input.get("actions").and_then(Value::as_array).map(|actions| actions.iter().map(action_line).collect()).unwrap_or_default(),
        ),
        "show" => ToolStep::Showed {
            text: one_line(input.get("text").and_then(Value::as_str).unwrap_or_default(), SHOWN_MAX_CHARS),
            frames: input.get("marks").and_then(Value::as_array).map_or(0, Vec::len),
        },
        other => ToolStep::Did(vec![format!("Used {}", one_line(other, TYPED_MAX_CHARS))]),
    }
}

fn action_line(action: &Value) -> String {
    let text = |key: &str| one_line(action.get(key).and_then(Value::as_str).unwrap_or_default(), TYPED_MAX_CHARS);
    match action.get("type").and_then(Value::as_str).unwrap_or_default() {
        "click" => {
            let count = action.get("count").and_then(Value::as_u64).unwrap_or(1);
            let what = match (action.get("button").and_then(Value::as_str), count) {
                (Some("right"), _) => "Right-click",
                (Some("middle"), _) => "Middle-click",
                (_, 2) => "Double-click",
                (_, 3) => "Triple-click",
                _ => "Click",
            };
            format!("{what} {}", target(action))
        }
        "move" => format!("Move to {}", target(action)),
        "drag" => format!("Drag from {}", target(action)),
        "scroll" => format!("Scroll at {}", target(action)),
        "type" => format!("Type \u{201c}{}\u{201d}", text("text")),
        "key" => format!("Press {}", text("keys")),
        "open" => format!("Open {}", text("target")),
        "wait" => format!("Wait {} ms", action.get("ms").and_then(Value::as_u64).unwrap_or(0)),
        other => format!("{} (unknown step)", one_line(other, TYPED_MAX_CHARS)),
    }
}

fn target(action: &Value) -> String {
    if let Some(element) = action.get("element").and_then(Value::as_u64) {
        return format!("element {element}");
    }
    let coordinate = |key: &str| action.get(key).and_then(Value::as_i64).unwrap_or(0);
    format!("({}, {})", coordinate("x"), coordinate("y"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_action_gets_a_line() {
        let input = r#"{"actions":[{"type":"click","x":100,"y":50},{"type":"click","element":7,"count":2},
            {"type":"type","text":"hello\nworld"},{"type":"key","keys":"cmd+s"},{"type":"open","target":"Notes"},
            {"type":"wait","ms":500},{"type":"click","element":3,"button":"right"}]}"#;
        assert_eq!(
            summarise("act", input),
            ToolStep::Did(vec![
                "Click (100, 50)".into(),
                "Double-click element 7".into(),
                "Type \u{201c}hello world\u{201d}".into(),
                "Press cmd+s".into(),
                "Open Notes".into(),
                "Wait 500 ms".into(),
                "Right-click element 3".into(),
            ])
        );
    }

    #[test]
    fn show_keeps_its_text_and_counts_its_frames() {
        assert_eq!(
            summarise("show", r#"{"text":"The Save button","marks":[{"element":4},{"x":1,"y":2,"w":3,"h":4}]}"#),
            ToolStep::Showed { text: "The Save button".into(), frames: 2 }
        );
        assert_eq!(summarise("look", "{}"), ToolStep::Did(vec!["Looked at the screen".into()]));
    }
}
