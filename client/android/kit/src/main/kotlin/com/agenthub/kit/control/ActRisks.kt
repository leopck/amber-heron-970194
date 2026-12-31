package com.agenthub.kit.control

import com.agenthub.kit.MouseButton

/** The app in front, as the desktops' `Focus`: the name a person sees and its package; either may be unknown. */
data class ForegroundApp(val name: String?, val packageName: String?) {
    val isTerminal: Boolean get() = Labels.isTerminal(name, packageName)
}

/**
 * What the phone recognises as needing the person in the actions of one `act`, by the rules of
 * client/crates/device/src/plan.rs; keep them in step. A press (a tap, a long press, or a drag, which taps where it
 * starts when it also ends there) is asked about on a consequential button, on an unlabelled one when something else
 * points to a risk, and where the phone sees no control at all. Enter is always asked about, with or without
 * modifiers, as Ctrl+M or Ctrl+J, and as a typed line break. In a terminal app Ctrl+O and Ctrl+X, which a shell takes
 * as running the line, and every paste (Ctrl+V, Shift+Insert, a right or middle click, a "Paste" menu entry) are
 * asked about too, and Enter names the line it runs. A safety net with known gaps, not a guarantee.
 */
class ActRisks(private val actions: List<AgentAction>, confirm: String?) {
    /** The agent announced a consequential step itself. */
    private val agentConfirmed = !confirm.isNullOrBlank()

    /** Everything recognised in the whole batch against `elements`, all of the screen's (not only those listed). */
    fun all(planner: AgentActionPlanner, elements: List<ScreenElement>, app: ForegroundApp): List<String> =
        actions.indices.flatMap { risks(it, planner, elements, app) }.distinct()

    /** Whether action `index` touches the screen where the phone must look again just before it runs. */
    fun presses(index: Int): Boolean = actions[index].let { it is AgentAction.Click || it is AgentAction.Drag }

    /** What action `index` would do that needs the person, against the screen's `elements` and the app as they are now. */
    fun risks(index: Int, planner: AgentActionPlanner, elements: List<ScreenElement>, app: ForegroundApp): List<String> =
        when (val action = actions[index]) {
            is AgentAction.Click -> touch(planner.point(action.at), action.button, elements, app, typedBefore(index))
            is AgentAction.Drag -> touch(planner.point(action.at), MouseButton.Left, elements, app, typedBefore(index))
            is AgentAction.Key -> key(action.keys, lineBefore(index), app)
            is AgentAction.Type -> typedLineBreaks(action.text, lineBefore(index), app)
            is AgentAction.Move, is AgentAction.Scroll, is AgentAction.Open, is AgentAction.Wait -> emptyList()
        }

    /** Text typed earlier in this act, as when a form is filled before an unlabelled submit button. */
    private fun typedBefore(index: Int): Boolean = actions.subList(0, index).any { it is AgentAction.Type && it.text.isNotEmpty() }

    /** The text typed in this act since the last Enter before action `index`: what a terminal would run. */
    private fun lineBefore(index: Int): String = actions.subList(0, index).fold("") { line, action ->
        when (action) {
            is AgentAction.Type -> KeyPlans.lines(action.text).let { lines -> if (lines.size == 1) line + action.text else lines.last() }
            is AgentAction.Key -> if (KeyPlans.submitKey(action.keys)?.endsLine == true) "" else line
            else -> line
        }
    }

    private fun touch(point: DisplayPoint, button: MouseButton, elements: List<ScreenElement>, app: ForegroundApp, typedBefore: Boolean): List<String> {
        val under = ElementFilter.elementsAt(elements, point)
        return listOfNotNull(press(under, app.name, typedBefore), paste(under, button, app))
    }

    private fun press(under: List<ScreenElement>, app: String?, typedBefore: Boolean): String? {
        // Which control is on top cannot be read reliably (a small link may lie under a wide "Buy now" drawn over
        // it), so any consequential control under the touch counts.
        under.firstOrNull { it.isPressable && it.label?.let(Labels::isConsequential) == true }?.let { risky ->
            return Prompts.pressButton(risky.label.orEmpty(), app)
        }
        val target = under.firstOrNull() ?: return Prompts.touchNoControl(app)
        val label = target.label
        return when {
            !target.isPressable -> null
            // Asking about every unlabelled button would teach people to stop reading the questions.
            label == null && (agentConfirmed || typedBefore) -> Prompts.pressUnlabelled(app)
            else -> null
        }
    }

    /**
     * A paste in a terminal: a right click (a long press here) or a middle click, as terminals paste on those, or a
     * touch on a "Paste" entry of the menu a long press opens.
     */
    private fun paste(under: List<ScreenElement>, button: MouseButton, app: ForegroundApp): String? {
        if (!app.isTerminal) return null
        val pastes = button != MouseButton.Left || under.any { it.isPressable && it.label?.let(Labels::isPaste) == true }
        return if (pastes) Prompts.pasteInTerminal(app.name) else null
    }

    private fun key(keys: String, line: String, app: ForegroundApp): List<String> = listOfNotNull(
        when (KeyPlans.submitKey(keys)) {
            SubmitKey.Enter -> enter(line, app)
            SubmitKey.RunLine -> if (app.isTerminal) Prompts.runInTerminal(line, app.name) else null
            SubmitKey.Paste -> if (app.isTerminal) Prompts.pasteInTerminal(app.name) else null
            null -> null
        },
    )

    /** Every line break of a typed text presses Enter, each running the line it ends in a terminal. */
    private fun typedLineBreaks(text: String, line: String, app: ForegroundApp): List<String> {
        val lines = KeyPlans.lines(text)
        val ended = (listOf(line + lines.first()) + lines.subList(1, lines.size)).dropLast(1)
        return ended.map { enter(it, app) }.distinct()
    }

    private fun enter(line: String, app: ForegroundApp): String =
        if (app.isTerminal) Prompts.runInTerminal(line, app.name) else Prompts.pressEnter(app.name)
}
