// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.ui

import android.net.Uri
import android.provider.OpenableColumns
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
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
import org.brumie.app.pack.PackStore
import org.brumie.app.pack.messageRes
import org.brumie.ffi.PackHandle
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
        // A failed attempt on top of a good pack still shows the map: the old pack stays loaded.
        is PackState.Ready -> if (progress == null && error == null) {
            MapPlaceholder(s.handle, onChange = pick)
        } else {
            PackScreen(progress, error, onPick = pick)
        }
        PackState.None -> PackScreen(progress, error, onPick = pick)
    }
}

/** Stand-in for the map until Task 8: status chip top-left, attribution bottom-right. */
@Composable
private fun MapPlaceholder(handle: PackHandle, onChange: () -> Unit) {
    val info = remember(handle) { handle.info() }
    Box(Modifier.fillMaxSize().safeDrawingPadding()) {
        Box(Modifier.align(Alignment.TopStart).padding(8.dp)) {
            androidx.compose.foundation.layout.Column {
                PackStatusChip(info)
                TextButton(onClick = onChange) { Text(stringResource(R.string.pack_change)) }
            }
        }
        Attribution(info.attribution, Modifier.align(Alignment.BottomEnd))
    }
}
