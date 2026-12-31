package com.agenthub.android.device

import android.content.Context
import android.graphics.Bitmap
import android.graphics.ColorSpace
import android.os.Build
import android.os.SystemClock
import android.view.Display
import androidx.annotation.RequiresApi
import androidx.core.content.ContextCompat
import com.agenthub.kit.CallAnswer
import com.agenthub.kit.Picture
import com.agenthub.kit.PixelSize
import com.agenthub.kit.control.ActQuestion
import com.agenthub.kit.control.ActRisks
import com.agenthub.kit.control.AgentActionPlanner
import com.agenthub.kit.control.ApproveQuestion
import com.agenthub.kit.control.Call
import com.agenthub.kit.control.CaptureGeometry
import com.agenthub.kit.control.ElementFilter
import com.agenthub.kit.control.ForegroundApp
import com.agenthub.kit.control.Mark
import com.agenthub.kit.control.PixelRect
import com.agenthub.kit.control.Prompts
import com.agenthub.kit.control.ScreenElement
import com.agenthub.kit.control.ScreenSettle
import com.agenthub.kit.control.UnknownElementException
import java.io.ByteArrayOutputStream
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlin.math.max
import kotlin.math.roundToInt

class AgentRefusedException(message: String) : Exception(message)

/**
 * What an agent does on this phone: look (a picture and the elements), act (after the person allowed anything the
 * phone recognises as consequential, and whatever the agent itself asked to confirm), show, and ask once per run
 * for approval. A person touching the screen stops an act between two steps.
 */
class AgentWork(private val context: Context) {
    /**
     * All elements of the last look or act, of which the agent was given the first [ElementFilter.MAX_ELEMENTS]; those
     * ids are valid until the next one.
     */
    @Volatile
    private var elements: List<ScreenElement> = emptyList()

    @Volatile
    private var personTookOverAtMs = 0L

    fun personTookOver(atMs: Long) {
        personTookOverAtMs = atMs
    }

    /** One call at a time (Gates.injection), so no earlier call's steps run while a later one asks the person. */
    fun run(call: Call, geometry: CaptureGeometry, cancelled: () -> Boolean): CallAnswer = Gates.injection.oneCallAtATime {
        when (call) {
            is Call.Look -> screenAnswer(geometry, call.edge, note = null)
            is Call.Act -> act(call, geometry, cancelled)
            is Call.Show -> show(call, geometry)
            is Call.Approve -> CallAnswer.Approval(approve(call, cancelled))
        }
    }

    private fun act(call: Call.Act, geometry: CaptureGeometry, cancelled: () -> Boolean): CallAnswer {
        val service = ControlService.require()
        val listed = elements.take(ElementFilter.MAX_ELEMENTS)
        val planner = AgentActionPlanner(geometry) { id -> listed.firstOrNull { it.id == id }?.bounds?.centre ?: throw UnknownElementException(id) }
        // Every action is planned before anything runs: an unknown element or key, or a control character in typed
        // text, refuses the whole act.
        val plans = call.actions.map(planner::plan)
        val risks = ActRisks(call.actions, call.confirm)
        val allowed = HashSet<String>()
        val before = screenNow(service, geometry)
        val recognised = risks.all(planner, before.elements, before.app)
        if (recognised.isNotEmpty() || call.confirm != null) {
            // The person is not asked about a first step the phone would refuse anyway; later steps may meet another screen.
            plans.firstOrNull()?.forEach(service::check)
            askToAct(recognised, call.confirm, stepsRan = false, cancelled)
            allowed += recognised
        }
        val startedAtMs = SystemClock.uptimeMillis()
        var note: String? = null
        for (index in call.actions.indices) {
            if (cancelled()) { note = "Withdrawn after ${index} of ${call.actions.size} steps"; break }
            if (personTookOverAtMs > startedAtMs) { note = "Stopped after ${index} of ${call.actions.size} steps: the person touched the phone"; break }
            // The screen may have changed since the batch was checked (an app opened, a button appeared): look again
            // just before a press, and ask if it needs the person now.
            val now = if (risks.presses(index)) screenNow(service, geometry) else ScreenNow(emptyList(), service.foregroundApp())
            val asked = risks.risks(index, planner, now.elements, now.app).filter { it !in allowed }
            if (asked.isNotEmpty()) {
                plans[index].forEach(service::check)
                askToAct(asked, agentText = null, stepsRan = index > 0, cancelled)
                allowed += asked
            }
            plans[index].forEach(service::perform)
        }
        waitUntilSettled(service)
        return screenAnswer(geometry, call.edge, note)
    }

    private fun askToAct(recognised: List<String>, agentText: String?, stepsRan: Boolean, cancelled: () -> Boolean) {
        val question = ActQuestion.of(recognised, agentText)
        val sections = buildList {
            if (question.deviceSees.isNotEmpty()) add(Prompts.DEVICE_SEES_HEADING to question.deviceSees.joinToString("\n"))
            question.agentSays?.let { add(Prompts.AGENT_SAYS_HEADING to it) }
        }
        val footnote = if (stepsRan) Prompts.ACT_FOOTNOTE_PARTWAY else Prompts.ACT_FOOTNOTE
        if (!AgentPrompts.ask(context, PromptContent(Prompts.ACT_TITLE, sections, footnote), cancelled)) {
            throw AgentRefusedException("The person on the phone refused these steps")
        }
    }

    /** The screen's elements (all of them, not only those an agent is given) and the app in front, for the checks. */
    private class ScreenNow(val elements: List<ScreenElement>, val app: ForegroundApp)

    /**
     * The screen as it is now. A screen that could not be read completely counts as unreadable (no elements), so a
     * press there is asked about rather than judged on a part.
     */
    private fun screenNow(service: ControlService, geometry: CaptureGeometry): ScreenNow {
        val read = service.readNodes()
        return ScreenNow(if (read.isComplete) ElementFilter.select(read.facts, geometry.display) else emptyList(), read.app)
    }

    private fun waitUntilSettled(service: ControlService) {
        val startMs = SystemClock.uptimeMillis()
        val settle = ScreenSettle(startMs)
        while (true) {
            settle.changed(max(service.lastChangeMs, startMs))
            val now = SystemClock.uptimeMillis()
            if (settle.isSettled(now)) return
            SystemClock.sleep(settle.waitMs(now).coerceAtLeast(10))
        }
    }

    private fun show(call: Call.Show, geometry: CaptureGeometry): CallAnswer {
        Gates.injection.checkShow()
        val service = ControlService.require()
        val known = elements
        val rects = call.marks.map { mark ->
            when (mark) {
                is Mark.Element -> known.firstOrNull { it.id == mark.id }?.bounds ?: throw UnknownElementException(mark.id)
                is Mark.Rect -> {
                    val topLeft = geometry.toDisplay(mark.x, mark.y)
                    val size = geometry.toDisplayLength(1)
                    PixelRect(topLeft.x.roundToInt(), topLeft.y.roundToInt(), (topLeft.x + mark.w * size).roundToInt(), (topLeft.y + mark.h * size).roundToInt())
                }
            }
        }
        service.showMarks(call.text, rects)
        return CallAnswer.Shown
    }

    private fun approve(call: Call.Approve, cancelled: () -> Boolean): Boolean {
        val question = ApproveQuestion.of(call)
        val content = PromptContent(
            Prompts.APPROVE_TITLE,
            listOf(Prompts.APPROVE_AGENT_HEADING to question.agent, Prompts.APPROVE_TASK_HEADING to question.task),
            Prompts.APPROVE_FOOTNOTE,
        )
        return AgentPrompts.ask(context, content, cancelled)
    }

    // ------------------------------------------------------------ the screen as an agent sees it

    /** Ends within [LOOK_MS] (and the time to compress the picture), even while an app does not answer. */
    private fun screenAnswer(geometry: CaptureGeometry, edge: Int, note: String?): CallAnswer.Screen {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) throw AgentRefusedException("Agents need Android 11 or newer on this phone to see the screen")
        val deadlineMs = SystemClock.uptimeMillis() + LOOK_MS
        val service = ControlService.require()
        val read = service.readNodes()
        val found = ElementFilter.select(read.facts, geometry.display)
        elements = found
        return CallAnswer.Screen(
            app = read.app.name,
            title = null,
            screen = geometry.capture,
            elements = found.take(ElementFilter.MAX_ELEMENTS).map { it.toAnswer(geometry) },
            note = listOfNotNull(note, PARTLY_READ.takeUnless { read.isComplete }, WITHHELD.takeIf { read.hasWithheldWindow })
                .joinToString("; ").ifEmpty { null },
            picture = picture(service, edge, deadlineMs),
        )
    }

    @RequiresApi(Build.VERSION_CODES.R)
    private fun picture(service: ControlService, edge: Int, deadlineMs: Long): Picture {
        val shot = screenshot(service, deadlineMs)
        try {
            val scale = minOf(1f, edge.toFloat() / max(shot.width, shot.height))
            val size = PixelSize(max(1, (shot.width * scale).roundToInt()), max(1, (shot.height * scale).roundToInt()))
            val scaled = if (scale < 1f) Bitmap.createScaledBitmap(shot, size.width, size.height, true) else shot
            val jpeg = ByteArrayOutputStream().use { out ->
                scaled.compress(Bitmap.CompressFormat.JPEG, JPEG_QUALITY, out)
                out.toByteArray()
            }
            if (scaled !== shot) scaled.recycle()
            return Picture(size.width, size.height, jpeg)
        } finally {
            shot.recycle()
        }
    }

    /**
     * Android allows one screenshot about every third of a second; a refused one is tried again once if there is time
     * before `deadlineMs`.
     */
    @RequiresApi(Build.VERSION_CODES.R)
    private fun screenshot(service: ControlService, deadlineMs: Long): Bitmap {
        repeat(2) { attempt ->
            val done = CountDownLatch(1)
            var bitmap: Bitmap? = null
            var failure = 0
            service.takeScreenshot(Display.DEFAULT_DISPLAY, ContextCompat.getMainExecutor(service), object : android.accessibilityservice.AccessibilityService.TakeScreenshotCallback {
                override fun onSuccess(result: android.accessibilityservice.AccessibilityService.ScreenshotResult) {
                    result.hardwareBuffer.use { buffer ->
                        bitmap = Bitmap.wrapHardwareBuffer(buffer, result.colorSpace ?: ColorSpace.get(ColorSpace.Named.SRGB))
                            ?.copy(Bitmap.Config.ARGB_8888, false)
                    }
                    done.countDown()
                }

                override fun onFailure(errorCode: Int) {
                    failure = errorCode
                    done.countDown()
                }
            })
            done.await(max(0L, deadlineMs - SystemClock.uptimeMillis()), TimeUnit.MILLISECONDS)
            bitmap?.let { return it }
            if (attempt == 0 && SystemClock.uptimeMillis() + SCREENSHOT_INTERVAL_MS < deadlineMs) SystemClock.sleep(SCREENSHOT_INTERVAL_MS)
            else throw AgentRefusedException("Android did not give a picture of the screen (error $failure)")
        }
        throw AgentRefusedException("Android did not give a picture of the screen")
    }

    private companion object {
        const val JPEG_QUALITY = 70
        /**
         * How long a look may take: reading the screen ([ControlService.READ_NODES_MS]), then the picture, which
         * Android gives within a frame or two.
         */
        const val LOOK_MS = 4_500L
        const val PARTLY_READ = "Part of the screen could not be read in time; elements may be missing (the picture is complete)"
        const val WITHHELD =
            "Android does not let this phone read a window on the screen (as its permission and screen-sharing questions): it is in the picture, but nothing in it can be touched"
        const val SCREENSHOT_INTERVAL_MS = 350L
    }
}
