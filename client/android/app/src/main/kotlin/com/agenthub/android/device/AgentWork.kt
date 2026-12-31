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
import com.agenthub.kit.control.AgentAction
import com.agenthub.kit.control.AgentActionPlanner
import com.agenthub.kit.control.ApproveQuestion
import com.agenthub.kit.control.Call
import com.agenthub.kit.control.CaptureGeometry
import com.agenthub.kit.control.ElementFilter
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
    /** Elements of the last look or act; their ids are valid until the next one. */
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
        val known = elements
        val planner = AgentActionPlanner(geometry) { id -> known.firstOrNull { it.id == id }?.bounds?.centre ?: throw UnknownElementException(id) }
        val allowed = HashSet<String>()
        val recognised = known.let { elements -> call.actions.mapNotNull { risky(it, planner, elements, service) } }.distinct()
        if (recognised.isNotEmpty() || call.confirm != null) {
            askToAct(recognised, call.confirm, cancelled)
            allowed += recognised
        }
        val startedAtMs = SystemClock.uptimeMillis()
        var note: String? = null
        for ((index, action) in call.actions.withIndex()) {
            if (cancelled()) { note = "Withdrawn after ${index} of ${call.actions.size} steps"; break }
            if (personTookOverAtMs > startedAtMs) { note = "Stopped after ${index} of ${call.actions.size} steps: the person touched the phone"; break }
            // The screen may have changed since the batch was checked (an app opened, a button appeared): look again
            // just before a press or Enter, and ask if it is consequential now.
            risky(action, planner, freshElements(service, geometry), service)?.let { line ->
                if (line !in allowed) {
                    askToAct(listOf(line), agentText = null, cancelled)
                    allowed += line
                }
            }
            planner.plan(action).forEach(service::perform)
        }
        waitUntilSettled(service)
        return screenAnswer(geometry, call.edge, note)
    }

    private fun askToAct(recognised: List<String>, agentText: String?, cancelled: () -> Boolean) {
        val question = ActQuestion.of(recognised, agentText)
        val sections = buildList {
            if (question.deviceSees.isNotEmpty()) add(Prompts.DEVICE_SEES_HEADING to question.deviceSees.joinToString("\n"))
            question.agentSays?.let { add(Prompts.AGENT_SAYS_HEADING to it) }
        }
        if (!AgentPrompts.ask(context, PromptContent(Prompts.ACT_TITLE, sections, Prompts.ACT_FOOTNOTE), cancelled)) {
            throw AgentRefusedException("The person on the phone refused these steps")
        }
    }

    /**
     * What the phone itself recognises as consequential in one action: a press on a button labelled send, buy, pay,
     * publish, delete and the like, or the keyboard's Enter, which sends in many apps.
     */
    private fun risky(action: AgentAction, planner: AgentActionPlanner, elements: List<ScreenElement>, service: ControlService): String? = when (action) {
        is AgentAction.Click -> ElementFilter.consequentialLabelAt(elements, planner.point(action.at))?.let { Prompts.pressButton(it, service.foregroundApp()) }
        is AgentAction.Key -> if (action.keys.trim().lowercase() in ENTER_KEYS) Prompts.pressEnter(service.foregroundApp()) else null
        else -> null
    }

    private fun freshElements(service: ControlService, geometry: CaptureGeometry): List<ScreenElement> =
        ElementFilter.select(service.readNodes().first, geometry.display)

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

    private fun screenAnswer(geometry: CaptureGeometry, edge: Int, note: String?): CallAnswer.Screen {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) throw AgentRefusedException("Agents need Android 11 or newer on this phone to see the screen")
        val service = ControlService.require()
        val (nodes, _) = service.readNodes()
        val found = ElementFilter.select(nodes, geometry.display)
        elements = found
        return CallAnswer.Screen(
            app = service.foregroundApp(),
            title = null,
            screen = geometry.capture,
            elements = found.map { it.toAnswer(geometry) },
            note = note,
            picture = picture(service, edge),
        )
    }

    @RequiresApi(Build.VERSION_CODES.R)
    private fun picture(service: ControlService, edge: Int): Picture {
        val shot = screenshot(service)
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

    /** Android allows one screenshot about every third of a second; a refused one is tried again once. */
    @RequiresApi(Build.VERSION_CODES.R)
    private fun screenshot(service: ControlService): Bitmap {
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
            done.await(SCREENSHOT_TIMEOUT_S, TimeUnit.SECONDS)
            bitmap?.let { return it }
            if (attempt == 0) SystemClock.sleep(SCREENSHOT_INTERVAL_MS)
            else throw AgentRefusedException("Android did not give a picture of the screen (error $failure)")
        }
        throw AgentRefusedException("Android did not give a picture of the screen")
    }

    private companion object {
        val ENTER_KEYS = setOf("enter", "return")
        const val JPEG_QUALITY = 70
        const val SCREENSHOT_TIMEOUT_S = 5L
        const val SCREENSHOT_INTERVAL_MS = 350L
    }
}
