package io.github.callamgraham.imago

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.dynamicDarkColorScheme
import androidx.compose.material3.dynamicLightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import uniffi.imago_ffi.Album
import uniffi.imago_ffi.Filter
import uniffi.imago_ffi.Imago

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        val imago = (application as ImagoApp).imago
        setContent {
            val context = LocalContext.current
            val colors =
                if (isSystemInDarkTheme()) dynamicDarkColorScheme(context) else dynamicLightColorScheme(context)
            MaterialTheme(colorScheme = colors) {
                var signedIn by remember { mutableStateOf(imago.connection() != null) }
                if (signedIn) {
                    Home(imago, signedOut = { signedIn = false })
                } else {
                    SignInScreen(imago, signedIn = { signedIn = true })
                }
            }
        }
    }
}

private enum class Tab(val title: String, val icon: String) {
    Photos("Photos", "▦"),
    Albums("Albums", "❐"),
    Search("Search", "⌕"),
    Backup("Backup", "⇧"),
}

@Composable
private fun Home(imago: Imago, signedOut: () -> Unit) {
    var tab by remember { mutableStateOf(Tab.Photos) }
    var album by remember { mutableStateOf<Album?>(null) }
    BackHandler(enabled = album != null || tab != Tab.Photos) {
        if (album != null) album = null else tab = Tab.Photos
    }
    Scaffold(
        bottomBar = {
            NavigationBar {
                Tab.entries.forEach {
                    NavigationBarItem(
                        selected = tab == it,
                        onClick = { tab = it; album = null },
                        icon = { Text(it.icon, style = MaterialTheme.typography.titleLarge) },
                        label = { Text(it.title) },
                    )
                }
            }
        },
    ) { padding ->
        Box(Modifier.padding(padding)) {
            val open = album
            when {
                tab == Tab.Photos -> PhotosScreen(imago, Filter(null, null, false), signedOut = signedOut)
                tab == Tab.Albums && open != null ->
                    PhotosScreen(imago, Filter(open.id, null, false), title = open.name, signedOut = signedOut)
                tab == Tab.Albums -> AlbumsScreen(imago, open = { album = it })
                tab == Tab.Search -> SearchScreen(imago, signedOut)
                else -> BackupScreen(imago, signedOut)
            }
        }
    }
}
