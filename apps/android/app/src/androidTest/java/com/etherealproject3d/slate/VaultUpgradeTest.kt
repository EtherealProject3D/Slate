package com.etherealproject3d.slate

import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.*
import org.junit.Assume.assumeTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import java.io.File

/** Runs on a disposable emulator with the Valt and Slate APKs signed by the same key. */
@RunWith(AndroidJUnit4::class)
class VaultUpgradeTest {
    private val context = InstrumentationRegistry.getInstrumentation().targetContext
    private val root = File(context.noBackupFilesDir, "vault")
    private val pass = "synthetic upgrade passphrase".toByteArray()

    @Before fun requireUpgradeRun() {
        assumeTrue(InstrumentationRegistry.getArguments().getString("slateUpgrade") == "true")
        assertEquals("com.etherealproject3d.valt", context.packageName)
    }

    @Test fun prepareLegacyDeviceFactor() {
        assertFalse("Fixture requires a fresh emulator install", root.exists())
        val device = DeviceSecret(root).readOrCreate(true)
        try {
            File(context.filesDir, "upgrade-fixture-factor").writeBytes(device)
        } finally {
            device.fill(0)
        }
    }

    @Test fun unlockLegacyFixture() {
        withUnlockedFixture { assertPhoto() }
    }

    @Test fun recoverAfterUpgrade() {
        withUnlockedFixture { device ->
            assertPhoto()
            val recovery = File(context.filesDir, "upgrade-fixture-recovery").readBytes()
            val newPass = "synthetic recovered passphrase".toByteArray()
            try {
                val next = call(2, newPass, device, recovery)
                try {
                    assertEquals(64, next.size)
                    assertFalse(recovery.contentEquals(next))
                } finally {
                    next.fill(0)
                }
                call(6)
                call(1, newPass, device)
                assertPhoto()
            } finally {
                recovery.fill(0)
                newPass.fill(0)
            }
        }
    }

    private fun withUnlockedFixture(block: (ByteArray) -> Unit) {
        val device = DeviceSecret(root).readOrCreate(false)
        try {
            call(1, pass, device)
            block(device)
        } finally {
            call(6)
            device.fill(0)
            pass.fill(0)
        }
    }

    private fun assertPhoto() {
        val id = call(4).toString(Charsets.UTF_8)
        assertTrue(id.matches(Regex("[0-9a-f]{32}")))
        assertArrayEquals("synthetic upgrade photo".toByteArray(), call(5, name = id))
    }

    private fun call(op: Int, password: ByteArray = byteArrayOf(), device: ByteArray = byteArrayOf(),
                     data: ByteArray = byteArrayOf(), name: String = "") =
        CoreBridge.call(op, root.absolutePath, password, device, data, name)
}
