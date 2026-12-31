package com.agenthub.kit.control

import com.agenthub.kit.MouseButton
import com.agenthub.kit.PixelSize
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNull

class ActRisksTest {
    private val display = PixelSize(1080, 2400)
    private val geometry = CaptureGeometry.forDisplay(display)
    private val send = ScreenElement(1, 0, "button", "Send", null, false, PixelRect(900, 2200, 1060, 2300))
    private val unlabelled = ScreenElement(2, 1, "button", null, null, false, PixelRect(0, 2200, 160, 2300))
    private val field = ScreenElement(3, 2, "textfield", "Message", null, false, PixelRect(200, 2200, 880, 2300))
    private val elements = listOf(send, unlabelled, field)
    private val planner = AgentActionPlanner(geometry) { id -> elements.first { it.id == id }.bounds.centre }

    private fun risks(vararg actions: AgentAction, confirm: String? = null, on: List<ScreenElement> = elements) =
        ActRisks(actions.toList(), confirm).all(planner, on, "Chat")

    private fun tap(element: ScreenElement) = AgentAction.Click(Target.Element(element.id), MouseButton.Left, 1)

    /** A capture pixel that lands inside `element`. */
    private fun captured(element: ScreenElement): Pair<Int, Int> = geometry.toCapture(element.bounds.centre)

    @Test
    fun `a drag that starts on Send is asked about like a tap there`() {
        val (x, y) = captured(send)
        assertEquals(listOf(Prompts.pressButton("Send", "Chat")), risks(AgentAction.Drag(Target.Element(send.id), x, y)))
        assertEquals(listOf(Prompts.pressButton("Send", "Chat")), risks(AgentAction.Drag(Target.Point(x, y), 10, 10)))
    }

    @Test
    fun `a Send button below the first 150 elements is still recognised`() {
        val crowd = listOf(NodeFacts(-1, "android.widget.FrameLayout", null, null, null, PixelRect(0, 0, 1080, 2400), true, true, false, false, false, false, false, false, false, false)) +
            List(300) { i -> button(text = "Item $i", bounds = PixelRect(0, i * 7, 1080, i * 7 + 7)) } +
            button(text = "Send", bounds = send.bounds)
        val all = ElementFilter.select(crowd, display)
        val (x, y) = captured(send)
        assertEquals(listOf(Prompts.pressButton("Send", "Chat")), risks(AgentAction.Click(Target.Point(x, y), MouseButton.Left, 1), on = all))
    }

    @Test
    fun `Enter with modifiers, Ctrl+M, Ctrl+J and typed line breaks count as Enter`() {
        val enter = listOf(Prompts.pressEnter("Chat"))
        for (keys in listOf("enter", "Return", "ctrl+enter", "shift+enter", "cmd+return", "ctrl+m", "ctrl+j")) {
            assertEquals(enter, risks(AgentAction.Key(keys)), keys)
        }
        assertEquals(enter, risks(AgentAction.Type("hello\n")))
        assertEquals(emptyList(), risks(AgentAction.Key("m"), AgentAction.Key("shift+j"), AgentAction.Type("hello")))
    }

    @Test
    fun `an unlabelled button is asked about only after typing or with the agent's confirm`() {
        assertEquals(emptyList(), risks(tap(unlabelled)))
        assertEquals(listOf(Prompts.pressUnlabelled("Chat")), risks(AgentAction.Type("hi"), tap(unlabelled)))
        assertEquals(listOf(Prompts.pressUnlabelled("Chat")), risks(tap(unlabelled), confirm = "Send the reply"))
        assertEquals(emptyList(), risks(tap(unlabelled), AgentAction.Type("hi")), "typing after the press does not count")
    }

    @Test
    fun `a touch where the phone sees no control, or on a screen it could not read, is always asked about`() {
        assertEquals(listOf(Prompts.touchNoControl("Chat")), risks(AgentAction.Click(Target.Point(300, 300), MouseButton.Left, 1)))
        val (x, y) = captured(send)
        assertEquals(listOf(Prompts.touchNoControl("Chat")), risks(AgentAction.Click(Target.Point(x, y), MouseButton.Left, 1), on = emptyList()))
    }

    /** Review round 6, finding 1: a small harmless link under a wide "Buy now" must not hide it, for a tap or a drag. */
    @Test
    fun `a harmless link under a wide Buy now button does not hide it`() {
        val buy = ScreenElement(1, 0, "button", "Buy now", null, false, PixelRect(0, 1000, 1080, 1200))
        val terms = ScreenElement(2, 1, "link", "Terms", null, false, PixelRect(400, 1050, 600, 1150))
        val (x, y) = geometry.toCapture(terms.bounds.centre)
        val expected = listOf(Prompts.pressButton("Buy now", "Chat"))
        assertEquals(expected, risks(AgentAction.Click(Target.Point(x, y), MouseButton.Left, 1), on = listOf(buy, terms)))
        assertEquals(expected, risks(AgentAction.Drag(Target.Point(x, y), x, y), on = listOf(buy, terms)))
    }

    @Test
    fun `controls that are not pressable and harmless buttons need nobody`() {
        assertEquals(emptyList(), risks(tap(field)))
        assertNull(ActRisks(listOf(AgentAction.Scroll(Target.Point(300, 300), 0, 500)), null).risk(0, planner, elements, "Chat"))
    }

    private fun button(text: String, bounds: PixelRect) =
        NodeFacts(0, "android.widget.Button", text, null, null, bounds, true, true, true, false, false, false, false, false, false, false)
}
