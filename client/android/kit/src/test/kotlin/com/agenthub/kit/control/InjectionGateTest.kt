package com.agenthub.kit.control

import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong
import kotlin.concurrent.thread
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertFalse
import kotlin.test.assertTrue

class InjectionGateTest {
    private val allowButton = PixelRect(600, 1500, 900, 1600)
    private val allowPoint = DisplayPoint(750f, 1550f)

    /**
     * The attack of the security review (N1): an allowed agent sends `[wait, click where Allow appears]`, then at once
     * a second `act` with `confirm`. The second call may only ask after the first call's steps are over, so the tap
     * can never land on its question.
     */
    @Test
    fun `an agent's earlier call cannot tap Allow on its later call's question`() {
        val gate = InjectionGate()
        val firstStarted = CountDownLatch(1)
        val tapAtMs = AtomicLong()
        val questionOpenAtTap = AtomicBoolean()
        val questionOpenedAtMs = AtomicLong()

        val first = thread {
            gate.oneCallAtATime {
                firstStarted.countDown()
                Thread.sleep(150) // the agent's `wait`
                questionOpenAtTap.set(gate.isAsking)
                tapAtMs.set(System.nanoTime())
                gate.check(listOf(allowPoint), windows = emptyList())
            }
        }
        firstStarted.await(1, TimeUnit.SECONDS)
        val second = thread {
            gate.oneCallAtATime {
                gate.asking {
                    questionOpenedAtMs.set(System.nanoTime())
                }
            }
        }
        first.join(2000)
        second.join(2000)

        assertFalse(questionOpenAtTap.get(), "no question was open when the first call tapped")
        assertTrue(questionOpenedAtMs.get() > tapAtMs.get(), "the second call asked only after the first call ended")
    }

    @Test
    fun `nothing is injected while a question is open, a viewer's touch included`() {
        val gate = InjectionGate()
        val refused = gate.asking {
            assertFailsWith<InjectionRefusedException> { gate.check(listOf(allowPoint), windows = emptyList()) }
            assertFailsWith<InjectionRefusedException> { gate.check(emptyList(), windows = emptyList()) }
            true
        }
        assertTrue(refused)
        gate.check(listOf(allowPoint), windows = emptyList())
    }

    /**
     * Review finding 2: Android's screen-sharing dialog is the system's, so no window check covers it. While it is up,
     * neither an agent nor a viewer may touch anything, and a viewer's input waits until capture has started.
     */
    @Test
    fun `nobody can tap Android's screen-sharing consent, and viewers wait until capture started`() {
        val gate = InjectionGate()
        val startPoint = DisplayPoint(800f, 1400f)
        assertFailsWith<InjectionRefusedException> { gate.checkViewer() }
        gate.shareScreen(
            askConsent = {
                assertFailsWith<InjectionRefusedException>("an agent's tap on Start") { gate.check(listOf(startPoint), windows = emptyList()) }
                assertFailsWith<InjectionRefusedException>("a viewer's input") { gate.checkViewer() }
                "grant"
            },
            startCapture = { grant ->
                assertEquals("grant", grant)
                assertFalse(gate.isAsking)
                assertFailsWith<InjectionRefusedException>("capture is still starting") { gate.checkViewer() }
            },
        )
        gate.checkViewer()
        gate.check(listOf(startPoint), windows = emptyList())
        gate.sharingEnded()
        assertFailsWith<InjectionRefusedException> { gate.checkViewer() }
    }

    /** Review round 6, finding 4: an agent's `show` text cannot stand beside a question, AgentHub's or Android's. */
    @Test
    fun `nothing an agent shows appears while a question is open`() {
        val gate = InjectionGate()
        gate.asking { assertFailsWith<InjectionRefusedException> { gate.checkShow() } }
        gate.shareScreen(askConsent = { assertFailsWith<InjectionRefusedException> { gate.checkShow() } }, startCapture = { })
        gate.checkShow()
    }

    @Test
    fun `refused or failed consent never lets a viewer in`() {
        val gate = InjectionGate()
        assertFailsWith<IllegalStateException> { gate.shareScreen(askConsent = { error("refused") }, startCapture = { _: Unit -> }) }
        assertFailsWith<IllegalStateException> { gate.shareScreen(askConsent = { }, startCapture = { error("capture failed") }) }
        assertFailsWith<InjectionRefusedException> { gate.checkViewer() }
    }

    @Test
    fun `touches and typing never reach AgentHub's own windows`() {
        val gate = InjectionGate()
        val own = listOf(ScreenWindow(allowButton, WindowKind.AgentHub))
        assertFailsWith<InjectionRefusedException> { gate.check(listOf(allowPoint), windows = own) }
        assertFailsWith<InjectionRefusedException> { gate.check(emptyList(), windows = emptyList(), focus = WindowKind.AgentHub) }
        gate.check(listOf(DisplayPoint(10f, 10f)), windows = own)
    }

    @Test
    fun `touches and typing never reach permission dialogs or AgentHub's settings pages`() {
        val gate = InjectionGate()
        val screen = PixelRect(0, 0, 1080, 2400)
        // A maker's own settings app, as Android names it on that phone.
        val kinds = WindowKinds(ownPackage = "com.agenthub.android", settingsPackage = "com.maker.settings")
        fun kind(pkg: String, namesAgentHub: Boolean = false, hasDialogButton: Boolean = false) =
            kinds.of(pkg, isAccessibilityOverlay = false, namesAgentHub = { namesAgentHub }, hasDialogButton = { hasDialogButton })

        val guarded = listOf(
            kind("com.google.android.permissioncontroller"),
            kind("com.android.packageinstaller"),
            kind("com.maker.settings", namesAgentHub = true),
            // Review round 6: another app's screen-recording consent and the USB debugging question.
            kind("com.android.systemui", hasDialogButton = true),
        )
        assertEquals(WindowKind.Ordinary, kind("com.android.systemui"), "the notification shade stays usable")
        for (dialog in guarded) {
            assertEquals(WindowKind.Guarded, dialog)
            assertFailsWith<InjectionRefusedException> { gate.check(listOf(allowPoint), windows = listOf(ScreenWindow(screen, dialog))) }
            assertFailsWith<InjectionRefusedException> { gate.check(emptyList(), windows = emptyList(), focus = dialog) }
        }
        assertEquals(WindowKind.AgentHub, kind("com.agenthub.android"))
        assertEquals(WindowKind.Ordinary, kind("com.maker.settings"), "other settings pages stay usable")
        val wifi = ScreenWindow(screen, kind("com.maker.settings"))
        gate.check(listOf(allowPoint), windows = listOf(wifi), focus = wifi.kind)
    }

    /** Android 14 and later withhold windows marked as sensitive (some permission dialogs) from AgentHub's service. */
    @Test
    fun `touches never reach a window whose content Android withholds`() {
        val gate = InjectionGate()
        val kinds = WindowKinds(ownPackage = "com.agenthub.android", settingsPackage = "com.android.settings")
        val withheld = kinds.of(null, isAccessibilityOverlay = false, namesAgentHub = { false }, hasDialogButton = { false })
        assertEquals(WindowKind.Withheld, withheld)
        val dialog = ScreenWindow(allowButton, withheld)
        val refused = assertFailsWith<InjectionRefusedException> { gate.check(listOf(allowPoint), windows = listOf(dialog)) }
        assertEquals(InjectionGate.WITHHELD_REFUSAL, refused.message)
        gate.check(listOf(DisplayPoint(10f, 10f)), windows = listOf(dialog))
        assertEquals(WindowKind.AgentHub, kinds.of(null, isAccessibilityOverlay = true, namesAgentHub = { false }, hasDialogButton = { false }))
    }

    @Test
    fun `calls run one after another`() {
        val gate = InjectionGate()
        val running = java.util.concurrent.atomic.AtomicInteger()
        var most = 0
        val threads = List(4) {
            thread {
                gate.oneCallAtATime {
                    val now = running.incrementAndGet()
                    synchronized(this) { most = maxOf(most, now) }
                    Thread.sleep(30)
                    running.decrementAndGet()
                }
            }
        }
        threads.forEach { it.join(2000) }
        assertEquals(1, most)
    }
}
