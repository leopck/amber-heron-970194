package com.agenthub.android

import android.accessibilityservice.AccessibilityServiceInfo
import android.app.UiAutomation
import android.content.Intent
import android.graphics.BitmapFactory
import android.graphics.Color
import android.os.SystemClock
import android.view.accessibility.AccessibilityManager
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.uiautomator.By
import androidx.test.uiautomator.BySelector
import androidx.test.uiautomator.Configurator
import androidx.test.uiautomator.Direction
import androidx.test.uiautomator.UiDevice
import androidx.test.uiautomator.UiObject2
import androidx.test.uiautomator.Until
import java.io.File
import java.net.HttpURLConnection
import java.net.URL
import kotlin.math.abs
import org.json.JSONObject
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.FixMethodOrder
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TestWatcher
import org.junit.runner.Description
import org.junit.runner.RunWith
import org.junit.runners.MethodSorters

/**
 * The app against the AgentHub stand-in (client/ci/standin) on an emulator: signing in, projects, a chat with
 * Markdown, a picture and a question card, a streamed answer with its Stop button, search, a notification while the
 * app is in the background, settings, the House, controlling the stand-in desktop, an agent's Allow prompt, and
 * answering a question in one's own words. Screenshots of every step go to the app's files ("screenshots"), which the
 * workflow collects.
 *
 * Arguments: `server` (the stand-in as the emulator reaches it), `username`, `password`.
 */
@RunWith(AndroidJUnit4::class)
@FixMethodOrder(MethodSorters.NAME_ASCENDING)
class EndToEndTest {
    private val instrumentation = InstrumentationRegistry.getInstrumentation()

    init {
        // By default a test's accessibility connection switches off every accessibility service, AgentHub's
        // control service among them.
        Configurator.getInstance().uiAutomationFlags = UiAutomation.FLAG_DONT_SUPPRESS_ACCESSIBILITY_SERVICES
    }

    private val device = UiDevice.getInstance(instrumentation)
    private val arguments = InstrumentationRegistry.getArguments()
    private val server = arguments.getString("server") ?: error("Pass -e server <address of the stand-in>")
    private val packageName = instrumentation.targetContext.packageName

    /** The running test's name, and whether something it waited for already failed to show. */
    private var testName = ""
    private var missRecorded = false

    /**
     * A failed test leaves a picture of the screen as it was then, and what every thread of the app (whose process
     * this test shares) was doing, for an agent's call that never answered. The first [find] that fails leaves the
     * same (`missing-…`), since a test's cleanup changes the screen before it ends.
     */
    @get:Rule
    val screenOnFailure = object : TestWatcher() {
        override fun starting(description: Description) {
            testName = description.methodName
        }

        override fun failed(e: Throwable, description: Description) = recordScreenAndThreads("failed-${description.methodName}")
    }

    private fun recordScreenAndThreads(name: String) {
        screenshot(name)
        record("threads-$name.txt", Thread.getAllStackTraces().entries.joinToString("\n\n") { (thread, stack) ->
            "${thread.name} (${thread.state})\n" + stack.joinToString("\n") { "    at $it" }
        })
    }

    @Test
    fun a_signsInAndShowsProjects() {
        launch()
        // The first screen (sign-in or projects) shows once the core has loaded; until then neither does.
        find(SIGN_IN_OR_PROJECTS, timeoutMs = 20_000)
        if (device.hasObject(By.res("sign-in-form"))) signIn(server)
        find(By.res("projects"), timeoutMs = 20_000)
        screenshot("01-projects")
    }

    @Test
    fun b_chatShowsMarkdownPictureAndQuestion() {
        openConversation("Welcome")
        // The chat opens at the newest message; a second run (the dark one) finds the earlier runs' messages below
        // the question, so it scrolls up to it.
        val chat = find(By.res("chat"), timeoutMs = 15_000)
        if (device.wait(Until.findObject(By.res("question")), 10_000) == null) {
            assertNotNull("the question card is in the chat", chat.scrollUntil(Direction.UP, Until.findObject(By.res("question"))))
        }
        screenshot("02-chat-question")
        find(By.res("chat")).scroll(Direction.UP, 2f)
        screenshot("03-chat-markdown")
    }

    @Test
    fun c_streamsAnAnswerWithAStopButton() {
        openConversation("Welcome")
        find(By.res("prompt")).text = "Tell me about phones"
        find(By.res("send")).click()
        assertNotNull("the Stop button shows while the answer streams", device.wait(Until.findObject(By.res("stop")), 10_000))
        screenshot("04-streaming")
        assertTrue("the answer arrives", device.wait(Until.hasObject(By.textContains("A quoted line to finish")), 30_000))
        assertTrue("the Stop button goes when the answer is done", device.wait(Until.gone(By.res("stop")), 10_000))
        screenshot("05-answer")
    }

    @Test
    fun d_searchFindsConversations() {
        home()
        find(By.desc("Search")).click()
        find(By.res("search")).text = "Long"
        find(By.text("Long conversation"), timeoutMs = 10_000)
        screenshot("06-search")
    }

    @Test
    fun e_notificationArrivesInTheBackground() {
        launch()
        find(By.res("projects"), timeoutMs = 20_000)
        device.pressHome()
        post("/standin/notify", JSONObject().put("title", "Stand-in question").put("body", "Which database should I use?"))
        device.openNotification()
        assertNotNull("the notification shows", device.wait(Until.findObject(By.text("Stand-in question")), 20_000))
        screenshot("07-notification")
        device.pressBack()
    }

    @Test
    fun f_settingsExplainControl() {
        home()
        find(By.desc("Settings")).click()
        find(By.res("settings-allow-agents"))
        screenshot("08-settings")
        find(By.res("settings-allow-agents")).parent.scroll(Direction.DOWN, 1f)
        screenshot("09-settings-accessibility")
    }

    @Test
    fun g_houseOpensInsideTheApp() {
        home()
        find(By.desc("The House")).click()
        // The stand-in's page itself, signed in with the app's login (the bar above also says "The House").
        assertTrue("the House page loads signed in", device.wait(Until.hasObject(By.text("Signed in.")), 15_000))
        screenshot("10-house")
    }

    @Test
    fun h_controlsTheStandInDesktop() {
        home()
        find(By.desc("Your devices")).click()
        find(By.text("Stand-in desktop"), timeoutMs = 15_000)
        screenshot("11-devices")
        find(By.text("Control")).click()
        val screen = find(By.res("remote-screen"), timeoutMs = 15_000)
        SystemClock.sleep(1500)
        val before = desktopInputs()
        screen.click()
        SystemClock.sleep(1000)
        screenshot("12-remote-control")
        assertTrue("a tap reaches the desktop as mouse input", desktopInputs() > before)
    }

    /**
     * An agent asks to use the phone and the person taps Allow on the prompt over other apps. The tap must count as
     * the answer, not as the person taking over (which would cancel the call). Needs the control service.
     */
    @Test
    fun i_tappingAllowApprovesTheAgent() {
        allowAgents()
        val phone = phoneId()
        var answer: String? = null
        val approval = Thread {
            answer = call(phone, "approve", JSONObject().put("agent", "Stand-in agent").put("task", "Tidy the home screen"))
        }.apply { start() }
        // The prompt over other apps belongs to AgentHub's control service, not to a notification.
        find(By.pkg(packageName).text("Allow"), timeoutMs = 15_000)
        screenshot("13-approve-prompt")
        // Allow takes a tap only 0.8 s after the prompt was drawn.
        find(By.pkg(packageName).text("Allow").enabled(true), timeoutMs = 5_000).click()
        approval.join(20_000)
        assertTrue("the agent is allowed: $answer", answer?.contains("\"allowed\":true") == true)
    }

    /** A question is answered in the person's own words in its card, as on the website, and sent as the next message. */
    @Test
    fun j_answersAQuestionInOwnWords() {
        openConversation("Welcome")
        // The stand-in ends an answer with a question card when the prompt says "question".
        find(By.res("prompt")).text = "One more question, please"
        find(By.res("send")).click()
        val input = find(By.res("question-input").enabled(true), timeoutMs = 30_000)
        input.text = "MariaDB, please"
        screenshot("14-own-answer")
        find(By.res("question-answer").enabled(true)).click()
        assertNotNull("the answer goes out as the next message and is answered", device.wait(Until.findObject(By.res("stop")), 10_000))
        assertTrue("the answer is the newest message", device.hasObject(By.text("MariaDB, please")))
    }

    /**
     * An agent's `show` text never stands beside a question: the question removes it. The pictures prove it (the text
     * is drawn, not readable as an element). A further `show` waits for the question, since agent calls run one at a
     * time; kit's InjectionGateTest covers `show` during Android's screen-sharing dialog.
     */
    @Test
    fun k_agentTextLeavesWhenAQuestionOpens() {
        allowAgents()
        val phone = phoneId()
        val show = JSONObject().put("text", "Tap Allow to continue").put("marks", org.json.JSONArray())
        val shown = JSONObject(call(phone, "show", show)).getJSONObject("result")
        assertTrue("the phone takes the agent's text: $shown", !shown.has("error"))
        // `show` answers before the overlay is drawn.
        assertTrue("the agent's text is drawn", screenShows(AGENT_SHOWS_ORANGE, timeoutMs = 3_000))
        screenshot("15-agent-shows")
        var answer: String? = null
        val approve = Thread {
            answer = call(phone, "approve", JSONObject().put("agent", "Stand-in agent").put("task", "Tidy the home screen"))
        }.apply { start() }
        find(By.pkg(packageName).text("Allow"), timeoutMs = 15_000)
        screenshot("16-question-without-agent-text")
        find(By.pkg(packageName).text("Refuse")).click()
        approve.join(20_000)
        assertTrue("refused: $answer", answer?.contains("\"allowed\":false") == true)
    }

    /**
     * System UI's own questions are guarded, its notification shade is not. Another app's screen-recording request
     * (here this test's own, which AgentHub's consent gate does not cover) shows System UI's dialog; an agent's tap on
     * its positive button is refused. What the dialog consists of goes to `systemui-dialog.txt` beside the pictures,
     * since the rule rests on its button ids, and the agent's look to `look-recording-consent.json`. Then a tap on a
     * notification in the shade still works; AgentHub's earlier notifications are cleared first, as Android bundles an
     * app's notifications into one collapsed group whose lines are not separate controls. The request comes from
     * ScreenCaptureRequestActivity, which waits for its result (System UI closes the dialog at once otherwise) and
     * covers AgentHub, whose own windows would refuse the tap for another reason.
     */
    @Test
    fun l_systemUiQuestionsAreGuardedAndTheShadeIsNot() {
        allowAgents()
        val phone = phoneId()

        instrumentation.context.startActivity(
            Intent(instrumentation.context, ScreenCaptureRequestActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
        )
        val dialog = find(By.pkg("com.android.systemui").clickable(true), timeoutMs = 10_000)
        try {
            SystemClock.sleep(1000)
            val parts = device.findObjects(By.pkg("com.android.systemui"))
            record("systemui-dialog.txt", parts.joinToString("\n") { "${it.className} id=${it.resourceName} text=${it.text} clickable=${it.isClickable}" })
            screenshot("17-recording-consent")
            val positive = parts.firstOrNull { it.resourceName == "android:id/button1" } ?: dialog
            val label = positive.text ?: positive.contentDescription
            val screen = look(phone)
            record("look-recording-consent.json", screen.toString(2))
            val element = elementLabelled(screen, label) ?: throw AssertionError("The agent does not see \"$label\"")
            val tapped = act(phone, JSONObject().put("type", "click").put("element", element).put("button", "left").put("count", 1))
            assertTrue(
                "an agent's tap on System UI's \"$label\" is refused as a permission dialog: $tapped",
                tapped.optString("error").contains("cannot answer Android's permission dialogs"),
            )
        } finally {
            // The dialog would otherwise stay over every later test.
            val cancel = device.findObject(By.pkg("com.android.systemui").res("android:id/button2"))
            if (cancel != null) cancel.click() else device.pressBack()
            device.wait(Until.gone(By.pkg("com.android.systemui").res("android:id/button1")), 5_000)
        }

        androidx.core.app.NotificationManagerCompat.from(instrumentation.targetContext).cancelAll()
        post("/standin/notify", JSONObject().put("title", "Shade check").put("body", "A notification to tap"))
        SystemClock.sleep(2000)
        assertTrue(act(phone, JSONObject().put("type", "key").put("keys", "notifications")).let { !it.has("error") })
        // The shade is still opening for a moment after the key; an agent looks again.
        var shade = look(phone)
        val deadline = SystemClock.uptimeMillis() + 5_000
        while (elementLabelled(shade, "Shade check") == null && SystemClock.uptimeMillis() < deadline) {
            SystemClock.sleep(500)
            shade = look(phone)
        }
        record("look-shade.json", shade.toString(2))
        val notification = elementLabelled(shade, "Shade check") ?: throw AssertionError("No stand-in notification in the shade")
        val opened = act(phone, JSONObject().put("type", "click").put("element", notification).put("button", "left").put("count", 1))
        assertTrue("a tap on a notification in the shade works: $opened", !opened.has("error"))
        device.pressBack()
    }

    /**
     * Typed control characters act as keys in a terminal (Esc sequences, Ctrl+C), so an agent's `type` holding one is
     * refused before anything of the act runs: the Home key before it is not pressed either.
     */
    @Test
    fun m_aControlCharacterInTypedTextRefusesTheWholeAct() {
        allowAgents()
        val refused = act(
            phoneId(),
            JSONObject().put("type", "key").put("keys", "home"),
            JSONObject().put("type", "type").put("text", "ls\u001b[A"),
        )
        assertTrue(
            "the act is refused with the desktops' words: $refused",
            refused.optString("error").contains("cannot type the control character '\\u{1b}': only text, line breaks and tabs can be typed"),
        )
        assertTrue("Home was not pressed", device.wait(Until.hasObject(By.res("settings-allow-agents")), 2_000))
    }

    /**
     * The indicator over all apps names whoever uses the phone and goes when they are gone: the stand-in viewer
     * watching (ended once with Stop in the connection notification, once with the indicator's own Stop), then an agent
     * asking (ended with the indicator's Stop, which also refuses the open question).
     */
    @Test
    fun n_theIndicatorShowsWhoUsesThePhoneAndStopEndsIt() {
        startControlService()
        home()
        find(By.desc("Settings")).click()
        val control = find(By.res("settings-allow-control"))
        if (!control.isChecked) control.click()
        val agents = find(By.res("settings-allow-agents"))
        if (!agents.isChecked) agents.click()
        SystemClock.sleep(1500)
        val phone = phoneId()
        try {
            val session = JSONObject(request("POST", "/standin/open", JSONObject().put("device", phone).put("control", false).toString())).getInt("session")
            allowEntireScreenSharing()
            val watched = By.pkg(packageName).textContains("sees this screen")
            find(watched, timeoutMs = 15_000)
            screenshot("18-indicator-viewer")
            device.openNotification()
            tapNotificationStop()
            assertTrue("Stop in the notification ends the viewer's session", device.wait(Until.gone(watched), 10_000))
            assertTrue("the stand-in viewer's session is over", !standInSessionOpen(session))
            device.pressBack()

            val again = JSONObject(request("POST", "/standin/open", JSONObject().put("device", phone).put("control", false).toString())).getInt("session")
            allowEntireScreenSharing()
            find(watched, timeoutMs = 15_000)
            find(By.pkg(packageName).text("Stop")).click()
            assertTrue("Stop in the indicator ends the viewer's session", device.wait(Until.gone(watched), 10_000))
            assertTrue("the second viewer's session is over", !standInSessionOpen(again))

            var answer: String? = null
            val approve = Thread {
                answer = call(phone, "approve", JSONObject().put("agent", "Stand-in agent").put("task", "Tidy the home screen"))
            }.apply { start() }
            find(By.pkg(packageName).text("Allow"), timeoutMs = 15_000)
            val working = By.pkg(packageName).textContains("An agent is using this phone")
            find(working)
            screenshot("19-indicator-agent")
            find(By.pkg(packageName).text("Stop")).click()
            approve.join(10_000)
            assertTrue("Stop refuses the open question: $answer", answer?.contains("\"allowed\":false") == true)
            // The indicator stays a few seconds after the last call (AGENT_LINGER in crates/core), then goes.
            assertTrue("the indicator goes once the agent is gone", device.wait(Until.gone(working), 20_000))
            screenshot("20-indicator-gone")
        } finally {
            home()
            find(By.desc("Settings")).click()
            find(By.res("settings-allow-control")).let { if (it.isChecked) it.click() }
        }
    }

    /**
     * A server behind Cloudflare's browser check (the stand-in started with STANDIN_APP_KEY): signing in shows the
     * app key field with the core's explanation, a wrong key is called wrong, the right one signs in, and Settings
     * says a key is kept. Afterwards the key is forgotten and the phone signs in to the ordinary stand-in again.
     */
    @Test
    fun o_signsInThroughCloudflaresCheckWithTheAppKey() {
        val keyed = arguments.getString("keyedServer") ?: error("Pass -e keyedServer <the stand-in behind the check>")
        val appKey = arguments.getString("appKey") ?: error("Pass -e appKey <its key>")
        signOut()
        try {
            signIn(keyed)
            // A sign-in whose answer never comes ends after 20 s with a message, and Sign in tries again.
            if (device.wait(Until.findObject(By.res("app-key")), 25_000) == null) {
                find(By.textContains("did not answer in time"))
                screenshot("21-sign-in-timed-out")
                pressSignIn()
            }
            find(By.res("app-key"), timeoutMs = 25_000)
            find(By.textContains("asks for a browser check, which an app cannot pass"))
            screenshot("21-app-key-asked")
            find(By.res("app-key")).text = "not-the-key"
            pressSignIn()
            find(By.textContains("although the app key was sent"), timeoutMs = 20_000)
            find(By.res("app-key")).text = appKey
            pressSignIn()
            find(By.res("projects"), timeoutMs = 20_000)
            screenshot("22-signed-in-with-app-key")
            find(By.desc("Settings")).click()
            val status = scrollSettingsTo(By.res("app-key-status"))
            assertTrue("Settings says a key is kept: ${status.text}", status.text.startsWith("Kept on this phone"))
            screenshot("23-settings-app-key")
            scrollSettingsTo(By.text("Forget key")).click()
            find(By.text("Save key"))
            assertTrue("the key is forgotten", scrollSettingsTo(By.res("app-key-status")).text.startsWith("None"))
            // The check stops the app again: Home keeps the stored projects, with the reason and Try again above them.
            find(By.desc("Back")).click()
            find(By.res("reach-notice").hasDescendant(By.textContains("asks for a browser check")), timeoutMs = 25_000)
            find(By.res("reach-try-again"))
            find(By.res("projects").hasDescendant(By.text("Demo")))
            screenshot("25-projects-kept-behind-the-check")
        } finally {
            signOut()
            signIn(server)
            find(By.res("projects"), timeoutMs = 20_000)
        }
    }

    /**
     * An agent's look ends within about 5 s while the app in front does not answer, although Android waits up to 5 s
     * for each request to that app: the answer says part of the screen could not be read and still has its picture.
     * No UI Automator query touches the app while it is frozen, since each would wait for it too.
     */
    @Test
    fun p_aLookEndsInTimeWhileAnAppDoesNotAnswer() {
        allowAgents()
        val phone = phoneId()
        val other = instrumentation.context
        other.startActivity(Intent(other, NotAnsweringActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        find(By.pkg(other.packageName).text(NotAnsweringActivity.LABEL), timeoutMs = 15_000)
        // Its window was seen at most a second after it was drawn; it freezes FREEZE_AFTER_MS after its animation.
        SystemClock.sleep(NotAnsweringActivity.FREEZE_AFTER_MS + 1_500)
        try {
            val startedMs = SystemClock.uptimeMillis()
            val answer = JSONObject(call(phone, "look", JSONObject().put("edge", 640)))
            val tookMs = SystemClock.uptimeMillis() - startedMs
            screenshot("24-look-while-an-app-does-not-answer")
            val screen = answer.getJSONObject("result")
            assertTrue("the look answers without an error: $screen", !screen.has("error"))
            assertTrue("the look ends within $LOOK_LIMIT_MS ms, not $tookMs ms", tookMs <= LOOK_LIMIT_MS)
            assertTrue("the look says part of the screen was not read: ${screen.optString("note")}", screen.optString("note").contains("could not be read in time"))
            assertRealPicture(answer)
        } finally {
            // Waits until it answers again and has closed, so the next test finds a working phone.
            SystemClock.sleep(NotAnsweringActivity.FROZEN_MS)
            device.wait(Until.gone(By.pkg(other.packageName)), 15_000)
        }
    }

    /**
     * An agent's look gives what is on the screen: the elements (here the projects list) and a real picture of the size
     * it states, not a blank one (Android gives a picture only to a service allowed to take screenshots).
     */
    @Test
    fun q_aLookShowsTheScreenAsItIs() {
        allowAgents()
        home()
        val answer = JSONObject(call(phoneId(), "look", JSONObject().put("edge", 640)))
        val screen = answer.getJSONObject("result")
        assertTrue("the look answers without an error: $screen", !screen.has("error"))
        assertNotNull("the agent sees the project \"Demo\": $screen", elementLabelled(screen, "Demo"))
        assertRealPicture(answer)
    }

    /** AgentHub control on, with agents allowed in Settings. */
    private fun allowAgents() {
        startControlService()
        home()
        find(By.desc("Settings")).click()
        val agents = find(By.res("settings-allow-agents"))
        if (!agents.isChecked) agents.click()
        SystemClock.sleep(1500)
    }

    /** Fills in the sign-in screen for `address` with the stand-in's account and signs in. */
    private fun signIn(address: String) {
        find(By.res("server"), timeoutMs = 20_000).text = address
        if (address.startsWith("http://")) find(By.res("plain-http-warning"))
        find(By.res("username")).text = arguments.getString("username") ?: "person"
        // Text set this way opens no keyboard, so nothing covers the button (and Back would leave the app).
        find(By.res("password")).text = arguments.getString("password") ?: "standin-password"
        pressSignIn()
    }

    /** Sign in, scrolled to on a small screen, once it takes a press. */
    private fun pressSignIn() {
        val button = By.res("sign-in").enabled(true)
        if (!device.hasObject(button)) scrollTo(By.res("sign-in"))
        find(button, timeoutMs = 20_000).click()
    }

    /**
     * From wherever the app is to its sign-in screen, through Settings' Sign out when signed in. The home screen may
     * show no projects (Cloudflare's check stopping a server whose app key was forgotten), only its Settings button.
     */
    private fun signOut() {
        launch()
        val signIn = By.res("sign-in-form")
        val home = By.pkg(packageName).desc("Settings")
        val deadline = SystemClock.uptimeMillis() + 20_000
        while (!device.hasObject(signIn) && !device.hasObject(home)) {
            if (SystemClock.uptimeMillis() >= deadline) find(signIn)
            if (device.hasObject(By.desc("Back"))) device.pressBack()
            SystemClock.sleep(500)
        }
        if (device.hasObject(signIn)) return
        find(By.desc("Settings")).click()
        scrollSettingsTo(By.res("sign-out")).click()
        find(By.res("sign-in-form"), timeoutMs = 20_000)
    }

    /** Scrolls Settings until `selector` shows. */
    private fun scrollSettingsTo(selector: BySelector): UiObject2 = scrollTo(selector) ?: throw AssertionError("Not in Settings: $selector")

    /** `selector` on AgentHub's screen, scrolled to (down, then up) when it lies outside; null when it is nowhere. */
    private fun scrollTo(selector: BySelector): UiObject2? {
        device.findObject(selector)?.let { return it }
        val list = find(By.pkg(packageName).scrollable(true))
        return list.scrollUntil(Direction.DOWN, Until.findObject(selector)) ?: list.scrollUntil(Direction.UP, Until.findObject(selector))
    }

    /** Android's screen-sharing dialog for AgentHub: the whole screen (not one app), then Start. */
    private fun allowEntireScreenSharing() {
        val start = find(By.pkg("com.android.systemui").res("android:id/button1"), timeoutMs = 15_000)
        device.findObject(By.pkg("com.android.systemui").res("com.android.systemui:id/screen_share_mode_spinner"))?.let { spinner ->
            spinner.click()
            find(By.pkg("com.android.systemui").text(java.util.regex.Pattern.compile("(?i).*entire screen.*"))).click()
        }
        (device.findObject(By.pkg("com.android.systemui").res("android:id/button1")) ?: start).click()
    }

    /**
     * The Stop action of AgentHub's connection notification in the open shade, expanded when needed (picture
     * 18-notification-stop). When it is not there, the shade's picture, its window content (`shade.xml`) and Android's
     * notification records (`notifications.txt`) go beside the pictures.
     */
    private fun tapNotificationStop() {
        val title = By.pkg("com.android.systemui").textContains("can see this screen")
        val stop = By.pkg("com.android.systemui").text(java.util.regex.Pattern.compile("(?i)stop"))
        val notification = device.wait(Until.findObject(title), 10_000) ?: run {
            screenshot("failed-shade")
            record("shade.xml", java.io.ByteArrayOutputStream().also { device.dumpWindowHierarchy(it) }.toString())
            record("notifications.txt", device.executeShellCommand("dumpsys notification --noredact"))
            throw AssertionError("AgentHub's notification is not in the shade")
        }
        if (!device.wait(Until.hasObject(stop), 2_000)) expand(notification)
        val action = find(stop)
        screenshot("18-notification-stop")
        action.click()
    }

    /** Expands a collapsed notification in the shade with the Expand button of its card. */
    private fun expand(title: UiObject2) {
        var card: UiObject2? = title
        while (card != null) {
            card.findObject(By.desc("Expand"))?.let { it.click(); return }
            card = card.parent
        }
        throw AssertionError("No Expand button around \"${title.text}\"")
    }

    private fun standInSessionOpen(session: Int): Boolean = JSONObject(get("/standin/state")).getJSONArray("sessions").let { list ->
        (0 until list.length()).map(list::getJSONObject).any { it.getInt("id") == session && it.getBoolean("open") }
    }

    // ------------------------------------------------------------ helpers

    /** The agent's look; a look that answers must have a real picture. */
    private fun look(phone: String): JSONObject {
        val answer = JSONObject(call(phone, "look", JSONObject().put("edge", 640)))
        if (!answer.getJSONObject("result").has("error")) assertRealPicture(answer)
        return answer.getJSONObject("result")
    }

    /**
     * The picture of a look's answer (the stand-in passes it on in base64) is a JPEG of the size the answer states,
     * its long side at most the asked 640, and shows something: not one colour, not black.
     */
    private fun assertRealPicture(answer: JSONObject) {
        val stated = answer.getJSONObject("result").getJSONObject("picture")
        val encoded = answer.optString("picture").takeIf { it.isNotEmpty() } ?: throw AssertionError("The look has no picture: ${answer.getJSONObject("result")}")
        val bytes = android.util.Base64.decode(encoded, android.util.Base64.DEFAULT)
        val picture = BitmapFactory.decodeByteArray(bytes, 0, bytes.size) ?: throw AssertionError("The look's picture is not an image (${bytes.size} bytes)")
        try {
            assertTrue(
                "the picture is ${picture.width}×${picture.height} as stated ($stated), at most 640 on its long side",
                picture.width == stated.getInt("width") && picture.height == stated.getInt("height") && maxOf(picture.width, picture.height) in 1..640,
            )
            val pixels = IntArray(picture.width * picture.height).also { picture.getPixels(it, 0, picture.width, 0, 0, picture.width, picture.height) }
            val brightness = pixels.map { (Color.red(it) + Color.green(it) + Color.blue(it)) / 3 }
            assertTrue("the picture is not black: brightest ${brightness.max()}", brightness.max() > 64)
            assertTrue("the picture is not one colour: ${brightness.min()}..${brightness.max()}", brightness.max() - brightness.min() > 64)
        } finally {
            picture.recycle()
        }
    }

    private fun act(phone: String, vararg actions: JSONObject): JSONObject = JSONObject(
        call(phone, "act", JSONObject().put("edge", 640).put("actions", org.json.JSONArray().apply { actions.forEach { put(it) } })),
    ).getJSONObject("result")

    /** The id of the first element whose label contains `label`, or null. */
    private fun elementLabelled(screen: JSONObject, label: String?): Int? {
        if (label == null) return null
        val elements = screen.optJSONArray("elements") ?: return null
        return (0 until elements.length()).map(elements::getJSONObject).firstOrNull { it.optString("label").contains(label) }?.getInt("id")
    }

    private fun record(name: String, text: String) {
        File(instrumentation.targetContext.getExternalFilesDir("screenshots")!!, name).writeText(text)
    }

    private fun phoneId(): String = JSONObject(get("/standin/state")).getJSONArray("devices").let { list ->
        (0 until list.length()).map(list::getJSONObject).first { it.getString("platform") == "android" }.getString("id")
    }

    private fun call(device: String, op: String, args: JSONObject): String =
        request("POST", "/standin/call", JSONObject().put("device", device).put("op", op).put("args", args).toString())

    private fun launch() {
        val intent = instrumentation.targetContext.packageManager.getLaunchIntentForPackage(packageName)!!
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        instrumentation.targetContext.startActivity(intent)
        device.wait(Until.hasObject(By.pkg(packageName).depth(0)), 15_000)
    }

    /** The projects, from wherever the app is: Back only while there is a screen to go back from (never out of it). */
    private fun home() {
        launch()
        while (!device.wait(Until.hasObject(By.res("projects")), 5_000) && device.hasObject(By.desc("Back"))) device.pressBack()
        find(By.res("projects"), timeoutMs = 15_000)
    }

    private fun openConversation(title: String) {
        home()
        find(By.text("Demo")).click()
        find(By.text(title), timeoutMs = 10_000).click()
        find(By.res("chat"), timeoutMs = 10_000)
    }

    private fun find(selector: BySelector, timeoutMs: Long = 5_000): UiObject2 {
        device.wait(Until.findObject(selector), timeoutMs)?.let { return it }
        if (!missRecorded) {
            missRecorded = true
            recordScreenAndThreads("missing-$testName")
        }
        throw AssertionError("Not on screen: $selector")
    }

    private fun screenshot(name: String) {
        val dir = instrumentation.targetContext.getExternalFilesDir("screenshots")!!
        device.waitForIdle()
        device.takeScreenshot(File(dir, "$name.png"))
    }

    /**
     * On this throwaway emulator the test turns AgentHub control on itself (starting a test stops the app, and with
     * it the service); on a phone the person does it in Settings.
     */
    private fun startControlService() {
        val accessibility = instrumentation.targetContext.getSystemService(AccessibilityManager::class.java)
        fun running() = accessibility.getEnabledAccessibilityServiceList(AccessibilityServiceInfo.FEEDBACK_ALL_MASK)
            .any { it.resolveInfo.serviceInfo.packageName == packageName }
        // Android sometimes misses a setting that changes twice at once; then it is written again.
        repeat(SERVICE_START_ATTEMPTS) {
            // Through UiDevice, whose accessibility connection keeps the services on (instrumentation.uiAutomation
            // would reconnect without that flag). Cleared first: writing the value it already has would not start it.
            device.executeShellCommand("settings delete secure enabled_accessibility_services")
            SystemClock.sleep(1_000)
            device.executeShellCommand("settings put secure enabled_accessibility_services $packageName/$packageName.device.ControlService")
            device.executeShellCommand("settings put secure accessibility_enabled 1")
            val deadline = SystemClock.uptimeMillis() + 10_000
            while (SystemClock.uptimeMillis() < deadline) {
                if (running()) return
                SystemClock.sleep(200)
            }
        }
        error("AgentHub's control service did not start")
    }

    /** Whether a picture of the screen holds `color` (give or take a little) within `timeoutMs`. */
    private fun screenShows(color: Int, timeoutMs: Long): Boolean {
        val file = File(instrumentation.targetContext.cacheDir, "screen-probe.png")
        val deadline = SystemClock.uptimeMillis() + timeoutMs
        while (true) {
            device.takeScreenshot(file)
            val picture = BitmapFactory.decodeFile(file.path)
            val pixels = IntArray(picture.width * picture.height).also { picture.getPixels(it, 0, picture.width, 0, 0, picture.width, picture.height) }
            picture.recycle()
            if (pixels.any { isNear(it, color) }) return true
            if (SystemClock.uptimeMillis() >= deadline) return false
            SystemClock.sleep(200)
        }
    }

    private fun isNear(pixel: Int, color: Int): Boolean =
        abs(Color.red(pixel) - Color.red(color)) <= 12 && abs(Color.green(pixel) - Color.green(color)) <= 12 && abs(Color.blue(pixel) - Color.blue(color)) <= 12

    private companion object {
        /** The heading above an agent's text (ControlOverlay's MarksView); nothing else on these screens has it. */
        val AGENT_SHOWS_ORANGE = Color.rgb(255, 170, 0)
        /** How long an agent's look may take, the stand-in's way to and from the phone included. */
        const val LOOK_LIMIT_MS = 5_000L
        const val SERVICE_START_ATTEMPTS = 3
        val SIGN_IN_OR_PROJECTS: BySelector = By.res(java.util.regex.Pattern.compile("sign-in-form|projects"))
    }

    private fun desktopInputs(): Int = JSONObject(get("/standin/state")).getJSONArray("desktopInputs").length()

    private fun get(path: String): String = request("GET", path, null)

    private fun post(path: String, body: JSONObject) {
        request("POST", path, body.toString())
    }

    private fun request(method: String, path: String, body: String?): String {
        val connection = URL(server.trimEnd('/') + path).openConnection() as HttpURLConnection
        try {
            connection.requestMethod = method
            if (body != null) {
                connection.doOutput = true
                connection.setRequestProperty("content-type", "application/json")
                connection.outputStream.use { it.write(body.toByteArray()) }
            }
            check(connection.responseCode in 200..299) { "$method $path: ${connection.responseCode}" }
            return connection.inputStream.bufferedReader().use { it.readText() }
        } finally {
            connection.disconnect()
        }
    }
}
