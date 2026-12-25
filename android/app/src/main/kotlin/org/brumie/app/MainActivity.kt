// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.Typography
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily

private val Figtree = FontFamily(Font(R.font.figtree))

@Composable
private fun BrumieTheme(content: @Composable () -> Unit) {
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
    MaterialTheme(typography = typography, content = content)
}

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContent {
            BrumieTheme {
                Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                    Text(
                        text = stringResource(R.string.app_name),
                        style = MaterialTheme.typography.headlineLarge,
                    )
                }
            }
        }
    }
}
