//! The words of the indicator that stays on the screen while anyone watches or controls this computer.
use agenthub_core::{SessionInfo, SessionKind};
use agenthub_device::prompts::{APP_NAME_MAX_CHARS, one_line};

pub const STOP_HINT: &str = "Press Esc twice to stop everything";

/// One line per kind of use, e.g. "Phone is controlling this computer"; empty when nobody uses it. Device names come
/// from the person's other devices but are cut to one line all the same.
pub fn indicator_lines(sessions: &[SessionInfo]) -> Vec<String> {
    let mut lines: Vec<String> = sessions
        .iter()
        .filter(|s| s.kind != SessionKind::Agent)
        .map(|s| {
            let verb = if s.kind == SessionKind::Control { "is controlling" } else { "is watching" };
            format!("{} {verb} this computer", one_line(&s.from, APP_NAME_MAX_CHARS))
        })
        .collect();
    if sessions.iter().any(|s| s.kind == SessionKind::Agent) {
        lines.push("An agent is using this computer".to_owned());
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(id: u32, from: &str, kind: SessionKind) -> SessionInfo {
        SessionInfo { id, from: from.into(), kind }
    }

    #[test]
    fn names_every_viewer_and_the_agent() {
        let lines = indicator_lines(&[
            session(1, "Phone", SessionKind::View),
            session(2, "Office\nPC", SessionKind::Control),
            session(9, "Agent", SessionKind::Agent),
        ]);
        assert_eq!(lines, ["Phone is watching this computer", "Office PC is controlling this computer", "An agent is using this computer"]);
        assert!(indicator_lines(&[]).is_empty());
    }
}
