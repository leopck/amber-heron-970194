package com.agenthub.android

import android.accessibilityservice.AccessibilityServiceInfo
import android.app.UiAutomation
import android.content.Intent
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

    /** A failed test leaves a picture of the screen as it was then. */
    @get:Rule
    val screenOnFailure = object : TestWatcher() {
        override fun failed(e: Throwable, description: Description) = screenshot("failed-${description.methodName}")
    }

    @Test
    fun a_signsInAndShowsProjects() {
        launch()
        if (device.hasObject(By.res("sign-in"))) {
            find(By.res("server")).text = server
            find(By.res("username")).text = arguments.getString("username") ?: "person"
            // Text set this way opens no keyboard, so nothing covers the button (and Back would leave the app).
            find(By.res("password")).text = arguments.getString("password") ?: "standin-password"
            find(By.res("sign-in")).click()
        }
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
        startControlService()
        home()
        find(By.desc("Settings")).click()
        val agents = find(By.res("settings-allow-agents"))
        if (!agents.isChecked) agents.click()
        SystemClock.sleep(1500)
        val phone = JSONObject(get("/standin/state")).getJSONArray("devices").let { list ->
            (0 until list.length()).map(list::getJSONObject).first { it.getString("platform") == "android" }.getString("id")
        }
        var answer: String? = null
        val call = Thread {
            answer = request("POST", "/standin/call", JSONObject().put("device", phone).put("op", "approve")
                .put("args", JSONObject().put("agent", "Stand-in agent").put("task", "Tidy the home screen")).toString())
        }.apply { start() }
        // The prompt over other apps belongs to AgentHub's control service, not to a notification.
        find(By.pkg(packageName).text("Allow"), timeoutMs = 15_000)
        screenshot("13-approve-prompt")
        // Allow takes a tap only 0.8 s after the prompt was drawn.
        find(By.pkg(packageName).text("Allow").enabled(true), timeoutMs = 5_000).click()
        call.join(20_000)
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

    // ------------------------------------------------------------ helpers

    private fun launch() {
        val intent = instrumentation.targetContext.packageManager.getLaunchIntentForPackage(packageName)!!
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        instrumentation.targetContext.startActivity(intent)
        device.wait(Until.hasObject(By.pkg(packageName).depth(0)), 15_000)
    }

    private fun home() {
        launch()
        repeat(5) { if (!device.hasObject(By.res("projects"))) device.pressBack() }
        if (!device.hasObject(By.res("projects"))) launch()
        find(By.res("projects"), timeoutMs = 15_000)
    }

    private fun openConversation(title: String) {
        home()
        find(By.text("Demo")).click()
        find(By.text(title), timeoutMs = 10_000).click()
        find(By.res("chat"), timeoutMs = 10_000)
    }

    private fun find(selector: BySelector, timeoutMs: Long = 5_000): UiObject2 =
        device.wait(Until.findObject(selector), timeoutMs) ?: throw AssertionError("Not on screen: $selector")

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
        // Through UiDevice, whose accessibility connection keeps the services on (instrumentation.uiAutomation would
        // reconnect without that flag). Cleared first: writing the value it already has would not start the service.
        device.executeShellCommand("settings delete secure enabled_accessibility_services")
        device.executeShellCommand("settings put secure enabled_accessibility_services $packageName/$packageName.device.ControlService")
        device.executeShellCommand("settings put secure accessibility_enabled 1")
        val accessibility = instrumentation.targetContext.getSystemService(AccessibilityManager::class.java)
        val deadline = SystemClock.uptimeMillis() + 10_000
        while (accessibility.getEnabledAccessibilityServiceList(AccessibilityServiceInfo.FEEDBACK_ALL_MASK)
                .none { it.resolveInfo.serviceInfo.packageName == packageName }
        ) {
            check(SystemClock.uptimeMillis() < deadline) { "AgentHub's control service did not start" }
            SystemClock.sleep(200)
        }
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
