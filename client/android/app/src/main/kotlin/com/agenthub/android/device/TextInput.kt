package com.agenthub.android.device

import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.SystemClock
import android.view.KeyEvent
import android.view.accessibility.AccessibilityNodeInfo

/**
 * Text and keys for the focused field. From Android 13 the control service is an input method for the focused
 * editor (flagInputMethodEditor), so text and keys go in as typed; before that only setting the whole text works.
 */
object TextInput {
    fun type(service: ControlService, text: String) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            service.inputMethod?.currentInputConnection?.let { connection ->
                connection.commitText(text, 1, null)
                return
            }
        }
        val field = service.focusedEditable() ?: throw ControlUnavailableException("No text field has the focus; tap one first")
        // A password field's text is never read: typing there replaces it.
        val current = if (field.isPassword || field.isShowingHintText) "" else field.text?.toString().orEmpty()
        val start = field.textSelectionStart.takeIf { it in 0..current.length } ?: current.length
        val end = field.textSelectionEnd.takeIf { it in start..current.length } ?: start
        if (!service.setText(field, current.substring(0, start) + text + current.substring(end))) {
            throw ControlUnavailableException("The text field did not take the text")
        }
    }

    fun key(service: ControlService, keyCode: Int, meta: Int) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) throw ControlUnavailableException("Keys other than Enter need Android 13")
        val connection = service.inputMethod?.currentInputConnection ?: throw ControlUnavailableException("No text field has the focus; tap one first")
        val now = SystemClock.uptimeMillis()
        connection.sendKeyEvent(KeyEvent(now, now, KeyEvent.ACTION_DOWN, keyCode, 0, meta))
        connection.sendKeyEvent(KeyEvent(now, SystemClock.uptimeMillis(), KeyEvent.ACTION_UP, keyCode, 0, meta))
    }

    /** The keyboard's action key: send, search, go, next or done, whatever the field asks for. */
    fun enter(service: ControlService) {
        val field = service.focusedEditable() ?: throw ControlUnavailableException("No text field has the focus; tap one first")
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R &&
            field.performAction(AccessibilityNodeInfo.AccessibilityAction.ACTION_IME_ENTER.id)
        ) return
        key(service, KeyEvent.KEYCODE_ENTER, 0)
    }
}

/** Opens an app by the name a person sees, or a web address in the browser. */
object Launcher {
    fun open(service: ControlService, target: String) {
        val trimmed = target.trim()
        if (trimmed.startsWith("https://", ignoreCase = true) || trimmed.startsWith("http://", ignoreCase = true)) {
            service.launch(Intent(Intent.ACTION_VIEW, Uri.parse(trimmed)))
            return
        }
        val pm = service.packageManager
        val launchers = pm.queryIntentActivities(Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER), PackageManager.MATCH_DEFAULT_ONLY)
        val labelled = launchers.map { it to it.loadLabel(pm).toString() }
        val match = labelled.firstOrNull { it.second.equals(trimmed, ignoreCase = true) }
            ?: labelled.firstOrNull { it.second.contains(trimmed, ignoreCase = true) }
            ?: throw ControlUnavailableException("There is no app called \"$trimmed\" on this phone")
        val activity = match.first.activityInfo
        service.launch(Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER).setClassName(activity.packageName, activity.name))
    }
}
