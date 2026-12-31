// What an agent asks this phone to do (the `call` frame of docs/DEVICES.md, crates/core's `Call`), as plain Kotlin.
// Coordinates are pixels of the captured picture (CaptureGeometry.capture).
package com.agenthub.kit.control

import com.agenthub.kit.MouseButton

sealed interface Target {
    /** An element id from the last look/act answer. */
    data class Element(val id: Int) : Target
    data class Point(val x: Int, val y: Int) : Target
}

sealed interface AgentAction {
    data class Click(val at: Target, val button: MouseButton, val count: Int) : AgentAction
    data class Move(val at: Target) : AgentAction
    data class Drag(val at: Target, val toX: Int, val toY: Int) : AgentAction
    /** Pixels; positive `dy` scrolls down. */
    data class Scroll(val at: Target, val dx: Int, val dy: Int) : AgentAction
    data class Type(val text: String) : AgentAction
    /** A key or combination such as `enter`, `back`, `ctrl+a`. */
    data class Key(val keys: String) : AgentAction
    /** The name of an app, or an http(s) address. */
    data class Open(val target: String) : AgentAction
    data class Wait(val ms: Int) : AgentAction
}

sealed interface Mark {
    data class Element(val id: Int) : Mark
    data class Rect(val x: Int, val y: Int, val w: Int, val h: Int) : Mark
}

sealed interface Call {
    /** The screen now; the picture's longest side at most `edge` pixels. */
    data class Look(val edge: Int) : Call
    /** Run `actions` in order, wait until the screen settled, answer like Look; with `confirm` a person allows it first. */
    data class Act(val edge: Int, val actions: List<AgentAction>, val confirm: String?) : Call
    data class Show(val text: String, val marks: List<Mark>) : Call
    data class Confirm(val text: String) : Call
    /** An ordinary agent asks once per run before it may use this phone. */
    data class Approve(val agent: String, val task: String) : Call
}
