package com.agenthub.kit.control

import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.locks.ReentrantLock
import kotlin.concurrent.withLock

class InjectionRefusedException(message: String) : Exception(message)

/** Whose a window is, as far as injected input is concerned. */
enum class WindowKind {
    /** Another app's: input may go there. */
    Ordinary,
    /** AgentHub's own app or overlay. */
    AgentHub,
    /** Android's permission and install dialogs, and the system settings pages about AgentHub. */
    Guarded,
    /**
     * A window whose content Android does not let AgentHub read: since Android 14 windows marked as sensitive (some
     * permission dialogs) are withheld from accessibility services that are not assistive tools, and an app that does
     * not answer gives none either. Nobody knows what a touch there would do.
     */
    Withheld,
}

/** A window on the screen and whose it is. */
data class ScreenWindow(val bounds: PixelRect, val kind: WindowKind)

/** Whose a window is; `settingsPackage` is the system settings app as Android names it on this phone. */
class WindowKinds(private val ownPackage: String, private val settingsPackage: String) {
    /**
     * `packageName` is null when Android gives no content for the window. `namesAgentHub` is asked only for a system
     * settings window: whether its text names this app, as its pages in App info, Accessibility and Special app access
     * do. `hasDialogButton` is asked only for a System UI window: whether it has a standard dialog's positive button
     * (`android:id/button1`).
     */
    fun of(
        packageName: String?,
        isAccessibilityOverlay: Boolean,
        namesAgentHub: () -> Boolean,
        hasDialogButton: () -> Boolean,
    ): WindowKind = when {
        isAccessibilityOverlay || packageName == ownPackage -> WindowKind.AgentHub
        packageName == null -> WindowKind.Withheld
        packageName in PERMISSION_PACKAGES -> WindowKind.Guarded
        packageName == settingsPackage && namesAgentHub() -> WindowKind.Guarded
        // System UI's questions (another app's screen recording, USB debugging) are standard dialogs; its
        // notification shade and status bar are not.
        packageName == SYSTEM_UI && hasDialogButton() -> WindowKind.Guarded
        else -> WindowKind.Ordinary
    }

    private companion object {
        val PERMISSION_PACKAGES = setOf(
            "com.android.permissioncontroller", "com.google.android.permissioncontroller",
            // Up to Android 9 the package installer shows the permission dialogs; it also asks before installing apps.
            "com.android.packageinstaller", "com.google.android.packageinstaller",
        )
        const val SYSTEM_UI = "com.android.systemui"
    }
}

/**
 * Keeps agents and viewers from answering the phone's own questions. Agent calls run one at a time, so no earlier
 * call's steps can run while a later call asks the person. While a question is open (AgentHub's, or Android's
 * screen-sharing consent) nothing is injected at all, a viewer's input included. Nothing is ever injected into
 * AgentHub's own windows, Android's permission dialogs or the settings pages about AgentHub. A viewer's input runs only
 * while the screen is shared, so nobody controls the phone blind or before its owner agreed.
 */
class InjectionGate {
    private val calls = ReentrantLock(true)
    private val questions = AtomicInteger(0)

    @Volatile
    private var sharing = false

    val isAsking: Boolean get() = questions.get() > 0

    fun <T> oneCallAtATime(call: () -> T): T = calls.withLock(call)

    /** Marks a question as open while `ask` runs. */
    fun <T> asking(ask: () -> T): T {
        questions.incrementAndGet()
        try {
            return ask()
        } finally {
            questions.decrementAndGet()
        }
    }

    /**
     * Starts sharing the screen: `askConsent` runs as an open question, so nothing injected can tap Android's consent
     * dialog, then `startCapture` with its answer. Viewers' input is accepted from then on, until [sharingEnded].
     */
    fun <G> shareScreen(askConsent: () -> G, startCapture: (G) -> Unit) {
        startCapture(asking(askConsent))
        sharing = true
    }

    fun sharingEnded() {
        sharing = false
    }

    /**
     * Throws while a question is open: an agent's `show` text beside it ("Tap Allow to continue") could pass for the
     * phone's own words. Whoever opens a question also removes what is shown.
     */
    fun checkShow() {
        if (isAsking) throw InjectionRefusedException("Nothing is shown while the phone asks the person something")
    }

    /** Throws unless the screen is shared, so a viewer's input may run. */
    fun checkViewer() {
        if (!sharing) throw InjectionRefusedException("This phone's screen is not shared yet; nothing is touched before the person allows it")
    }

    /**
     * Throws when an injected step may not run now: a question is open, or a touch or the focused field (`focus`, for
     * text and keys) is in AgentHub's own, a guarded or a withheld window.
     */
    fun check(touches: List<DisplayPoint>, windows: List<ScreenWindow>, focus: WindowKind = WindowKind.Ordinary) {
        if (isAsking) throw InjectionRefusedException("A question is open on the phone; nothing is touched until the person answers it")
        val reached = touches.flatMap { point -> windows.filter { point in it.bounds }.map(ScreenWindow::kind) } + focus
        if (WindowKind.AgentHub in reached) throw InjectionRefusedException("Agents and other devices cannot use AgentHub itself on this phone")
        if (WindowKind.Guarded in reached) {
            throw InjectionRefusedException("Agents and other devices cannot answer Android's permission dialogs or change AgentHub's settings on this phone")
        }
        if (WindowKind.Withheld in reached) throw InjectionRefusedException(WITHHELD_REFUSAL)
    }

    companion object {
        const val WITHHELD_REFUSAL =
            "Agents and other devices cannot touch a window Android does not let AgentHub read (as some of its permission dialogs, or an app that does not answer)"
    }
}
