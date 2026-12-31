package com.agenthub.android

import android.app.Application
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.os.PowerManager
import com.agenthub.android.core.CoreConnection
import com.agenthub.android.device.Notifications
import com.agenthub.android.ui.WebLogin

class AgentHubApp : Application() {
    lateinit var settings: Settings
        private set
    lateinit var connection: CoreConnection
        private set

    override fun onCreate() {
        super.onCreate()
        settings = Settings(this)
        WebLogin.clearLeftOver(this, settings)
        Notifications.createChannels(this)
        connection = CoreConnection(this, settings)
        settings.server?.let(connection::start)
        followBatterySaver()
    }

    /** With the battery saver on, the core asks the server for notifications less often (each new core starts with it). */
    private fun followBatterySaver() {
        val power = getSystemService(PowerManager::class.java)
        registerReceiver(object : BroadcastReceiver() {
            override fun onReceive(context: Context, intent: Intent) {
                connection.core.value?.setPowerSaving(power.isPowerSaveMode)
            }
        }, IntentFilter(PowerManager.ACTION_POWER_SAVE_MODE_CHANGED))
    }
}

val android.content.Context.app: AgentHubApp get() = applicationContext as AgentHubApp
