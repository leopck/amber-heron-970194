package com.agenthub.android.device

import com.agenthub.kit.control.InjectionGate

/** The one gate for everything injected on this phone, by agents and by viewers alike. */
object Gates {
    val injection = InjectionGate()
}
