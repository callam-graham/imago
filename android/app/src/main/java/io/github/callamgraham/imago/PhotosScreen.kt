package io.github.callamgraham.imago

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.unit.dp
import coil3.compose.AsyncImage
import uniffi.imago_ffi.Album
import uniffi.imago_ffi.Filter
import uniffi.imago_ffi.Imago
import uniffi.imago_ffi.ImagoException
import uniffi.imago_ffi.Month
import uniffi.imago_ffi.Tile

fun Imago.address(id: String, what: String) = "${connection()?.address}/api/assets/$id/$what"

fun duration(ms: ULong): String {
    val s = ((ms + 999uL) / 1000uL).toInt()
    return if (s >= 3600) "%d:%02d:%02d".format(s / 3600, s / 60 % 60, s % 60) else "%d:%02d".format(s / 60, s % 60)
}

private fun color(tile: Tile): Color =
    tile.color?.toLongOrNull(16)?.let { Color(0xFF000000 or it) } ?: Color.Gray

/** A grid of months; each month's photos are fetched when it comes into view. */
@Composable
fun PhotosScreen(imago: Imago, filter: Filter, title: String? = null, signedOut: () -> Unit) {
    var months by remember(filter) { mutableStateOf<List<Month>?>(null) }
    val photos = remember(filter) { mutableStateMapOf<String, List<Tile>>() }
    var problem by remember(filter) { mutableStateOf<String?>(null) }
    var attempt by remember(filter) { mutableIntStateOf(0) }
    var open by remember(filter) { mutableStateOf<String?>(null) }

    LaunchedEffect(filter, attempt) {
        try {
            problem = null
            months = imago.months(filter)
        } catch (e: ImagoException.SignedOut) {
            imago.signOut()
            signedOut()
        } catch (e: ImagoException) {
            problem = e.message
        }
    }
    val shown = months
    when {
        problem != null -> Message(problem.orEmpty(), "Try again") { attempt++ }
        shown == null -> Box(Modifier.fillMaxSize(), Alignment.Center) { CircularProgressIndicator() }
        shown.isEmpty() -> Message("No photos here yet.", "Look again") { attempt++ }
        else -> LazyVerticalGrid(
            columns = GridCells.Adaptive(96.dp),
            horizontalArrangement = Arrangement.spacedBy(2.dp),
            verticalArrangement = Arrangement.spacedBy(2.dp),
            modifier = Modifier.fillMaxSize(),
        ) {
            if (title != null) {
                item(span = { GridItemSpan(maxLineSpan) }) {
                    Text(title, Modifier.padding(16.dp), style = MaterialTheme.typography.headlineSmall)
                }
            }
            shown.forEach { month ->
                item(key = month.key, span = { GridItemSpan(maxLineSpan) }) {
                    LaunchedEffect(month.key, attempt) { load(imago, month, filter, photos) }
                    Text(month.title, Modifier.padding(12.dp, 18.dp, 12.dp, 6.dp), style = MaterialTheme.typography.titleMedium)
                }
                val tiles = photos[month.key]
                if (tiles == null) {
                    items(month.count.toInt(), key = { "${month.key}/$it" }) {
                        // The heading may be far above when scrolling back.
                        if (it % 50 == 0) LaunchedEffect(month.key) { load(imago, month, filter, photos) }
                        Box(Modifier.aspectRatio(1f).background(MaterialTheme.colorScheme.surfaceVariant))
                    }
                } else {
                    items(tiles, key = { it.id }) { tile -> Thumbnail(imago, tile) { open = tile.id } }
                }
            }
        }
    }
    open?.let { id ->
        // Those that are loaded, in the order of the grid.
        val all = months.orEmpty().flatMap { photos[it.key].orEmpty() }
        ViewerScreen(
            imago, all, id,
            close = { open = null },
            changed = { change -> photos.keys.toList().forEach { key -> photos[key] = photos[key].orEmpty().mapNotNull(change) } },
        )
    }
}

private suspend fun load(imago: Imago, month: Month, filter: Filter, photos: MutableMap<String, List<Tile>>) {
    if (month.key in photos) return
    try {
        photos[month.key] = imago.photos(month.key, filter)
    } catch (_: ImagoException) {
        // The grey squares stay, and are asked for again when they come back into view.
    }
}

@Composable
private fun Thumbnail(imago: Imago, tile: Tile, open: () -> Unit) {
    val description = (if (tile.isVideo) "Video, " else "Photo, ") + tile.day
    Box(
        Modifier.aspectRatio(1f).background(color(tile)).clickable(onClick = open)
            .semantics { contentDescription = description },
    ) {
        if (tile.ready) {
            AsyncImage(imago.address(tile.id, "thumb"), null, Modifier.fillMaxSize(), contentScale = ContentScale.Crop)
        }
        val badge = tile.durationMs?.takeIf { tile.isVideo }?.let(::duration) ?: if (tile.isVideo) "▶" else null
        if (badge != null) Text(badge, Modifier.align(Alignment.TopEnd).padding(4.dp), Color.White, style = MaterialTheme.typography.labelSmall)
        if (tile.favorite) Text("♥", Modifier.align(Alignment.BottomStart).padding(4.dp), Color.White)
    }
}

@Composable
fun Message(text: String, action: String, act: () -> Unit) {
    Column(
        Modifier.fillMaxSize().padding(24.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp, Alignment.CenterVertically),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Text(text)
        Button(act) { Text(action) }
    }
}

@Composable
fun AlbumsScreen(imago: Imago, open: (Album) -> Unit) {
    var albums by remember { mutableStateOf<List<Album>?>(null) }
    var problem by remember { mutableStateOf<String?>(null) }
    var attempt by remember { mutableIntStateOf(0) }
    LaunchedEffect(attempt) {
        try {
            problem = null
            albums = imago.albums()
        } catch (e: ImagoException) {
            problem = e.message
        }
    }
    val shown = albums
    when {
        problem != null -> Message(problem.orEmpty(), "Try again") { attempt++ }
        shown == null -> Box(Modifier.fillMaxSize(), Alignment.Center) { CircularProgressIndicator() }
        shown.isEmpty() -> Message("No albums yet.", "Look again") { attempt++ }
        else -> LazyVerticalGrid(
            columns = GridCells.Adaptive(150.dp),
            horizontalArrangement = Arrangement.spacedBy(12.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
            modifier = Modifier.fillMaxSize().padding(12.dp),
        ) {
            items(shown, key = { it.id }) { album ->
                Column(Modifier.clickable { open(album) }) {
                    Box(Modifier.aspectRatio(1f).background(MaterialTheme.colorScheme.surfaceVariant)) {
                        album.coverId?.let {
                            AsyncImage(imago.address(it, "thumb"), null, Modifier.fillMaxSize(), contentScale = ContentScale.Crop)
                        }
                    }
                    Text(album.name, style = MaterialTheme.typography.titleSmall)
                    Text("${album.count}", style = MaterialTheme.typography.bodySmall)
                }
            }
        }
    }
}

@Composable
fun SearchScreen(imago: Imago, signedOut: () -> Unit) {
    var words by remember { mutableStateOf("") }
    var asked by remember { mutableStateOf<String?>(null) }
    Column {
        OutlinedTextField(
            words, { words = it },
            Modifier.fillMaxWidth().padding(12.dp),
            label = { Text("Descriptions, tags, places, people") },
            singleLine = true,
            keyboardOptions = androidx.compose.foundation.text.KeyboardOptions(imeAction = ImeAction.Search),
            keyboardActions = androidx.compose.foundation.text.KeyboardActions(onSearch = { asked = words.trim().ifEmpty { null } }),
        )
        asked?.let { PhotosScreen(imago, Filter(null, it, false), signedOut = signedOut) }
    }
}
