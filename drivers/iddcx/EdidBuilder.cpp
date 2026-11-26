// SPDX-License-Identifier: MIT OR Apache-2.0
#include "EdidBuilder.h"

#include <algorithm>
#include <cmath>
#include <cstddef>
#include <cstdint>
#include <cstring>

namespace beam {
namespace vdd {
namespace {

constexpr std::size_t kBlockSize = 128;
constexpr std::size_t kEdidSize = 256;

struct Timing {
    std::uint32_t pixelClock10kHz;
    std::uint32_t hActive;
    std::uint32_t hBlank;
    std::uint32_t vActive;
    std::uint32_t vBlank;
    std::uint32_t hFront;
    std::uint32_t hSync;
    std::uint32_t vFront;
    std::uint32_t vSync;
};

Timing MakeCvtRbTiming(std::uint32_t width, std::uint32_t height, std::uint32_t refreshHz)
{
    /*
     * CVT reduced blanking, 1.2 generation:
     *   horizontal blanking = 160 pixels
     *   horizontal front porch = 48 pixels, sync = 32 pixels
     *   vertical front porch = 3 lines, sync = 5 lines
     *   minimum vertical blanking time = 460 us
     *
     * 460 us expressed in line times is:
     *   vBlank >= 0.00046 * refreshHz * (vActive + vBlank)
     * Solving for vBlank gives the expression used below.  The loop-free
     * result is exact for the continuous model and is rounded up to a whole
     * line, which is what a real CVT-RB DTD uses.
     */
    const double refresh = static_cast<double>(refreshHz);
    const double denominator = 1.0 - 0.00046 * refresh;
    double verticalBlank = 8.0;
    if (denominator > 0.0) {
        verticalBlank = std::ceil((0.00046 * refresh * static_cast<double>(height)) /
                                      denominator - 1.0e-9);
    }
    verticalBlank = std::max(verticalBlank, 8.0);

    Timing timing{};
    timing.hActive = width;
    timing.hBlank = 160;
    timing.vActive = height;
    timing.vBlank = static_cast<std::uint32_t>(verticalBlank);
    timing.hFront = 48;
    timing.hSync = 32;
    timing.vFront = 3;
    timing.vSync = 5;

    const std::uint64_t hTotal = static_cast<std::uint64_t>(timing.hActive) + timing.hBlank;
    const std::uint64_t vTotal = static_cast<std::uint64_t>(timing.vActive) + timing.vBlank;
    const std::uint64_t clockHz = hTotal * vTotal * refreshHz;
    timing.pixelClock10kHz =
        static_cast<std::uint32_t>((clockHz + 5000ULL) / 10000ULL);
    return timing;
}

bool TimingFitsDtd(const Timing& timing)
{
    const std::uint32_t hTotal = timing.hActive + timing.hBlank;
    const std::uint32_t vTotal = timing.vActive + timing.vBlank;
    return timing.hActive > 0 && timing.hActive <= 0x0FFF &&
           timing.vActive > 0 && timing.vActive <= 0x0FFF &&
           timing.hBlank > 0 && timing.hBlank <= 0x0FFF &&
           timing.vBlank > 0 && timing.vBlank <= 0x0FFF &&
           timing.hFront < timing.hBlank &&
           timing.hSync > 0 && timing.hSync < timing.hBlank &&
           timing.vFront < timing.vBlank &&
           timing.vSync > 0 && timing.vSync < timing.vBlank &&
           timing.pixelClock10kHz > 0 && timing.pixelClock10kHz <= 0xFFFF &&
           hTotal > 0 && vTotal > 0;
}

void PhysicalSizeMm(std::uint32_t width, std::uint32_t height, int& widthMm, int& heightMm)
{
    /* A 24-inch (609.6 mm) diagonal is used to derive an aspect-correct size. */
    constexpr double kDiagonalMm = 609.6;
    const double aspect = static_cast<double>(width) / static_cast<double>(height);
    double w = kDiagonalMm / std::sqrt(1.0 + 1.0 / (aspect * aspect));
    double h = w / aspect;
    long wl = std::lround(w);
    long hl = std::lround(h);
    wl = std::max(1L, std::min(wl, 4095L));
    hl = std::max(1L, std::min(hl, 4095L));
    widthMm = static_cast<int>(wl);
    heightMm = static_cast<int>(hl);
}

void WriteDetailedTiming(std::uint8_t out[18], const Timing& t, int widthMm, int heightMm)
{
    std::memset(out, 0, 18);
    out[0] = static_cast<std::uint8_t>(t.pixelClock10kHz & 0xFFU);
    out[1] = static_cast<std::uint8_t>((t.pixelClock10kHz >> 8) & 0xFFU);

    out[2] = static_cast<std::uint8_t>(t.hActive & 0xFFU);
    out[3] = static_cast<std::uint8_t>(t.hBlank & 0xFFU);
    out[4] = static_cast<std::uint8_t>(((t.hActive >> 8) & 0x0FU) << 4 |
                                       ((t.hBlank >> 8) & 0x0FU));

    out[5] = static_cast<std::uint8_t>(t.vActive & 0xFFU);
    out[6] = static_cast<std::uint8_t>(t.vBlank & 0xFFU);
    out[7] = static_cast<std::uint8_t>(((t.vActive >> 8) & 0x0FU) << 4 |
                                       ((t.vBlank >> 8) & 0x0FU));

    out[8] = static_cast<std::uint8_t>(t.hFront & 0xFFU);
    out[9] = static_cast<std::uint8_t>(t.hSync & 0xFFU);
    out[10] = static_cast<std::uint8_t>(((t.vFront & 0x0FU) << 4) |
                                        (t.vSync & 0x0FU));
    out[11] = static_cast<std::uint8_t>(((t.hFront >> 8) & 0x03U) << 6 |
                                        ((t.hSync >> 8) & 0x03U) << 4 |
                                        ((t.vFront >> 8) & 0x03U) << 2 |
                                        ((t.vSync >> 8) & 0x03U));

    out[12] = static_cast<std::uint8_t>(widthMm & 0xFF);
    out[13] = static_cast<std::uint8_t>(heightMm & 0xFF);
    out[14] = static_cast<std::uint8_t>(((widthMm >> 8) & 0x0F) << 4 |
                                        ((heightMm >> 8) & 0x0F));
    out[15] = 0;
    out[16] = 0;
    /* Digital separate sync, positive H sync, positive V sync. */
    out[17] = 0x1A;
}

void WriteRangeLimits(std::uint8_t out[18], const Timing& timing, std::uint32_t refreshHz)
{
    std::memset(out, 0, 18);
    out[3] = 0xFD; /* display range limits descriptor */

    const std::uint32_t hRateKhz =
        ((timing.hActive + timing.hBlank) * refreshHz + 999U) / 1000U;
    const std::uint32_t maxVertical = std::min<std::uint32_t>(
        std::max<std::uint32_t>(refreshHz, 75U), 255U);
    const std::uint32_t maxHorizontal = std::min<std::uint32_t>(
        std::max<std::uint32_t>(hRateKhz, 30U), 255U);
    const std::uint32_t maxClock10MHz = std::min<std::uint32_t>(
        std::max<std::uint32_t>((timing.pixelClock10kHz + 999U) / 1000U, 1U), 255U);

    out[5] = 24;                                        /* min vertical rate */
    out[6] = static_cast<std::uint8_t>(maxVertical);    /* max vertical rate */
    out[7] = 30;                                        /* min horizontal rate */
    out[8] = static_cast<std::uint8_t>(maxHorizontal);  /* max horizontal rate */
    out[9] = static_cast<std::uint8_t>(maxClock10MHz);  /* max pixel clock / 10 MHz */
    out[10] = 0x00;                                     /* default GTF supported */
    std::fill(out + 11, out + 18, 0x20);
}

void WriteMonitorName(std::uint8_t out[18])
{
    static const char kName[] = "Beam Virtual";
    std::memset(out, 0, 18);
    out[3] = 0xFC; /* monitor name descriptor */
    std::memcpy(out + 5, kName, sizeof(kName) - 1);
    out[5 + (sizeof(kName) - 1)] = 0x0A;
    std::fill(out + 5 + sizeof(kName), out + 18, 0x20);
}

void WriteDummyDescriptor(std::uint8_t out[18])
{
    std::memset(out, 0, 18);
    out[3] = 0x10; /* dummy descriptor */
}

void WriteChromaticity(std::uint8_t* out)
{
    /* Order: Rx, Ry, Gx, Gy, Bx, By, Wx, Wy (sRGB / Rec.709 primaries). */
    static const double kCoords[8] = {
        0.6400, 0.3300,
        0.3000, 0.6000,
        0.1500, 0.0600,
        0.3127, 0.3290,
    };

    std::uint16_t value[8]{};
    for (std::size_t i = 0; i < 8; ++i) {
        long encoded = std::lround(kCoords[i] * 1024.0);
        encoded = std::max(0L, std::min(encoded, 1023L));
        value[i] = static_cast<std::uint16_t>(encoded);
    }

    out[0] = static_cast<std::uint8_t>(((value[0] & 0x03U) << 6) |
                                       ((value[1] & 0x03U) << 4) |
                                       ((value[2] & 0x03U) << 2) |
                                       (value[3] & 0x03U));
    out[1] = static_cast<std::uint8_t>(((value[4] & 0x03U) << 6) |
                                       ((value[5] & 0x03U) << 4) |
                                       ((value[6] & 0x03U) << 2) |
                                       (value[7] & 0x03U));
    for (std::size_t i = 0; i < 8; ++i) {
        out[2 + i] = static_cast<std::uint8_t>(value[i] >> 2);
    }
}

std::uint8_t CalculateChecksum(const std::uint8_t block[128])
{
    std::uint32_t sum = 0;
    for (std::size_t i = 0; i < kBlockSize; ++i) {
        sum += block[i];
    }
    return static_cast<std::uint8_t>((0x100U - (sum & 0xFFU)) & 0xFFU);
}

void BuildBaseBlock(std::uint32_t width,
                    std::uint32_t height,
                    std::uint32_t refreshHz,
                    std::uint8_t out[128])
{
    const Timing timing = MakeCvtRbTiming(width, height, refreshHz);
    int widthMm = 0;
    int heightMm = 0;
    PhysicalSizeMm(width, height, widthMm, heightMm);

    std::memset(out, 0, kBlockSize);

    static const std::uint8_t kHeader[8] = {
        0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00,
    };
    std::memcpy(out, kHeader, sizeof(kHeader));

    /* Manufacturer ID "BEM": B=2, E=5, M=13. */
    const std::uint16_t manufacturer =
        static_cast<std::uint16_t>((2U << 10) | (5U << 5) | 13U);
    out[8] = static_cast<std::uint8_t>(manufacturer & 0xFFU);
    out[9] = static_cast<std::uint8_t>((manufacturer >> 8) & 0xFFU);

    out[10] = 0x01; /* product code, little endian */
    out[11] = 0x00;
    out[12] = 0x01; /* serial number */
    out[13] = 0x00;
    out[14] = 0x00;
    out[15] = 0x00;
    out[16] = 1;    /* week of manufacture */
    out[17] = 35;   /* year 2025 - 1990 */

    out[18] = 1;    /* EDID major version */
    out[19] = 4;    /* EDID minor version */

    /* Digital input, 8 bits per primary colour, DisplayPort interface. */
    out[20] = 0xA5;
    out[21] = static_cast<std::uint8_t>(std::max(1, std::min((widthMm + 5) / 10, 255)));
    out[22] = static_cast<std::uint8_t>(std::max(1, std::min((heightMm + 5) / 10, 255)));
    out[23] = 120;  /* gamma 2.2 */
    /* sRGB default colour space plus preferred timing mode. */
    out[24] = 0x06;

    WriteChromaticity(out + 25);

    /* Established and standard timings are intentionally unused. */
    for (std::size_t i = 0; i < 8; ++i) {
        out[38 + i * 2] = 0x01;
        out[39 + i * 2] = 0x01;
    }

    WriteDetailedTiming(out + 54, timing, widthMm, heightMm);
    WriteRangeLimits(out + 72, timing, refreshHz);
    WriteMonitorName(out + 90);
    WriteDummyDescriptor(out + 108);

    out[126] = 1; /* one CEA-861 extension block */
    out[127] = CalculateChecksum(out);
}

void BuildCeaExtension(std::uint8_t out[128])
{
    std::memset(out, 0, kBlockSize);

    out[0] = 0x02; /* CEA-861 extension tag */
    out[1] = 0x03; /* revision */
    out[2] = 0x04; /* DTD offset: directly after the four-byte header */
    out[3] = 0x00; /* no data block collection, no native-extension flag */

    struct Mode {
        std::uint32_t width;
        std::uint32_t height;
        std::uint32_t refreshHz;
    };
    static const Mode kExtensionModes[4] = {
        {1920, 1080, 60},
        {3840, 2160, 60},
        {2560, 1440, 165},
        {1920, 1080, 200},
    };

    for (std::size_t i = 0; i < 4; ++i) {
        const Mode& mode = kExtensionModes[i];
        const Timing timing = MakeCvtRbTiming(mode.width, mode.height, mode.refreshHz);
        int widthMm = 0;
        int heightMm = 0;
        PhysicalSizeMm(mode.width, mode.height, widthMm, heightMm);
        WriteDetailedTiming(out + 4 + i * 18, timing, widthMm, heightMm);
    }

    out[127] = CalculateChecksum(out);
}

} /* namespace */

bool VerifyEdidBlock128(const std::uint8_t block[128])
{
    if (block == nullptr) {
        return false;
    }
    std::uint32_t sum = 0;
    for (std::size_t i = 0; i < kBlockSize; ++i) {
        sum += block[i];
    }
    return (sum & 0xFFU) == 0;
}

bool BuildEdid256(std::uint32_t width,
                  std::uint32_t height,
                  std::uint32_t refreshHz,
                  std::uint8_t outEdid[256])
{
    if (outEdid == nullptr || width == 0 || height == 0 ||
        width > 0x0FFFU || height > 0x0FFFU ||
        refreshHz == 0 || refreshHz > 1000) {
        return false;
    }

    std::memset(outEdid, 0, kEdidSize);

    const Timing timing = MakeCvtRbTiming(width, height, refreshHz);
    if (!TimingFitsDtd(timing)) {
        return false;
    }

    std::uint8_t base[kBlockSize]{};
    std::uint8_t extension[kBlockSize]{};
    BuildBaseBlock(width, height, refreshHz, base);
    BuildCeaExtension(extension);

    if (!VerifyEdidBlock128(base) || !VerifyEdidBlock128(extension)) {
        std::memset(outEdid, 0, kEdidSize);
        return false;
    }

    std::memcpy(outEdid, base, kBlockSize);
    std::memcpy(outEdid + kBlockSize, extension, kBlockSize);
    return true;
}

} /* namespace vdd */
} /* namespace beam */
