package dev.beam.app

import android.content.Context
import androidx.datastore.core.DataStore
import androidx.datastore.preferences.core.PreferenceDataStoreFactory
import androidx.datastore.preferences.core.Preferences
import androidx.datastore.preferences.preferencesDataStoreFile
import dev.beam.core.data.AndroidKeystoreSecretBox
import dev.beam.core.data.HostRepo
import dev.beam.core.data.IdentityRepo
import dev.beam.core.data.SettingsRepo
import dev.beam.core.net.BeamClient
import dev.beam.core.net.BeamClientConfig
import dev.beam.core.net.NativeBeamBridge
import dev.beam.core.net.Peer
import dev.beam.core.net.UnavailableBeamClient
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking

/**
 * 应用容器：**手动构造函数注入**（不使用 DI 框架）。
 *
 * 依赖关系：
 * ```
 * DataStore ──┬── SettingsRepo
 *              └── HostRepo
 * NativeBeamBridge ── BeamClient
 * ```
 */
class AppContainer(context: Context) {

    private val appContext: Context = context.applicationContext

    private val dataStore: DataStore<Preferences> = PreferenceDataStoreFactory.create {
        appContext.preferencesDataStoreFile(DATASTORE_NAME)
    }

    /** Keystore 密封箱。加解密发生在读写信任库 / 身份时，构造本身不碰密钥。 */
    private val secretBox = AndroidKeystoreSecretBox()

    /** 设置仓库。 */
    val settingsRepo: SettingsRepo = SettingsRepo(dataStore)

    /** 信任主机仓库。写入时加密，读取兼容旧明文。 */
    val hostRepo: HostRepo = HostRepo(dataStore, secretBox)

    /** 客户端 TLS 身份（证书与私钥 PEM）。 */
    val identityRepo: IdentityRepo = IdentityRepo(dataStore, secretBox)

    /** 原生库与 uniffi 绑定是否就位。 */
    val nativeReady: Boolean = NativeBeamBridge.isAvailable()

    /**
     * Rust 客户端。
     *
     * 生成物缺席时降级为 [UnavailableBeamClient]，UI 会显示明确原因而不是崩溃。
     * 有已保存身份时传给 Rust 恢复；没有则让 Rust 生成，再加密落盘。
     */
    val client: BeamClient = openClient()

    /** 当前选中的主机（页面之间传递用，避免用路由参数编码复杂对象）。 */
    val selectedPeer = MutableStateFlow<Peer?>(null)

    /**
     * 应用级协程作用域。
     *
     * 用于与界面生命周期无关的后台任务（例如性能面板的采集器）。
     */
    val appScope: CoroutineScope = CoroutineScope(SupervisorJob() + Dispatchers.Default)

    private fun openClient(): BeamClient {
        if (!nativeReady) return UnavailableBeamClient()
        val material = runCatching { runBlocking { identityRepo.load() } }.getOrNull()
        val fingerprints = runCatching {
            runBlocking {
                hostRepo.hosts.first().map { it.peer.fingerprint }.filter { isFullFingerprint(it) }
            }
        }.getOrDefault(emptyList())
        val config = BeamClientConfig(
            identityCertPem = material?.certPem.orEmpty(),
            identityKeyPem = material?.keyPem.orEmpty(),
            trustedFingerprints = fingerprints,
        )
        val bridge = runCatching { NativeBeamBridge.create(config) }.getOrElse {
            return UnavailableBeamClient(it.message ?: UnavailableBeamClient.DEFAULT_REASON)
        }
        if (material == null) {
            bridge.currentIdentityPem()?.let { (cert, key) ->
                runCatching { runBlocking { identityRepo.save(cert, key) } }
            }
        }
        return bridge
    }

    /** Rust `Fingerprint::from_hex` 只接受 64 个十六进制字符。 */
    private fun isFullFingerprint(value: String): Boolean =
        value.length == 64 && value.all { it.isDigit() || it.lowercaseChar() in 'a'..'f' }

    companion object {
        /** DataStore 文件名。 */
        const val DATASTORE_NAME: String = "beam_settings"
    }
}
