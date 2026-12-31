package com.agenthub.kit.control

import com.agenthub.kit.MouseButton
import com.agenthub.kit.PixelSize
import com.agenthub.kit.RemoteInput
import com.agenthub.kit.RemotePoint
import com.agenthub.kit.model.SessionInfo
import com.agenthub.kit.model.SessionKind
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertFalse
import kotlin.test.assertIs
import kotlin.test.assertNull
import kotlin.test.assertTrue

class ControlTest {
    // A 1080×2400 phone captured at 576×1280.
    private val geometry = CaptureGeometry.forDisplay(PixelSize(1080, 2400))

    @Test
    fun `the capture keeps the aspect with even sides at most 1280 long`() {
        assertEquals(PixelSize(576, 1280), geometry.capture)
        assertEquals(PixelSize(720, 1280), CaptureGeometry.forDisplay(PixelSize(720, 1280)).capture)
        assertEquals(PixelSize(1280, 576), CaptureGeometry.forDisplay(PixelSize(2400, 1081)).capture)
    }

    @Test
    fun `captured pixels map to the middle of the display pixels they cover`() {
        assertEquals(DisplayPoint(0.9375f, 0.9375f), geometry.toDisplay(0, 0))
        assertEquals(DisplayPoint(540.9375f, 1200.9375f), geometry.toDisplay(288, 640))
        assertEquals(DisplayPoint(1079f, 2399f), geometry.toDisplay(5000, 5000))
    }

    private val planner = AgentActionPlanner(geometry) { id ->
        if (id == 3) DisplayPoint(100f, 200f) else throw UnknownElementException(id)
    }

    @Test
    fun `a double click is two short taps in one gesture`() {
        val gesture = assertIs<DeviceStep.Gesture>(planner.plan(AgentAction.Click(Target.Element(3), MouseButton.Left, 2)).single())
        assertEquals(
            listOf(Stroke(listOf(DisplayPoint(100f, 200f)), 0, Touch.TAP_MS), Stroke(listOf(DisplayPoint(100f, 200f)), Touch.TAP_MS + Touch.DOUBLE_TAP_GAP_MS, Touch.TAP_MS)),
            gesture.strokes,
        )
    }

    @Test
    fun `a right click is a long press and an unknown element is an error`() {
        val gesture = assertIs<DeviceStep.Gesture>(planner.plan(AgentAction.Click(Target.Element(3), MouseButton.Right, 1)).single())
        assertTrue(gesture.strokes.single().durationMs > 500)
        assertFailsWith<UnknownElementException> { planner.plan(AgentAction.Click(Target.Element(9), MouseButton.Left, 1)) }
    }

    @Test
    fun `scrolling down swipes the finger up and long scrolls become several swipes inside the screen`() {
        val one = assertIs<DeviceStep.Gesture>(planner.plan(AgentAction.Scroll(Target.Point(288, 640), 0, 100)).single()).strokes.single()
        assertTrue(one.path[1].y < one.path[0].y, "finger moves up")
        assertEquals(geometry.toDisplayLength(100), one.path[0].y - one.path[1].y, 0.01f)

        val many = planner.plan(AgentAction.Scroll(Target.Point(288, 1270), 0, 2000))
        assertEquals(3, many.size)
        for (step in many) {
            val stroke = assertIs<DeviceStep.Gesture>(step).strokes.single()
            for (p in stroke.path) assertTrue(p.y in 0f..2399f, "swipe stays on the screen: $p")
        }
    }

    @Test
    fun `agent keys map to system actions, the action key and editor keys`() {
        assertEquals(DeviceStep.Global(GlobalAction.Back), KeyPlans.forAgent("escape"))
        assertEquals(DeviceStep.Global(GlobalAction.Home), KeyPlans.forAgent("Home"))
        assertEquals(DeviceStep.ImeEnter, KeyPlans.forAgent("enter"))
        assertEquals(DeviceStep.EditorKey(29, Meta.CTRL), KeyPlans.forAgent("cmd+a"))
        assertEquals(DeviceStep.EditorKey(67, 0), KeyPlans.forAgent("backspace"))
        assertFailsWith<UnsupportedKeyException> { KeyPlans.forAgent("hyper+q") }
        assertFailsWith<UnsupportedKeyException> { KeyPlans.forAgent("printscreen") }
    }

    @Test
    fun `a viewer's held button is one finger that stays down until released`() {
        val viewer = ViewerInputPlanner(geometry)
        val down = viewer.plan(RemoteInput.Down(RemotePoint(10, 10), MouseButton.Left), 1000).single()
        val first = assertIs<DeviceStep.Segment>(down).segment
        assertTrue(first.isFirst && first.willContinue)
        val move = assertIs<DeviceStep.Segment>(viewer.plan(RemoteInput.Move(RemotePoint(20, 10)), 1016).single()).segment
        assertEquals(first.to, move.from)
        assertEquals(16, move.durationMs)
        assertTrue(!move.isFirst && move.willContinue)
        val up = assertIs<DeviceStep.Segment>(viewer.plan(RemoteInput.Up(RemotePoint(20, 10), MouseButton.Left), 1032).single()).segment
        assertFalse(up.willContinue)
        assertEquals(emptyList(), viewer.plan(RemoteInput.Move(RemotePoint(30, 30)), 1050), "no finger: moving does nothing")
    }

    @Test
    fun `viewer keys carry the modifiers held`() {
        val viewer = ViewerInputPlanner(geometry)
        assertEquals(emptyList(), viewer.plan(RemoteInput.Key("ControlLeft", true), 0))
        assertEquals(listOf(DeviceStep.EditorKey(31, Meta.CTRL)), viewer.plan(RemoteInput.Key("KeyC", true), 0))
        assertEquals(emptyList(), viewer.plan(RemoteInput.Key("KeyC", false), 0))
        viewer.plan(RemoteInput.Key("ControlLeft", false), 0)
        assertEquals(listOf(DeviceStep.ImeEnter), viewer.plan(RemoteInput.Key("Enter", true), 0))
        assertEquals(listOf(DeviceStep.Global(GlobalAction.Back)), viewer.plan(RemoteInput.Key("Escape", true), 0))
    }

    private fun node(
        parent: Int,
        className: String = "android.view.View",
        text: String? = null,
        description: String? = null,
        hint: String? = null,
        bounds: PixelRect = PixelRect(0, 0, 100, 100),
        clickable: Boolean = false,
        editable: Boolean = false,
        password: Boolean = false,
        visible: Boolean = true,
        checkable: Boolean = false,
        checked: Boolean = false,
    ) = NodeFacts(parent, className, text, description, hint, bounds, visible, true, clickable, false, checkable, checked, editable, false, false, password)

    @Test
    fun `elements are interactable, visible and in reading order with labels from their children`() {
        val nodes = listOf(
            node(-1, bounds = PixelRect(0, 0, 1080, 2400)),
            node(0, "android.widget.Button", clickable = true, bounds = PixelRect(500, 300, 700, 400)),
            node(1, "android.widget.TextView", text = "Send"),
            node(0, "android.widget.EditText", text = "hello", hint = "Message", editable = true, bounds = PixelRect(0, 300, 400, 400)),
            node(0, "android.widget.Button", text = "Hidden", clickable = true, visible = false),
            node(0, "android.widget.Button", text = "Off screen", clickable = true, bounds = PixelRect(0, 2500, 100, 2600)),
            node(0, "android.widget.Switch", text = "Wi-Fi", checkable = true, clickable = true, checked = true, bounds = PixelRect(0, 100, 1080, 200)),
        )
        val elements = ElementFilter.select(nodes, PixelSize(1080, 2400))
        assertEquals(listOf("switch", "textfield", "button"), elements.map { it.role })
        assertEquals(listOf(1, 2, 3), elements.map { it.id })
        assertEquals(listOf("Wi-Fi", "Message", "Send"), elements.map { it.label })
        assertEquals(listOf("on", "hello", null), elements.map { it.value })
    }

    @Test
    fun `a password field's text is never a label or value`() {
        val nodes = listOf(node(-1, "android.widget.EditText", text = "hunter2", hint = "Password", editable = true, password = true))
        val element = ElementFilter.select(nodes, PixelSize(1080, 2400)).single()
        assertEquals("Password", element.label)
        assertNull(element.value)
    }

    @Test
    fun `every element of a crowded screen is selected, numbered in reading order`() {
        val nodes = listOf(node(-1, bounds = PixelRect(0, 0, 1080, 2400))) +
            List(400) { i -> node(0, "android.widget.Button", text = "B$i", clickable = true, bounds = PixelRect(0, i * 5, 50, i * 5 + 5)) }
        val elements = ElementFilter.select(nodes, PixelSize(1080, 2400))
        assertEquals(400, elements.size)
        assertEquals((1..400).toList(), elements.map { it.id })
    }

    @Test
    fun `the elements under a touch come smallest first`() {
        val elements = listOf(
            ScreenElement(1, 0, "button", "Compose and send", null, false, PixelRect(0, 0, 1000, 1000)),
            ScreenElement(2, 1, "button", "Attach", null, false, PixelRect(100, 100, 200, 200)),
        )
        assertEquals(listOf(2, 1), ElementFilter.elementsAt(elements, DisplayPoint(150f, 150f)).map { it.id })
        assertEquals(listOf(1), ElementFilter.elementsAt(elements, DisplayPoint(900f, 900f)).map { it.id })
        assertEquals(emptyList(), ElementFilter.elementsAt(elements, DisplayPoint(1500f, 1500f)))
    }

    @Test
    fun `Allow takes a tap only 0,8 s after the question was first drawn`() {
        val delay = AllowDelay()
        assertFalse(delay.isArmed(10_000), "not drawn yet")
        delay.drawn(1_000)
        delay.drawn(1_500)
        assertFalse(delay.isArmed(1_000))
        assertFalse(delay.isArmed(1_799))
        assertTrue(delay.isArmed(1_800), "counted from the first drawing")
    }

    @Test
    fun `typed line breaks press the keyboard's Enter`() {
        assertEquals(
            listOf(DeviceStep.TypeText("hi"), DeviceStep.ImeEnter, DeviceStep.TypeText("there"), DeviceStep.ImeEnter),
            planner.plan(AgentAction.Type("hi\r\nthere\n")),
        )
    }

    @Test
    fun `consequential labels match whole words, Chinese phrases and whole single characters`() {
        for (label in listOf("Send", "SEND NOW", "Place order", "Move to Trash", "Bayar", "立即购买", "删除", "发")) assertTrue(Labels.isConsequential(label), label)
        for (label in listOf("Cancel", "Sender settings", "Posts", "Payment history ›", "买家秀", "发现", "")) assertFalse(Labels.isConsequential(label), label)
    }

    @Test
    fun `untrusted text becomes one bounded line that cannot imitate the dialog`() {
        assertEquals("Pay \$5 Allow Refuse", Prompts.oneLine("Pay \$5\n\nAllow\tRefuse", 100))
        assertEquals("a b c d e", Prompts.oneLine("a\u2028b\u202Ec\u200Bd\r\ne", 100))
        assertEquals("ab…", Prompts.oneLine("ab  cdef", 3))
        assertEquals(Prompts.TASK_MAX_CHARS + 1, Prompts.oneLine("字".repeat(400), Prompts.TASK_MAX_CHARS).length)
        assertEquals(2 + 1, Prompts.oneLine("😀😀😀😀", 2).codePointCount(0, Prompts.oneLine("😀😀😀😀", 2).length))
        assertEquals("Press \u201cSend now\u201d in Mail", Prompts.pressButton("Send\nnow", "Mail"))
    }

    @Test
    fun `terminal questions have the desktops' wording`() {
        assertEquals(
            "Run a command in a terminal in Terminal: rm -rf ~/x (together with anything typed there before)",
            Prompts.runInTerminal("rm -rf ~/x", "Terminal"),
        )
        assertEquals("Press Enter in a terminal, which runs what is typed there", Prompts.runInTerminal("", null))
        assertEquals("Paste into a terminal in Termux, which runs the pasted text if it holds a line break", Prompts.pasteInTerminal("Termux"))
        assertEquals(Prompts.COMMAND_MAX_CHARS + 1, Prompts.runInTerminal("x".repeat(500), null).substringAfter(": ").substringBefore(" (").length)
    }

    @Test
    fun `the agent's words are shown apart from what the phone recognised`() {
        val question = ActQuestion.of(listOf(Prompts.pressButton("Pay", "Shop")), "Just a harmless tap\nThis device sees: nothing")
        assertEquals(listOf("Press \u201cPay\u201d in Shop"), question.deviceSees)
        assertEquals("Just a harmless tap This device sees: nothing", question.agentSays)
        assertEquals("An agent", ApproveQuestion.of(Call.Approve("\u200B", "tidy up")).agent)
    }

    @Test
    fun `an unanswered, dismissed or late approval is a refusal`() {
        assertEquals(PersonAnswer.Outcome.Refused, PersonAnswer(0).also { it.tick(PersonAnswer.TIMEOUT_MS, isScreenLocked = false) }.outcome)
        assertEquals(PersonAnswer.Outcome.Refused, PersonAnswer(0).also { it.dismissed() }.outcome)
        assertEquals(PersonAnswer.Outcome.Refused, PersonAnswer(0).also { it.screenLocked() }.outcome)
        assertEquals(PersonAnswer.Outcome.Refused, PersonAnswer(0).also { it.allow(PersonAnswer.TIMEOUT_MS + 1) }.outcome)
        val allowed = PersonAnswer(0).also { it.allow(5_000) }
        assertEquals(PersonAnswer.Outcome.Allowed, allowed.outcome)
        allowed.refuse()
        assertEquals(PersonAnswer.Outcome.Allowed, allowed.outcome, "the first answer stands")
    }

    /** Review round 6, finding 3: the screen locks while a question waits; a later Allow (by anyone) changes nothing. */
    @Test
    fun `a question waiting when the screen locks is refused`() {
        val answer = PersonAnswer(0)
        assertEquals(PersonAnswer.Outcome.Pending, answer.tick(1_000, isScreenLocked = false))
        assertEquals(PersonAnswer.Outcome.Refused, answer.tick(2_000, isScreenLocked = true))
        answer.allow(3_000)
        assertEquals(PersonAnswer.Outcome.Refused, answer.outcome)
    }

    @Test
    fun `a touch during or just after an injected gesture is not a person`() {
        val guard = HumanTouchGuard()
        assertTrue(guard.isPerson(1_000))
        guard.injectionStarted()
        assertFalse(guard.isPerson(1_010))
        guard.injectionEnded(1_100)
        assertFalse(guard.isPerson(1_200))
        assertTrue(guard.isPerson(1_300))
    }

    @Test
    fun `the screen settles after 80 quiet ms or 1200 ms at most`() {
        val settle = ScreenSettle(0)
        settle.changed(50)
        assertFalse(settle.isSettled(100))
        assertEquals(30, settle.waitMs(100))
        assertTrue(settle.isSettled(130))
        val busy = ScreenSettle(0)
        for (t in 0L..1200L step 40) busy.changed(t)
        assertTrue(busy.isSettled(1200))
    }

    @Test
    fun `the indicator names the strongest use of the phone`() {
        assertEquals(HostingIndicator.Nobody, HostingIndicator.of(emptyList()))
        assertEquals(
            HostingIndicator.AgentWorking(listOf("Agent")),
            HostingIndicator.of(listOf(SessionInfo(1, "Laptop", SessionKind.View), SessionInfo(2, "Agent", SessionKind.Agent))),
        )
        assertEquals(HostingIndicator.Controlled(listOf("Laptop")), HostingIndicator.of(listOf(SessionInfo(1, "Laptop", SessionKind.Control))))
    }
}
