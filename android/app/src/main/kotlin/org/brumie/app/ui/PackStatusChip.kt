// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import java.time.LocalDate
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import org.brumie.app.R
import org.brumie.ffi.PackInfo
import org.brumie.ffi.Signature

/** Neutral grey: a warning, but never hazard orange and never navigation violet. */
private val NeutralGrey = Color(0xFF8A8F98)

/** Signature status and build dates of the loaded pack. */
@Composable
fun PackStatusChip(info: PackInfo, modifier: Modifier = Modifier) {
    val official = info.signature == Signature.OFFICIAL
    Surface(
        modifier = modifier,
        shape = RoundedCornerShape(12.dp),
        color = MaterialTheme.colorScheme.surface.copy(alpha = 0.9f),
        tonalElevation = 2.dp,
    ) {
        Column(Modifier.padding(horizontal = 12.dp, vertical = 8.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Icon(
                    painter = painterResource(if (official) R.drawable.ic_verified else R.drawable.ic_warning),
                    contentDescription = null,
                    tint = NeutralGrey,
                    modifier = Modifier.size(18.dp),
                )
                Text(
                    text = stringResource(if (official) R.string.pack_official else R.string.pack_dev),
                    style = MaterialTheme.typography.labelLarge,
                )
            }
            Text(
                text = stringResource(
                    R.string.pack_dates,
                    formatPackDate(info.buildDate),
                    formatPackDate(info.osmDate),
                    formatPackDate(info.banDate),
                ),
                style = MaterialTheme.typography.labelSmall,
            )
        }
    }
}

/** `yyyymmdd` to the locale's medium date; 0 or an invalid date shows an em dash. */
internal fun formatPackDate(yyyymmdd: UInt): String {
    if (yyyymmdd == 0u) return "—"
    val n = yyyymmdd.toLong()
    return try {
        LocalDate.of((n / 10000).toInt(), ((n / 100) % 100).toInt(), (n % 100).toInt())
            .format(DateTimeFormatter.ofLocalizedDate(FormatStyle.MEDIUM))
    } catch (_: Exception) {
        "—"
    }
}
