package com.agenthub.kit.control

import com.agenthub.kit.AnswerElement
import com.agenthub.kit.PixelSize

/** A rectangle in display pixels, right and bottom exclusive (as Android's `Rect`). */
data class PixelRect(val left: Int, val top: Int, val right: Int, val bottom: Int) {
    val width: Int get() = right - left
    val height: Int get() = bottom - top
    val isEmpty: Boolean get() = width <= 0 || height <= 0
    val centre: DisplayPoint get() = DisplayPoint((left + right) / 2f, (top + bottom) / 2f)

    operator fun contains(point: DisplayPoint): Boolean = point.x >= left && point.x < right && point.y >= top && point.y < bottom

    fun intersect(other: PixelRect): PixelRect =
        PixelRect(maxOf(left, other.left), maxOf(top, other.top), minOf(right, other.right), minOf(bottom, other.bottom))
}

/**
 * What the accessibility service read of one node of the window tree, in tree order (a parent comes before its
 * children). Only plain values, so the choice of elements can be tested here.
 */
data class NodeFacts(
    /** Index of the parent in the same list; -1 for a window's root. */
    val parent: Int,
    val className: String,
    val text: String?,
    val contentDescription: String?,
    val hint: String?,
    val bounds: PixelRect,
    val isVisible: Boolean,
    val isEnabled: Boolean,
    val isClickable: Boolean,
    val isLongClickable: Boolean,
    val isCheckable: Boolean,
    val isChecked: Boolean,
    val isEditable: Boolean,
    val isScrollable: Boolean,
    val isFocused: Boolean,
    /** A password field: its text is never read, sent or shown. */
    val isPassword: Boolean,
)

/** An element an agent may act on; `id` is valid until the next look or act. */
data class ScreenElement(
    val id: Int,
    /** Index into the NodeFacts list it came from. */
    val node: Int,
    val role: String,
    val label: String?,
    val value: String?,
    val focused: Boolean,
    val bounds: PixelRect,
) {
    val isPressable: Boolean get() = role in PRESSABLE_ROLES

    /** The element as an agent gets it: top left corner and size in captured pixels. */
    fun toAnswer(geometry: CaptureGeometry): AnswerElement {
        val (x, y) = geometry.toCapture(DisplayPoint(bounds.left.toFloat(), bounds.top.toFloat()))
        val (right, bottom) = geometry.toCapture(DisplayPoint(bounds.right.toFloat(), bounds.bottom.toFloat()))
        return AnswerElement(id, role, label, value, focused, x, y, maxOf(1, right - x), maxOf(1, bottom - y))
    }

    companion object {
        val PRESSABLE_ROLES = setOf("button", "link", "menuitem", "checkbox", "switch", "radio", "tab")
    }
}

object ElementFilter {
    /** As on the desktops: enough for any screen, small enough for an agent to read every turn. */
    const val MAX_ELEMENTS = 150
    const val MAX_LABEL_CHARS = 120
    const val MAX_VALUE_CHARS = 200
    /** Smaller than this (in display pixels, both sides) cannot be touched on purpose. */
    const val MIN_SIDE_PX = 4

    /** Visible, enabled, interactable nodes on the display, in reading order, numbered from 1. */
    fun select(nodes: List<NodeFacts>, display: PixelSize, limit: Int = MAX_ELEMENTS): List<ScreenElement> {
        val screen = PixelRect(0, 0, display.width, display.height)
        val chosen = nodes.indices.filter { i -> isInteractable(nodes[i]) && onScreen(nodes[i], screen) }
        val labels = descendantText(nodes)
        return chosen
            .sortedWith(compareBy({ nodes[it].bounds.top }, { nodes[it].bounds.left }))
            .take(limit)
            .mapIndexed { index, i ->
                val node = nodes[i]
                ScreenElement(
                    id = index + 1,
                    node = i,
                    role = roleOf(node),
                    label = labelOf(node, labels[i]),
                    value = valueOf(node),
                    focused = node.isFocused,
                    bounds = node.bounds.intersect(screen),
                )
            }
    }

    fun roleOf(node: NodeFacts): String {
        val name = node.className.substringAfterLast('.')
        return when {
            node.isEditable || name == "EditText" -> "textfield"
            name == "Switch" || name == "SwitchCompat" || name == "SwitchMaterial" -> "switch"
            name == "CheckBox" -> "checkbox"
            name == "RadioButton" -> "radio"
            name == "SeekBar" || name == "RatingBar" -> "slider"
            name == "Spinner" -> "popup"
            name == "TabView" || name.endsWith("Tab") -> "tab"
            name.contains("Button") -> "button"
            node.isCheckable -> "checkbox"
            node.isClickable || node.isLongClickable -> "button"
            node.isScrollable -> "list"
            else -> "element"
        }
    }

    private fun isInteractable(node: NodeFacts): Boolean =
        node.isEnabled && (node.isClickable || node.isLongClickable || node.isCheckable || node.isEditable || node.isScrollable)

    private fun onScreen(node: NodeFacts, screen: PixelRect): Boolean {
        val visible = node.bounds.intersect(screen)
        return node.isVisible && visible.width >= MIN_SIDE_PX && visible.height >= MIN_SIDE_PX
    }

    /** A node's own words: its description, its text (never a password's) or its hint. */
    private fun ownText(node: NodeFacts): String? =
        listOfNotNull(node.contentDescription, if (node.isPassword) null else node.text, node.hint)
            .map(String::trim).firstOrNull(String::isNotEmpty)

    /**
     * For each node, the text of its descendants that are not interactable themselves: a button made of an icon and
     * a text view is labelled by that text. Built bottom-up in one pass over the tree order.
     */
    private fun descendantText(nodes: List<NodeFacts>): Array<String> {
        val collected = Array(nodes.size) { "" }
        for (i in nodes.indices.reversed()) {
            val node = nodes[i]
            val own = if (isInteractable(node)) "" else listOfNotNull(ownText(node), collected[i].ifEmpty { null }).joinToString(" ")
            val parent = node.parent
            if (parent >= 0 && own.isNotEmpty() && collected[parent].length < MAX_LABEL_CHARS) {
                collected[parent] = if (collected[parent].isEmpty()) own else "$own ${collected[parent]}"
            }
        }
        return collected
    }

    private fun labelOf(node: NodeFacts, fromChildren: String): String? {
        val text = if (node.isEditable) node.hint ?: node.contentDescription else ownText(node) ?: fromChildren
        return text?.let { Prompts.oneLine(it, MAX_LABEL_CHARS) }?.takeIf(String::isNotEmpty)
    }

    private fun valueOf(node: NodeFacts): String? = when {
        node.isPassword -> null
        node.isEditable -> node.text?.let { Prompts.oneLine(it, MAX_VALUE_CHARS) }?.takeIf(String::isNotEmpty)
        node.isCheckable -> if (node.isChecked) "on" else "off"
        else -> null
    }

    /**
     * The label of a consequential button under `point`, the smallest pressable element there, or null. The phone
     * asks its owner before an agent presses it, whatever the agent said.
     */
    fun consequentialLabelAt(elements: List<ScreenElement>, point: DisplayPoint): String? =
        elements.filter { it.isPressable && point in it.bounds }
            .minByOrNull { it.bounds.width.toLong() * it.bounds.height }
            ?.label?.takeIf(Labels::isConsequential)
}
