package com.agenthub.android.device

import android.accessibilityservice.AccessibilityService
import android.annotation.SuppressLint
import android.content.Context
import android.content.res.Configuration
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.PixelFormat
import android.graphics.drawable.GradientDrawable
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.text.StaticLayout
import android.text.TextPaint
import android.text.TextUtils
import android.util.TypedValue
import android.view.Gravity
import android.view.MotionEvent
import android.view.View
import android.view.WindowManager
import android.widget.Button
import android.widget.LinearLayout
import android.widget.TextView
import androidx.core.view.OneShotPreDrawListener
import com.agenthub.kit.control.AllowDelay
import com.agenthub.kit.control.HostingIndicator
import com.agenthub.kit.control.PixelRect
import com.agenthub.kit.control.Prompts

/** What a person is asked over other apps: a title, headed sections and a footnote. */
data class PromptContent(val title: String, val sections: List<Pair<String, String>>, val footnote: String)

/**
 * The control service's own windows, drawn over every app: the indicator with its Stop button while someone uses
 * this phone (it also notices a person's touches anywhere), the frames an agent shows, and permission prompts.
 */
class ControlOverlay(private val service: AccessibilityService, private val onOutsideTouch: (atMs: Long) -> Unit) {
    private val windows = service.getSystemService(WindowManager::class.java)
    private val handler = Handler(Looper.getMainLooper())
    private var indicator: View? = null
    private var marks: View? = null
    private var prompt: View? = null
    private var promptAnswer: ((Boolean?) -> Unit)? = null

    fun show(hosting: HostingIndicator) {
        val text = when (hosting) {
            HostingIndicator.Nobody -> return hide()
            is HostingIndicator.Watched -> "${hosting.by.joinToString()} sees this screen"
            is HostingIndicator.Controlled -> "${hosting.by.joinToString()} controls this phone"
            is HostingIndicator.AgentWorking -> "An agent is using this phone"
        }
        val view = indicator ?: indicatorView().also {
            windows.addView(it, params(WindowManager.LayoutParams.WRAP_CONTENT, WindowManager.LayoutParams.WRAP_CONTENT, touchable = true, gravity = Gravity.TOP or Gravity.CENTER_HORIZONTAL))
            indicator = it
        }
        (view.findViewWithTag<TextView>(TAG_TEXT)).text = text
    }

    fun hide() {
        indicator?.let(windows::removeView)
        indicator = null
    }

    /**
     * A pill at the top centre within the status bar's height (taller only with a large text setting), so the top bar
     * of the app below stays usable. The whole pill is the Stop button; the text gives way (ellipsized) to "Stop" on a
     * narrow screen.
     */
    @SuppressLint("ClickableViewAccessibility") // Only watches touches outside it; clicks are handled as usual.
    private fun indicatorView(): View {
        val row = LinearLayout(service).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            background = rounded(Color.argb(235, 200, 30, 50))
            setPadding(dp(12), 0, dp(12), 0)
            minimumHeight = dp(INDICATOR_HEIGHT_DP)
            setOnClickListener { StopAllReceiver.stopAll(service) }
        }
        row.addView(TextView(service).apply {
            tag = TAG_TEXT
            setTextColor(Color.WHITE)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, INDICATOR_TEXT_SP)
            maxLines = 1
            ellipsize = TextUtils.TruncateAt.END
            layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
        })
        row.addView(TextView(service).apply {
            text = "Stop"
            setTextColor(Color.WHITE)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, INDICATOR_TEXT_SP)
            setTypeface(typeface, android.graphics.Typeface.BOLD)
            setPadding(dp(12), 0, 0, 0)
        })
        row.setOnTouchListener { _, event ->
            if (event.actionMasked == MotionEvent.ACTION_OUTSIDE) onOutsideTouch(event.eventTime)
            false
        }
        return row
    }

    /**
     * Frames around what an agent points at, with its text under "The agent shows (not checked)", for a few seconds.
     * Touches pass through.
     */
    fun showMarks(text: String, rects: List<PixelRect>) {
        if (prompt != null) return
        marks?.let(windows::removeView)
        val view = MarksView(service, Prompts.oneLine(text, SHOW_MAX_CHARS), rects)
        windows.addView(view, params(WindowManager.LayoutParams.MATCH_PARENT, WindowManager.LayoutParams.MATCH_PARENT, touchable = false, gravity = Gravity.TOP or Gravity.START))
        marks = view
        handler.postDelayed({ if (marks === view) { windows.removeView(view); marks = null } }, SHOW_MS)
    }

    /** Removes what an agent shows, so none of its text stands beside a question. */
    fun clearMarks() {
        marks?.let(windows::removeView)
        marks = null
    }

    /** A question over all apps. A new question closes the previous one unanswered; what an agent showed goes. */
    fun ask(content: PromptContent, onAnswer: (Boolean?) -> Unit) {
        closePrompt()
        clearMarks()
        val colors = if (isNight()) PromptColors.DARK else PromptColors.LIGHT
        val card = LinearLayout(service).apply {
            orientation = LinearLayout.VERTICAL
            background = rounded(colors.card)
            setPadding(dp(20), dp(18), dp(20), dp(12))
        }
        card.addView(label(content.title, 18f, colors.text, bold = true))
        for ((heading, body) in content.sections) {
            card.addView(label(heading, 13f, colors.heading, bold = true).apply { setPadding(0, dp(12), 0, 0) })
            card.addView(label(body, 15f, colors.text))
        }
        card.addView(label(content.footnote, 12f, colors.muted).apply { setPadding(0, dp(12), 0, 0) })
        val buttons = LinearLayout(service).apply { gravity = Gravity.END }
        buttons.addView(Button(service).apply { text = Prompts.REFUSE; setOnClickListener { answer(false) } })
        buttons.addView(allowButton())
        card.addView(buttons)
        // At most 340 dp wide, and on a narrow screen 16 dp from each edge.
        val width = minOf(dp(340), service.resources.displayMetrics.widthPixels - dp(32))
        val layout = params(width, WindowManager.LayoutParams.WRAP_CONTENT, touchable = true, gravity = Gravity.CENTER)
        layout.dimAmount = 0.4f
        layout.flags = layout.flags or WindowManager.LayoutParams.FLAG_DIM_BEHIND
        windows.addView(card, layout)
        prompt = card
        promptAnswer = onAnswer
    }

    /**
     * Allow, disabled until [AllowDelay] passed after the question was first drawn. A finger already down when it
     * becomes enabled does not press it.
     */
    private fun allowButton(): Button {
        val delay = AllowDelay()
        val button = Button(service).apply {
            text = Prompts.ALLOW
            isEnabled = false
            setOnClickListener { if (delay.isArmed(SystemClock.uptimeMillis())) answer(true) }
        }
        OneShotPreDrawListener.add(button) {
            delay.drawn(SystemClock.uptimeMillis())
            handler.postDelayed({ button.isEnabled = true }, AllowDelay.DELAY_MS)
        }
        return button
    }

    fun closePrompt() = answer(null)

    private fun answer(allowed: Boolean?) {
        prompt?.let(windows::removeView)
        prompt = null
        promptAnswer?.invoke(allowed)
        promptAnswer = null
    }

    private fun isNight(): Boolean =
        service.resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK == Configuration.UI_MODE_NIGHT_YES

    /** The app's colours (web/src/styles.css) for a question drawn over other apps. */
    private class PromptColors(val card: Int, val text: Int, val heading: Int, val muted: Int) {
        companion object {
            val LIGHT = PromptColors(Color.WHITE, Color.rgb(0x17, 0x19, 0x23), Color.rgb(0x3F, 0x45, 0x55), Color.rgb(0x6F, 0x76, 0x87))
            val DARK = PromptColors(Color.rgb(0x19, 0x1C, 0x24), Color.rgb(0xE9, 0xEA, 0xF0), Color.rgb(0xB4, 0xB8, 0xC5), Color.rgb(0x7D, 0x83, 0x94))
        }
    }

    private fun label(text: String, sizeSp: Float, color: Int, bold: Boolean = false) = TextView(service).apply {
        this.text = text
        setTextColor(color)
        setTextSize(TypedValue.COMPLEX_UNIT_SP, sizeSp)
        if (bold) setTypeface(typeface, android.graphics.Typeface.BOLD)
    }

    private fun params(width: Int, height: Int, touchable: Boolean, gravity: Int) = WindowManager.LayoutParams(
        width, height,
        WindowManager.LayoutParams.TYPE_ACCESSIBILITY_OVERLAY,
        WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN or
            (if (touchable) WindowManager.LayoutParams.FLAG_NOT_TOUCH_MODAL or WindowManager.LayoutParams.FLAG_WATCH_OUTSIDE_TOUCH
            else WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE),
        PixelFormat.TRANSLUCENT,
    ).apply { this.gravity = gravity }

    private fun rounded(color: Int) = GradientDrawable().apply {
        setColor(color)
        cornerRadius = dp(16).toFloat()
    }

    private fun dp(value: Int): Int = (value * service.resources.displayMetrics.density).toInt()

    /**
     * Frames around the marked areas, and the agent's text in a box above the navigation bar, wrapped to the screen's
     * width in the person's text size.
     */
    private class MarksView(context: Context, private val text: String, private val rects: List<PixelRect>) : View(context) {
        private val metrics = context.resources.displayMetrics
        private val frame = Paint().apply { style = Paint.Style.STROKE; strokeWidth = px(TypedValue.COMPLEX_UNIT_DIP, 3f); color = ORANGE }
        private val bubble = Paint().apply { color = Color.argb(230, 30, 30, 30) }
        private val words = TextPaint(Paint.ANTI_ALIAS_FLAG).apply { color = Color.WHITE; textSize = px(TypedValue.COMPLEX_UNIT_SP, 16f) }
        private val heading = TextPaint(Paint.ANTI_ALIAS_FLAG).apply { color = ORANGE; textSize = px(TypedValue.COMPLEX_UNIT_SP, 13f) }
        private val padding = px(TypedValue.COMPLEX_UNIT_DIP, 16f)
        private val location = IntArray(2)
        private var headingLayout: StaticLayout? = null
        private var wordsLayout: StaticLayout? = null

        override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) {
            val lineWidth = (w - 2 * padding).toInt().coerceAtLeast(1)
            headingLayout = StaticLayout.Builder.obtain(Prompts.AGENT_SHOWS_HEADING, 0, Prompts.AGENT_SHOWS_HEADING.length, heading, lineWidth).build()
            wordsLayout = StaticLayout.Builder.obtain(text, 0, text.length, words, lineWidth)
                .setMaxLines(TEXT_MAX_LINES).setEllipsize(TextUtils.TruncateAt.END).build()
        }

        override fun onDraw(canvas: Canvas) {
            getLocationOnScreen(location)
            for (r in rects) canvas.drawRect((r.left - location[0]).toFloat(), (r.top - location[1]).toFloat(), (r.right - location[0]).toFloat(), (r.bottom - location[1]).toFloat(), frame)
            val headingLines = headingLayout ?: return
            val textLines = wordsLayout ?: return
            if (text.isEmpty()) return
            val gap = padding / 4
            val boxHeight = padding + headingLines.height + gap + textLines.height + padding
            val top = height - boxHeight - px(TypedValue.COMPLEX_UNIT_DIP, NAVIGATION_CLEARANCE_DP)
            canvas.drawRect(0f, top, width.toFloat(), top + boxHeight, bubble)
            canvas.save()
            canvas.translate(padding, top + padding)
            headingLines.draw(canvas)
            canvas.translate(0f, headingLines.height + gap)
            textLines.draw(canvas)
            canvas.restore()
        }

        private fun px(unit: Int, value: Float): Float = TypedValue.applyDimension(unit, value, metrics)

        private companion object {
            val ORANGE = Color.rgb(255, 170, 0)
            const val TEXT_MAX_LINES = 6
            /** Keeps the box above a gesture or button navigation bar. */
            const val NAVIGATION_CLEARANCE_DP = 56f
        }
    }

    private companion object {
        const val TAG_TEXT = "indicator-text"
        /** No taller than a status bar (24 dp or more), which it covers. */
        const val INDICATOR_HEIGHT_DP = 24
        const val INDICATOR_TEXT_SP = 12f
        const val SHOW_MS = 6000L
        const val SHOW_MAX_CHARS = 200
    }
}
