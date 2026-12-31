package com.agenthub.kit.control

import com.agenthub.kit.MouseButton
import com.agenthub.kit.PixelSize
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertFalse
import kotlin.test.assertTrue

class ActRisksTest {
    private val display = PixelSize(1080, 2400)
    private val geometry = CaptureGeometry.forDisplay(display)
    private val send = ScreenElement(1, 0, "button", "Send", null, false, PixelRect(900, 2200, 1060, 2300))
    private val unlabelled = ScreenElement(2, 1, "button", null, null, false, PixelRect(0, 2200, 160, 2300))
    private val field = ScreenElement(3, 2, "textfield", "Message", null, false, PixelRect(200, 2200, 880, 2300))
    private val elements = listOf(send, unlabelled, field)
    private val planner = AgentActionPlanner(geometry) { id -> elements.first { it.id == id }.bounds.centre }

    private val chat = ForegroundApp("Chat", "com.example.chat")
    private val termux = ForegroundApp("Termux", "com.termux")

    private fun risks(vararg actions: AgentAction, confirm: String? = null, on: List<ScreenElement> = elements, app: ForegroundApp = chat) =
        ActRisks(actions.toList(), confirm).all(planner, on, app)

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
        assertEquals(emptyList(), ActRisks(listOf(AgentAction.Scroll(Target.Point(300, 300), 0, 500)), null).risks(0, planner, elements, chat))
    }

    // ------------------------------------------------------------ terminals, as plan.rs's tests

    /** The terminal's screen: one big view, which Termux reports as pressable and without a label. */
    private val console = ScreenElement(1, 0, "button", null, null, false, PixelRect(0, 0, 1080, 2400))

    private fun afterTyping(keys: String, app: ForegroundApp) = risks(AgentAction.Type("rm -rf build"), AgentAction.Key(keys), app = app)

    @Test
    fun `every key a shell runs the line or pastes with asks in a terminal and only Enter elsewhere`() {
        val run = "Run a command in a terminal in Termux: rm -rf build (together with anything typed there before)"
        val paste = "Paste into a terminal in Termux, which runs the pasted text if it holds a line break"
        val enter = Prompts.pressEnter("Chat")
        val table = listOf(
            Triple("enter", run, enter),
            Triple("shift+enter", run, enter),
            Triple("alt+enter", run, enter),
            Triple("ctrl+enter", run, enter),
            Triple("numpadenter", run, enter),
            Triple("ctrl+m", run, enter),
            Triple("ctrl+j", run, enter),
            Triple("ctrl+o", run, null),
            Triple("ctrl+x", run, null),
            Triple("ctrl+v", paste, null),
            Triple("ctrl+shift+v", paste, null),
            Triple("meta+v", paste, null),
            Triple("win+v", paste, null),
            Triple("shift+insert", paste, null),
        )
        for ((keys, inTerminal, elsewhere) in table) {
            assertEquals(listOf(inTerminal), afterTyping(keys, termux), "$keys in a terminal")
            assertEquals(listOfNotNull(elsewhere), afterTyping(keys, chat), "$keys in Chat")
        }
    }

    @Test
    fun `ordinary keys in a terminal ask nothing`() {
        for (keys in listOf("ctrl+c", "ctrl+shift+o", "alt+o", "ctrl+alt+x", "tab", "up", "ctrl+r", "shift+v", "v", "insert", "ctrl+insert", "o")) {
            assertEquals(emptyList(), afterTyping(keys, termux), keys)
        }
    }

    @Test
    fun `a terminal is known by its name or its package`() {
        val run = Prompts.runInTerminal("", "Termux")
        assertEquals(listOf(run), risks(AgentAction.Key("ctrl+o"), app = ForegroundApp("Termux", null)))
        assertEquals(listOf(run), risks(AgentAction.Key("ctrl+o"), app = ForegroundApp("Termux", "com.example.unknown")))
        assertEquals(listOf(Prompts.runInTerminal("", "终端模拟器")), risks(AgentAction.Key("ctrl+o"), app = ForegroundApp("终端模拟器", "com.termux")))
        for (app in listOf("ConnectBot", "JuiceSSH", "Terminal", "Windows Terminal")) assertTrue(Labels.isTerminal(app, null), app)
        for (pkg in listOf("org.connectbot", "com.sonelli.juicessh", "com.server.auditor.ssh.client", "jackpal.androidterm")) assertTrue(Labels.isTerminal(null, pkg), pkg)
        assertFalse(Labels.isTerminal("Messages", "com.google.android.apps.messaging"))
        assertFalse(Labels.isTerminal(null, null))
    }

    @Test
    fun `a terminal runs the line typed since the last Enter, Ctrl+O or Ctrl+X`() {
        assertEquals(
            listOf(
                Prompts.runInTerminal("cd build", "Termux"),
                Prompts.runInTerminal("make", "Termux"),
                Prompts.pasteInTerminal("Termux"),
                Prompts.runInTerminal("rm -rf out", "Termux"),
                "Press Enter in a terminal in Termux, which runs what is typed there",
            ),
            risks(
                AgentAction.Type("cd "),
                AgentAction.Type("build\nmake\nrm -rf "),
                AgentAction.Key("ctrl+v"),
                AgentAction.Type("out"),
                AgentAction.Key("ctrl+o"),
                AgentAction.Key("ctrl+x"),
                app = termux,
            ),
        )
        assertEquals(listOf(Prompts.runInTerminal("ls", "Termux")), risks(AgentAction.Type("ls\n"), app = termux))
        assertEquals(listOf(Prompts.pressEnter("Chat")), risks(AgentAction.Type("hi\nthere\n")))
        assertEquals(emptyList(), risks(AgentAction.Type("ls"), app = termux), "typing alone runs nothing")
    }

    @Test
    fun `a right or middle click, or a Paste menu entry, pastes in a terminal`() {
        val paste = Prompts.pasteInTerminal("Termux")
        fun click(button: MouseButton, app: ForegroundApp, on: List<ScreenElement> = listOf(console)) =
            risks(AgentAction.Click(Target.Point(288, 640), button, 1), on = on, app = app)
        assertEquals(listOf(paste), click(MouseButton.Right, termux))
        assertEquals(listOf(paste), click(MouseButton.Middle, termux))
        assertEquals(emptyList(), click(MouseButton.Left, termux))
        assertEquals(emptyList(), click(MouseButton.Right, chat))
        // The "Paste" entry of the menu a long press opened, at the touch (288, 640), (541, 1201) on the display.
        val menu = ScreenElement(2, 1, "button", "Paste", null, false, PixelRect(500, 1100, 700, 1300))
        assertEquals(listOf(paste), click(MouseButton.Left, termux, on = listOf(console, menu)))
        assertEquals(emptyList(), click(MouseButton.Left, chat, on = listOf(console, menu)), "pasting into a chat runs nothing")
    }

    @Test
    fun `typing a control character refuses the whole act, but line breaks and tabs can be typed`() {
        val written = mapOf(
            '\u0003' to "'\\u{3}'", '\u000f' to "'\\u{f}'", '\u001b' to "'\\u{1b}'", '\u007f' to "'\\u{7f}'", '\u0000' to "'\\0'",
            '\u0085' to "'\\u{85}'", '\u009f' to "'\\u{9f}'",
        )
        for ((c, shown) in written) {
            val refused = assertFailsWith<ControlCharacterException> { planner.plan(AgentAction.Type("ls$c")) }
            assertEquals("cannot type the control character $shown: only text, line breaks and tabs can be typed; send keys with `key`", refused.message)
        }
        assertEquals(
            listOf(DeviceStep.TypeText("a\tb"), DeviceStep.ImeEnter, DeviceStep.TypeText("c"), DeviceStep.ImeEnter),
            planner.plan(AgentAction.Type("a\tb\r\nc\n")),
        )
    }

    private fun button(text: String, bounds: PixelRect) =
        NodeFacts(0, "android.widget.Button", text, null, null, bounds, true, true, true, false, false, false, false, false, false, false)
}
