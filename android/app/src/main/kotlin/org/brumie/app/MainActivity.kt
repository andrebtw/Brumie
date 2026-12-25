// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import org.brumie.app.map.RefreshRate
import org.brumie.app.ui.BrumieApp
import org.brumie.app.ui.BrumieTheme

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        RefreshRate.apply(this)
        setContent { BrumieTheme { BrumieApp() } }
    }

    override fun onResume() {
        super.onResume()
        // The resolution may have changed while away (a setting): pick again.
        RefreshRate.apply(this)
    }
}
