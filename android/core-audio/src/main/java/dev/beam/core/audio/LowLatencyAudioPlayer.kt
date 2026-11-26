package dev.beam.core.audio

import android.media.AudioFormat
import android.media.MediaCodec
import android.media.MediaFormat

/**
 * Opus 解码 + 低延迟输出（§3.12 `:core-audio`）。
 *
 * ## 管线
 * ```
 * Opus 包 ──▶ MediaCodec(audio/opus) ──▶ PCM16 ──▶ PcmRingBuffer ──▶ AudioOutput
 * ```
 *
 * ## 输出后端
 *
 * 默认优先 [AAudioNativeOutput]（NDK `libbeam_aaudio.so`）。
 * 库加载失败，或打开流失败且调用方没有注入后端时，回退 [AudioTrackOutput]。
 * 当前生效后端见 [activeBackend]（`aaudio` 或 `audiotrack`），不把回退说成 AAudio。
 *
 * 可注入 [AudioOutput]，单元测试因此不必依赖真实音频设备。
 *
 * ## 线程模型
 * - `enqueue`：音频包投递线程（同步解码，Opus 帧 5 ms）；
 * - PCM 先进入 [pcmQueue]，再由同一线程写到输出；
 * - `stop` / `release`：任意线程。
 */
class LowLatencyAudioPlayer(
    private val onError: (code: String, message: String) -> Unit = { _, _ -> },
    output: AudioOutput? = null,
    /** 解码后的 PCM16 队列。默认约 100 ms @48 kHz / 16 bit / 立体声。 */
    val pcmQueue: PcmRingBuffer = PcmRingBuffer(PCM_QUEUE_BYTES),
) : AudioPlayer {

    private val injectedOutput: Boolean = output != null
    private var output: AudioOutput = output ?: selectAudioOutput()

    private var codec: MediaCodec? = null
    private var format: PcmAudioFormat = PcmAudioFormat()

    /**
     * 当前生效的输出后端。
     *
     * `aaudio`：NDK AAudio 已选中（库已加载；打开失败且允许回退时会改成 `audiotrack`）。
     * `audiotrack`：Java AudioTrack 低延迟路径。
     */
    val activeBackend: String
        get() = output.backendName

    override fun start(format: PcmAudioFormat) {
        stop()
        this.format = format
        codec = createOpusDecoder(format)
        if (!openOutput(format)) {
            releaseDecoder()
        }
    }

    override fun enqueue(packet: ByteArray, ptsUs: Long) {
        val decoder = codec ?: return
        try {
            val index = decoder.dequeueInputBuffer(DEQUEUE_TIMEOUT_US)
            if (index < 0) return
            val input = decoder.getInputBuffer(index) ?: return
            input.clear()
            input.put(packet)
            decoder.queueInputBuffer(index, 0, packet.size, ptsUs, 0)
            drainDecoded(decoder)
        } catch (e: Exception) {
            onError("E70002", "Opus 解码失败：${e.message}")
        }
    }

    override fun stop() {
        output.close()
        pcmQueue.clear()
        releaseDecoder()
    }

    override fun release() {
        stop()
    }

    /**
     * 把已经解码的 PCM16 写入 [pcmQueue]，再尽量排到当前输出。
     *
     * 输出暂时写不进去时，剩余字节留在环形缓冲里，下次继续排。
     * 解码线程（[enqueue]）走这条路径，测试也可以直接调用它。
     */
    fun submitDecodedPcm(pcm: ByteArray) {
        if (pcm.isEmpty()) return
        pcmQueue.write(pcm)
        drainPcmQueue(pcmQueue, output)
    }

    private fun openOutput(format: PcmAudioFormat): Boolean {
        if (output.open(format.sampleRate, format.channels)) return true
        output.close()
        if (injectedOutput || output.backendName == AudioTrackOutput.BACKEND_NAME) {
            onError("E70003", "创建音频输出流失败（${output.backendName}）")
            return false
        }
        val fallback = AudioTrackOutput()
        if (!fallback.open(format.sampleRate, format.channels)) {
            onError("E70003", "创建音频输出流失败（aaudio 打开失败，audiotrack 回退也失败）")
            output = fallback
            return false
        }
        output = fallback
        return true
    }

    private fun releaseDecoder() {
        codec?.let {
            runCatching { it.stop() }
            runCatching { it.release() }
        }
        codec = null
    }

    private fun createOpusDecoder(format: PcmAudioFormat): MediaCodec? = try {
        val mime = "audio/opus"
        val mediaFormat = MediaFormat.createAudioFormat(mime, format.sampleRate, format.channels).apply {
            setInteger(MediaFormat.KEY_PCM_ENCODING, AudioFormat.ENCODING_PCM_16BIT)
        }
        MediaCodec.createDecoderByType(mime).apply {
            configure(mediaFormat, null, null, 0)
            start()
        }
    } catch (e: Exception) {
        onError("E70001", "创建 Opus 解码器失败：${e.message}")
        null
    }

    private fun drainDecoded(decoder: MediaCodec) {
        val info = MediaCodec.BufferInfo()
        while (true) {
            val outIndex = decoder.dequeueOutputBuffer(info, 0)
            if (outIndex < 0) break
            try {
                if (info.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM != 0) {
                    decoder.releaseOutputBuffer(outIndex, false)
                    break
                }
                if (info.size > 0) {
                    val out = decoder.getOutputBuffer(outIndex)
                    if (out != null) {
                        val bytes = ByteArray(info.size)
                        out.get(bytes)
                        submitDecodedPcm(bytes)
                    }
                }
            } finally {
                decoder.releaseOutputBuffer(outIndex, false)
            }
        }
    }

    companion object {
        /** 环形缓冲容量：约 100 ms @48 kHz / 16 bit / 立体声。 */
        const val PCM_QUEUE_BYTES: Int = 48_000 * 2 * 2 / 10

        /** MediaCodec 输入缓冲等待超时（微秒）。 */
        const val DEQUEUE_TIMEOUT_US: Long = 5_000
    }
}

/**
 * 把环形缓冲里的 PCM 写到输出。
 *
 * 一次读空再写。输出只接受了一部分时，把没写出去的字节放回队列。
 */
internal fun drainPcmQueue(queue: PcmRingBuffer, output: AudioOutput) {
    val readable = queue.readableBytes()
    if (readable <= 0) return
    val buf = ByteArray(readable)
    val n = queue.read(buf)
    if (n <= 0) return
    var offset = 0
    while (offset < n) {
        val wrote = output.write(buf, offset, n - offset)
        if (wrote <= 0) {
            queue.write(buf, offset, n - offset)
            return
        }
        offset += wrote
    }
}
