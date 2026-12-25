// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.pack

import androidx.annotation.StringRes
import org.brumie.app.R
import org.brumie.ffi.PackOpenException

/** The localized reason a pack was rejected. */
@StringRes
fun PackOpenException.messageRes(): Int = when (this) {
    is PackOpenException.Io -> R.string.err_io
    is PackOpenException.NotAPack -> R.string.err_not_a_pack
    is PackOpenException.UntrustedKey -> R.string.err_untrusted
    is PackOpenException.Tampered -> R.string.err_tampered
    is PackOpenException.Corrupt -> R.string.err_corrupt
}
