// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.ui

import android.net.Uri
import android.provider.OpenableColumns
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.annotation.StringRes
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.windowInsetsTopHeight
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.TextButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import java.io.File
import java.io.IOException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.brumie.app.R
import org.brumie.app.map.CoveredAreas
import org.brumie.app.map.MapScreen
import org.brumie.app.map.coversMap
import org.brumie.app.pack.PackStore
import org.brumie.app.pack.messageRes
import org.brumie.ffi.PackHandle
import org.brumie.ffi.PackInfo
import org.brumie.ffi.PackOpenException
import org.brumie.ffi.openPack

private sealed interface PackState {
    data object Loading : PackState
    data object None : PackState
    data class Ready(val handle: PackHandle) : PackState
}

/** No pack: the pack screen. A verified pack: the map screen. */
@Composable
fun BrumieApp() {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val store = remember { PackStore(File(context.filesDir, "packs")) { f -> openPack(f.path) } }

    var state by remember { mutableStateOf<PackState>(PackState.Loading) }
    var progress by remember { mutableStateOf<PackProgress?>(null) }
    var error by remember { mutableStateOf<Int?>(null) }

    LaunchedEffect(Unit) {
        val handle = withContext(Dispatchers.IO) { store.current() }
        state = if (handle != null) PackState.Ready(handle) else PackState.None
    }
    DisposableEffect(Unit) {
        onDispose { (state as? PackState.Ready)?.handle?.close() }
    }

    val picker = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri: Uri? ->
        if (uri == null) return@rememberLauncherForActivityResult
        error = null
        progress = PackProgress(0, null)
        scope.launch {
            try {
                val opened = withContext(Dispatchers.IO) {
                    val resolver = context.contentResolver
                    val size = resolver.query(uri, arrayOf(OpenableColumns.SIZE), null, null, null)?.use {
                        if (it.moveToFirst() && !it.isNull(0)) it.getLong(0) else null
                    }
                    val input = resolver.openInputStream(uri) ?: throw IOException("no stream")
                    input.use { store.install(it) { copied -> progress = PackProgress(copied, size) } }
                }
                (state as? PackState.Ready)?.handle?.close()
                state = PackState.Ready(opened)
            } catch (e: PackOpenException) {
                error = e.messageRes()
            } catch (_: Exception) {
                error = R.string.err_io
            } finally {
                progress = null
            }
        }
    }
    val pick = { picker.launch(arrayOf("*/*")) }

    when (val s = state) {
        PackState.Loading -> Unit
        // Checking a new file shows progress. A rejected file over a good pack keeps the map
        // (the old pack stays in use) and shows the reason in a dismissible banner.
        is PackState.Ready -> if (progress != null) {
            PackScreen(progress, null, onPick = pick)
        } else {
            MapWithOverlays(s.handle, error, onDismissError = { error = null }, onChange = pick)
        }
        PackState.None -> PackScreen(progress, error, onPick = pick)
    }
}

/**
 * The map, full screen, under the status chip (top-left), the frame stats (debug builds,
 * top-right under the chip) and the attribution (bottom-right). Labels keep clear of all of
 * them and of the status bar.
 */
@Composable
private fun MapWithOverlays(
    handle: PackHandle,
    @StringRes error: Int?,
    onDismissError: () -> Unit,
    onChange: () -> Unit,
) {
    val info = remember(handle) { handle.info() }
    MapScreen(handle, Modifier.fillMaxSize()) { frameStats, covered ->
        MapOverlays(info, error, onDismissError, onChange, frameStats, covered)
    }
}

@Composable
private fun MapOverlays(
    info: PackInfo,
    @StringRes error: Int?,
    onDismissError: () -> Unit,
    onChange: () -> Unit,
    frameStats: @Composable (Modifier) -> Unit,
    covered: CoveredAreas,
) {
    Box(Modifier.fillMaxWidth().windowInsetsTopHeight(WindowInsets.statusBars).coversMap(covered))
    Box(Modifier.fillMaxSize().safeDrawingPadding()) {
        Column(Modifier.align(Alignment.TopStart).fillMaxWidth().padding(8.dp)) {
            PackStatusChip(info, Modifier.coversMap(covered))
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                TextButton(onClick = onChange, modifier = Modifier.coversMap(covered)) {
                    Text(stringResource(R.string.pack_change))
                }
                Spacer(Modifier.weight(1f))
                frameStats(Modifier)
            }
        }
        if (error != null) {
            Surface(
                modifier = Modifier.align(Alignment.BottomCenter)
                    .padding(bottom = 64.dp, start = 16.dp, end = 16.dp)
                    .coversMap(covered),
                shape = RoundedCornerShape(12.dp),
                color = MaterialTheme.colorScheme.errorContainer,
                contentColor = MaterialTheme.colorScheme.onErrorContainer,
            ) {
                Row(Modifier.padding(start = 16.dp, end = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                    Text(stringResource(error), Modifier.weight(1f, fill = false))
                    TextButton(onClick = onDismissError) { Text(stringResource(R.string.action_dismiss)) }
                }
            }
        }
        Attribution(info.attribution, Modifier.align(Alignment.BottomEnd).coversMap(covered))
    }
}
