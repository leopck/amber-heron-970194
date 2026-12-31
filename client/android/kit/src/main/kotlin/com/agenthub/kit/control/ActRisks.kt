package com.agenthub.kit.control

/**
 * What the phone recognises as needing the person in the actions of one `act`, by the rules of
 * client/crates/device/src/plan.rs; keep them in step. A press (a tap, a long press, or a drag, which taps where it
 * starts when it also ends there) is asked about on a consequential button, on an unlabelled one when something else
 * points to a risk, and where the phone sees no control at all. Enter is always asked about, with or without
 * modifiers, as Ctrl+M or Ctrl+J, and as a typed line break. A safety net with known gaps, not a guarantee.
 */
class ActRisks(private val actions: List<AgentAction>, confirm: String?) {
    /** The agent announced a consequential step itself. */
    private val agentConfirmed = !confirm.isNullOrBlank()

    /** Everything recognised in the whole batch against `elements`, all of the screen's (not only those listed). */
    fun all(planner: AgentActionPlanner, elements: List<ScreenElement>, app: String?): List<String> =
        actions.indices.mapNotNull { risk(it, planner, elements, app) }.distinct()

    /** Whether action `index` touches the screen where the phone must look again just before it runs. */
    fun presses(index: Int): Boolean = actions[index].let { it is AgentAction.Click || it is AgentAction.Drag }

    /** What action `index` would do that needs the person, against the screen's `elements` as they are now. */
    fun risk(index: Int, planner: AgentActionPlanner, elements: List<ScreenElement>, app: String?): String? = when (val action = actions[index]) {
        is AgentAction.Click -> press(planner.point(action.at), elements, app, typedBefore(index))
        is AgentAction.Drag -> press(planner.point(action.at), elements, app, typedBefore(index))
        is AgentAction.Key -> if (KeyPlans.isEnter(action.keys)) Prompts.pressEnter(app) else null
        is AgentAction.Type -> if (KeyPlans.hasLineBreak(action.text)) Prompts.pressEnter(app) else null
        is AgentAction.Move, is AgentAction.Scroll, is AgentAction.Open, is AgentAction.Wait -> null
    }

    /** Text typed earlier in this act, as when a form is filled before an unlabelled submit button. */
    private fun typedBefore(index: Int): Boolean = actions.subList(0, index).any { it is AgentAction.Type && it.text.isNotEmpty() }

    private fun press(point: DisplayPoint, elements: List<ScreenElement>, app: String?, typedBefore: Boolean): String? {
        val under = ElementFilter.elementsAt(elements, point)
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
}
