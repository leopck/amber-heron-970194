package com.agenthub.kit

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNull
import kotlin.test.assertTrue

class RemoteGesturesTest {
    // A 1000×500 remote screen in a 500×500 view: half size, centred vertically (125 px bars above and below).
    private val viewport = RemoteViewport(PixelSize(1000, 500), ViewSize(500f, 500f))

    @Test
    fun `view points map to remote pixels through the letterbox`() {
        assertEquals(0.5f, viewport.scale)
        assertEquals(RemotePoint(0, 0), viewport.remotePoint(ViewPoint(0f, 125f)))
        assertEquals(RemotePoint(500, 250), viewport.remotePoint(ViewPoint(250f, 250f)))
        assertEquals(RemotePoint(999, 499), viewport.remotePoint(ViewPoint(600f, 600f)))
    }

    @Test
    fun `zooming keeps the pixel under the fingers in place`() {
        val anchor = ViewPoint(100f, 200f)
        val before = viewport.remotePoint(anchor)
        val zoomed = viewport.zoomed(3f, anchor)
        assertEquals(1.5f, zoomed.scale)
        assertEquals(before, zoomed.remotePoint(anchor))
    }

    @Test
    fun `zoom stays between fitted and the maximum and a fitted picture cannot be moved`() {
        assertEquals(1f, viewport.zoomed(0.2f, ViewPoint(250f, 250f)).zoom)
        assertEquals(RemoteViewport.MAX_ZOOM, viewport.zoomed(100f, ViewPoint(250f, 250f)).zoom)
        assertEquals(ViewPoint(0f, 0f), viewport.panned(80f, 80f).offset)
    }

    @Test
    fun `a short touch clicks where the finger went down`() {
        val gesture = OneFingerGesture(touchSlopPx = 10f)
        gesture.down(0, ViewPoint(250f, 250f))
        assertEquals(emptyList(), gesture.move(50, ViewPoint(254f, 252f), viewport))
        assertEquals(RemoteInput.click(RemotePoint(500, 250)), gesture.up(120, ViewPoint(254f, 252f), viewport))
    }

    @Test
    fun `holding still clicks the right button once, without a left click on release`() {
        val gesture = OneFingerGesture(touchSlopPx = 10f)
        gesture.down(0, ViewPoint(250f, 250f))
        assertEquals(emptyList(), gesture.hold(300, viewport))
        assertEquals(RemoteInput.click(RemotePoint(500, 250), MouseButton.Right), gesture.hold(OneFingerGesture.LONG_PRESS_MS, viewport))
        assertEquals(emptyList(), gesture.up(900, ViewPoint(250f, 250f), viewport))
    }

    @Test
    fun `moving past the slop drags with the press where the finger started`() {
        val gesture = OneFingerGesture(touchSlopPx = 10f)
        gesture.down(0, ViewPoint(100f, 200f))
        val start = gesture.move(30, ViewPoint(130f, 200f), viewport)
        assertEquals(
            listOf(
                RemoteInput.Move(RemotePoint(200, 150)),
                RemoteInput.Down(RemotePoint(200, 150), MouseButton.Left),
                RemoteInput.Move(RemotePoint(260, 150)),
            ),
            start,
        )
        assertEquals(listOf(RemoteInput.Move(RemotePoint(300, 150))), gesture.move(60, ViewPoint(150f, 200f), viewport))
        assertEquals(listOf(RemoteInput.Up(RemotePoint(300, 150), MouseButton.Left)), gesture.up(900, ViewPoint(150f, 200f), viewport))
    }

    @Test
    fun `a cancelled drag releases the button`() {
        val gesture = OneFingerGesture(touchSlopPx = 10f)
        gesture.down(0, ViewPoint(100f, 200f))
        gesture.move(30, ViewPoint(140f, 200f), viewport)
        assertEquals(listOf(RemoteInput.Up(RemotePoint(280, 150), MouseButton.Left)), gesture.cancel(viewport, ViewPoint(140f, 200f)))
    }

    @Test
    fun `two fingers decide once between scroll and zoom`() {
        val gesture = TwoFingerGesture()
        assertEquals(TwoFingerGesture.Intent.Undecided, gesture.update(1.02f, 3f, 3f, scrollThresholdPx = 20f))
        assertEquals(TwoFingerGesture.Intent.Scroll, gesture.update(1.0f, 0f, 30f, scrollThresholdPx = 20f))
        assertEquals(TwoFingerGesture.Intent.Scroll, gesture.update(2.0f, 0f, 30f, scrollThresholdPx = 20f))
    }

    @Test
    fun `slow scrolling keeps fractions and content follows the finger`() {
        val scroll = ScrollAccumulator()
        assertNull(scroll.add(0f, -0.6f))
        assertEquals(0 to 1, scroll.add(0f, -0.6f))
        assertEquals(0 to -3, scroll.add(0f, 3.2f))
    }

    @Test
    fun `the batcher merges moves and wheel steps but keeps clicks in order`() {
        val batcher = InputBatcher()
        val p = RemotePoint(1, 1)
        batcher.appendAll(listOf(RemoteInput.Move(p), RemoteInput.Move(RemotePoint(2, 2)), RemoteInput.Wheel(p, 0, 3), RemoteInput.Wheel(p, 1, 4)))
        batcher.appendAll(RemoteInput.click(RemotePoint(5, 5)))
        assertEquals(
            listOf(
                RemoteInput.Move(RemotePoint(2, 2)),
                RemoteInput.Wheel(p, 1, 7),
                RemoteInput.Move(RemotePoint(5, 5)),
                RemoteInput.Down(RemotePoint(5, 5), MouseButton.Left),
                RemoteInput.Up(RemotePoint(5, 5), MouseButton.Left),
            ),
            batcher.drain(),
        )
        assertTrue(batcher.isEmpty)
    }

    @Test
    fun `hardware keys are named like the web's KeyboardEvent code both ways`() {
        assertEquals("KeyA", HardwareKey.code(29))
        assertEquals("Digit0", HardwareKey.code(7))
        assertEquals("F12", HardwareKey.code(142))
        assertEquals("Backspace", HardwareKey.code(67))
        assertEquals("Enter", HardwareKey.code(66))
        assertNull(HardwareKey.code(0))
        assertEquals(66, HardwareKey.androidKeyCode("Enter"))
        assertEquals(54, HardwareKey.androidKeyCode("KeyZ"))
    }

    @Test
    fun `typed text goes over as text with line breaks and tabs as keys`() {
        assertEquals(
            listOf(RemoteInput.Text("héllo 👋")) + RemoteInput.press("Enter") + RemoteInput.Text("x") + RemoteInput.press("Tab"),
            SoftKeyboard.events("héllo 👋\r\nx\t"),
        )
    }
}
