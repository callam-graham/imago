package io.github.callamgraham.imago

import androidx.annotation.OptIn
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.calculatePan
import androidx.compose.foundation.gestures.calculateZoom
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.viewinterop.AndroidView
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.media3.common.MediaItem
import androidx.media3.common.util.UnstableApi
import androidx.media3.datasource.DefaultHttpDataSource
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.source.DefaultMediaSourceFactory
import androidx.media3.ui.PlayerView
import coil3.compose.AsyncImage
import kotlinx.coroutines.launch
import uniffi.imago_ffi.Imago
import uniffi.imago_ffi.ImagoException
import uniffi.imago_ffi.Tile

/** Photos on the whole screen, one beside another. `changed` maps a tile to what it is now, or null when it is gone. */
@Composable
fun ViewerScreen(
    imago: Imago,
    tiles: List<Tile>,
    first: String,
    close: () -> Unit,
    changed: ((Tile) -> Tile?) -> Unit,
) {
    val start = remember { tiles.indexOfFirst { it.id == first }.coerceAtLeast(0) }
    val pager = rememberPagerState(start) { tiles.size }
    val scope = rememberCoroutineScope()
    var problem by remember { mutableStateOf<String?>(null) }
    fun attempt(act: suspend () -> Unit) {
        scope.launch {
            problem = try {
                act()
                null
            } catch (e: ImagoException) {
                e.message
            }
        }
    }
    Dialog(close, DialogProperties(usePlatformDefaultWidth = false, decorFitsSystemWindows = false)) {
        Box(Modifier.fillMaxSize().background(Color.Black)) {
            HorizontalPager(pager, Modifier.fillMaxSize(), key = { tiles.getOrNull(it)?.id ?: it }) { page ->
                val tile = tiles.getOrNull(page) ?: return@HorizontalPager
                if (tile.isVideo && page == pager.settledPage) {
                    Video(imago, tile.id)
                } else if (tile.ready) {
                    Zoomable { modifier ->
                        AsyncImage(imago.address(tile.id, "preview"), tile.day, modifier, contentScale = ContentScale.Fit)
                    }
                } else {
                    Box(Modifier.fillMaxSize(), Alignment.Center) { Text("No preview", color = Color.White) }
                }
            }
            val tile = tiles.getOrNull(pager.currentPage)
            Row(Modifier.fillMaxWidth().safeDrawingPadding(), verticalAlignment = Alignment.CenterVertically) {
                TextButton(close) { Text("✕", color = Color.White) }
                Text(problem ?: tile?.day.orEmpty(), Modifier.weight(1f), Color.White)
                if (tile != null) {
                    TextButton({
                        attempt {
                            imago.setFavorite(tile.id, !tile.favorite)
                            changed { if (it.id == tile.id) it.copy(favorite = !tile.favorite) else it }
                        }
                    }) { Text(if (tile.favorite) "♥" else "♡", color = Color.White) }
                    TextButton({
                        attempt {
                            imago.trash(tile.id)
                            if (tiles.size == 1) close()
                            changed { if (it.id == tile.id) null else it }
                        }
                    }) { Text("Trash", color = Color.White) }
                }
                Spacer(Modifier)
            }
        }
    }
}

/** Two fingers zoom. One finger moves a photo that is zoomed, and otherwise turns the page. */
@Composable
private fun Zoomable(content: @Composable (Modifier) -> Unit) {
    var scale by remember { mutableFloatStateOf(1f) }
    var offset by remember { mutableStateOf(Offset.Zero) }
    content(
        Modifier.fillMaxSize()
            .pointerInput(Unit) {
                awaitEachGesture {
                    awaitFirstDown(requireUnconsumed = false)
                    do {
                        val event = awaitPointerEvent()
                        if (event.changes.count { it.pressed } > 1 || scale > 1f) {
                            scale = (scale * event.calculateZoom()).coerceIn(1f, 6f)
                            val (x, y) = offset + event.calculatePan()
                            val (w, h) = size.width * (scale - 1) / 2 to size.height * (scale - 1) / 2
                            offset = Offset(x.coerceIn(-w, w), y.coerceIn(-h, h))
                            event.changes.forEach { it.consume() }
                        }
                    } while (event.changes.any { it.pressed })
                }
            }
            .graphicsLayer {
                scaleX = scale
                scaleY = scale
                translationX = offset.x
                translationY = offset.y
            },
    )
}

@OptIn(UnstableApi::class)
@Composable
private fun Video(imago: Imago, id: String) {
    val context = LocalContext.current
    val player = remember(id) {
        val token = imago.connection()?.token.orEmpty()
        val http = DefaultHttpDataSource.Factory()
            .setDefaultRequestProperties(mapOf("Authorization" to "Bearer $token"))
        ExoPlayer.Builder(context).setMediaSourceFactory(DefaultMediaSourceFactory(http)).build().apply {
            setMediaItem(MediaItem.fromUri(imago.address(id, "original")))
            prepare()
            playWhenReady = true
        }
    }
    DisposableEffect(player) { onDispose { player.release() } }
    AndroidView({ PlayerView(it).apply { this.player = player } }, Modifier.fillMaxSize())
}
