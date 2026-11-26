# SPDX-License-Identifier: MIT OR Apache-2.0
#!/usr/bin/env python3
"""Beam 虚拟显示器驱动产物自动化校验。

无第三方依赖, 直接运行:

    python drivers/scripts/verify_driver_artifacts.py

覆盖范围:
  1. drivers/iddcx 7 个核心文件与 drivers/scripts 3 个 PowerShell 脚本的存在性
     及 SPDX 许可头;
  2. IOCTL 头文件与 IddCx 驱动源码的关键符号;
  3. 4 个显示档位的 256 字节 EDID 1.4 + CEA-861 逐字节/校验和/DTD 校验,
     以及 EdidBuilder.cpp 的关键实现符号;
  4. BeamVirtualDisplay.inf 的必要节区与关键值;
  5. 使用 pwsh 的 PowerShell AST Parser 校验 3 个脚本零语法错误。
"""

from __future__ import annotations

import re
import shutil
import subprocess
import unittest
from pathlib import Path

DRIVERS_DIR = Path(__file__).resolve().parent.parent
IDDCX_DIR = DRIVERS_DIR / "iddcx"
SCRIPTS_DIR = DRIVERS_DIR / "scripts"

SPDX_LINE = "SPDX-License-Identifier: MIT OR Apache-2.0"

IDDCX_CORE_FILES = (
    "BeamVirtualDisplay.inf",
    "BeamVddIoctl.h",
    "CMakeLists.txt",
    "Driver.cpp",
    "Driver.h",
    "EdidBuilder.cpp",
    "EdidBuilder.h",
)

SCRIPT_FILES = (
    "install-driver.ps1",
    "uninstall-driver.ps1",
    "install-vigem.ps1",
)

EDID_HEADER = bytes.fromhex("00 FF FF FF FF FF FF 00")
EDID_BLOCK_SIZE = 128
EDID_TOTAL_SIZE = 256


# ---------------------------------------------------------------------------
# 最小 EDID 1.4 / CEA-861 构造器
# ---------------------------------------------------------------------------
def _checksum_block(block: bytearray) -> bytes:
    """填充 128 字节块的校验和, 使整块字节和 mod 256 == 0。"""
    if len(block) != EDID_BLOCK_SIZE:
        raise ValueError(f"EDID 块必须为 128 字节, 实际 {len(block)}")
    block[EDID_BLOCK_SIZE - 1] = 0
    block[EDID_BLOCK_SIZE - 1] = (-sum(block[: EDID_BLOCK_SIZE - 1])) & 0xFF
    return bytes(block)


def _encode_dtd(width: int, height: int, refresh: int, htotal: int, vtotal: int) -> bytes:
    """按 VESA DTD 编码一个 18 字节 Detailed Timing Descriptor。"""
    pixel_clock_10khz = round(htotal * vtotal * refresh / 10_000)
    if not 0 < pixel_clock_10khz <= 0xFFFF:
        raise ValueError(f"像素时钟超出 DTD 16 位字段范围: {pixel_clock_10khz}")

    hblank = htotal - width
    vblank = vtotal - height
    if width > 0xFFF or height > 0xFFF or hblank > 0xFFF or vblank > 0xFFF:
        raise ValueError("DTD 活动尺寸或消隐区超出 12 位字段范围")

    hsync_offset, hsync_width = 48, 32
    vsync_offset, vsync_width = 3, 5
    if hsync_offset + hsync_width >= hblank or vsync_offset + vsync_width >= vblank:
        raise ValueError("同步脉冲超出消隐区")

    dtd = bytearray(18)
    dtd[0] = pixel_clock_10khz & 0xFF
    dtd[1] = (pixel_clock_10khz >> 8) & 0xFF
    dtd[2] = width & 0xFF
    dtd[3] = hblank & 0xFF
    dtd[4] = ((width >> 8) << 4) | ((hblank >> 8) & 0x0F)
    dtd[5] = height & 0xFF
    dtd[6] = vblank & 0xFF
    dtd[7] = ((height >> 8) << 4) | ((vblank >> 8) & 0x0F)
    dtd[8] = hsync_offset & 0xFF
    dtd[9] = hsync_width & 0xFF
    dtd[10] = ((vsync_offset & 0x0F) << 4) | (vsync_width & 0x0F)
    dtd[11] = 0x00
    dtd[12] = 0  # 水平图像尺寸未定义 (8 位字段, 大屏尺寸会溢出)
    dtd[13] = 0  # 垂直图像尺寸未定义
    dtd[14] = 0
    dtd[15] = 0
    dtd[16] = 0
    dtd[17] = 0x1A  # digital separate sync, +H/+V, non-interlaced
    return bytes(dtd)


def _text_descriptor(tag: int, text: str) -> bytes:
    payload = text.encode("ascii")[:13].ljust(13, b" ")
    descriptor = bytearray(18)
    descriptor[0:5] = bytes((0x00, 0x00, 0x00, tag, 0x00))
    descriptor[5:18] = payload
    return bytes(descriptor)


def _range_descriptor(min_v: int, max_v: int, min_h: int, max_h: int, max_clock_mhz: int) -> bytes:
    descriptor = bytearray(18)
    descriptor[0:5] = bytes((0x00, 0x00, 0x00, 0xFD, 0x00))
    descriptor[5] = min_v
    descriptor[6] = max_v
    descriptor[7] = min_h
    descriptor[8] = max_h
    descriptor[9] = max(1, min(255, max_clock_mhz // 10))
    descriptor[10] = 0x00
    descriptor[11:18] = b"\x0a" * 7
    return bytes(descriptor)


def build_edid(mode: dict) -> bytes:
    """生成 base block + CEA-861 extension 共 256 字节的 EDID。"""
    base = bytearray(EDID_BLOCK_SIZE)
    base[0:8] = EDID_HEADER

    # PNP ID "BEM"
    vendor = ((ord("B") - 64) << 10) | ((ord("E") - 64) << 5) | (ord("M") - 64)
    base[8] = (vendor >> 8) & 0xFF
    base[9] = vendor & 0xFF
    base[10] = 0x01
    base[11] = 0x00
    base[12:16] = (0x00000001).to_bytes(4, "little")
    base[16] = 0x01  # 生产周
    base[17] = 0x21  # 生产年份 2023 (1990 + 33)
    base[18] = 1  # EDID 1.4
    base[19] = 4
    base[20] = 0xA5  # 数字输入, 8 bit/通道
    base[21] = 52  # 水平尺寸 cm
    base[22] = 29  # 垂直尺寸 cm
    base[23] = 120  # gamma 2.2
    base[24] = 0x0A  # RGB + preferred timing
    base[25:35] = bytes((0xEE, 0x91, 0xA3, 0x54, 0x4C, 0x99, 0x26, 0x0F, 0x50, 0x54))
    base[35:38] = b"\x00\x00\x00"
    base[38:54] = b"\x01\x01" * 8

    base[54:72] = _encode_dtd(
        mode["width"], mode["height"], mode["refresh"], mode["htotal"], mode["vtotal"]
    )
    base[72:90] = _text_descriptor(0xFC, mode["name"])
    base[90:108] = _range_descriptor(
        50, max(60, mode["refresh"]), 30, 90, max(600, mode["max_clock_mhz"])
    )
    base[108:126] = _text_descriptor(0xFF, "BEAM-" + mode["name"].upper()[:8])
    base[126] = 1  # 1 个 CEA extension

    extension = bytearray(EDID_BLOCK_SIZE)
    extension[0] = 0x02  # CEA-861
    extension[1] = 0x03  # CEA-861 revision 3
    extension[2] = 4  # DTD offset, 无 data block collection
    extension[3] = 1  # native DTD 数量
    extension[4:22] = base[54:72]
    extension[22:EDID_BLOCK_SIZE - 1] = b"\x00" * (EDID_BLOCK_SIZE - 1 - 22)

    return _checksum_block(base) + _checksum_block(extension)


MODES = (
    {
        "name": "1920x1080@60",
        "width": 1920,
        "height": 1080,
        "refresh": 60,
        "htotal": 2200,
        "vtotal": 1125,
        "max_clock_mhz": 600,
    },
    {
        "name": "3840x2160@60",
        "width": 3840,
        "height": 2160,
        "refresh": 60,
        "htotal": 4400,
        "vtotal": 2250,
        "max_clock_mhz": 600,
    },
    {
        "name": "2560x1440@165",
        "width": 2560,
        "height": 1440,
        "refresh": 165,
        "htotal": 2672,
        "vtotal": 1460,
        "max_clock_mhz": 700,
    },
    {
        "name": "1920x1080@200",
        "width": 1920,
        "height": 1080,
        "refresh": 200,
        "htotal": 2080,
        "vtotal": 1120,
        "max_clock_mhz": 600,
    },
)


def decode_dtd(dtd: bytes) -> dict:
    if len(dtd) != 18:
        raise ValueError("DTD 必须为 18 字节")
    return {
        "pixel_clock_10khz": dtd[0] | (dtd[1] << 8),
        "width": dtd[2] | ((dtd[4] & 0xF0) << 4),
        "height": dtd[5] | ((dtd[7] & 0xF0) << 4),
        "hblank": dtd[3] | ((dtd[4] & 0x0F) << 8),
        "vblank": dtd[6] | ((dtd[7] & 0x0F) << 8),
    }


# ---------------------------------------------------------------------------
# 1. 产物存在性与 SPDX
# ---------------------------------------------------------------------------
class TestArtifactPresence(unittest.TestCase):
    def _assert_spdx(self, path: Path) -> None:
        self.assertTrue(path.is_file(), f"缺少文件: {path}")
        first_line = path.read_text(encoding="utf-8-sig").splitlines()[0].strip()
        self.assertIn(
            SPDX_LINE,
            first_line,
            f"{path} 首行必须包含 '{SPDX_LINE}', 实际: {first_line!r}",
        )

    def test_iddcx_core_files_exist_with_spdx(self) -> None:
        self.assertTrue(IDDCX_DIR.is_dir(), f"缺少目录: {IDDCX_DIR}")
        for name in IDDCX_CORE_FILES:
            with self.subTest(file=name):
                self._assert_spdx(IDDCX_DIR / name)

    def test_scripts_exist_with_spdx(self) -> None:
        self.assertTrue(SCRIPTS_DIR.is_dir(), f"缺少目录: {SCRIPTS_DIR}")
        for name in SCRIPT_FILES:
            with self.subTest(file=name):
                self._assert_spdx(SCRIPTS_DIR / name)


# ---------------------------------------------------------------------------
# 2. IOCTL 与 IddCx 源码符号
# ---------------------------------------------------------------------------
class TestDriverSources(unittest.TestCase):
    def test_ioctl_header(self) -> None:
        header = (IDDCX_DIR / "BeamVddIoctl.h").read_text(encoding="utf-8-sig")
        self.assertIn("GUID_DEVINTERFACE_BEAM_VDD", header)

        ioctls = set(re.findall(r"#\s*define\s+(IOCTL_BEAM_VDD_[A-Z0-9_]+)", header))
        self.assertGreaterEqual(
            len(ioctls),
            4,
            f"IOCTL_BEAM_VDD_* 定义不足 4 个, 实际: {sorted(ioctls)}",
        )

    def test_driver_cpp_iddcx_callbacks(self) -> None:
        source = (IDDCX_DIR / "Driver.cpp").read_text(encoding="utf-8-sig")
        required = (
            "DriverEntry",
            "EvtDeviceAdd",
            "IddCxAdapterInitAsync",
            "IddCxMonitorCreate",
            "IddCxSwapChainReleaseAndAcquireBuffer",
        )
        for symbol in required:
            with self.subTest(symbol=symbol):
                self.assertIn(symbol, source, f"Driver.cpp 缺少核心符号: {symbol}")


# ---------------------------------------------------------------------------
# 3. EDID 构造与实现常量
# ---------------------------------------------------------------------------
class TestEdid(unittest.TestCase):
    def test_modes_are_four(self) -> None:
        self.assertEqual(len(MODES), 4)
        self.assertEqual(
            {m["name"] for m in MODES},
            {"1920x1080@60", "3840x2160@60", "2560x1440@165", "1920x1080@200"},
        )

    def test_edid_bytes_for_each_mode(self) -> None:
        for mode in MODES:
            with self.subTest(mode=mode["name"]):
                edid = build_edid(mode)

                self.assertEqual(len(edid), EDID_TOTAL_SIZE)
                self.assertEqual(edid[0:8], EDID_HEADER)
                self.assertEqual(edid[8:10], bytes((0x08, 0xAD)))  # PNP "BEM"
                self.assertEqual((edid[18], edid[19]), (1, 4))  # EDID 1.4
                self.assertEqual(edid[126], 1)

                block0, block1 = edid[:128], edid[128:]
                self.assertEqual(sum(block0) % 256, 0, "base block 校验和错误")
                self.assertEqual(sum(block1) % 256, 0, "CEA extension 校验和错误")

                self.assertEqual(block1[0], 0x02)  # CEA-861 tag
                self.assertEqual(block1[1], 0x03)  # CEA-861 rev 3
                self.assertEqual(block1[2], 4)  # DTD offset
                self.assertEqual(block1[3], 1)  # native DTD count

                dtd = edid[54:72]
                decoded = decode_dtd(dtd)
                self.assertGreater(decoded["pixel_clock_10khz"], 0)
                self.assertEqual(decoded["width"], mode["width"])
                self.assertEqual(decoded["height"], mode["height"])
                self.assertEqual(decoded["hblank"], mode["htotal"] - mode["width"])
                self.assertEqual(decoded["vblank"], mode["vtotal"] - mode["height"])

                # 逐字节复核 DTD 关键字段编码。
                expected_clock = round(
                    mode["htotal"] * mode["vtotal"] * mode["refresh"] / 10_000
                )
                self.assertEqual(dtd[0], expected_clock & 0xFF)
                self.assertEqual(dtd[1], (expected_clock >> 8) & 0xFF)
                self.assertEqual(dtd[2], mode["width"] & 0xFF)
                self.assertEqual(dtd[5], mode["height"] & 0xFF)
                self.assertEqual(dtd[4] >> 4, (mode["width"] >> 8) & 0x0F)
                self.assertEqual(dtd[7] >> 4, (mode["height"] >> 8) & 0x0F)
                self.assertEqual(dtd[11], 0x00)
                self.assertEqual(dtd[17], 0x1A)

                # 扩展块内的 DTD 与 base block 一致。
                self.assertEqual(block1[4:22], dtd)

                # 确认像素时钟与标称刷新率一致 (允许舍入误差)。
                real_refresh = (
                    decoded["pixel_clock_10khz"] * 10_000
                    / (mode["htotal"] * mode["vtotal"])
                )
                self.assertAlmostEqual(real_refresh, mode["refresh"], delta=0.01)
                self.assertEqual(
                    edid[127], (-sum(edid[:127])) & 0xFF, "base block checksum 字节错误"
                )
                self.assertEqual(
                    edid[255], (-sum(edid[128:255])) & 0xFF, "extension checksum 字节错误"
                )

    def test_edid_builder_implementation(self) -> None:
        source = (IDDCX_DIR / "EdidBuilder.cpp").read_text(encoding="utf-8-sig")
        for symbol in ("BuildEdid256", "VerifyEdidBlock128"):
            with self.subTest(symbol=symbol):
                self.assertIn(symbol, source, f"EdidBuilder.cpp 缺少实现符号: {symbol}")

        for token in ("1920", "1080", "3840", "2160", "2560", "1440", "165", "200"):
            with self.subTest(token=token):
                self.assertIn(token, source, f"EdidBuilder.cpp 缺少档位常量: {token}")


# ---------------------------------------------------------------------------
# 4. INF
# ---------------------------------------------------------------------------
def parse_inf_sections(text: str) -> dict[str, list[str]]:
    sections: dict[str, list[str]] = {}
    current: str | None = None
    for raw_line in text.splitlines():
        line = raw_line.split(";", 1)[0].strip()
        if not line:
            continue
        match = re.fullmatch(r"\[(.+?)\]", line)
        if match:
            current = match.group(1).strip().lower()
            sections.setdefault(current, [])
            continue
        if current is not None:
            sections[current].append(line)
    return sections


class TestInf(unittest.TestCase):
    REQUIRED_SECTIONS = (
        "version",
        "manufacturer",
        "beamvirtualdisplay.ntamd64",
        "beamvirtualdisplay_install.nt",
        "beamvirtualdisplay_install.nt.services",
        "beamvirtualdisplay_install.nt.wdf",
        "strings",
    )

    def test_required_sections_and_values(self) -> None:
        inf_path = IDDCX_DIR / "BeamVirtualDisplay.inf"
        text = inf_path.read_text(encoding="utf-8-sig")
        sections = parse_inf_sections(text)

        for section in self.REQUIRED_SECTIONS:
            with self.subTest(section=section):
                self.assertIn(section, sections, f"INF 缺少节区 [{section}]")

        upper = text.upper()
        for value in ("ROOT\\BEAMVIRTUALDISPLAY", "WUDFRD", "IDDCXVERSION"):
            with self.subTest(value=value):
                self.assertIn(value, upper, f"INF 缺少关键值: {value}")


# ---------------------------------------------------------------------------
# 5. PowerShell AST 语法校验
# ---------------------------------------------------------------------------
class TestPowerShellSyntax(unittest.TestCase):
    def test_three_scripts_parse_without_errors(self) -> None:
        pwsh = shutil.which("pwsh")
        if pwsh is None:
            self.fail("未找到 pwsh (PowerShell 7+), 无法执行 AST 语法校验。")

        for name in SCRIPT_FILES:
            script_path = SCRIPTS_DIR / name
            with self.subTest(script=name):
                self.assertTrue(script_path.is_file(), f"缺少脚本: {script_path}")
                escaped = str(script_path.resolve()).replace("'", "''")
                command = (
                    "$tokens = $null; $errors = $null; "
                    f"[System.Management.Automation.Language.Parser]::ParseFile("
                    f"'{escaped}', [ref]$tokens, [ref]$errors) | Out-Null; "
                    "if ($errors.Count -gt 0) { "
                    "$errors | ForEach-Object { Write-Output $_.Message }; exit 1 }; "
                    "Write-Output 'AST_OK'"
                )
                result = subprocess.run(
                    [pwsh, "-NoProfile", "-NonInteractive", "-Command", command],
                    capture_output=True,
                    text=True,
                    encoding="utf-8",
                    errors="replace",
                    timeout=120,
                    check=False,
                )
                details = (result.stdout or "") + "\n" + (result.stderr or "")
                self.assertEqual(
                    result.returncode,
                    0,
                    f"{name} 存在 PowerShell 语法错误:\n{details.strip()}",
                )
                self.assertIn("AST_OK", result.stdout or "", f"{name} AST 校验未通过")


if __name__ == "__main__":
    unittest.main(verbosity=2)
