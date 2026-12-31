// Input for a remote device, as the `input` frame of docs/DEVICES.md describes it. The app turns these into the
// core's InputEvent values; keeping them here lets the gesture logic be tested without the core.
package com.agenthub.kit

/** A size in pixels of the controlled screen. */
data class PixelSize(val width: Int, val height: Int)

/** A pixel of the controlled screen, origin top left. */
data class RemotePoint(val x: Int, val y: Int)

enum class MouseButton(val wire: Int) { Left(0), Middle(1), Right(2) }

sealed interface RemoteInput {
    data class Move(val at: RemotePoint) : RemoteInput
    data class Down(val at: RemotePoint, val button: MouseButton) : RemoteInput
    data class Up(val at: RemotePoint, val button: MouseButton) : RemoteInput
    /** Pixels; positive `dy` scrolls down. */
    data class Wheel(val at: RemotePoint, val dx: Int, val dy: Int) : RemoteInput
    /** `code` as in the web's `KeyboardEvent.code`. */
    data class Key(val code: String, val down: Boolean) : RemoteInput
    data class Text(val text: String) : RemoteInput

    companion object {
        /** A tap: the pointer goes there first, so hover effects and focus happen as with a real mouse. */
        fun click(at: RemotePoint, button: MouseButton = MouseButton.Left): List<RemoteInput> =
            listOf(Move(at), Down(at, button), Up(at, button))

        fun press(code: String): List<RemoteInput> = listOf(Key(code, down = true), Key(code, down = false))
    }
}
