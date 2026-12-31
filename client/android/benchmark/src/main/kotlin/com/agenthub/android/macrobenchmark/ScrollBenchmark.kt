package com.agenthub.android.macrobenchmark

import androidx.benchmark.macro.CompilationMode
import androidx.benchmark.macro.FrameTimingMetric
import androidx.benchmark.macro.MacrobenchmarkScope
import androidx.benchmark.macro.StartupMode
import androidx.benchmark.macro.junit4.MacrobenchmarkRule
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.uiautomator.By
import androidx.test.uiautomator.BySelector
import androidx.test.uiautomator.Direction
import androidx.test.uiautomator.UiObject2
import androidx.test.uiautomator.Until
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

/**
 * Frame times while flinging through the stand-in's "Long conversation" (hundreds of turns with code, lists and
 * pictures). Arguments: `server`, `username`, `password` as for the end-to-end test.
 */
@RunWith(AndroidJUnit4::class)
class ScrollBenchmark {
    @get:Rule
    val rule = MacrobenchmarkRule()

    private val arguments = InstrumentationRegistry.getArguments()

    @Test
    fun scrollLongConversation() = rule.measureRepeated(
        packageName = TARGET,
        metrics = listOf(FrameTimingMetric()),
        compilationMode = CompilationMode.Partial(),
        startupMode = StartupMode.WARM,
        iterations = ITERATIONS,
        setupBlock = {
            startActivityAndWait()
            signInIfNeeded()
            openLongConversation()
        },
    ) {
        val list = find(By.res("chat"))
        list.setGestureMargin(device.displayWidth / 5)
        repeat(FLINGS) {
            list.fling(Direction.UP)
            device.waitForIdle()
        }
        repeat(FLINGS) {
            list.fling(Direction.DOWN)
            device.waitForIdle()
        }
    }

    /** The app's first screen is the sign-in or the projects, once the core has loaded; until then neither shows. */
    private fun MacrobenchmarkScope.signInIfNeeded() {
        find(By.res(FIRST_SCREEN), 20_000)
        if (!device.hasObject(By.res("sign-in"))) return
        find(By.res("server")).text = arguments.getString("server") ?: error("Pass -e server <address of the stand-in>")
        find(By.res("username")).text = arguments.getString("username") ?: "person"
        // Text set this way opens no keyboard, so nothing covers the button (and Back would leave the app).
        find(By.res("password")).text = arguments.getString("password") ?: "standin-password"
        // The button takes a press only once the form shows the typed fields; a press before that does nothing.
        find(By.res("sign-in").enabled(true)).click()
    }

    /** From wherever the last iteration left the app; Back only while there is a screen to go back from. */
    private fun MacrobenchmarkScope.openLongConversation() {
        while (!device.wait(Until.hasObject(By.res("projects")), 5_000) && device.hasObject(By.desc("Back"))) device.pressBack()
        find(By.res("projects"), 20_000)
        find(By.text("Demo")).click()
        find(By.text("Long conversation"), 10_000).click()
        find(By.res("chat"), 10_000)
        device.wait(Until.hasObject(By.textContains("Paragraph")), 20_000)
    }

    /** Fails with a picture of the screen beside the benchmark's results, which the workflow collects. */
    private fun MacrobenchmarkScope.find(selector: BySelector, timeoutMs: Long = 5_000): UiObject2 {
        device.wait(Until.findObject(selector), timeoutMs)?.let { return it }
        @Suppress("DEPRECATION") // The workflow pulls this folder (Android/media/<package>) with the results.
        val folder = InstrumentationRegistry.getInstrumentation().context.externalMediaDirs.first()
        device.takeScreenshot(java.io.File(folder, "failed-${System.currentTimeMillis()}.png"))
        throw AssertionError("Not on screen: $selector")
    }

    private companion object {
        const val TARGET = "com.agenthub.android"
        val FIRST_SCREEN: java.util.regex.Pattern = java.util.regex.Pattern.compile("sign-in|projects")
        const val ITERATIONS = 5
        const val FLINGS = 4
    }
}
