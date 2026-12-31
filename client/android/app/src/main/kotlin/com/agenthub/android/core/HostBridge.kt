package com.agenthub.android.core

import com.agenthub.core.CoreException as HubError
import com.agenthub.core.HubAction
import com.agenthub.core.HubCall
import com.agenthub.core.HubCallAnswer
import com.agenthub.core.HubCancelToken
import com.agenthub.core.HubDeviceHost
import com.agenthub.core.HubElement
import com.agenthub.core.HubFrameSink
import com.agenthub.core.HubInputEvent
import com.agenthub.core.HubMark
import com.agenthub.core.HubMouseButton
import com.agenthub.core.HubPicture
import com.agenthub.core.HubScreenSize
import com.agenthub.core.HubSessionInfo
import com.agenthub.core.HubSessionKind
import com.agenthub.core.HubTarget
import com.agenthub.kit.CallAnswer
import com.agenthub.kit.MouseButton
import com.agenthub.kit.PhoneHost
import com.agenthub.kit.RemoteInput
import com.agenthub.kit.RemotePoint
import com.agenthub.kit.control.AgentAction
import com.agenthub.kit.control.Call
import com.agenthub.kit.control.Mark
import com.agenthub.kit.control.Target
import com.agenthub.kit.model.SessionInfo
import com.agenthub.kit.model.SessionKind
import kotlin.math.roundToInt

/**
 * The phone's [PhoneHost] as the core's HubDeviceHost. Failures reach the core as its own error with the message,
 * which goes back to the viewer or agent.
 */
internal class HostBridge(private val host: PhoneHost) : HubDeviceHost {
    override fun screen(): HubScreenSize = guarded { host.screen().let { HubScreenSize(it.width.toUInt(), it.height.toUInt()) } }

    override fun startCapture(sink: HubFrameSink) = guarded {
        host.startCapture { width, height, stride, bgra -> sink.push(width.toUInt(), height.toUInt(), stride.toUInt(), bgra) }
    }

    override fun stopCapture() = guarded { host.stopCapture() }

    override fun input(events: List<HubInputEvent>) = guarded { host.input(events.map(::toKit)) }

    override fun call(call: HubCall, cancel: HubCancelToken): HubCallAnswer = guarded {
        when (val answer = host.call(toKit(call), cancel::isCancelled)) {
            is CallAnswer.Screen -> HubCallAnswer.Screen(
                app = answer.app,
                title = answer.title,
                screen = HubScreenSize(answer.screen.width.toUInt(), answer.screen.height.toUInt()),
                elements = answer.elements.map {
                    HubElement(it.id.toUInt(), it.role, it.label, it.value, it.focused, it.x, it.y, it.w.toUInt(), it.h.toUInt())
                },
                note = answer.note,
                picture = HubPicture(answer.picture.width.toUInt(), answer.picture.height.toUInt(), answer.picture.jpeg),
            )
            CallAnswer.Shown -> HubCallAnswer.Shown
            is CallAnswer.Approval -> HubCallAnswer.Approval(answer.allowed)
        }
    }

    override fun sessionChanged(sessions: List<HubSessionInfo>) = guarded {
        host.sessionChanged(sessions.map {
            SessionInfo(it.id.toLong(), it.from, when (it.kind) {
                HubSessionKind.VIEW -> SessionKind.View
                HubSessionKind.CONTROL -> SessionKind.Control
                HubSessionKind.AGENT -> SessionKind.Agent
            })
        })
    }

    /** Any failure of this phone becomes the core's error, so the agent or viewer reads why. */
    private fun <T> guarded(block: () -> T): T = try {
        block()
    } catch (e: HubError) {
        throw e
    } catch (e: Exception) {
        throw HubError.Failed(e.message ?: e.javaClass.simpleName)
    }

    companion object {
        fun toHub(event: RemoteInput): HubInputEvent = when (event) {
            is RemoteInput.Move -> HubInputEvent.Move(event.at.x, event.at.y)
            is RemoteInput.Down -> HubInputEvent.Down(event.at.x, event.at.y, toHub(event.button))
            is RemoteInput.Up -> HubInputEvent.Up(event.at.x, event.at.y, toHub(event.button))
            is RemoteInput.Wheel -> HubInputEvent.Wheel(event.at.x, event.at.y, event.dx.toDouble(), event.dy.toDouble())
            is RemoteInput.Key -> HubInputEvent.Key(event.code, event.down)
            is RemoteInput.Text -> HubInputEvent.Text(event.text)
        }

        private fun toHub(button: MouseButton) = when (button) {
            MouseButton.Left -> HubMouseButton.LEFT
            MouseButton.Middle -> HubMouseButton.MIDDLE
            MouseButton.Right -> HubMouseButton.RIGHT
        }

        private fun toKit(button: HubMouseButton) = when (button) {
            HubMouseButton.LEFT -> MouseButton.Left
            HubMouseButton.MIDDLE -> MouseButton.Middle
            HubMouseButton.RIGHT -> MouseButton.Right
        }

        fun toKit(event: HubInputEvent): RemoteInput = when (event) {
            is HubInputEvent.Move -> RemoteInput.Move(RemotePoint(event.x, event.y))
            is HubInputEvent.Down -> RemoteInput.Down(RemotePoint(event.x, event.y), toKit(event.button))
            is HubInputEvent.Up -> RemoteInput.Up(RemotePoint(event.x, event.y), toKit(event.button))
            is HubInputEvent.Wheel -> RemoteInput.Wheel(RemotePoint(event.x, event.y), event.dx.roundToInt(), event.dy.roundToInt())
            is HubInputEvent.Key -> RemoteInput.Key(event.code, event.down)
            is HubInputEvent.Text -> RemoteInput.Text(event.text)
        }

        private fun toKit(target: HubTarget): Target = when (target) {
            is HubTarget.Element -> Target.Element(target.id.toInt())
            is HubTarget.Point -> Target.Point(target.x, target.y)
        }

        private fun toKit(action: HubAction): AgentAction = when (action) {
            is HubAction.Click -> AgentAction.Click(toKit(action.at), toKit(action.button), action.count.toInt())
            is HubAction.Move -> AgentAction.Move(toKit(action.at))
            is HubAction.Drag -> AgentAction.Drag(toKit(action.at), action.toX, action.toY)
            is HubAction.Scroll -> AgentAction.Scroll(toKit(action.at), action.dx, action.dy)
            is HubAction.Type -> AgentAction.Type(action.text)
            is HubAction.Key -> AgentAction.Key(action.keys)
            is HubAction.Open -> AgentAction.Open(action.target)
            is HubAction.Wait -> AgentAction.Wait(action.ms.toInt())
        }

        private fun toKit(call: HubCall): Call = when (call) {
            is HubCall.Look -> Call.Look(call.edge.toInt())
            is HubCall.Act -> Call.Act(call.edge.toInt(), call.actions.map(::toKit), call.confirm)
            is HubCall.Show -> Call.Show(call.text, call.marks.map {
                when (it) {
                    is HubMark.Element -> Mark.Element(it.id.toInt())
                    is HubMark.Rect -> Mark.Rect(it.x, it.y, it.w.toInt(), it.h.toInt())
                }
            })
            is HubCall.Approve -> Call.Approve(call.agent, call.task)
        }
    }
}
