package com.etherealproject3d.slate

import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith
import java.io.File
import java.util.UUID

@RunWith(AndroidJUnit4::class)
class VaultIntegrationTest {
    @Test fun nativeEncryptionKeystoreRecoveryAndLock() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        assertEquals("com.etherealproject3d.valt", context.packageName)
        val root = File(context.noBackupFilesDir, "instrumentation-${UUID.randomUUID()}")
        val pass = "a long synthetic passphrase".toByteArray()
        var device = byteArrayOf()
        var recovery = byteArrayOf()
        fun call(op: Int, password: ByteArray = byteArrayOf(), secret: ByteArray = byteArrayOf(),
                 data: ByteArray = byteArrayOf(), name: String = "") =
            CoreBridge.call(op, root.absolutePath, password, secret, data, name)
        try {
            device = DeviceSecret(root).readOrCreate(true)
            assertArrayEquals(device, DeviceSecret(root).readOrCreate(false))
            recovery = call(0, pass, device)
            assertEquals(64, recovery.size)
            val header = File(root, "vault.header").readBytes()
            try { call(0, pass, device); fail("Existing vault was replaced") } catch (_: IllegalStateException) { }
            assertArrayEquals(header, File(root, "vault.header").readBytes())
            call(1, pass, device)
            val pixels = "synthetic media fixture".toByteArray()
            val id = call(3, data = pixels, name = "private-name.png").toString(Charsets.UTF_8)
            assertArrayEquals(pixels, call(5, name = id))
            val disk = File(root, "$id.vobj").readBytes().toString(Charsets.ISO_8859_1)
            assertFalse(disk.contains("synthetic media fixture"))
            assertFalse(disk.contains("private-name.png"))
            call(6)
            assertArrayEquals(byteArrayOf(0), call(7))
            try { call(5, name = id); fail("Locked read succeeded") } catch (_: IllegalStateException) { }
            try { call(1, "wrong password".toByteArray(), device); fail("Wrong passphrase succeeded") }
            catch (_: IllegalStateException) { }
            call(1, pass, device)
            assertArrayEquals(pixels, call(5, name = id))
            val newDevice = ByteArray(32) { 4 }
            val nextPass = "new synthetic passphrase".toByteArray()
            val nextRecovery = call(2, nextPass, newDevice, recovery)
            assertFalse(recovery.contentEquals(nextRecovery))
            call(6); call(1, nextPass, newDevice)
            assertArrayEquals(pixels, call(5, name = id))
            val file = File(root, "$id.vobj")
            val corrupt = file.readBytes(); corrupt[corrupt.lastIndex] = (corrupt.last().toInt() xor 1).toByte(); file.writeBytes(corrupt)
            try { call(5, name = id); fail("Tampered photo succeeded") } catch (_: IllegalStateException) { }
            assertArrayEquals(byteArrayOf(0), call(7))
        } finally {
            call(6); pass.fill(0); device.fill(0); recovery.fill(0)
            root.deleteRecursively() // Only this test's unique synthetic directory.
        }
    }
}
