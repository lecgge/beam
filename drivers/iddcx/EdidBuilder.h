// SPDX-License-Identifier: MIT OR Apache-2.0
#ifndef BEAM_VDD_EDID_BUILDER_H
#define BEAM_VDD_EDID_BUILDER_H

#include <cstdint>

namespace beam {
namespace vdd {

/*
 * Builds a 256-byte EDID image consisting of:
 *   bytes   0..127 : VESA EDID 1.4 base block
 *   bytes 128..255 : CEA-861 extension block (including four DTDs)
 *
 * The preferred timing in the base block is generated from width, height and
 * refreshHz using CVT reduced blanking.  The extension block always carries
 * the four additional modes 1080p60, 2160p60, 1440p165 and 1080p200.
 *
 * Returns false for invalid arguments or if the resulting image fails the
 * checksum verification.
 */
bool BuildEdid256(std::uint32_t width,
                  std::uint32_t height,
                  std::uint32_t refreshHz,
                  std::uint8_t outEdid[256]);

/* Returns true when all 128 bytes sum to zero modulo 256. */
bool VerifyEdidBlock128(const std::uint8_t block[128]);

} /* namespace vdd */
} /* namespace beam */

#endif /* BEAM_VDD_EDID_BUILDER_H */
