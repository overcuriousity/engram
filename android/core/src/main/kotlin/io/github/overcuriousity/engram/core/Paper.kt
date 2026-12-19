package io.github.overcuriousity.engram.core

/** BOOX tablets report their maker as Onyx; their screens are e-ink. */
fun paperByDefault(manufacturer: String?, brand: String?): Boolean =
    listOf(manufacturer, brand).any { it.equals("ONYX", ignoreCase = true) }
