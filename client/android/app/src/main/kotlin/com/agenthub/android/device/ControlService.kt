package com.agenthub.android.device

import android.accessibilityservice.AccessibilityService
import android.accessibilityservice.GestureDescription
import android.content.Intent
import android.graphics.Path
import android.graphics.Rect
import android.os.Build
import android.os.Bundle
import android.os.SystemClock
import android.view.KeyEvent
import android.view.accessibility.AccessibilityEvent
import android.view.accessibility.AccessibilityNodeInfo
import android.view.accessibility.AccessibilityWindowInfo
import androidx.core.content.ContextCompat
import com.agenthub.kit.control.DeviceStep
import com.agenthub.kit.control.DisplayPoint
import com.agenthub.kit.control.ForegroundApp
import com.agenthub.kit.control.GlobalAction
import com.agenthub.kit.control.HostingIndicator
import com.agenthub.kit.control.HumanTouchGuard
import com.agenthub.kit.control.NodeFacts
import com.agenthub.kit.control.PixelRect
import com.agenthub.kit.control.ScreenWindow
import com.agenthub.kit.control.Stroke
import com.agenthub.kit.control.StrokeSegment
import com.agenthub.kit.control.WindowKind
import com.agenthub.kit.control.WindowKinds
import java.util.concurrent.Callable
import java.util.concurrent.CountDownLatch
import java.util.concurrent.ExecutionException
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors
import java.util.concurrent.Future
import java.util.concurrent.TimeUnit
import java.util.concurrent.TimeoutException

class ControlUnavailableException(message: String) : Exception(message)

/**
 * The nodes of the windows on the screen, parents before children, and the app in front (unknown when its window
 * was not read). `isComplete` is false when reading stopped early: at [ControlService.READ_NODES_MS], since an app
 * that does not answer keeps each node request waiting up to 5 s, or at the node limit. `hasWithheldWindow`: Android
 * gave no content for a window on the screen (WindowKind.Withheld).
 */
class ScreenNodes(val facts: List<NodeFacts>, val isComplete: Boolean, val app: ForegroundApp, val hasWithheldWindow: Boolean)

/**
 * The accessibility service through which the owner's other devices and agents use this phone: gestures, system
 * actions, text for the focused field, and the window content (never a password field's text). It acts only on
 * behalf of a session the owner allowed, shows the indicator overlay the whole time, and a person's touch or key
 * press stops it at once.
 */
class ControlService : AccessibilityService() {
    val touchGuard = HumanTouchGuard()
    private lateinit var overlay: ControlOverlay
    private var heldStroke: GestureDescription.StrokeDescription? = null

    /**
     * Node requests run on these threads, not the caller's: Android waits up to 5 s for an app that does not answer
     * one, and the caller stops waiting at its own deadline.
     */
    private val nodeReaders: ExecutorService = Executors.newCachedThreadPool { task -> Thread(task, "agenthub-nodes").apply { isDaemon = true } }

    override fun onServiceConnected() {
        super.onServiceConnected()
        // A touch while the phone asks a question is the person answering it, not taking over.
        overlay = ControlOverlay(this) { atMs -> if (!Gates.injection.isAsking && touchGuard.isPerson(atMs)) PersonTookOver.signal() }
        instance = this
        overlay.show(app().connection.hosting.value)
    }

    override fun onUnbind(intent: Intent?): Boolean {
        instance = null
        overlay.hide()
        return super.onUnbind(intent)
    }

    override fun onDestroy() {
        nodeReaders.shutdown()
        super.onDestroy()
    }

    /** When the screen's content last changed, for waiting until it has settled after an action. */
    @Volatile
    var lastChangeMs = 0L
        private set

    override fun onAccessibilityEvent(event: AccessibilityEvent?) {
        lastChangeMs = SystemClock.uptimeMillis()
    }

    override fun onInterrupt() = Unit

    /**
     * A key press (volume, a keyboard) means a person is here: the agent stops. Text this service types goes through
     * the input connection and never arrives here. The key still does what it does.
     */
    override fun onKeyEvent(event: KeyEvent): Boolean {
        if (event.action == KeyEvent.ACTION_DOWN) PersonTookOver.signal()
        return false
    }

    private fun app() = (application as com.agenthub.android.AgentHubApp)

    private val main by lazy { ContextCompat.getMainExecutor(this) }

    fun updateOverlay(hosting: HostingIndicator) = main.execute { overlay.show(hosting) }

    // ------------------------------------------------------------ doing things (on a worker thread)

    /**
     * Throws InjectionRefusedException unless `step` may run on the screen as it is now: never while the phone asks
     * the person something, and never aimed at AgentHub's own windows, a permission dialog, AgentHub's settings pages
     * or a window Android withholds (InjectionGate).
     */
    fun check(step: DeviceStep) {
        val touches = when (step) {
            is DeviceStep.Gesture -> step.strokes.flatMap { it.path }
            is DeviceStep.Segment -> listOf(step.segment.from, step.segment.to)
            else -> emptyList()
        }
        val typing = step is DeviceStep.TypeText || step is DeviceStep.EditorKey || step == DeviceStep.ImeEnter
        val focus = if (typing) findFocus(AccessibilityNodeInfo.FOCUS_INPUT)?.window?.let(::kindOf) else null
        Gates.injection.check(touches, if (touches.isEmpty()) emptyList() else screenWindows(), focus ?: WindowKind.Ordinary)
    }

    /** Carries out one step, once [check] allows it, and returns when it is done. */
    fun perform(step: DeviceStep) {
        check(step)
        when (step) {
            is DeviceStep.Gesture -> dispatch(gestureOf(step.strokes))
            is DeviceStep.Segment -> dispatch(segment(step.segment))
            is DeviceStep.Global -> if (!performGlobalAction(globalActionOf(step.action))) throw ControlUnavailableException("Android refused ${step.action}")
            is DeviceStep.TypeText -> TextInput.type(this, step.text)
            is DeviceStep.EditorKey -> TextInput.key(this, step.keyCode, step.meta)
            DeviceStep.ImeEnter -> TextInput.enter(this)
            is DeviceStep.Open -> Launcher.open(this, step.target)
            is DeviceStep.Pause -> SystemClock.sleep(step.ms)
        }
    }

    /** Starts an activity; an accessibility service may do so from the background. */
    fun launch(intent: Intent) = startActivity(intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))

    private fun dispatch(gesture: GestureDescription) {
        val done = CountDownLatch(1)
        var completed = false
        touchGuard.injectionStarted()
        val callback = object : GestureResultCallback() {
            override fun onCompleted(gestureDescription: GestureDescription?) {
                completed = true
                done.countDown()
            }

            override fun onCancelled(gestureDescription: GestureDescription?) = done.countDown()
        }
        val sent = dispatchGesture(gesture, callback, null)
        val finished = sent && done.await(GESTURE_TIMEOUT_S, TimeUnit.SECONDS)
        touchGuard.injectionEnded(SystemClock.uptimeMillis())
        if (!sent || !finished || !completed) throw ControlUnavailableException("The touch was interrupted")
    }

    private fun gestureOf(strokes: List<Stroke>): GestureDescription {
        val builder = GestureDescription.Builder()
        for (stroke in strokes) builder.addStroke(GestureDescription.StrokeDescription(pathOf(stroke.path), stroke.startMs, stroke.durationMs))
        return builder.build()
    }

    /** A finger that stays down across a viewer's input frames. */
    private fun segment(segment: StrokeSegment): GestureDescription {
        val path = pathOf(listOf(segment.from, segment.to))
        val previous = heldStroke
        val stroke = if (segment.isFirst || previous == null) {
            GestureDescription.StrokeDescription(path, 0, segment.durationMs, segment.willContinue)
        } else {
            previous.continueStroke(path, 0, segment.durationMs, segment.willContinue)
        }
        heldStroke = stroke.takeIf { segment.willContinue }
        return GestureDescription.Builder().addStroke(stroke).build()
    }

    private fun pathOf(points: List<DisplayPoint>): Path = Path().apply {
        moveTo(points.first().x, points.first().y)
        for (p in points.drop(1)) lineTo(p.x, p.y)
    }

    private fun globalActionOf(action: GlobalAction): Int = when (action) {
        GlobalAction.Back -> GLOBAL_ACTION_BACK
        GlobalAction.Home -> GLOBAL_ACTION_HOME
        GlobalAction.Recents -> GLOBAL_ACTION_RECENTS
        GlobalAction.Notifications -> GLOBAL_ACTION_NOTIFICATIONS
        GlobalAction.QuickSettings -> GLOBAL_ACTION_QUICK_SETTINGS
        GlobalAction.LockScreen -> if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) GLOBAL_ACTION_LOCK_SCREEN
            else throw ControlUnavailableException("Locking the screen needs Android 9")
    }

    // ------------------------------------------------------------ reading the screen

    /**
     * Every node of the interactive windows and the app in front, as far as they could be read within
     * [READ_NODES_MS]; a request an app has not answered by then is left waiting on its own thread.
     */
    fun readNodes(): ScreenNodes {
        val reading = NodeReading(SystemClock.uptimeMillis() + READ_NODES_MS)
        awaitRead(nodeReaders.submit(Callable { reading.readAll() }), READ_NODES_MS)
        return reading.snapshot()
    }

    /** The app in front, for confirmations; unknown when its window does not answer within [FOREGROUND_MS]. */
    fun foregroundApp(): ForegroundApp =
        awaitRead(nodeReaders.submit(Callable { foregroundAppOf(rootInActiveWindow) }), FOREGROUND_MS) ?: UNKNOWN_APP

    /** What `read` gave within `timeoutMs`, or null while it still waits for an app; its failure is rethrown here. */
    private fun <T> awaitRead(read: Future<T>, timeoutMs: Long): T? = try {
        read.get(timeoutMs, TimeUnit.MILLISECONDS)
    } catch (_: TimeoutException) {
        null
    } catch (e: ExecutionException) {
        throw e.cause ?: e
    }

    /**
     * One reading of the screen's nodes on a node-reading thread. Its caller takes what it has at the deadline (a
     * prefix of the nodes, parents still before children) while it may still wait for an app; it stops at its next
     * node.
     */
    private inner class NodeReading(private val deadlineMs: Long) {
        private val found = ArrayList<NodeFacts>()
        private var app = UNKNOWN_APP
        private var isComplete = false
        private var hasWithheldWindow = false

        fun readAll() {
            val shown = windows.filter { it.type != AccessibilityWindowInfo.TYPE_ACCESSIBILITY_OVERLAY }
            if (shown.isEmpty()) {
                val root = rootInActiveWindow
                if (root == null || readWindow(root, isActive = true)) markComplete()
                return
            }
            for (window in shown) {
                if (isOver()) return
                val root = rootOf(window)
                if (root == null) {
                    synchronized(this) { hasWithheldWindow = true }
                    continue
                }
                if (!readWindow(root, window.isActive)) return
            }
            markComplete()
        }

        fun snapshot(): ScreenNodes = synchronized(this) { ScreenNodes(found.toList(), isComplete, app, hasWithheldWindow) }

        private fun markComplete() = synchronized(this) { isComplete = true }

        /** Reads one window from its root; false when it stopped early. */
        private fun readWindow(root: AccessibilityNodeInfo, isActive: Boolean): Boolean {
            if (isActive) foregroundAppOf(root).let { front -> synchronized(this) { app = front } }
            return collect(root, -1)
        }

        private fun isOver() = SystemClock.uptimeMillis() >= deadlineMs

        /** A window's root; one that is just opening (the notification shade) has none for a moment, so it is asked again. */
        private fun rootOf(window: AccessibilityWindowInfo): AccessibilityNodeInfo? {
            val untilMs = minOf(deadlineMs, SystemClock.uptimeMillis() + ROOT_WAIT_MS)
            while (true) {
                window.root?.let { return it }
                if (SystemClock.uptimeMillis() + ROOT_RETRY_MS >= untilMs) return null
                SystemClock.sleep(ROOT_RETRY_MS)
            }
        }

        /** Adds `node` and its descendants; false when it stopped early (time or node limit). */
        private fun collect(node: AccessibilityNodeInfo, parent: Int): Boolean {
            if (isOver()) return false
            val facts = factsOf(node, parent)
            val index = synchronized(this) {
                if (found.size >= MAX_NODES) return false
                found += facts
                found.size - 1
            }
            for (i in 0 until node.childCount) {
                val child = node.getChild(i) ?: continue
                if (!collect(child, index)) return false
            }
            return true
        }
    }

    private fun factsOf(node: AccessibilityNodeInfo, parent: Int): NodeFacts {
        val bounds = Rect().also(node::getBoundsInScreen)
        return NodeFacts(
            parent = parent,
            className = node.className?.toString().orEmpty(),
            // A password field's text is never read, not even into memory here.
            text = if (node.isPassword) null else node.text?.toString(),
            contentDescription = node.contentDescription?.toString(),
            hint = node.hintText?.toString(),
            bounds = PixelRect(bounds.left, bounds.top, bounds.right, bounds.bottom),
            isVisible = node.isVisibleToUser,
            isEnabled = node.isEnabled,
            isClickable = node.isClickable,
            isLongClickable = node.isLongClickable,
            isCheckable = node.isCheckable,
            isChecked = node.isChecked,
            isEditable = node.isEditable,
            isScrollable = node.isScrollable,
            isFocused = node.isFocused,
            isPassword = node.isPassword,
        )
    }

    /** The windows on the screen and whose they are. */
    private fun screenWindows(): List<ScreenWindow> = windows.map { window ->
        val bounds = Rect().also(window::getBoundsInScreen)
        ScreenWindow(PixelRect(bounds.left, bounds.top, bounds.right, bounds.bottom), kindOf(window))
    }

    private val windowKinds by lazy { WindowKinds(packageName, settingsPackage()) }

    private fun kindOf(window: AccessibilityWindowInfo): WindowKind {
        val root = window.root
        return windowKinds.of(
            root?.packageName?.toString(),
            window.type == AccessibilityWindowInfo.TYPE_ACCESSIBILITY_OVERLAY,
            namesAgentHub = { root != null && namesThisApp(root) },
            hasDialogButton = { root != null && root.findAccessibilityNodeInfosByViewId(DIALOG_POSITIVE_BUTTON).isNotEmpty() },
        )
    }

    /** The system settings app as this phone names it (makers use their own packages). */
    private fun settingsPackage(): String =
        packageManager.resolveActivity(Intent(android.provider.Settings.ACTION_SETTINGS), 0)?.activityInfo?.packageName ?: AOSP_SETTINGS

    /**
     * Whether a window's text names AgentHub, as its own pages in the system settings do. A page that cannot be read
     * within [READ_NODES_MS] counts as naming it, so nothing is touched there blind.
     */
    private fun namesThisApp(root: AccessibilityNodeInfo): Boolean {
        val label = applicationInfo.loadLabel(packageManager).toString()
        val deadlineMs = SystemClock.uptimeMillis() + READ_NODES_MS
        val pending = ArrayDeque(listOf(root))
        var visited = 0
        while (pending.isNotEmpty() && visited++ < MAX_NODES) {
            if (SystemClock.uptimeMillis() >= deadlineMs) return true
            val node = pending.removeFirst()
            val words = listOfNotNull(node.text, node.contentDescription).map { it.toString().trim() }
            if (words.any { it == label || it.contains(packageName) }) return true
            for (i in 0 until node.childCount) node.getChild(i)?.let(pending::addLast)
        }
        return false
    }

    /** The app a window's root belongs to; asks the package manager only, not the app. */
    private fun foregroundAppOf(root: AccessibilityNodeInfo?): ForegroundApp {
        val pkg = root?.packageName?.toString() ?: return UNKNOWN_APP
        val name = try {
            packageManager.getApplicationLabel(packageManager.getApplicationInfo(pkg, 0)).toString()
        } catch (_: android.content.pm.PackageManager.NameNotFoundException) {
            pkg
        }
        return ForegroundApp(name, pkg)
    }

    fun focusedEditable(): AccessibilityNodeInfo? = findFocus(AccessibilityNodeInfo.FOCUS_INPUT)?.takeIf { it.isEditable }

    fun setText(node: AccessibilityNodeInfo, text: String): Boolean = node.performAction(
        AccessibilityNodeInfo.ACTION_SET_TEXT,
        Bundle().apply { putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, text) },
    )

    fun showMarks(text: String, marks: List<PixelRect>) = main.execute { overlay.showMarks(text, marks) }

    fun clearMarks() = main.execute { overlay.clearMarks() }

    /** `onAnswer` gets true (Allow), false (Refuse) or null (closed without an answer). */
    fun askOverlay(prompt: PromptContent, onAnswer: (Boolean?) -> Unit) = main.execute { overlay.ask(prompt, onAnswer) }

    fun closePrompt() = main.execute { overlay.closePrompt() }

    companion object {
        private const val GESTURE_TIMEOUT_S = 70L
        /** Enough for any real screen; a runaway tree is cut off. */
        private const val MAX_NODES = 4000
        /** How long reading the screen may take; an agent's look and the checks before a press wait for it. */
        const val READ_NODES_MS = 3_000L
        /** How long the checks before a key wait for the app in front. */
        private const val FOREGROUND_MS = 1_000L
        /** How long reading the screen waits for a window's root to appear, and how often it asks. */
        private const val ROOT_WAIT_MS = 600L
        private const val ROOT_RETRY_MS = 100L
        private val UNKNOWN_APP = ForegroundApp(null, null)
        private const val DIALOG_POSITIVE_BUTTON = "android:id/button1"
        private const val AOSP_SETTINGS = "com.android.settings"

        @Volatile
        var instance: ControlService? = null
            private set

        fun require(): ControlService = instance ?: throw ControlUnavailableException(
            "AgentHub control is off on this phone. Turn it on in AgentHub's settings (Accessibility).",
        )

        /** Starts an activity through the service when it runs; false otherwise. */
        fun startActivity(intent: Intent): Boolean = instance?.let { it.launch(intent); true } ?: false
    }
}
