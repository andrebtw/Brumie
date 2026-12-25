// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.ui

import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import org.brumie.app.R

private val Figtree = FontFamily(Font(R.font.figtree))

/** Night background: graphite, not pure black. */
private val Graphite = Color(0xFF111418)

@Composable
fun BrumieTheme(content: @Composable () -> Unit) {
    val colors = if (isSystemInDarkTheme()) {
        darkColorScheme(background = Graphite, surface = Graphite)
    } else {
        lightColorScheme()
    }
    val base = Typography()
    val typography = Typography(
        displayLarge = base.displayLarge.copy(fontFamily = Figtree),
        displayMedium = base.displayMedium.copy(fontFamily = Figtree),
        displaySmall = base.displaySmall.copy(fontFamily = Figtree),
        headlineLarge = base.headlineLarge.copy(fontFamily = Figtree),
        headlineMedium = base.headlineMedium.copy(fontFamily = Figtree),
        headlineSmall = base.headlineSmall.copy(fontFamily = Figtree),
        titleLarge = base.titleLarge.copy(fontFamily = Figtree),
        titleMedium = base.titleMedium.copy(fontFamily = Figtree),
        titleSmall = base.titleSmall.copy(fontFamily = Figtree),
        bodyLarge = base.bodyLarge.copy(fontFamily = Figtree),
        bodyMedium = base.bodyMedium.copy(fontFamily = Figtree),
        bodySmall = base.bodySmall.copy(fontFamily = Figtree),
        labelLarge = base.labelLarge.copy(fontFamily = Figtree),
        labelMedium = base.labelMedium.copy(fontFamily = Figtree),
        labelSmall = base.labelSmall.copy(fontFamily = Figtree),
    )
    MaterialTheme(colorScheme = colors, typography = typography) {
        Surface(color = MaterialTheme.colorScheme.background, content = content)
    }
}
