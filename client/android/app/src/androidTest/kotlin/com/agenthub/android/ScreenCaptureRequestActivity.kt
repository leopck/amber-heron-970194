package com.agenthub.android

import android.app.Activity
import android.content.Intent
import android.media.projection.MediaProjectionManager
import android.os.Bundle

/**
 * Another app's screen-recording request for EndToEndTest's test l: an opaque window that is not AgentHub's asks
 * Android for a screen capture and waits for the answer, as System UI shows its dialog only to a caller that does.
 */
class ScreenCaptureRequestActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        if (savedInstanceState == null) {
            startActivityForResult(getSystemService(MediaProjectionManager::class.java).createScreenCaptureIntent(), REQUEST)
        }
    }

    /** The dialog was answered or closed; nothing is recorded. */
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        finish()
    }

    private companion object {
        const val REQUEST = 1
    }
}
