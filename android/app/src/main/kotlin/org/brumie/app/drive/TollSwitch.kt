// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.drive

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Surface
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import org.brumie.app.R
import org.brumie.app.ui.NavViolet

/** Tolls: violet when allowed, struck through on [avoided] when not. A tap flips it. */
@Composable
internal fun TollSwitch(
    allowed: Boolean,
    colors: DriveColors,
    onToggle: () -> Unit,
    modifier: Modifier = Modifier,
    avoided: Color = colors.panel,
    enabled: Boolean = true,
) {
    val description = stringResource(tollDescription(allowed))
    val content = if (allowed) Color.White else colors.text
    val background = if (allowed) NavViolet else avoided
    Surface(
        onClick = onToggle,
        modifier = modifier.size(60.dp).semantics { contentDescription = description },
        enabled = enabled,
        shape = RoundedCornerShape(18.dp),
        color = background,
        contentColor = content,
    ) {
        Box(
            Modifier.clearAndSetSemantics {}.drawWithContent {
                drawContent()
                if (!allowed) {
                    val inset = 14.dp.toPx()
                    val start = Offset(inset, size.height - inset)
                    val end = Offset(size.width - inset, inset)
                    // A gap on both sides: the stroke stands out from the icon.
                    drawLine(background, start, end, 7.dp.toPx(), StrokeCap.Round)
                    drawLine(content, start, end, 3.dp.toPx(), StrokeCap.Round)
                }
            },
            contentAlignment = Alignment.Center,
        ) {
            Icon(painterResource(R.drawable.ic_toll), null, Modifier.size(36.dp))
        }
    }
}
