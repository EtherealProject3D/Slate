package com.etherealproject3d.slate

import android.os.Build
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.security.keystore.KeyPermanentlyInvalidatedException
import android.util.AtomicFile
import java.io.File
import java.security.KeyStore
import java.security.SecureRandom
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/** Keystore protects a random device factor used alongside the PIN or passphrase. */
class DeviceSecret(private val root: File) {
    // These v1 values are required to decrypt the existing device factor.
    private val alias = "com.etherealproject3d.valt.device.v1"
    private val aad = "Valt device factor v1".toByteArray(Charsets.UTF_8)
    private fun key(): SecretKey {
        val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        (store.getKey(alias, null) as? SecretKey)?.let { return it }
        val builder = KeyGenParameterSpec.Builder(alias,
            KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
            .setKeySize(256).setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
        // Android 12–14 can reject these keys without a secure screen lock.
        // Existing keys keep their original policy because they are returned above.
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.VANILLA_ICE_CREAM) {
            builder.setUnlockedDeviceRequired(true)
        }
        return KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore").run {
            init(builder.build()); generateKey()
        }
    }
    fun readOrCreate(allowCreate: Boolean, recovering: Boolean = false): ByteArray {
        root.mkdirs()
        val file = AtomicFile(File(root, "device.keystore"))
        if (file.baseFile.exists()) {
            try {
                check(file.baseFile.length() <= 256)
                val blob = file.readFully()
                check(blob.size == 60)
                return Cipher.getInstance("AES/GCM/NoPadding").run {
                    init(Cipher.DECRYPT_MODE, key(), GCMParameterSpec(128, blob.copyOfRange(0, 12)))
                    updateAAD(aad); doFinal(blob, 12, blob.size - 12)
                }
            } catch (e: Exception) {
                if (!recovering) throw IllegalStateException("Device key unavailable. Use your recovery key.")
                if (e is KeyPermanentlyInvalidatedException) {
                    KeyStore.getInstance("AndroidKeyStore").apply { load(null); deleteEntry(alias) }
                }
            }
        }
        check(allowCreate) { "Device key unavailable. Use your recovery key." }
        val secret = ByteArray(32).also { SecureRandom().nextBytes(it) }
        try {
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(Cipher.ENCRYPT_MODE, key()); cipher.updateAAD(aad)
            val blob = cipher.iv + cipher.doFinal(secret)
            val stream = file.startWrite()
            try { stream.write(blob); file.finishWrite(stream) }
            catch (e: Exception) { file.failWrite(stream); throw e }
            return secret
        } catch (e: Exception) { secret.fill(0); throw e }
    }
}
