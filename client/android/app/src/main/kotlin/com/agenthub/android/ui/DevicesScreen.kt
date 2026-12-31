package com.agenthub.android.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.agenthub.android.app
import com.agenthub.kit.CoreApi
import com.agenthub.kit.CoreException
import com.agenthub.kit.model.Capability
import com.agenthub.kit.model.Device

/** The person's other devices; one that is online and allows control can be viewed or controlled from here. */
@Composable
fun DevicesScreen(core: CoreApi, navigation: Navigation) {
    val app = LocalContext.current.app
    val live by app.connection.devices.collectAsStateWithLifecycle()
    var fetched by remember { mutableStateOf<List<Device>>(emptyList()) }
    LaunchedEffect(Unit) {
        try {
            fetched = core.devices()
        } catch (e: CoreException) {
            android.util.Log.i("AgentHub", "Devices not fetched: ${e.message}")
        }
    }
    // The connection's list follows every change; the fetched one covers the time before its first update.
    val others = live.ifEmpty { fetched }.filter { it.id != app.settings.deviceId }
    // Read again whenever the device list changes: the core learns the switch with each welcome.
    val serverAllows = remember(live) { core.serverAllowsDeviceControl() }
    Scaffold(topBar = { BackBar("Your devices", navigation) }) { padding ->
        if (!serverAllows) {
            Text(
                "Viewing and controlling devices is turned off on your AgentHub server (DEVICE_CONTROL). Ask its administrator to turn it on.",
                Modifier.padding(padding).padding(24.dp),
            )
            return@Scaffold
        }
        if (others.isEmpty()) {
            Text("No other device of yours is known yet. Install AgentHub on it and sign in.", Modifier.padding(padding).padding(24.dp))
            return@Scaffold
        }
        LazyColumn(Modifier.padding(padding).fillMaxSize().testTag("devices")) {
            items(others, key = { it.id }) { device -> DeviceRow(device, navigation) }
        }
    }
}

@Composable
private fun DeviceRow(device: Device, navigation: Navigation) {
    Column(Modifier.fillMaxWidth().padding(16.dp)) {
        Text(device.name, style = MaterialTheme.typography.titleMedium)
        Text(
            listOf(device.platform.name, if (device.online) "online" else "offline", if (device.allowControl) "allows control" else "control off").joinToString(" · "),
            style = MaterialTheme.typography.bodySmall,
        )
        val canOpen = device.online && device.allowControl && Capability.Screen in device.caps
        if (canOpen) {
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                OutlinedButton(onClick = { navigation.open(Screen.Remote(device.id, device.name, control = false)) }) { Text("View") }
                if (Capability.Input in device.caps) {
                    OutlinedButton(onClick = { navigation.open(Screen.Remote(device.id, device.name, control = true)) }) { Text("Control") }
                }
            }
        }
    }
    HorizontalDivider()
}
