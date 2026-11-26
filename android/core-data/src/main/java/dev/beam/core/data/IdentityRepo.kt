package dev.beam.core.data

import androidx.datastore.core.DataStore
import androidx.datastore.preferences.core.Preferences
import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.emptyPreferences
import androidx.datastore.preferences.core.stringPreferencesKey
import kotlinx.coroutines.flow.catch
import kotlinx.coroutines.flow.first
import java.io.IOException

/**
 * 客户端 TLS 身份（证书 + 私钥 PEM）。
 *
 * 启动 `BeamClient` 时读出，传给 `identity_cert_pem` / `identity_key_pem`。
 * 有 [SecretBox] 时密文落盘；没有时保持明文，方便 JVM 测试。
 */
data class IdentityMaterial(
    /** 证书 PEM（`BEGIN CERTIFICATE`）。 */
    val certPem: String,
    /** PKCS#8 私钥 PEM（`BEGIN PRIVATE KEY`）。 */
    val keyPem: String,
)

/**
 * 身份仓库（§3.14 DataStore + Keystore）。
 *
 * 读取时：`v1:` 密文解密；没有此前缀的旧值按明文使用。
 * 任一字段缺失或解密失败则返回 null，调用方现场生成新身份。
 */
class IdentityRepo(
    private val dataStore: DataStore<Preferences>,
    private val secretBox: SecretBox? = null,
) {

    /** 读出已保存的身份；没有则 null。 */
    suspend fun load(): IdentityMaterial? {
        val prefs = dataStore.data
            .catch { cause ->
                if (cause is IOException) emit(emptyPreferences()) else throw cause
            }
            .first()
        val cert = reveal(prefs[Keys.CERT] ?: "") ?: return null
        val key = reveal(prefs[Keys.KEY] ?: "") ?: return null
        if (cert.isBlank() || key.isBlank()) return null
        return IdentityMaterial(certPem = cert, keyPem = key)
    }

    /** 保存一对 PEM。空串不写。 */
    suspend fun save(certPem: String, keyPem: String) {
        if (certPem.isBlank() || keyPem.isBlank()) return
        dataStore.edit { prefs ->
            prefs[Keys.CERT] = seal(certPem)
            prefs[Keys.KEY] = seal(keyPem)
        }
    }

    /** 删掉已保存的身份。 */
    suspend fun clear() {
        dataStore.edit { prefs ->
            prefs[Keys.CERT] = ""
            prefs[Keys.KEY] = ""
        }
    }

    private fun seal(plain: String): String = secretBox?.encrypt(plain) ?: plain

    private fun reveal(stored: String): String? {
        if (stored.isBlank()) return ""
        val box = secretBox
        if (box != null && SecretBoxCodec.isEncrypted(stored)) {
            return runCatching { box.decrypt(stored) }.getOrNull()
        }
        return stored
    }

    private object Keys {
        val CERT = stringPreferencesKey("identity_cert_pem")
        val KEY = stringPreferencesKey("identity_key_pem")
    }
}
