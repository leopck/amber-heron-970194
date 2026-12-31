package com.agenthub.android.ui

import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.provider.Settings as AndroidSettings
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.LifecycleResumeEffect
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.agenthub.android.app
import com.agenthub.android.device.ControlService
import com.agenthub.android.device.DeviceConnectionService
import com.agenthub.kit.CloudflareCheck
import com.agenthub.kit.CoreApi
import com.agenthub.kit.CoreException
import com.agenthub.kit.model.ConnectionState
import com.agenthub.kit.control.Prompts
import kotlinx.coroutines.launch

@Composable
fun SettingsScreen(core: CoreApi, navigation: Navigation) {
    val context = LocalContext.current
    val app = context.app
    val scope = rememberCoroutineScope()
    var allowControl by remember { mutableStateOf(app.settings.allowControl) }
    var allowAgents by remember { mutableStateOf(app.settings.allowAgents) }
    var keepConnected by remember { mutableStateOf(app.settings.keepConnected) }
    var controlServiceOn by remember { mutableStateOf(isControlServiceOn(context)) }
    LifecycleResumeEffect(Unit) {
        controlServiceOn = isControlServiceOn(context)
        onPauseOrDispose { }
    }

    fun apply() {
        app.settings.allowControl = allowControl
        app.settings.allowAgents = allowAgents
        // With agents off the core ends their calls here and the server refuses their runs on this phone for good.
        core.setDevice(allowControl, allowAgents)
    }

    Scaffold(topBar = { BackBar("Settings", navigation) }) { padding ->
        Column(
            Modifier.padding(padding).verticalScroll(rememberScrollState()).padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Toggle("Stay connected in the background", keepConnected, "settings-keep-connected") {
                keepConnected = it
                app.settings.keepConnected = it
                if (it) DeviceConnectionService.start(context) else DeviceConnectionService.stop(context)
            }
            Text(
                "Questions from your agents arrive as notifications straight from your own AgentHub server, without Google's " +
                    "push service. Android shows a lasting notification for this connection; you may hide it in the system settings.",
                style = MaterialTheme.typography.bodySmall,
            )
            HorizontalDivider()

            Toggle("Allow control", allowControl, "settings-allow-control") { allowControl = it; apply() }
            Text(
                "Your other devices may ask to see this screen and use it. Android asks you every time before the screen is " +
                    "shared, shows that it is shared the whole time, and you can stop it at once.",
                style = MaterialTheme.typography.bodySmall,
            )
            if (!allowControl) WhoCanUse()
            Toggle("Allow agents", allowAgents, "settings-allow-agents") { allowAgents = it; apply() }
            Text(Prompts.ALLOW_AGENTS_EXPLANATION, style = MaterialTheme.typography.bodySmall)
            if (!allowAgents) WhoCanUse()
            HorizontalDivider()

            Text("AgentHub control (Accessibility)", style = MaterialTheme.typography.titleMedium)
            Text(if (controlServiceOn) "On." else "Off: touches and typing from your other devices and agents do nothing until you turn it on.")
            Text(CONTROL_SERVICE_HELP, style = MaterialTheme.typography.bodySmall)
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                OutlinedButton(onClick = { context.startActivity(Intent(AndroidSettings.ACTION_ACCESSIBILITY_SETTINGS).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)) }) {
                    Text("Accessibility settings")
                }
                OutlinedButton(onClick = {
                    context.startActivity(
                        Intent(AndroidSettings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.fromParts("package", context.packageName, null))
                            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
                    )
                }) { Text("App info") }
            }
            HorizontalDivider()

            AppKeySection(core)
            HorizontalDivider()

            OutlinedButton(
                onClick = {
                    scope.launch {
                        try {
                            core.logout()
                        } catch (e: CoreException) {
                            android.util.Log.i("AgentHub", "Sign-out on the server failed: ${e.message}")
                        }
                        WebLogin.clear(context, app.settings)
                        app.connection.stop()
                    }
                },
                modifier = Modifier.testTag("sign-out"),
            ) { Text("Sign out") }
        }
    }
}

/**
 * The server's app key, which lets the app through Cloudflare's browser check when the server's Cloudflare rule asks
 * for it. Typed here, kept by the core; never shown again.
 */
@Composable
private fun AppKeySection(core: CoreApi) {
    val scope = rememberCoroutineScope()
    val state by LocalContext.current.app.connection.state.collectAsStateWithLifecycle()
    var kept by remember { mutableStateOf(core.hasAppKey()) }
    var key by remember { mutableStateOf("") }
    var error by remember { mutableStateOf<String?>(null) }

    fun store(value: String?) {
        scope.launch {
            try {
                core.setAppKey(value)
                kept = value != null
                key = ""
                error = null
            } catch (e: CoreException) {
                error = e.message
            }
        }
    }

    Text("App key", style = MaterialTheme.typography.titleMedium)
    Text(
        if (kept) "Kept on this phone and sent only to your server." else "None. Only needed when Cloudflare's browser check stands in front of your server.",
        modifier = Modifier.testTag("app-key-status"),
    )
    (state as? ConnectionState.CloudflareChallenge)?.let {
        Text(CloudflareCheck.explanation(it.appKeySent), color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall)
    }
    OutlinedTextField(
        key, { key = it }, Modifier.fillMaxWidth().testTag("settings-app-key"),
        label = { Text(if (kept) "New app key" else "App key") }, singleLine = true,
        visualTransformation = PasswordVisualTransformation(),
        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password),
    )
    error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        OutlinedButton(onClick = { store(key.trim()) }, enabled = key.isNotBlank()) { Text("Save key") }
        if (kept) OutlinedButton(onClick = { store(null) }) { Text("Forget key") }
    }
}

/** Before either switch is turned on: who else gains this phone with it (the desktop's WHO_CAN_USE). */
@Composable
private fun WhoCanUse() = Text(Prompts.WHO_CAN_USE, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error)

@Composable
private fun Toggle(label: String, checked: Boolean, tag: String, onChange: (Boolean) -> Unit) {
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        Text(label, Modifier.weight(1f), style = MaterialTheme.typography.titleMedium)
        Switch(checked, onChange, Modifier.testTag(tag))
    }
}

private fun isControlServiceOn(context: Context): Boolean {
    if (ControlService.instance != null) return true
    val enabled = AndroidSettings.Secure.getString(context.contentResolver, AndroidSettings.Secure.ENABLED_ACCESSIBILITY_SERVICES).orEmpty()
    val name = ComponentName(context, ControlService::class.java).flattenToString()
    return enabled.split(':').any { it.equals(name, ignoreCase = true) }
}

/** In plain words, for an app installed from a file, and what Advanced Protection does. */
private const val CONTROL_SERVICE_HELP =
    "To turn it on: open Accessibility settings, find AgentHub control (sometimes under \"Installed apps\" or " +
        "\"Downloaded apps\"), and switch it on.\n\n" +
        "Because AgentHub was installed from a file and not from an app store, Android first blocks this switch and " +
        "says it is a \"restricted setting\". That is expected. Then: open App info (button above), tap the menu with " +
        "three dots in the top corner, choose \"Allow restricted settings\" and confirm with your PIN or fingerprint. " +
        "Go back to Accessibility settings and switch AgentHub control on. The menu entry only appears after you have " +
        "tried the switch once.\n\n" +
        "With Advanced Protection turned on (Android 17), Android allows this switch only for apps that are tools for " +
        "people with disabilities. AgentHub control is not one, so it cannot be turned on while Advanced Protection " +
        "is on, and AgentHub does not try to get around that. Advanced Protection also blocks installing apps from files."
