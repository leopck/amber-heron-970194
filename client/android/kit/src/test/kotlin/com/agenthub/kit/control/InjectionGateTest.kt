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
                gate.check(listOf(allowPoint), ownWindows = emptyList())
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
            assertFailsWith<InjectionRefusedException> { gate.check(listOf(allowPoint), ownWindows = emptyList()) }
            assertFailsWith<InjectionRefusedException> { gate.check(emptyList(), ownWindows = emptyList()) }
            true
        }
        assertTrue(refused)
        gate.check(listOf(allowPoint), ownWindows = emptyList())
    }

    @Test
    fun `touches and typing never reach AgentHub's own windows`() {
        val gate = InjectionGate()
        assertFailsWith<InjectionRefusedException> { gate.check(listOf(allowPoint), ownWindows = listOf(allowButton)) }
        assertFailsWith<InjectionRefusedException> { gate.check(emptyList(), ownWindows = emptyList(), focusInOwnWindow = true) }
        gate.check(listOf(DisplayPoint(10f, 10f)), ownWindows = listOf(allowButton))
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
