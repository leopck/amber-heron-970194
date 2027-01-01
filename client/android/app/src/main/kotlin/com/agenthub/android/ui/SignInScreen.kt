package com.agenthub.android.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.listSaver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import com.agenthub.android.app
import com.agenthub.kit.CloudflareChallengeException
import com.agenthub.kit.CoreException
import com.agenthub.kit.ServerAddress
import com.agenthub.kit.ServerAddressException
import com.agenthub.kit.SignInForm
import com.agenthub.kit.TimedOutException
import kotlinx.coroutines.launch

/** The core gives up on an answer after 20 s; then the person can try again. */
private const val SIGN_IN_TIMED_OUT =
    "The server did not answer in time. Check the address and your connection, then sign in again."

/** Android writes saved state to disk; [SignInForm.saved] leaves the password out. */
private val signInFormSaver = listSaver<SignInForm, String>(save = { it.saved() }, restore = { SignInForm.restored(it) })

@Composable
fun SignInScreen(onSignedIn: () -> Unit) {
    val context = LocalContext.current
    val app = context.app
    val scope = rememberCoroutineScope()
    var form by rememberSaveable(stateSaver = signInFormSaver) { mutableStateOf(SignInForm(app.settings.server?.origin.orEmpty())) }
    var error by rememberSaveable { mutableStateOf<String?>(null) }
    // Cloudflare's browser check stopped the sign-in: the app key field shows from then on.
    var needsAppKey by rememberSaveable { mutableStateOf(false) }
    // Not saved: after Android restarted the app no sign-in is running any more.
    var busy by remember { mutableStateOf(false) }
    // On a small screen the message and the Sign in button below it can lie below the fold.
    val errorInView = remember { BringIntoViewRequester() }
    LaunchedEffect(error) {
        if (error != null) {
            withFrameNanos { } // laid out with the message
            errorInView.bringIntoView()
        }
    }

    fun signIn() {
        val address = try {
            ServerAddress.parse(form.server)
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
                val core = app.connection.start(address)
                if (form.appKey.isNotBlank()) core.setAppKey(form.appKey.trim())
                val user = core.login(form.username.trim(), form.password)
                if (user.mustChangePassword) {
                    error = "This account still has a temporary password. Set a new one on the AgentHub website first."
                } else {
                    app.connection.signedIn()
                    onSignedIn()
                }
            } catch (_: TimedOutException) {
                error = SIGN_IN_TIMED_OUT
            } catch (e: CloudflareChallengeException) {
                needsAppKey = true
                error = e.message
            } catch (e: CoreException) {
                error = e.message
            } finally {
                busy = false
            }
        }
    }

    Surface(Modifier.fillMaxSize()) {
        Column(
            Modifier.systemBarsPadding().imePadding().verticalScroll(rememberScrollState()).padding(24.dp).testTag("sign-in-form"),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Text("AgentHub", style = MaterialTheme.typography.headlineMedium)
            Text("Sign in to your own AgentHub server.", style = MaterialTheme.typography.bodyMedium)
            OutlinedTextField(
                form.server, { form = form.copy(server = it) }, Modifier.fillMaxWidth().testTag("server"),
                label = { Text("Server address") },
                placeholder = { Text("agenthub.example.com") },
                singleLine = true,
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri, imeAction = ImeAction.Next),
                supportingText = { Text("https:// is used; plain http:// only for an address in your own network.") },
            )
            ServerAddress.plainHttpWarning(form.server)?.let { warning ->
                Text(warning, color = MaterialTheme.colorScheme.error, modifier = Modifier.testTag("plain-http-warning"))
            }
            OutlinedTextField(
                form.username, { form = form.copy(username = it) }, Modifier.fillMaxWidth().testTag("username"),
                label = { Text("Username") }, singleLine = true,
                keyboardOptions = KeyboardOptions(imeAction = ImeAction.Next),
            )
            OutlinedTextField(
                form.password, { form = form.copy(password = it) }, Modifier.fillMaxWidth().testTag("password"),
                label = { Text("Password") }, singleLine = true,
                visualTransformation = PasswordVisualTransformation(),
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password, imeAction = ImeAction.Done),
            )
            if (needsAppKey) {
                OutlinedTextField(
                    form.appKey, { form = form.copy(appKey = it) }, Modifier.fillMaxWidth().testTag("app-key"),
                    label = { Text("App key") }, singleLine = true,
                    visualTransformation = PasswordVisualTransformation(),
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password, imeAction = ImeAction.Done),
                    supportingText = { Text("Sent only to this server, over https. You can change it later in Settings.") },
                )
            }
            Column(Modifier.bringIntoViewRequester(errorInView), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
                Button(
                    onClick = ::signIn,
                    enabled = !busy && form.server.isNotBlank() && form.username.isNotBlank() && form.password.isNotEmpty(),
                    modifier = Modifier.fillMaxWidth().testTag("sign-in"),
                ) { Text(if (busy) "Signing in…" else "Sign in") }
            }
        }
    }
}
