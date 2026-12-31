package com.agenthub.android

import android.app.Application
import com.agenthub.android.core.CoreConnection
import com.agenthub.android.device.Notifications

class AgentHubApp : Application() {
    lateinit var settings: Settings
        private set
    lateinit var connection: CoreConnection
        private set

    override fun onCreate() {
        super.onCreate()
        settings = Settings(this)
        Notifications.createChannels(this)
        connection = CoreConnection(this, settings)
        settings.server?.let(connection::start)
    }
}

val android.content.Context.app: AgentHubApp get() = applicationContext as AgentHubApp
