package com.agenthub.android

import android.app.Activity
import android.os.Bundle
import android.os.SystemClock
import android.widget.TextView

/**
 * Another app that stops answering, for EndToEndTest's test p: [FREEZE_AFTER_MS] after it is drawn, its main thread
 * sleeps for [FROZEN_MS], so every accessibility request for its window waits (Android gives up on each after 5 s);
 * then it closes. It runs in the test APK's process, under another uid than AgentHub.
 */
class NotAnsweringActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContentView(TextView(this).apply {
            text = LABEL
            textSize = 32f
        })
    }

    override fun onEnterAnimationComplete() {
        super.onEnterAnimationComplete()
        window.decorView.postDelayed({
            SystemClock.sleep(FROZEN_MS)
            finish()
        }, FREEZE_AFTER_MS)
    }

    companion object {
        const val LABEL = "An app that stops answering"
        /** Time for the test to see the window before it freezes. */
        const val FREEZE_AFTER_MS = 3_000L
        const val FROZEN_MS = 12_000L
    }
}
