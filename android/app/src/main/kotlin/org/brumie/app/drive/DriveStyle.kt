// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.drive

import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.TextUnit
import org.brumie.app.nav.TextLine
import org.brumie.app.ui.Figtree
import org.brumie.app.ui.NavViolet
import org.brumie.app.ui.NavVioletNight

/** "End" and the ring of the speed limit. */
internal val StopRed = Color(0xFFE5332A)

/** The colors of the panels over the map: driving screen, Search pill and place sheet. */
internal class DriveColors(val panel: Color, val text: Color, val badge: Color, val accent: Color)

private val Night =
    DriveColors(Color(0xFF1B1F25), Color(0xFFE8EAEE), Color(0xFF262B33), NavVioletNight)
private val Day =
    DriveColors(Color(0xFFFFFFFF), Color(0xFF2B2F36), Color(0xFFF3F0FA), NavViolet)

internal fun driveColors(dark: Boolean): DriveColors = if (dark) Night else Day

/** Figtree at [size], with the line height the font asks for. */
internal fun driveText(size: TextUnit, weight: FontWeight = FontWeight.Normal) =
    TextStyle(fontFamily = Figtree, fontSize = size, fontWeight = weight)

/** The text in the app's language. */
@Composable
internal fun TextLine.resolve(): String {
    val resources = LocalResources.current
    return text { id, args -> resources.getString(id, *args) }
}

/** Text in a shape of fixed size: it does not grow with the system font size. */
@Composable
internal fun FixedTextSize(content: @Composable () -> Unit) {
    val density = LocalDensity.current
    CompositionLocalProvider(LocalDensity provides Density(density.density, 1f), content = content)
}
