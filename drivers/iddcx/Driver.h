// SPDX-License-Identifier: MIT OR Apache-2.0
#ifndef BEAM_VDD_DRIVER_H
#define BEAM_VDD_DRIVER_H

#include <windows.h>
#include <wdf.h>
#include <iddcx.h>

#include <cstdint>

#include "BeamVddIoctl.h"

struct BeamDeviceState;
struct BeamMonitorState;

typedef struct _BEAM_DEVICE_CONTEXT {
    WDFDEVICE Device;
    IDDCX_ADAPTER Adapter;
    BeamDeviceState* State;
} BEAM_DEVICE_CONTEXT, *PBEAM_DEVICE_CONTEXT;

WDF_DECLARE_CONTEXT_TYPE_WITH_NAME(BEAM_DEVICE_CONTEXT, BeamDeviceGetContext)

typedef struct _BEAM_ADAPTER_CONTEXT {
    WDFDEVICE Device;
    BeamDeviceState* DeviceState;
} BEAM_ADAPTER_CONTEXT, *PBEAM_ADAPTER_CONTEXT;

WDF_DECLARE_CONTEXT_TYPE_WITH_NAME(BEAM_ADAPTER_CONTEXT, BeamAdapterGetContext)

typedef struct _BEAM_MONITOR_CONTEXT {
    IDDCX_MONITOR Monitor;
    WDFDEVICE Device;
    BeamMonitorState* State;
} BEAM_MONITOR_CONTEXT, *PBEAM_MONITOR_CONTEXT;

WDF_DECLARE_CONTEXT_TYPE_WITH_NAME(BEAM_MONITOR_CONTEXT, BeamMonitorGetContext)

extern "C" NTSTATUS DriverEntry(_In_ PDRIVER_OBJECT DriverObject,
                                _In_ PUNICODE_STRING RegistryPath);

#endif /* BEAM_VDD_DRIVER_H */
