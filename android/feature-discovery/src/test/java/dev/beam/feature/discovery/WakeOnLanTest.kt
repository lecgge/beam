package dev.beam.feature.discovery

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test

/**
 * 魔术包字节布局与非法 MAC 拒绝。
 */
class WakeOnLanTest {

    @Test
    fun `冒号与连字符解析出相同字节`() {
        val colon = WakeOnLan.parseMacAddress("AA:BB:CC:DD:EE:FF")
        val dash = WakeOnLan.parseMacAddress("aa-bb-cc-dd-ee-ff")
        assertArrayEquals(
            byteArrayOf(0xAA.toByte(), 0xBB.toByte(), 0xCC.toByte(), 0xDD.toByte(), 0xEE.toByte(), 0xFF.toByte()),
            colon,
        )
        assertArrayEquals(colon, dash)
    }

    @Test
    fun `魔术包是 6 个 FF 加 16 次 MAC`() {
        val mac = byteArrayOf(0x01, 0x02, 0x03, 0x04, 0x05, 0x06)
        val packet = WakeOnLan.buildMagicPacket("01:02:03:04:05:06")
        assertEquals(102, packet.size)
        assertArrayEquals(ByteArray(6) { 0xFF.toByte() }, packet.copyOfRange(0, 6))
        for (repeat in 0 until 16) {
            assertArrayEquals(mac, packet.copyOfRange(6 + repeat * 6, 12 + repeat * 6))
        }
    }

    @Test
    fun `连字符 MAC 也能打出同样的包`() {
        val a = WakeOnLan.buildMagicPacket("0A:1B:2C:3D:4E:5F")
        val b = WakeOnLan.buildMagicPacket("0a-1b-2c-3d-4e-5f")
        assertArrayEquals(a, b)
    }

    @Test
    fun `非法 MAC 被拒绝`() {
        val samples = listOf(
            "",
            "AA:BB:CC:DD:EE",
            "AA:BB:CC:DD:EE:FF:11",
            "AA:BB:CC:DD:EE:GG",
            "AABBCCDDEEFF",
            "AA:BB:CC:DD:EE:F",
            "AA-BB:CC:DD:EE:FF",
            "AA:BB:CC:DD:EE:FF:",
            "zz-bb-cc-dd-ee-ff",
        )
        for (mac in samples) {
            assertThrows(IllegalArgumentException::class.java) {
                WakeOnLan.parseMacAddress(mac)
            }
            assertThrows(IllegalArgumentException::class.java) {
                WakeOnLan.buildMagicPacket(mac)
            }
            assertThrows(IllegalArgumentException::class.java) {
                WakeOnLan.sendMagicPacket(mac)
            }
        }
    }
}
