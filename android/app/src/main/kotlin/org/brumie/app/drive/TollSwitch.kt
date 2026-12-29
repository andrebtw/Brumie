// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.drive

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import org.brumie.app.R
import org.brumie.app.ui.NavViolet

/** Tolls: violet when allowed, struck through when avoided. A tap flips it. */
@Composable
internal fun TollSwitch(
    allowed: Boolean,
    colors: DriveColors,
    onToggle: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val description = stringResource(tollDescription(allowed))
    val content = if (allowed) Color.White else colors.text
    Surface(
        onClick = onToggle,
        modifier = modifier.size(60.dp).semantics { contentDescription = description },
        shape = RoundedCornerShape(18.dp),
        color = if (allowed) NavViolet else colors.panel,
        contentColor = content,
    ) {
        Box(
            Modifier.clearAndSetSemantics {}.drawWithContent {
                drawContent()
                if (!allowed) {
                    val inset = 14.dp.toPx()
                    drawLine(
                        content,
                        Offset(inset, size.height - inset),
                        Offset(size.width - inset, inset),
                        3.dp.toPx(),
                        StrokeCap.Round,
                    )
                }
            },
            contentAlignment = Alignment.Center,
        ) {
            FixedTextSize {
                Text(stringResource(R.string.toll_glyph), style = driveText(26.sp, FontWeight.ExtraBold))
            }
        }
    }
}
