package dev.beam.core.data

import androidx.datastore.preferences.core.stringPreferencesKey
import dev.beam.core.net.Peer
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import javax.crypto.Cipher
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import javax.crypto.spec.SecretKeySpec

/**
 * [HostRepo] / [IdentityRepo] 的加密往返，以及旧版明文兼容。
 *
 * 使用进程内 AES-GCM，不依赖 Android Keystore（JVM 单测没有 Keystore）。
 */
class SecretBoxRepoTest {

    @Test
    fun `v1 格式能拆包`() {
        val packed = SecretBoxCodec.pack(byteArrayOf(1, 2, 3), byteArrayOf(4, 5))
        assertTrue(packed.startsWith("v1:"))
        val (iv, ciphertext) = SecretBoxCodec.unpack(packed)!!
        assertEquals(3, iv.size)
        assertEquals(2, ciphertext.size)
        assertFalse(SecretBoxCodec.isEncrypted("plain-text"))
        assertNull(SecretBoxCodec.unpack("plain-text"))
    }

    @Test
    fun `信任库加密往返`() = runTest {
        val store = InMemoryPreferenceDataStore()
        val box = TestAesSecretBox()
        val repo = HostRepo(store, box)
        val host = sampleHost()
        repo.upsert(host)

        val raw = store.data.first()[stringPreferencesKey("trusted_hosts")]
        assertNotNull(raw)
        assertTrue(raw!!.startsWith("v1:"))
        assertFalse(raw.contains(host.peer.name))

        val loaded = HostRepo(store, box).find(host.peer.fingerprint)
        assertEquals(host.peer.copy(trusted = true), loaded?.peer)
        assertEquals(7L, loaded?.pairedAtMs)
    }

    @Test
    fun `旧版明文信任库可被加密仓库读出并在下次写入时迁移`() = runTest {
        val store = InMemoryPreferenceDataStore()
        val host = sampleHost()
        HostRepo(store).upsert(host)
        val plain = store.data.first()[stringPreferencesKey("trusted_hosts")]
        assertNotNull(plain)
        assertFalse(plain!!.startsWith("v1:"))

        val box = TestAesSecretBox()
        val secured = HostRepo(store, box)
        assertEquals(host.peer.fingerprint, secured.find(host.peer.fingerprint)?.peer?.fingerprint)

        secured.upsert(host.copy(lastConnectedMs = 99L))
        val migrated = store.data.first()[stringPreferencesKey("trusted_hosts")]
        assertTrue(migrated!!.startsWith("v1:"))
        assertEquals(99L, HostRepo(store, box).find(host.peer.fingerprint)?.lastConnectedMs)
    }

    @Test
    fun `身份 PEM 加密往返且兼容明文`() = runTest {
        val store = InMemoryPreferenceDataStore()
        val plainRepo = IdentityRepo(store)
        plainRepo.save(CERT, KEY)
        val rawCert = store.data.first()[stringPreferencesKey("identity_cert_pem")]
        assertEquals(CERT, rawCert)

        val box = TestAesSecretBox()
        val migrated = IdentityRepo(store, box).load()
        assertEquals(CERT, migrated?.certPem)
        assertEquals(KEY, migrated?.keyPem)

        IdentityRepo(store, box).save(CERT, KEY)
        val stored = store.data.first()[stringPreferencesKey("identity_cert_pem")]
        assertTrue(stored!!.startsWith("v1:"))
        assertFalse(stored.contains("BEGIN CERTIFICATE"))
        val again = IdentityRepo(store, box).load()
        assertEquals(IdentityMaterial(CERT, KEY), again)
    }

    @Test
    fun `空身份读出来是 null`() = runTest {
        assertNull(IdentityRepo(InMemoryPreferenceDataStore(), TestAesSecretBox()).load())
    }

    private fun sampleHost() = TrustedHost(
        peer = Peer(
            id = "desktop",
            name = "DESKTOP",
            address = "192.168.1.23:47989",
            fingerprint = "9F2AC0D1",
        ),
        pairedAtMs = 7L,
    )

    companion object {
        private const val CERT = "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n"
        private const val KEY = "-----BEGIN PRIVATE KEY-----\nMIIB\n-----END PRIVATE KEY-----\n"
    }
}

/**
 * 固定密钥的 AES-GCM，格式与 [AndroidKeystoreSecretBox] 相同。
 */
private class TestAesSecretBox : SecretBox {
    private val key: SecretKey = SecretKeySpec(ByteArray(32) { (it + 3).toByte() }, "AES")

    override fun encrypt(plain: String): String {
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.ENCRYPT_MODE, key)
        val ciphertext = cipher.doFinal(plain.toByteArray(Charsets.UTF_8))
        return SecretBoxCodec.pack(cipher.iv, ciphertext)
    }

    override fun decrypt(stored: String): String {
        val (iv, ciphertext) = SecretBoxCodec.unpack(stored)
            ?: throw IllegalArgumentException("不是 v1 密文")
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(128, iv))
        return cipher.doFinal(ciphertext).toString(Charsets.UTF_8)
    }
}
