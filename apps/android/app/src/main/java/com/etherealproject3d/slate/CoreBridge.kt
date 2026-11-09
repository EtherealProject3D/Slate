package com.etherealproject3d.slate

object CoreBridge {
    init { System.loadLibrary("slate_bridge") }
    // Operations: create/unlock/recover/import/list/read/lock/status.
    external fun call(op: Int, root: String, pass: ByteArray, device: ByteArray,
                      data: ByteArray, name: String): ByteArray
}
