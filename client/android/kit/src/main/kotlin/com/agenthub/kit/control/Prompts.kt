// The words a person reads when an agent needs them, and the limits on text that comes from agents and apps.
// Same wording and rules as client/crates/device/src/prompts.rs; only what names the mouse and keyboard there names
// touch here. Keep them in step.
package com.agenthub.kit.control

object Prompts {
    const val ALLOW = "Allow"
    const val REFUSE = "Refuse"

    /** Shown beside the **Allow agents** switch. */
    const val ALLOW_AGENTS_EXPLANATION =
        "Agents working for you (the live assistant, and agents in your chats after you allow them) may look at this " +
            "screen, act on it and show things on it: they can use this phone as you would. The phone asks you first when " +
            "it recognises that an agent is about to send, buy, pay, publish or delete something, but it cannot recognise " +
            "everything. Touch the screen to take over and stop the agent."

    /**
     * Under the Allow control and Allow agents switches while off, as on the desktops
     * (client/crates/desktop/src/devices/page.rs, WHO_CAN_USE), with "phone" for "computer".
     */
    const val WHO_CAN_USE = "Whoever controls your AgentHub server, or your login, can use this phone while this is on."

    const val ACT_TITLE = "An agent needs your permission"
    /** Above what an agent shows on the screen with `show`, as on the desktops. */
    const val AGENT_SHOWS_HEADING = "The agent shows (not checked)"
    /** Above what the phone itself recognised in the planned actions. */
    const val DEVICE_SEES_HEADING = "This device sees"
    /** Above the agent's own description, which the phone cannot check. */
    const val AGENT_SAYS_HEADING = "The agent says (not checked)"
    const val ACT_FOOTNOTE = "Allow runs all of the agent's next steps; Refuse runs none of them."
    /** For a question in the middle of an `act`, after some steps already ran. */
    const val ACT_FOOTNOTE_PARTWAY = "Some of the agent's steps have already run. Allow runs the rest; Refuse stops here."

    const val APPROVE_TITLE = "Allow an agent to use this device?"
    const val APPROVE_AGENT_HEADING = "Agent"
    const val APPROVE_TASK_HEADING = "Task (as the agent describes it)"
    const val APPROVE_FOOTNOTE =
        "It may look at the screen, touch it and type until it finishes. Nothing is allowed if you do not answer within 2 minutes."

    const val AGENT_NAME_MAX_CHARS = 80
    const val TASK_MAX_CHARS = 300
    const val AGENT_SAYS_MAX_CHARS = 300
    const val LABEL_MAX_CHARS = 80
    const val APP_NAME_MAX_CHARS = 60
    const val COMMAND_MAX_CHARS = 200

    /**
     * One line of plain text, at most `maxChars` characters (code points): line breaks, tabs, control and invisible
     * formatting characters (which could imitate the dialog's own lines or reorder its text) become spaces, runs of
     * spaces become one, and a longer text ends in "…".
     */
    fun oneLine(text: String, maxChars: Int): String {
        val visible = StringBuilder(text.length)
        text.codePoints().forEach { c -> if (isHiddenOrBreaking(c)) visible.append(' ') else visible.appendCodePoint(c) }
        val line = visible.split(WHITESPACE).filter(String::isNotEmpty).joinToString(" ")
        if (line.codePointCount(0, line.length) <= maxChars) return line
        return line.substring(0, line.offsetByCodePoints(0, maxChars)).trimEnd() + "…"
    }

    /** “label”, quoted so a person sees where the app's text starts and ends. */
    fun quotedLabel(label: String): String = "\u201c${oneLine(label, LABEL_MAX_CHARS)}\u201d"

    fun pressButton(label: String, app: String?): String = "Press ${quotedLabel(label)}${inApp(app)}"

    /** A button whose app gives it no label, which is asked about only when something else points to a risk. */
    fun pressUnlabelled(app: String?): String = "Press a button without a label${inApp(app)}; this device cannot tell what it does"

    /** A touch where the phone finds no control it can read, such as a drawn button or a screen it could not read. */
    fun touchNoControl(app: String?): String = "Touch where this device sees no control${inApp(app)}; it cannot tell what this does"

    /** The keyboard's Enter sends a message in many apps, so the phone asks before an agent presses it. */
    fun pressEnter(app: String?): String = "Press the keyboard's Enter key${inApp(app)}, which may send what is typed"

    /** A paste into a terminal: the pasted text may end in a line break, which runs it. */
    fun pasteInTerminal(app: String?): String = "Paste into a terminal${inApp(app)}, which runs the pasted text if it holds a line break"

    /** Enter, Ctrl+O or Ctrl+X in a terminal, which runs `typed`, the line typed in this act since the last Enter. */
    fun runInTerminal(typed: String, app: String?): String {
        val command = oneLine(typed, COMMAND_MAX_CHARS)
        return if (command.isEmpty()) {
            "Press Enter in a terminal${inApp(app)}, which runs what is typed there"
        } else {
            "Run a command in a terminal${inApp(app)}: $command (together with anything typed there before)"
        }
    }

    private fun inApp(app: String?): String = app?.let { oneLine(it, APP_NAME_MAX_CHARS) }?.takeIf { it.isNotEmpty() }?.let { " in $it" }.orEmpty()

    private val WHITESPACE = Regex("\\s+")

    private fun isHiddenOrBreaking(c: Int): Boolean =
        Character.isISOControl(c) || c in 0x200B..0x200F || c in 0x2028..0x202E || c in 0x2060..0x2069 || c == 0xFEFF || c == 0x061C
}

/** What a person is asked before an agent's steps run (the `confirm` of `act`, or a recognised button). */
data class ActQuestion(
    /** Lines the phone built itself from what it recognised; never replaced by the agent's words. */
    val deviceSees: List<String>,
    /** The agent's own description, sanitised; null when it gave none. */
    val agentSays: String?,
) {
    companion object {
        fun of(recognised: List<String>, agentText: String?): ActQuestion =
            ActQuestion(recognised, agentText?.let { Prompts.oneLine(it, Prompts.AGENT_SAYS_MAX_CHARS) }?.takeIf { it.isNotEmpty() })
    }
}

/**
 * Allow takes a tap only [DELAY_MS] after the question was first drawn, so a tap meant for the app below cannot land
 * on it (as the desktops' question window).
 */
class AllowDelay {
    private var drawnAtMs: Long? = null

    /** The question was drawn; only the first drawing counts. */
    fun drawn(nowMs: Long) {
        if (drawnAtMs == null) drawnAtMs = nowMs
    }

    fun isArmed(nowMs: Long): Boolean = drawnAtMs?.let { nowMs - it >= DELAY_MS } == true

    companion object {
        const val DELAY_MS = 800L
    }
}

/** An ordinary agent asks once per run before it may use this phone; its texts are untrusted. */
data class ApproveQuestion(val agent: String, val task: String) {
    companion object {
        fun of(call: Call.Approve) = ApproveQuestion(
            Prompts.oneLine(call.agent, Prompts.AGENT_NAME_MAX_CHARS).ifEmpty { "An agent" },
            Prompts.oneLine(call.task, Prompts.TASK_MAX_CHARS),
        )
    }
}

/**
 * The person's answer to a question on the phone. Refusing is the default: no answer within the time, a dismissed
 * prompt and a locked screen all refuse.
 */
class PersonAnswer(private val askedAtMs: Long, private val timeoutMs: Long = TIMEOUT_MS) {
    enum class Outcome { Pending, Allowed, Refused }

    var outcome: Outcome = Outcome.Pending
        private set

    fun allow(nowMs: Long) = settle(nowMs, Outcome.Allowed)
    fun refuse() = settle(null, Outcome.Refused)
    fun dismissed() = settle(null, Outcome.Refused)
    fun screenLocked() = settle(null, Outcome.Refused)

    /**
     * Called by a timer; refuses once the time is up, and as soon as the screen is locked: whoever picks up a locked
     * phone must not be able to allow what its owner was asked.
     */
    fun tick(nowMs: Long, isScreenLocked: Boolean): Outcome {
        if (isScreenLocked) screenLocked()
        if (outcome == Outcome.Pending && nowMs - askedAtMs >= timeoutMs) outcome = Outcome.Refused
        return outcome
    }

    private fun settle(nowMs: Long?, answer: Outcome) {
        if (outcome != Outcome.Pending) return
        // An Allow that arrives after the time ran out is too late: the agent has been told no already.
        outcome = if (nowMs != null && nowMs - askedAtMs >= timeoutMs) Outcome.Refused else answer
    }

    companion object {
        const val TIMEOUT_MS = 120_000L
    }
}
