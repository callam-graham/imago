package io.github.callamgraham.imago

import android.Manifest
import android.os.Build
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import androidx.work.WorkInfo
import androidx.work.WorkManager
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.imago_ffi.Imago
import uniffi.imago_ffi.ImagoException

@Composable
fun SignInScreen(imago: Imago, signedIn: () -> Unit) {
    var address by remember { mutableStateOf("https://") }
    var name by remember { mutableStateOf("") }
    var password by remember { mutableStateOf("") }
    var busy by remember { mutableStateOf(false) }
    var problem by remember { mutableStateOf<String?>(null) }
    val scope = rememberCoroutineScope()
    Surface(Modifier.fillMaxSize()) {
        Column(
            Modifier.safeDrawingPadding().verticalScroll(rememberScrollState()).padding(24.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Text("Imago", style = MaterialTheme.typography.headlineLarge)
            OutlinedTextField(
                address, { address = it }, Modifier.fillMaxWidth(), label = { Text("Server") }, singleLine = true,
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri),
            )
            if (address.trim().startsWith("http://")) {
                Text("Without HTTPS, your password and photos can be read on the way. Use this only inside a VPN.")
            }
            OutlinedTextField(name, { name = it }, Modifier.fillMaxWidth(), label = { Text("Name") }, singleLine = true)
            OutlinedTextField(
                password, { password = it }, Modifier.fillMaxWidth(), label = { Text("Password") }, singleLine = true,
                visualTransformation = PasswordVisualTransformation(),
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password),
            )
            problem?.let { Text(it, color = MaterialTheme.colorScheme.error) }
            Button(
                {
                    busy = true
                    scope.launch {
                        try {
                            imago.signIn(address, name, password, "${Build.MANUFACTURER} ${Build.MODEL}")
                            signedIn()
                        } catch (e: ImagoException) {
                            problem = e.message
                        }
                        busy = false
                    }
                },
                enabled = !busy && name.isNotBlank() && password.isNotEmpty(),
            ) { Text("Sign in") }
        }
    }
}

@Composable
private fun Choice(title: String, text: String, value: Boolean, enabled: Boolean = true, change: (Boolean) -> Unit) {
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        Column(Modifier.weight(1f).padding(end = 12.dp)) {
            Text(title, style = MaterialTheme.typography.titleMedium)
            Text(text, style = MaterialTheme.typography.bodyMedium)
        }
        Switch(value, change, enabled = enabled)
    }
}

@Composable
fun BackupScreen(imago: Imago, signedOut: () -> Unit) {
    val context = LocalContext.current
    val settings = remember { Settings(context) }
    val scope = rememberCoroutineScope()
    var backUp by remember { mutableStateOf(settings.backUp && mayReadPhotos(context)) }
    var allFolders by remember { mutableStateOf(settings.allFolders) }
    var mobileData by remember { mutableStateOf(settings.mobileData) }
    var waiting by remember { mutableStateOf<Int?>(null) }
    val work by remember { WorkManager.getInstance(context).getWorkInfosForUniqueWorkFlow(BackupWorker.NOW) }
        .collectAsState(emptyList())
    val running = work.firstOrNull { it.state == WorkInfo.State.RUNNING }
    val ask = rememberLauncherForActivityResult(ActivityResultContracts.RequestMultiplePermissions()) {
        backUp = mayReadPhotos(context)
        settings.backUp = backUp
        if (backUp) {
            BackupWorker.schedule(context)
            BackupWorker.runNow(context)
        }
    }
    LaunchedEffect(backUp, allFolders, running == null) {
        waiting = if (!backUp) null else withContext(Dispatchers.IO) {
            imago.notBackedUp(localFiles(context, allFolders)).size
        }
    }
    Column(
        Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(20.dp),
        verticalArrangement = Arrangement.spacedBy(18.dp),
    ) {
        Text("Backup", style = MaterialTheme.typography.headlineSmall)
        Choice("Back up this phone", "New photos and videos go to the server every few hours.", backUp) { on ->
            if (on) {
                ask.launch(
                    arrayOf(
                        Manifest.permission.READ_MEDIA_IMAGES, Manifest.permission.READ_MEDIA_VIDEO,
                        Manifest.permission.ACCESS_MEDIA_LOCATION, Manifest.permission.POST_NOTIFICATIONS,
                    )
                )
            } else {
                backUp = false
                settings.backUp = false
                BackupWorker.stop(context)
            }
        }
        Choice("All folders", "Not only the camera's.", allFolders, backUp) {
            allFolders = it
            settings.allFolders = it
        }
        Choice("Use mobile data", "Otherwise it waits for Wi-Fi.", mobileData, backUp) {
            mobileData = it
            settings.mobileData = it
            BackupWorker.schedule(context)
        }
        if (backUp) {
            if (running != null) {
                val (done, total) = running.progress.run { getInt(BackupWorker.DONE, 0) to getInt(BackupWorker.TOTAL, 0) }
                Text("$done of $total")
                LinearProgressIndicator({ if (total > 0) done.toFloat() / total else 0f }, Modifier.fillMaxWidth())
            } else {
                when (val count = waiting) {
                    null -> Text("Looking…")
                    0 -> Text("Everything is backed up.")
                    else -> Text("$count waiting.")
                }
                val refused = work.firstOrNull()?.outputData?.getInt(BackupWorker.REFUSED, 0) ?: 0
                if (refused > 0) Text("$refused could not be sent the last time.", color = MaterialTheme.colorScheme.error)
                Button({ BackupWorker.runNow(context) }) { Text("Back up now") }
            }
        }
        Text("Account", style = MaterialTheme.typography.headlineSmall)
        imago.connection()?.let { Text("${it.name} at ${it.address}") }
        OutlinedButton({
            scope.launch {
                BackupWorker.stop(context)
                settings.backUp = false
                try {
                    imago.signOut()
                } catch (_: ImagoException) {
                    // Signed out on this phone in any case.
                }
                signedOut()
            }
        }) { Text("Sign out") }
    }
}
