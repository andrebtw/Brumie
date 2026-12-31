// SPDX-License-Identifier: GPL-3.0-or-later
package org.brumie.app.place

import androidx.annotation.StringRes
import org.brumie.app.R

// Names of the search categories. The ids are the pack's (`CATEGORIES` in
// `crates/core/src/search/category.rs`): 1 is the first, new ones only ever come at the end.

private val NAMES = intArrayOf(
    R.string.category_1, R.string.category_2, R.string.category_3,
    R.string.category_4, R.string.category_5, R.string.category_6,
    R.string.category_7, R.string.category_8, R.string.category_9,
    R.string.category_10, R.string.category_11, R.string.category_12,
    R.string.category_13, R.string.category_14, R.string.category_15,
    R.string.category_16, R.string.category_17, R.string.category_18,
    R.string.category_19, R.string.category_20, R.string.category_21,
    R.string.category_22, R.string.category_23, R.string.category_24,
    R.string.category_25, R.string.category_26, R.string.category_27,
    R.string.category_28, R.string.category_29, R.string.category_30,
    R.string.category_31, R.string.category_32, R.string.category_33,
    R.string.category_34, R.string.category_35, R.string.category_36,
    R.string.category_37, R.string.category_38, R.string.category_39,
    R.string.category_40, R.string.category_41, R.string.category_42,
    R.string.category_43, R.string.category_44, R.string.category_45,
)

private val ALL_NEARBY = intArrayOf(
    R.string.category_all_1, R.string.category_all_2, R.string.category_all_3,
    R.string.category_all_4, R.string.category_all_5, R.string.category_all_6,
    R.string.category_all_7, R.string.category_all_8, R.string.category_all_9,
    R.string.category_all_10, R.string.category_all_11, R.string.category_all_12,
    R.string.category_all_13, R.string.category_all_14, R.string.category_all_15,
    R.string.category_all_16, R.string.category_all_17, R.string.category_all_18,
    R.string.category_all_19, R.string.category_all_20, R.string.category_all_21,
    R.string.category_all_22, R.string.category_all_23, R.string.category_all_24,
    R.string.category_all_25, R.string.category_all_26, R.string.category_all_27,
    R.string.category_all_28, R.string.category_all_29, R.string.category_all_30,
    R.string.category_all_31, R.string.category_all_32, R.string.category_all_33,
    R.string.category_all_34, R.string.category_all_35, R.string.category_all_36,
    R.string.category_all_37, R.string.category_all_38, R.string.category_all_39,
    R.string.category_all_40, R.string.category_all_41, R.string.category_all_42,
    R.string.category_all_43, R.string.category_all_44, R.string.category_all_45,
)

/** "Pharmacy"; null without a category (0) or with one this version does not know. */
@StringRes
fun categoryName(id: UShort): Int? = NAMES.getOrNull(id.toInt() - 1)

/** "All pharmacies nearby"; null as [categoryName]. */
@StringRes
fun categoryAll(id: UShort): Int? = ALL_NEARBY.getOrNull(id.toInt() - 1)
