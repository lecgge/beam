package dev.beam.core.data

import java.util.Base64

/**
 * 把字符串加密后再交给 DataStore（§3.14 Android Keystore）。
 *
 * 密文格式固定为 `v1:<iv>:<ciphertext>`（Base64，无换行）。
 * 没有 `v1:` 前缀的值视为旧版明文，读取时原样返回，便于迁移。
 */
interface SecretBox {

    /** 加密。返回值一定带 `v1:` 前缀。 */
    fun encrypt(plain: String): String

    /**
     * 解密 `v1:` 密文。
     *
     * 传入明文或格式不对时抛 [IllegalArgumentException]，由仓库决定是否回退明文。
     */
    fun decrypt(stored: String): String
}

/**
 * `v1:<iv>:<ciphertext>` 的纯编解码，不碰密钥。
 *
 * 单元测试与 [AndroidKeystoreSecretBox] 共用这一份，避免格式分叉。
 */
object SecretBoxCodec {

    /** 版本前缀，含分隔冒号。 */
    const val PREFIX: String = "v1:"

    /** 是否是本格式的密文（旧版明文返回 false）。 */
    fun isEncrypted(stored: String): Boolean = stored.startsWith(PREFIX)

    /** 打包。iv 与密文使用标准 Base64（带填充）。 */
    fun pack(iv: ByteArray, ciphertext: ByteArray): String {
        val encoder = Base64.getEncoder()
        return PREFIX + encoder.encodeToString(iv) + ":" + encoder.encodeToString(ciphertext)
    }

    /**
     * 拆包。
     *
     * 不是 `v1:` 密文，或 Base64 损坏时返回 null。
     */
    fun unpack(stored: String): Pair<ByteArray, ByteArray>? {
        if (!isEncrypted(stored)) return null
        val body = stored.removePrefix(PREFIX)
        val separator = body.indexOf(':')
        if (separator <= 0 || separator == body.lastIndex) return null
        val iv = decode(body.substring(0, separator)) ?: return null
        val ciphertext = decode(body.substring(separator + 1)) ?: return null
        if (iv.isEmpty() || ciphertext.isEmpty()) return null
        return iv to ciphertext
    }

    private fun decode(value: String): ByteArray? = try {
        Base64.getDecoder().decode(value)
    } catch (_: IllegalArgumentException) {
        null
    }
}
