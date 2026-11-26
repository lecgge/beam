package dev.beam.core.audio

/**
 * PCM16 输出后端（§3.12 `:core-audio`）。
 *
 * 两种实现：
 * - [AAudioNativeOutput]：NDK `AAudio`（低延迟、优先独占）；
 * - [AudioTrackOutput]：Java `AudioTrack` 低延迟模式，库或打开失败时的回退。
 */
interface AudioOutput {

    /** 后端名字：`aaudio` 或 `audiotrack`。 */
    val backendName: String

    /**
     * 这个后端现在能不能用。
     *
     * AAudio 以「原生库是否加载成功」为准；AudioTrack 的 Java API 始终存在，
     * 真正打开失败由 [open] 返回 false。
     */
    val available: Boolean

    /**
     * 打开输出流。
     *
     * @return 是否打开成功。
     */
    fun open(sampleRate: Int, channels: Int): Boolean

    /**
     * 写入交错 PCM16。
     *
     * @return 实际写入的字节数；无法写入时返回 0。
     */
    fun write(pcm: ByteArray, offset: Int, length: Int): Int

    /** 关闭并释放输出流。可重复调用。 */
    fun close()
}

/**
 * 选择生效的输出后端。
 *
 * 优先 [native]（默认尝试加载 `libbeam_aaudio.so`）。
 * 库不存在或标记为不可用时回退 [fallback]，不抛异常。
 */
fun selectAudioOutput(
    native: AudioOutput = AAudioNativeOutput(),
    fallback: AudioOutput = AudioTrackOutput(),
): AudioOutput = if (native.available) native else fallback
