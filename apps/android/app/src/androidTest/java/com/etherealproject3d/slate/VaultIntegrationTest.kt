package com.etherealproject3d.slate

import android.app.KeyguardManager
import android.graphics.Bitmap
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith
import java.io.ByteArrayOutputStream
import java.io.File
import java.util.UUID

@RunWith(AndroidJUnit4::class)
class VaultIntegrationTest {
    @Test fun pinCreationAndPassphraseRecovery() {
        val accepted = mutableListOf<Int>()
        readBatches((0..10).toList(), 4, {}, { item ->
            if (item == 4) error("simulated offline file")
            byteArrayOf(item.toByte())
        }) { item, data ->
            if (item == 4) assertTrue(data.isFailure)
            else assertArrayEquals(byteArrayOf(item.toByte()), data.getOrThrow())
            accepted.add(item)
        }
        assertEquals((0..10).toList(), accepted)
        val orderIds = listOf("a", "b", "c", "d", "e")
        val cells = orderIds.indices.map { GalleryCell(it, it % 3 * 110, it / 3 * 110, 100, 100) }
        fun drop(x: Float, y: Float) = requireNotNull(galleryDrop(cells, x, y, list = false, rtl = false))
        assertEquals("c", drop(208f, 25f).before(orderIds, "a"))
        assertEquals("a", drop(1f, 2f).before(orderIds, "e"))
        assertEquals("", drop(274f, 124f).before(orderIds, "b"))
        assertNull(drop(138f, 24f).before(orderIds, "b"))
        val lastRows = listOf(GalleryCell(3, 0, -25, 300, 60), GalleryCell(4, 0, 45, 300, 60))
        assertEquals("e", galleryDrop(lastRows, 4f, 29f, list = true, rtl = false)?.before(orderIds, "a"))

        assertTrue(supportedPhotoDimensions(8192, 6144))
        assertTrue(supportedPhotoDimensions(10000, 5000))
        assertFalse(supportedPhotoDimensions(8192, 8192))
        assertFalse(supportedPhotoDimensions(16385, 1))
        assertFalse(supportedPhotoDimensions(0, 5000))

        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val settings = context.getSharedPreferences("test_update_migration", 0)
        try {
            settings.edit().clear().putString("access", "obsolete").putBoolean("auto", true).apply()
            val removed = mutableListOf<String>()
            removeLegacyUpdateAccess(settings) { removed.add(it) }
            assertEquals(listOf("slate-github-read-v1"), removed)
            assertFalse(settings.contains("access"))
            assertTrue(settings.getBoolean("auto", false))
        } finally {
            settings.edit().clear().apply()
        }
        if (InstrumentationRegistry.getArguments().getString("slateNoScreenLock") == "true") {
            assertFalse(context.getSystemService(KeyguardManager::class.java)!!.isDeviceSecure)
        }
        val fresh = File(context.noBackupFilesDir, "pin-test-${UUID.randomUUID()}")
        val legacy = File(context.noBackupFilesDir, "pin-recovery-test-${UUID.randomUUID()}")
        val pin = "0724".toByteArray()
        val legacyPass = "a synthetic legacy passphrase".toByteArray()
        var freshDevice = byteArrayOf()
        var legacyDevice = byteArrayOf()
        var recovery = byteArrayOf()
        fun call(root: File, op: Int, pass: ByteArray = byteArrayOf(), device: ByteArray = byteArrayOf(),
                 data: ByteArray = byteArrayOf(), name: String = "") =
            CoreBridge.call(op, root.absolutePath, pass, device, data, name)
        try {
            assertArrayEquals(byteArrayOf(0), call(fresh, CoreBridge.VAULT_KIND))
            freshDevice = DeviceSecret(fresh).readOrCreate(true)
            call(fresh, CoreBridge.CREATE_PIN, pin, freshDevice).also {
                assertEquals(64, it.size)
                it.fill(0)
            }
            assertArrayEquals(byteArrayOf(2), call(fresh, CoreBridge.VAULT_KIND))
            call(fresh, 6)
            try {
                call(fresh, CoreBridge.UNLOCK, "9999".toByteArray(), freshDevice)
                fail("Wrong PIN unlocked the vault")
            } catch (_: IllegalStateException) { }
            call(fresh, CoreBridge.UNLOCK, pin, freshDevice)
            assertArrayEquals(byteArrayOf(1), call(fresh, 7))
            val source = Bitmap.createBitmap(2048, 1024, Bitmap.Config.ARGB_8888)
            val png = try {
                source.eraseColor(0xff315c87.toInt())
                ByteArrayOutputStream().use { output ->
                    assertTrue(source.compress(Bitmap.CompressFormat.PNG, 100, output))
                    output.toByteArray()
                }
            } finally { source.recycle() }
            val photoId = call(fresh, 3, data = png, name = "sample.png").toString(Charsets.UTF_8)
            assertArrayEquals(png, call(fresh, 104, name = photoId))
            val smallFrame = requireNotNull(decodePhoto(png, 320))
            val thumbnail = try {
                ByteArrayOutputStream().use { output ->
                    assertTrue(smallFrame.bitmap.compress(Bitmap.CompressFormat.PNG, 100, output))
                    output.toByteArray()
                }
            } finally { smallFrame.wipe() }
            call(fresh, 102, data = byteArrayOf(0) + thumbnail, name = photoId)
            assertEquals(0, call(fresh, 101, data = byteArrayOf(1), name = photoId).size)
            val backup = call(fresh, 23, name = photoId)
            val namespace = call(fresh, 47).toString(Charsets.UTF_8)
            assertTrue(Regex("[a-f0-9]{64}").matches(namespace))
            assertArrayEquals(byteArrayOf(1), call(fresh, 48, data = backup, name = photoId))
            call(fresh, 6)
            call(fresh, CoreBridge.UNLOCK, pin, freshDevice)
            assertArrayEquals(thumbnail, call(fresh, 101, data = byteArrayOf(0), name = photoId))
            val decrypted = call(fresh, 5, name = photoId)
            for ((maxSide, expectedWidth) in listOf(320 to 256, 1600 to 1024)) {
                val photo = requireNotNull(decodePhoto(decrypted, maxSide))
                try {
                    assertEquals(2048, photo.width)
                    assertEquals(1024, photo.height)
                    assertEquals(expectedWidth, photo.bitmap.width)
                    assertEquals(expectedWidth / 2, photo.bitmap.height)
                    assertEquals(0xff315c87.toInt(), photo.bitmap.getPixel(0, 0))
                } finally { photo.wipe() }
            }
            assertNull(decodePhoto(byteArrayOf(1, 2, 3), 320))
            assertArrayEquals(byteArrayOf(1), call(fresh, 7))
            call(fresh, 12, name = "Test album")
            call(fresh, 14, data = photoId.toByteArray(), name = "Test album")
            assertEquals("A\tTest album\nP\t$photoId\t0\n", call(fresh, 11).toString(Charsets.UTF_8))
            try { call(fresh, 13, name = "Test album"); fail("Deleted a nonempty album") }
            catch (_: IllegalStateException) { }
            assertArrayEquals(byteArrayOf(1), call(fresh, 7))
            call(fresh, 17, name = photoId)
            assertEquals(photoId, call(fresh, 15).toString(Charsets.UTF_8))
            assertArrayEquals(decrypted, call(fresh, 16, name = photoId))
            assertArrayEquals(thumbnail, call(fresh, 101, data = byteArrayOf(0), name = photoId))
            assertArrayEquals(decrypted, call(fresh, 104, name = photoId))
            call(fresh, 18, name = photoId)
            assertArrayEquals(decrypted, call(fresh, 5, name = photoId))
            assertEquals("A\tTest album\nP\t$photoId\t0\n", call(fresh, 11).toString(Charsets.UTF_8))
            call(fresh, 17, name = photoId)
            call(fresh, 19, name = photoId)
            assertEquals(0, call(fresh, 101, data = byteArrayOf(0), name = photoId).size)
            assertEquals(0, call(fresh, 104, name = photoId).size)
            assertArrayEquals(byteArrayOf(1), call(fresh, 7))
            call(fresh, 13, name = "Test album")
            assertEquals(0, call(fresh, 11).size)
            assertFalse(File(fresh, "$photoId.vobj").exists())
            assertArrayEquals(png, call(fresh, 46, data = backup, name = photoId))
            assertFalse(File(fresh, "$photoId.vobj").exists())
            val damagedBackup = backup.copyOf().also { it[it.lastIndex] = (it.last().toInt() xor 1).toByte() }
            assertEquals(0, call(fresh, 46, data = damagedBackup, name = photoId).size)
            assertArrayEquals(byteArrayOf(1), call(fresh, 7))
            assertEquals(0, call(fresh, 15).size)
            val backedUpId = call(fresh, 3, data = png, name = "backup.png").toString(Charsets.UTF_8)
            val ciphertext = call(fresh, 23, name = backedUpId)
            call(fresh, 17, name = backedUpId)
            assertArrayEquals(byteArrayOf(0), call(fresh, 24, data = ciphertext, name = backedUpId))
            call(fresh, 19, name = backedUpId)
            assertArrayEquals(byteArrayOf(1), call(fresh, 24, data = ciphertext, name = backedUpId))
            assertArrayEquals(png, call(fresh, 5, name = backedUpId))
            val orderedId = call(fresh, 3, data = png, name = "ordered.png").toString(Charsets.UTF_8)
            call(fresh, 70, name = backedUpId, data = byteArrayOf(1))
            assertTrue(call(fresh, 71).toString(Charsets.UTF_8).contains("$backedUpId\t1"))
            assertArrayEquals(png, call(fresh, 5, name = backedUpId))
            call(fresh, 72, name = orderedId, data = "all\n$backedUpId".toByteArray())
            val order = call(fresh, 74, name = "all").toString(Charsets.UTF_8).lines()
            assertTrue(order.indexOf(orderedId) < order.indexOf(backedUpId))
            call(fresh, 73, name = backedUpId, data = orderedId.toByteArray())
            assertArrayEquals(byteArrayOf(1), call(fresh, 75, name = orderedId, data = backedUpId.toByteArray()))
            assertTrue(call(fresh, 76).toString(Charsets.UTF_8).contains("${minOf(orderedId,backedUpId)}:${maxOf(orderedId,backedUpId)}"))
            call(fresh, 70, name = backedUpId, data = byteArrayOf(0))
            assertFalse(call(fresh,77).toString(Charsets.UTF_8).contains(orderedId))
            call(fresh,17,name=orderedId)
            assertTrue(call(fresh,77).toString(Charsets.UTF_8).contains("$orderedId\ttrash"))
            call(fresh,18,name=orderedId)
            assertFalse(call(fresh,77).toString(Charsets.UTF_8).contains(orderedId))
            call(fresh,17,name=orderedId)
            call(fresh,19,name=orderedId)
            assertTrue(call(fresh,77).toString(Charsets.UTF_8).contains("$orderedId\tdeleted"))

            call(fresh, 6)

            legacyDevice = DeviceSecret(legacy).readOrCreate(true)
            recovery = call(legacy, 0, legacyPass, legacyDevice)
            assertNotEquals(namespace, call(legacy, 47).toString(Charsets.UTF_8))
            assertArrayEquals(byteArrayOf(0), call(legacy, 48, data = backup, name = photoId))
            assertArrayEquals(byteArrayOf(2), call(legacy, 24, data = ciphertext, name = backedUpId))
            assertArrayEquals(byteArrayOf(1), call(legacy, 7))
            assertArrayEquals(byteArrayOf(1), call(legacy, CoreBridge.VAULT_KIND))
            val pixels = "synthetic photo".toByteArray()
            val id = call(legacy, 3, data = pixels, name = "sample.jpg").toString(Charsets.UTF_8)
            val windowsBackup = call(legacy, 23, name = id)
            val windowsHeader = File(legacy, "vault.header").readBytes()
            call(legacy, 6)
            call(legacy, CoreBridge.UNLOCK, legacyPass, legacyDevice)
            assertArrayEquals(pixels, call(legacy, 5, name = id))
            call(legacy, CoreBridge.RECOVER_TO_PIN, pin, legacyDevice, recovery).also {
                assertFalse(recovery.contentEquals(it))
                it.fill(0)
            }
            assertArrayEquals(byteArrayOf(2), call(legacy, CoreBridge.VAULT_KIND))
            call(legacy, 6)
            call(legacy, CoreBridge.UNLOCK, pin, legacyDevice)
            assertArrayEquals(pixels, call(legacy, 5, name = id))
            call(legacy, 6)
            call(fresh, CoreBridge.UNLOCK, pin, freshDevice)
            assertArrayEquals(byteArrayOf(0), call(fresh, 25, "0".repeat(64).toByteArray(), windowsHeader))
            assertArrayEquals(byteArrayOf(1), call(fresh, 25, recovery, windowsHeader))
            assertArrayEquals(byteArrayOf(1), call(fresh, 24, recovery, windowsHeader, windowsBackup, id))
            assertArrayEquals(byteArrayOf(0), call(fresh, 24, recovery, windowsHeader, windowsBackup, id))
            val migrated = call(fresh, 4).toString(Charsets.UTF_8).lines().single { it != backedUpId }
            assertNotEquals(id, migrated)
            assertArrayEquals(pixels, call(fresh, 5, name = migrated))
            val journal = call(fresh, 34)
            assertTrue(journal.isNotEmpty())
            val catalog = call(fresh, 96, data = journal)
            assertTrue(catalog.size > 12)
            val secondaryPin = "4628".toByteArray()
            call(fresh, CoreBridge.CREATE_ADDITIONAL_PIN, secondaryPin, freshDevice).fill(0)
            assertEquals(0, call(fresh, 97, data = catalog).size)
            assertEquals(0, call(fresh, 98).size)
            val privateId = call(fresh, 3, data = pixels, name = "private.jpg").toString(Charsets.UTF_8)
            call(fresh, 6)
            call(fresh, CoreBridge.UNLOCK, pin, freshDevice)
            assertFalse(call(fresh, 4).toString(Charsets.UTF_8).lines().contains(privateId))
            call(fresh, 6)
            call(fresh, CoreBridge.UNLOCK, secondaryPin, freshDevice)
            assertEquals(privateId, call(fresh, 4).toString(Charsets.UTF_8))
            val hostDescriptor = "09" + "00".repeat(31)
            val request = call(fresh, 61, pass = "1234".toByteArray(), name = hostDescriptor).toString(Charsets.UTF_8).trim().split(' ')
            assertEquals(4, request.size)
            assertEquals(6, request[2].length)
            assertEquals(200, request[3].length)
            call(fresh, 63)
            call(fresh, 64)
            assertArrayEquals(byteArrayOf(2), call(fresh, CoreBridge.VAULT_KIND))
            call(fresh, CoreBridge.UNLOCK, pin, freshDevice)
            assertTrue(call(fresh, 4).toString(Charsets.UTF_8).lines().contains(backedUpId))
            call(fresh, 6)
        } finally {
            call(legacy, 6)
            pin.fill(0); legacyPass.fill(0); freshDevice.fill(0); legacyDevice.fill(0); recovery.fill(0)
            fresh.deleteRecursively()
            legacy.deleteRecursively()
        }
    }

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
