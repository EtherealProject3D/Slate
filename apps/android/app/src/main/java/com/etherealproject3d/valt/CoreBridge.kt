package com.etherealproject3d.valt

/** Stage 1 ABI declaration. Not loaded by the shell until native packaging is enabled. */
object CoreBridge {
    external fun abiVersion(): Int
    fun load() { System.loadLibrary("valt_bridge") }
}
