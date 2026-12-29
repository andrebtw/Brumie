// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app

import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Test

class ManifestTest {
    /**
     * A change missing here recreates the activity, which ends the running trip. Compose follows
     * all of these by itself.
     */
    @Test fun configurationChangesKeepTheTrip() {
        val manifest = File("src/main/AndroidManifest.xml").readText()
        val handled = Regex("""android:configChanges="([^"]*)"""").find(manifest)!!
            .groupValues[1].split("|").toSet()
        val expected = setOf(
            "orientation", "screenSize", "screenLayout", "smallestScreenSize", "uiMode", "density",
            "keyboard", "keyboardHidden", "navigation", "fontScale", "locale", "layoutDirection",
        )
        assertEquals(emptySet<String>(), expected - handled)
    }
}
