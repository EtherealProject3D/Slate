package com.etherealproject3d.slate

object CoreBridge {
    init { System.loadLibrary("slate_bridge") }
    const val UNLOCK = 1
    const val VAULT_KIND = 8
    const val CREATE_PIN = 9
    const val RECOVER_TO_PIN = 10
    const val CREATE_ADDITIONAL_PIN = 26
    external fun call(op: Int, root: String, pass: ByteArray, device: ByteArray,
                      data: ByteArray, name: String): ByteArray
}
