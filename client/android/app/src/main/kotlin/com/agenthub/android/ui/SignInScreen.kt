package com.agenthub.android.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import com.agenthub.android.app
import com.agenthub.kit.CoreException
import com.agenthub.kit.ServerAddress
import com.agenthub.kit.ServerAddressException
import kotlinx.coroutines.launch

@Composable
fun SignInScreen(onSignedIn: () -> Unit) {
    val context = LocalContext.current
    val app = context.app
    val scope = rememberCoroutineScope()
    var server by rememberSaveable { mutableStateOf(app.settings.server?.origin.orEmpty()) }
    var username by rememberSaveable { mutableStateOf("") }
    var password by rememberSaveable { mutableStateOf("") }
    var error by rememberSaveable { mutableStateOf<String?>(null) }
    var busy by rememberSaveable { mutableStateOf(false) }

    fun signIn() {
        val address = try {
            ServerAddress.parse(server)
        } catch (e: ServerAddressException) {
            error = e.message
            return
        }
        busy = true
        error = null
        scope.launch {
            try {
                if (app.settings.server != address) {
                    app.connection.stop()
                    app.settings.server = address
                }
                val user = app.connection.start(address).login(username.trim(), password)
                if (user.mustChangePassword) {
                    error = "This account still has a temporary password. Set a new one on the AgentHub website first."
                } else {
                    app.connection.signedIn()
                    onSignedIn()
                }
            } catch (e: CoreException) {
                error = e.message
            } finally {
                busy = false
            }
        }
    }

    Surface(Modifier.fillMaxSize()) {
        Column(
            Modifier.systemBarsPadding().imePadding().padding(24.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Text("AgentHub", style = MaterialTheme.typography.headlineMedium)
            Text("Sign in to your own AgentHub server.", style = MaterialTheme.typography.bodyMedium)
            OutlinedTextField(
                server, { server = it }, Modifier.fillMaxWidth().testTag("server"),
                label = { Text("Server address") },
                placeholder = { Text("agenthub.example.com") },
                singleLine = true,
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri, imeAction = ImeAction.Next),
                supportingText = { Text("https:// is used; plain http:// only for an address in your own network.") },
            )
            OutlinedTextField(
                username, { username = it }, Modifier.fillMaxWidth().testTag("username"),
                label = { Text("Username") }, singleLine = true,
                keyboardOptions = KeyboardOptions(imeAction = ImeAction.Next),
            )
            OutlinedTextField(
                password, { password = it }, Modifier.fillMaxWidth().testTag("password"),
                label = { Text("Password") }, singleLine = true,
                visualTransformation = PasswordVisualTransformation(),
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password, imeAction = ImeAction.Done),
            )
            error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
            Button(
                onClick = ::signIn,
                enabled = !busy && server.isNotBlank() && username.isNotBlank() && password.isNotEmpty(),
                modifier = Modifier.fillMaxWidth().testTag("sign-in"),
            ) { Text(if (busy) "Signing in…" else "Sign in") }
        }
    }
}
