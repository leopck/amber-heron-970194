//! The words a person reads when an agent needs them, and the limits on text that comes from agents and apps.
//! The Android and iPhone apps show the same wording; keep them in step.

pub const ALLOW: &str = "Allow";
pub const REFUSE: &str = "Refuse";

/// Shown beside the **Allow agents** switch.
pub const ALLOW_AGENTS_EXPLANATION: &str = "Agents working for you (the live assistant, and agents in your chats after you allow them) may look at \
this screen, act on it and show things on it. The device asks you first when it recognises that an agent is about to send, buy, pay, publish or \
delete something, but it cannot recognise everything. Move the mouse or press a key to take over; press Esc twice to stop every agent.";

pub const ACT_TITLE: &str = "An agent needs your permission";
/// Above what the device itself recognised in the planned actions.
pub const DEVICE_SEES_HEADING: &str = "This device sees";
/// Above the agent's own description, which the device cannot check.
pub const AGENT_SAYS_HEADING: &str = "The agent says (not checked)";
pub const ACT_FOOTNOTE: &str =
    "Allow runs all of the agent's next steps; Refuse runs none of them.";
/// For a question in the middle of an `act`, after some steps already ran.
pub const ACT_FOOTNOTE_PARTWAY: &str =
    "Some of the agent's steps have already run. Allow runs the rest; Refuse stops here.";

pub const APPROVE_TITLE: &str = "Allow an agent to use this device?";
pub const APPROVE_AGENT_HEADING: &str = "Agent";
pub const APPROVE_TASK_HEADING: &str = "Task (as the agent describes it)";
pub const APPROVE_FOOTNOTE: &str = "It may look at the screen and use the mouse and keyboard until it finishes. Nothing is allowed if you do not answer within 2 minutes.";

pub const AGENT_NAME_MAX_CHARS: usize = 80;
pub const TASK_MAX_CHARS: usize = 300;
pub const AGENT_SAYS_MAX_CHARS: usize = 300;
pub const LABEL_MAX_CHARS: usize = 80;
pub const APP_NAME_MAX_CHARS: usize = 60;
pub const COMMAND_MAX_CHARS: usize = 200;
pub const REASON_MAX_CHARS: usize = 120;

/// One line of plain text, at most `max_chars` characters: line breaks, tabs, control and invisible formatting
/// characters (which could imitate the dialog's own lines or reorder its text) become spaces, runs of spaces become
/// one, and a longer text ends in "…".
pub fn one_line(text: &str, max_chars: usize) -> String {
    let visible: String = text
        .chars()
        .map(|c| if is_hidden_or_breaking(c) { ' ' } else { c })
        .collect();
    let line = visible.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(max_chars) {
        Some((end, _)) => format!("{}…", line[..end].trim_end()),
        None => line,
    }
}

fn is_hidden_or_breaking(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}' | '\u{061C}')
}

/// “label”, quoted so a person sees where the app's text starts and ends.
pub fn quoted_label(label: &str) -> String {
    format!("\u{201c}{}\u{201d}", one_line(label, LABEL_MAX_CHARS))
}

fn in_app(app: Option<&str>) -> String {
    app.map(|app| one_line(app, APP_NAME_MAX_CHARS))
        .filter(|app| !app.is_empty())
        .map(|app| format!(" in {app}"))
        .unwrap_or_default()
}

pub fn press_button(label: &str, app: Option<&str>) -> String {
    format!("Press {}{}", quoted_label(label), in_app(app))
}

pub fn enter_with_default_button(key: &str, label: &str, app: Option<&str>) -> String {
    format!(
        "Press {key} while {} is the default button{}",
        quoted_label(label),
        in_app(app)
    )
}

pub fn key_on_focused_button(key: &str, label: &str, app: Option<&str>) -> String {
    format!(
        "Press {key} on the focused button {}{}",
        quoted_label(label),
        in_app(app)
    )
}

/// A button whose app gives it no label, which is asked about only when something else points to a risk.
pub fn press_unlabelled(app: Option<&str>) -> String {
    format!(
        "Press a button without a label{}; this device cannot tell what it does",
        in_app(app)
    )
}

/// A click where the device finds no control it can read, such as a drawn button.
pub fn press_no_control(app: Option<&str>) -> String {
    format!(
        "Click where this device sees no control{}; it cannot tell what this does",
        in_app(app)
    )
}

/// The device could not look at what the next press or key would do.
pub fn cannot_see(reason: &str) -> String {
    format!(
        "A press or key whose effect this device cannot see ({})",
        one_line(reason, REASON_MAX_CHARS)
    )
}

/// A paste into a terminal: the pasted text may end in a line break, which runs it.
pub fn paste_in_terminal(app: Option<&str>) -> String {
    format!(
        "Paste into a terminal{}, which runs the pasted text if it holds a line break",
        in_app(app)
    )
}

pub fn run_in_terminal(typed: &str, app: Option<&str>) -> String {
    let typed = one_line(typed, COMMAND_MAX_CHARS);
    if typed.is_empty() {
        format!(
            "Press Enter in a terminal{}, which runs what is typed there",
            in_app(app)
        )
    } else {
        format!(
            "Run a command in a terminal{}: {typed} (together with anything typed there before)",
            in_app(app)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_breaks_and_invisible_characters_cannot_imitate_the_dialog() {
        assert_eq!(
            one_line("Pay $5\n\nAllow\tRefuse", 100),
            "Pay $5 Allow Refuse"
        );
        assert_eq!(
            one_line("a\u{2028}b\u{202E}c\u{200B}d\r\ne", 100),
            "a b c d e"
        );
        assert_eq!(one_line("  spaced   out  ", 100), "spaced out");
    }

    #[test]
    fn long_text_is_cut_with_an_ellipsis() {
        assert_eq!(one_line("abcdef", 3), "abc…");
        assert_eq!(one_line("ab  cdef", 3), "ab…");
        assert_eq!(one_line("abc", 3), "abc");
        assert_eq!(one_line("abc   ", 3), "abc");
        assert_eq!(
            one_line(&"字".repeat(400), TASK_MAX_CHARS).chars().count(),
            TASK_MAX_CHARS + 1
        );
    }

    #[test]
    fn recognised_actions_name_the_label_and_the_app() {
        assert_eq!(
            press_button("Send", Some("Mail")),
            "Press \u{201c}Send\u{201d} in Mail"
        );
        assert_eq!(
            press_button("Send\nnow", None),
            "Press \u{201c}Send now\u{201d}"
        );
        assert_eq!(
            enter_with_default_button("Enter", "Pay", Some("Safari")),
            "Press Enter while \u{201c}Pay\u{201d} is the default button in Safari"
        );
        assert_eq!(
            run_in_terminal("rm -rf ~/x", Some("Terminal")),
            "Run a command in a terminal in Terminal: rm -rf ~/x (together with anything typed there before)"
        );
        assert_eq!(
            run_in_terminal("", None),
            "Press Enter in a terminal, which runs what is typed there"
        );
    }
}
