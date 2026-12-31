package com.agenthub.kit.control

/** System actions an accessibility service may perform (`AccessibilityService.GLOBAL_ACTION_*`). */
enum class GlobalAction { Back, Home, Recents, Notifications, QuickSettings, LockScreen }

/** One finger's path within a gesture, in display pixels; `startMs` counts from the start of the gesture. */
data class Stroke(val path: List<DisplayPoint>, val startMs: Long, val durationMs: Long)

/** A piece of a finger that stays down across several input frames (`StrokeDescription.continueStroke`). */
data class StrokeSegment(
    val from: DisplayPoint,
    val to: DisplayPoint,
    val durationMs: Long,
    /** The finger touches down here (a new stroke rather than a continuation). */
    val isFirst: Boolean,
    /** The finger stays down after this segment. */
    val willContinue: Boolean,
)

/** What the phone does for an agent's action or a viewer's input; the accessibility service carries it out. */
sealed interface DeviceStep {
    data class Gesture(val strokes: List<Stroke>) : DeviceStep
    data class Segment(val segment: StrokeSegment) : DeviceStep
    data class Global(val action: GlobalAction) : DeviceStep
    /** Inserted into the focused text field. */
    data class TypeText(val text: String) : DeviceStep
    /** A key for the focused text field: Android key code and `KeyEvent.META_*` flags. */
    data class EditorKey(val keyCode: Int, val meta: Int) : DeviceStep
    /** The keyboard's action key (send, search, next, done) of the focused field. */
    data object ImeEnter : DeviceStep
    data class Open(val target: String) : DeviceStep
    data class Pause(val ms: Long) : DeviceStep
}

/** `KeyEvent.META_*` values. */
object Meta {
    const val SHIFT = 0x1
    const val ALT = 0x2
    const val CTRL = 0x1000
    const val META = 0x10000
}
