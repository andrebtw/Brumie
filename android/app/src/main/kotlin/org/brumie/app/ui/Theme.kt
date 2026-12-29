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
import androidx.compose.ui.text.ExperimentalTextApi
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontVariation
import androidx.compose.ui.text.font.FontWeight
import org.brumie.app.R

/** One variable font file: each weight sets its axis, so bold text is drawn, not faked. */
@OptIn(ExperimentalTextApi::class)
private fun figtree(weight: FontWeight) = Font(
    R.font.figtree,
    weight,
    variationSettings = FontVariation.Settings(FontVariation.weight(weight.weight)),
)

val Figtree = FontFamily(
    figtree(FontWeight.Normal),
    figtree(FontWeight.SemiBold),
    figtree(FontWeight.ExtraBold),
)

/** Navigation and brand violet: fills by day, and accents on dark backgrounds. */
val NavViolet = Color(0xFF7C3AED)
val NavVioletNight = Color(0xFF9B6BFF)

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
