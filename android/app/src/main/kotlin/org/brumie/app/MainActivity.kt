// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app

import android.graphics.Color
import android.os.Bundle
import android.view.View
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.contentcapture.ContentCaptureManager
import org.brumie.app.ui.BrumieApp
import org.brumie.app.ui.BrumieTheme

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        keepTextOnDevice()
        setContent {
            val dark = isSystemInDarkTheme()
            // Here and not once in onCreate: a switch between day and night keeps the activity.
            LaunchedEffect(dark) { matchSystemBars(dark) }
            BrumieTheme { BrumieApp() }
        }
    }

    /** The app draws behind the system bars; their icons are dark by day and light by night. */
    private fun matchSystemBars(dark: Boolean) {
        val style = SystemBarStyle.auto(Color.TRANSPARENT, Color.TRANSPARENT) { dark }
        enableEdgeToEdge(statusBarStyle = style, navigationBarStyle = style)
    }

    /**
     * Searches never leave the device: what is on screen goes to no autofill service and to no
     * content capture service. Nothing in the app is worth filling in.
     */
    @OptIn(ExperimentalComposeUiApi::class)
    private fun keepTextOnDevice() {
        window.decorView.importantForAutofill = View.IMPORTANT_FOR_AUTOFILL_NO_EXCLUDE_DESCENDANTS
        // All text here is Compose's. Android's own switch does nothing for apps targeting SDK 37,
        // and its replacement, FLAG_SECURE, would also block the user's screenshots.
        ContentCaptureManager.isEnabled = false
    }
}
