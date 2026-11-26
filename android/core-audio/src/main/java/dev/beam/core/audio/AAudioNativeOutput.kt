package dev.beam.core.audio

/**
 * NDK AAudio 输出（`libbeam_aaudio.so`）。
 *
 * 库通过反射调用 `System.loadLibrary("beam_aaudio")` 加载。
 * 设备上没有该 `.so`、或当前构建没打开 `-PbeamBuildNativeAudio=true` 时，
 * [available] 为 false，调用方应回退 [AudioTrackOutput]。
 *
 * 打开参数（C++ 侧）：`AAUDIO_DIRECTION_OUTPUT`、`AAUDIO_FORMAT_PCM_I16`、
 * `AAUDIO_PERFORMANCE_MODE_LOW_LATENCY`、`AAUDIO_USAGE_GAME`，
 * 先独占，失败再共享。
 */
class AAudioNativeOutput : AudioOutput {

    override val backendName: String = BACKEND_NAME

    override val available: Boolean
        get() = libraryLoaded

    private var handle: Long = 0L

    override fun open(sampleRate: Int, channels: Int): Boolean {
        if (!libraryLoaded) return false
        close()
        handle = runCatching { nativeOpen(sampleRate, channels) }.getOrDefault(0L)
        if (handle == 0L) return false
        return true
    }

    override fun write(pcm: ByteArray, offset: Int, length: Int): Int {
        val current = handle
        if (current == 0L || length <= 0) return 0
        return runCatching { nativeWrite(current, pcm, offset, length) }.getOrDefault(0)
    }

    override fun close() {
        val current = handle
        if (current == 0L) return
        handle = 0L
        if (libraryLoaded) {
            runCatching { nativeClose(current) }
        }
    }

    private external fun nativeOpen(sampleRate: Int, channels: Int): Long

    private external fun nativeWrite(handle: Long, pcm: ByteArray, offset: Int, length: Int): Int

    private external fun nativeClose(handle: Long)

    companion object {
        /** 状态里标注的后端名。 */
        const val BACKEND_NAME: String = "aaudio"

        @Volatile
        private var loaded: Boolean? = null

        /** `libbeam_aaudio.so` 是否已成功加载。进程内只尝试一次。 */
        val libraryLoaded: Boolean
            get() {
                loaded?.let { return it }
                return synchronized(this) {
                    loaded?.let { return it }
                    val ok = runCatching {
                        val method = Class.forName("java.lang.System")
                            .getMethod("loadLibrary", String::class.java)
                        method.invoke(null, "beam_aaudio")
                    }.isSuccess
                    loaded = ok
                    ok
                }
            }
    }
}
