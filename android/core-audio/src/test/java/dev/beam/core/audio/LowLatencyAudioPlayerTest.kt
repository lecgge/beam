package dev.beam.core.audio

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * [LowLatencyAudioPlayer] 的后端选择与 [PcmRingBuffer] 接线。
 *
 * 不打开真实音频设备，也不创建 MediaCodec。
 */
class LowLatencyAudioPlayerTest {

    @Test
    fun `库不可用时选择 AudioTrack 后端`() {
        val native = FakeOutput(name = "aaudio", usable = false)
        val fallback = FakeOutput(name = "audiotrack", usable = true)
        val selected = selectAudioOutput(native, fallback)
        assertEquals("audiotrack", selected.backendName)
        assertTrue(selected.available)
    }

    @Test
    fun `库可用时保留 AAudio 后端`() {
        val native = FakeOutput(name = "aaudio", usable = true)
        val fallback = FakeOutput(name = "audiotrack", usable = true)
        val selected = selectAudioOutput(native, fallback)
        assertEquals("aaudio", selected.backendName)
    }

    @Test
    fun `JVM 上没有 libbeam_aaudio 时播放器回退到 audiotrack`() {
        val native = AAudioNativeOutput()
        assertFalse(native.available)
        val player = LowLatencyAudioPlayer()
        assertEquals(AudioTrackOutput.BACKEND_NAME, player.activeBackend)
    }

    @Test
    fun `注入的后端原样生效`() {
        val fake = FakeOutput(name = "aaudio", usable = true)
        val player = LowLatencyAudioPlayer(output = fake)
        assertEquals("aaudio", player.activeBackend)
    }

    @Test
    fun `PCM 经环形缓冲写到输出`() {
        val fake = FakeOutput(name = "fake", usable = true)
        val ring = PcmRingBuffer(32)
        val player = LowLatencyAudioPlayer(output = fake, pcmQueue = ring)
        val pcm = byteArrayOf(1, 2, 3, 4, 5, 6)
        player.submitDecodedPcm(pcm)
        assertEquals(0, ring.readableBytes())
        assertArrayEquals(pcm, fake.written.toByteArray())
    }

    @Test
    fun `输出只消化一部分时剩余留在环形缓冲`() {
        val fake = FakeOutput(name = "fake", usable = true, maxWrite = 2)
        val ring = PcmRingBuffer(32)
        val player = LowLatencyAudioPlayer(output = fake, pcmQueue = ring)
        player.submitDecodedPcm(byteArrayOf(9, 8, 7, 6))
        assertArrayEquals(byteArrayOf(9, 8), fake.written.toByteArray())
        assertEquals(2, ring.readableBytes())
        val rest = ByteArray(2)
        assertEquals(2, ring.read(rest))
        assertArrayEquals(byteArrayOf(7, 6), rest)
    }

    @Test
    fun `drain 空队列是空操作`() {
        val fake = FakeOutput(name = "fake", usable = true)
        val ring = PcmRingBuffer(8)
        drainPcmQueue(ring, fake)
        assertTrue(fake.written.isEmpty())
    }

    private class FakeOutput(
        private val name: String,
        private val usable: Boolean,
        private val maxWrite: Int = Int.MAX_VALUE,
    ) : AudioOutput {
        override val backendName: String = name
        override val available: Boolean = usable
        val written = ArrayList<Byte>()
        var opened: Boolean = false
        private var budget: Int = maxWrite

        override fun open(sampleRate: Int, channels: Int): Boolean {
            opened = usable
            return usable
        }

        override fun write(pcm: ByteArray, offset: Int, length: Int): Int {
            if (!usable || length <= 0 || budget <= 0) return 0
            val n = minOf(length, budget)
            budget -= n
            for (i in 0 until n) {
                written.add(pcm[offset + i])
            }
            return n
        }

        override fun close() {
            opened = false
        }
    }
}
