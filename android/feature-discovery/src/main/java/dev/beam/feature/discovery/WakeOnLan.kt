package dev.beam.feature.discovery

import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetAddress

/**
 * Wake-on-LAN 魔术包（产品方案 v2 / PP-01）。
 *
 * 包长固定 102 字节：6 个 `0xFF`，再把 6 字节目的 MAC 重复 16 次。
 * 只接受 `AA:BB:CC:DD:EE:FF` 与 `AA-BB-CC-DD-EE-FF` 两种写法。
 */
object WakeOnLan {

    /** 魔术包长度。 */
    const val PACKET_LENGTH: Int = 102

    /** 默认广播地址。 */
    const val DEFAULT_BROADCAST: String = "255.255.255.255"

    /** 默认 UDP 端口（丢弃端口，WOL 常用 9）。 */
    const val DEFAULT_PORT: Int = 9

    /**
     * 解析 MAC。
     *
     * @throws IllegalArgumentException 长度不对，或含非十六进制字符。
     */
    fun parseMacAddress(mac: String): ByteArray {
        val trimmed = mac.trim()
        val colon = trimmed.contains(':')
        val dash = trimmed.contains('-')
        if (colon == dash) {
            throw IllegalArgumentException("MAC 地址必须使用冒号或连字符分隔")
        }
        val parts = trimmed.split(if (colon) ':' else '-')
        if (parts.size != 6) {
            throw IllegalArgumentException("MAC 地址必须是 6 段")
        }
        return ByteArray(6) { index ->
            val part = parts[index]
            if (part.length != 2 || part.any { it !in HEX }) {
                throw IllegalArgumentException("MAC 地址含非法十六进制字符")
            }
            part.toInt(16).toByte()
        }
    }

    /**
     * 构造 102 字节魔术包。
     *
     * @throws IllegalArgumentException MAC 非法。
     */
    fun buildMagicPacket(mac: String): ByteArray {
        val address = parseMacAddress(mac)
        val packet = ByteArray(PACKET_LENGTH)
        for (i in 0 until 6) {
            packet[i] = 0xFF.toByte()
        }
        for (repeat in 0 until 16) {
            System.arraycopy(address, 0, packet, 6 + repeat * 6, 6)
        }
        return packet
    }

    /**
     * 向广播地址发送魔术包。
     *
     * 套接字打开 `broadcast`。MAC 非法时在发包前抛出 [IllegalArgumentException]。
     */
    fun sendMagicPacket(
        mac: String,
        broadcastIp: String = DEFAULT_BROADCAST,
        port: Int = DEFAULT_PORT,
    ) {
        val packet = buildMagicPacket(mac)
        DatagramSocket().use { socket ->
            socket.broadcast = true
            val address = InetAddress.getByName(broadcastIp)
            socket.send(DatagramPacket(packet, packet.size, address, port))
        }
    }

    private const val HEX = "0123456789abcdefABCDEF"
}
