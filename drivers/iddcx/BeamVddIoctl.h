// SPDX-License-Identifier: MIT OR Apache-2.0
#ifndef BEAM_VDD_IOCTL_H
#define BEAM_VDD_IOCTL_H

#include <stdint.h>
#include <guiddef.h>
#include <winioctl.h>

#ifdef __cplusplus
extern "C" {
#endif

#define BEAM_VDD_MAX_MONITORS 4
#define BEAM_VDD_MAX_MODES    16

/* {8f2e5a7c-3b1d-4c6e-9a2f-7d4b8c1e5a90} */
DEFINE_GUID(GUID_DEVINTERFACE_BEAM_VDD,
            0x8f2e5a7c, 0x3b1d, 0x4c6e,
            0x9a, 0x2f, 0x7d, 0x4b, 0x8c, 0x1e, 0x5a, 0x90);

#pragma pack(push, 1)

typedef struct _BEAM_VDD_MODE {
    uint32_t width;
    uint32_t height;
    uint32_t refreshHz;
} BEAM_VDD_MODE;

typedef struct _BEAM_VDD_ADD_MONITOR_IN {
    uint32_t monitorId;
    BEAM_VDD_MODE mode;
} BEAM_VDD_ADD_MONITOR_IN;

typedef struct _BEAM_VDD_REMOVE_MONITOR_IN {
    uint32_t monitorId;
} BEAM_VDD_REMOVE_MONITOR_IN;

typedef struct _BEAM_VDD_SET_MODES_IN {
    uint32_t monitorId;
    uint32_t modeCount;
    BEAM_VDD_MODE modes[BEAM_VDD_MAX_MODES];
} BEAM_VDD_SET_MODES_IN;

typedef struct _BEAM_VDD_STATUS_OUT {
    uint32_t version;
    uint32_t monitorCount;
    uint32_t maxMonitors;
    uint32_t activeMask;
    BEAM_VDD_MODE currentModes[BEAM_VDD_MAX_MONITORS];
} BEAM_VDD_STATUS_OUT;

#pragma pack(pop)

#ifndef IOCTL_BEAM_VDD_ADD_MONITOR
#define IOCTL_BEAM_VDD_ADD_MONITOR \
    CTL_CODE(FILE_DEVICE_UNKNOWN, 0x800, METHOD_BUFFERED, FILE_ANY_ACCESS)
#endif

#ifndef IOCTL_BEAM_VDD_REMOVE_MONITOR
#define IOCTL_BEAM_VDD_REMOVE_MONITOR \
    CTL_CODE(FILE_DEVICE_UNKNOWN, 0x801, METHOD_BUFFERED, FILE_ANY_ACCESS)
#endif

#ifndef IOCTL_BEAM_VDD_SET_MODES
#define IOCTL_BEAM_VDD_SET_MODES \
    CTL_CODE(FILE_DEVICE_UNKNOWN, 0x802, METHOD_BUFFERED, FILE_ANY_ACCESS)
#endif

#ifndef IOCTL_BEAM_VDD_GET_STATUS
#define IOCTL_BEAM_VDD_GET_STATUS \
    CTL_CODE(FILE_DEVICE_UNKNOWN, 0x803, METHOD_BUFFERED, FILE_ANY_ACCESS)
#endif

#if defined(__cplusplus)
static_assert(sizeof(BEAM_VDD_MODE) == 12, "BEAM_VDD_MODE must be fixed-size");
static_assert(sizeof(BEAM_VDD_ADD_MONITOR_IN) == 16, "ADD_MONITOR input layout changed");
static_assert(sizeof(BEAM_VDD_REMOVE_MONITOR_IN) == 4, "REMOVE_MONITOR input layout changed");
static_assert(sizeof(BEAM_VDD_SET_MODES_IN) == 200, "SET_MODES input layout changed");
static_assert(sizeof(BEAM_VDD_STATUS_OUT) == 64, "STATUS output layout changed");
#endif

#ifdef __cplusplus
}
#endif

#endif /* BEAM_VDD_IOCTL_H */
