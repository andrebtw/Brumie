// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.ui

import androidx.annotation.StringRes
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Button
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import org.brumie.app.R

/** Install progress: `total` is null when the size is unknown. */
data class PackProgress(val copied: Long, val total: Long?)

/** First screen: pick a pack file. Shows progress while checking and the reason on failure. */
@Composable
fun PackScreen(
    progress: PackProgress?,
    @StringRes error: Int?,
    onPick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    Box(modifier.fillMaxSize().padding(24.dp), contentAlignment = Alignment.Center) {
        Column(
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            Text(stringResource(R.string.app_name), style = MaterialTheme.typography.headlineLarge)
            if (progress != null) {
                Text(stringResource(R.string.pack_checking), style = MaterialTheme.typography.bodyLarge)
                val total = progress.total
                if (total != null && total > 0) {
                    LinearProgressIndicator(progress = { (progress.copied.toFloat() / total).coerceIn(0f, 1f) })
                } else {
                    LinearProgressIndicator()
                }
            } else {
                if (error != null) {
                    Text(
                        stringResource(error),
                        style = MaterialTheme.typography.bodyLarge,
                        color = MaterialTheme.colorScheme.error,
                        textAlign = TextAlign.Center,
                    )
                }
                Button(onClick = onPick) { Text(stringResource(R.string.pack_load)) }
            }
        }
    }
}
