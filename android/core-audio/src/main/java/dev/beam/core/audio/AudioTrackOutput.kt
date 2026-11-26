package dev.beam.core.audio

import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioTrack

/**
 * `AudioTrack` 低延迟输出。
 *
 * AAudio 原生库缺失或打开失败时的回退路径。公开 SDK 没有 AAudio 的 Java 绑定，
 * 这条路径使用 `PERFORMANCE_MODE_LOW_LATENCY` + `USAGE_GAME`。
 */
class AudioTrackOutput : AudioOutput {

    override val backendName: String = BACKEND_NAME

    /** Java API 始终可编译；真正能否出声由 [open] 决定。 */
    override val available: Boolean = true

    private var track: AudioTrack? = null

    override fun open(sampleRate: Int, channels: Int): Boolean {
        close()
        val channelMask = if (channels == 1) {
            AudioFormat.CHANNEL_OUT_MONO
        } else {
            AudioFormat.CHANNEL_OUT_STEREO
        }
        val minBytes = AudioTrack.getMinBufferSize(
            sampleRate,
            channelMask,
            AudioFormat.ENCODING_PCM_16BIT,
        )
        val bufferBytes = if (minBytes > 0) minBytes * 2 else DEFAULT_BUFFER_BYTES
        val created = try {
            AudioTrack.Builder()
                .setAudioAttributes(
                    AudioAttributes.Builder()
                        .setUsage(AudioAttributes.USAGE_GAME)
                        .setContentType(AudioAttributes.CONTENT_TYPE_MOVIE)
                        .build(),
                )
                .setAudioFormat(
                    AudioFormat.Builder()
                        .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                        .setSampleRate(sampleRate)
                        .setChannelMask(channelMask)
                        .build(),
                )
                .setBufferSizeInBytes(bufferBytes)
                .setTransferMode(AudioTrack.MODE_STREAM)
                .setPerformanceMode(AudioTrack.PERFORMANCE_MODE_LOW_LATENCY)
                .build()
        } catch (_: Exception) {
            null
        } ?: return false
        val started = runCatching {
            created.play()
            true
        }.getOrDefault(false)
        if (!started) {
            runCatching { created.release() }
            return false
        }
        track = created
        return true
    }

    override fun write(pcm: ByteArray, offset: Int, length: Int): Int {
        if (length <= 0) return 0
        val sink = track ?: return 0
        val written = runCatching { sink.write(pcm, offset, length) }.getOrDefault(0)
        return if (written > 0) written else 0
    }

    override fun close() {
        track?.let {
            runCatching { it.pause() }
            runCatching { it.flush() }
            runCatching { it.release() }
        }
        track = null
    }

    companion object {
        /** 状态里标注的后端名。 */
        const val BACKEND_NAME: String = "audiotrack"

        /** 默认输出缓冲（字节）：约 250 ms @48kHz/16bit/2ch。 */
        const val DEFAULT_BUFFER_BYTES: Int = 48_000 * 4 * 8
    }
}
