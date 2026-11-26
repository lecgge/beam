// SPDX-License-Identifier: MIT OR Apache-2.0
#define INITGUID
#include "Driver.h"
#undef INITGUID

#include "EdidBuilder.h"

#include <algorithm>
#include <atomic>
#include <cmath>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <memory>
#include <mutex>
#include <new>
#include <thread>

namespace {

constexpr UINT kMaxMonitors = BEAM_VDD_MAX_MONITORS;
constexpr UINT kMaxModes = BEAM_VDD_MAX_MODES;

struct BeamDeviceState {
    std::mutex Lock;
    IDDCX_MONITOR Monitors[kMaxMonitors]{};
    UINT32 Count = 0;
};

struct BeamMonitorState {
    std::mutex Lock;
    UINT32 SlotId = 0;
    BEAM_VDD_MODE Preferred{};
    BEAM_VDD_MODE Modes[kMaxModes]{};
    UINT32 ModeCount = 0;
    std::uint8_t Edid[256]{};

    IDDCX_SWAPCHAIN SwapChain = nullptr;
    HANDLE StopEvent = nullptr;
    std::thread Worker;
    std::atomic<bool> StopRequested{false};

    void StopSwapChain();
    bool StartSwapChain(IDDCX_SWAPCHAIN swapChain);
    ~BeamMonitorState() { StopSwapChain(); }
};

static void SwapChainConsumer(BeamMonitorState* state, IDDCX_SWAPCHAIN swapChain);

void BeamMonitorState::StopSwapChain()
{
    std::lock_guard<std::mutex> guard(Lock);
    StopRequested.store(true, std::memory_order_release);
    if (StopEvent != nullptr) {
        SetEvent(StopEvent);
    }
    if (Worker.joinable()) {
        Worker.join();
    }
    if (StopEvent != nullptr) {
        CloseHandle(StopEvent);
        StopEvent = nullptr;
    }
    SwapChain = nullptr;
}

bool BeamMonitorState::StartSwapChain(IDDCX_SWAPCHAIN swapChain)
{
    if (swapChain == nullptr) {
        return false;
    }

    StopSwapChain();

    std::lock_guard<std::mutex> guard(Lock);
    StopRequested.store(false, std::memory_order_release);
    StopEvent = CreateEventW(nullptr, FALSE, FALSE, nullptr);
    if (StopEvent == nullptr) {
        return false;
    }
    SwapChain = swapChain;

    try {
        Worker = std::thread(SwapChainConsumer, this, swapChain);
    } catch (...) {
        CloseHandle(StopEvent);
        StopEvent = nullptr;
        SwapChain = nullptr;
        return false;
    }
    return true;
}

void SwapChainConsumer(BeamMonitorState* state, IDDCX_SWAPCHAIN swapChain)
{
    while (!state->StopRequested.load(std::memory_order_acquire)) {
        IDDCX_SWAPCHAIN_FRAME_BUFFER frameBuffer{};
        frameBuffer.Size = sizeof(frameBuffer);
        const NTSTATUS status =
            IddCxSwapChainReleaseAndAcquireBuffer(swapChain, &frameBuffer);

        if (NT_SUCCESS(status)) {
            IddCxSwapChainFinishedProcessingFrame(swapChain);
        } else {
            /*
             * The Indirection API owns frame pacing.  A short wait avoids a
             * busy loop while the next frame is not yet available.
             */
            WaitForSingleObject(state->StopEvent, 4);
        }
    }
}

IDDCX_MONITOR_MODE MakeMonitorMode(UINT32 width, UINT32 height, UINT32 refreshHz)
{
    IDDCX_MONITOR_MODE mode{};
    mode.Size = sizeof(mode);
    mode.Origin = IDDCX_MONITOR_MODE_ORIGIN_DRIVER;
    mode.ActiveWidth = width;
    mode.ActiveHeight = height;
    mode.VSyncFreq = refreshHz;

    const double refresh = static_cast<double>(refreshHz);
    const double denominator = 1.0 - 0.00046 * refresh;
    double verticalBlank = 8.0;
    if (denominator > 0.0) {
        verticalBlank = std::ceil((0.00046 * refresh * static_cast<double>(height)) /
                                      denominator - 1.0e-9);
    }
    verticalBlank = std::max(verticalBlank, 8.0);

    const UINT64 hTotal = static_cast<UINT64>(width) + 160ULL;
    const UINT64 vTotal = static_cast<UINT64>(height) +
                          static_cast<UINT64>(verticalBlank);
    const UINT64 pixelRate = hTotal * vTotal * refreshHz;

    mode.PixelRate = static_cast<UINT32>(pixelRate);
    mode.HSyncFreq = static_cast<UINT32>(pixelRate / hTotal);
    mode.Flags = IDDCX_MONITOR_MODE_FLAG_NONE;
    return mode;
}

IDDCX_MONITOR_MODE g_DefaultModes[6]{};
IDDCX_TARGET_MODE g_TargetModes[6]{};
std::once_flag g_ModeInitOnce;

void InitializeModeTables()
{
    std::call_once(g_ModeInitOnce, []() {
        const struct {
            UINT32 width;
            UINT32 height;
            UINT32 refreshHz;
        } modes[6] = {
            {1920, 1080, 60},
            {1920, 1080, 120},
            {1920, 1080, 200},
            {2560, 1440, 60},
            {2560, 1440, 165},
            {3840, 2160, 60},
        };

        for (std::size_t i = 0; i < 6; ++i) {
            g_DefaultModes[i] = MakeMonitorMode(modes[i].width,
                                               modes[i].height,
                                               modes[i].refreshHz);
            g_TargetModes[i] = {};
            g_TargetModes[i].Size = sizeof(IDDCX_TARGET_MODE);
            g_TargetModes[i].Flags = IDDCX_TARGET_MODE_FLAG_NONE;
            g_TargetModes[i].TargetVideoMode = g_DefaultModes[i];
        }
    });
}

bool IsValidMode(const BEAM_VDD_MODE& mode)
{
    return mode.width >= 320 && mode.width <= 0x0FFF &&
           mode.height >= 200 && mode.height <= 0x0FFF &&
           mode.refreshHz >= 1 && mode.refreshHz <= 1000;
}

static NTSTATUS EvtDeviceAdd(WDFDRIVER Driver, PWDFDEVICE_INIT DeviceInit);
static NTSTATUS EvtDeviceD0Entry(WDFDEVICE Device,
                                 WDF_POWER_DEVICE_STATE PreviousState);
static VOID EvtDeviceCleanup(WDFOBJECT Object);
static VOID EvtAdapterInitFinished(
    IDDCX_ADAPTER Adapter,
    const IDDCX_ADAPTER_INIT_FINISHED* InitFinished);
static VOID EvtIoDeviceControl(WDFQUEUE Queue,
                               WDFREQUEST Request,
                               size_t OutputBufferLength,
                               size_t InputBufferLength,
                               ULONG IoControlCode);
static NTSTATUS EvtParseMonitorDescription(
    IDDCX_MONITOR Monitor,
    const IDDCX_MONITOR_DESCRIPTION* MonitorDescription,
    IDDCX_MONITOR_DESCRIPTION_PARSE_RESULT* ParseResult);
static NTSTATUS EvtMonitorGetDefaultDescriptionModes(
    IDDCX_MONITOR Monitor,
    IDDCX_MONITOR_MODE_ORIGIN Origin,
    IDDCX_MONITOR_MODE** Modes,
    UINT* ModeCount);
static NTSTATUS EvtMonitorQueryTargetModes(
    IDDCX_MONITOR Monitor,
    const IDDCX_MONITOR_QUERY_TARGET_MODES* InArgs,
    IDDCX_MONITOR_QUERY_TARGET_MODES_OUT* OutArgs);
static NTSTATUS EvtMonitorAssignSwapChain(
    IDDCX_MONITOR Monitor,
    const IDDCX_SWAPCHAIN_ASSIGNMENT* Assignment);
static VOID EvtMonitorUnassignSwapChain(IDDCX_MONITOR Monitor);
static VOID EvtMonitorCleanup(WDFOBJECT Object);

void FillStatus(BeamDeviceState* state, BEAM_VDD_STATUS_OUT* output)
{
    std::memset(output, 0, sizeof(*output));
    output->version = 1;
    output->maxMonitors = kMaxMonitors;

    std::lock_guard<std::mutex> guard(state->Lock);
    for (UINT i = 0; i < kMaxMonitors; ++i) {
        if (state->Monitors[i] == nullptr) {
            continue;
        }
        PBEAM_MONITOR_CONTEXT monitorContext =
            BeamMonitorGetContext(state->Monitors[i]);
        if (monitorContext == nullptr || monitorContext->State == nullptr) {
            continue;
        }
        std::lock_guard<std::mutex> monitorGuard(monitorContext->State->Lock);
        output->currentModes[i] = monitorContext->State->Preferred;
        output->activeMask |= (1U << i);
        ++output->monitorCount;
    }
}

void CompleteWithStatus(WDFREQUEST request,
                        NTSTATUS status,
                        BeamDeviceState* state,
                        size_t outputBufferLength)
{
    size_t information = 0;
    if (NT_SUCCESS(status) && state != nullptr &&
        outputBufferLength >= sizeof(BEAM_VDD_STATUS_OUT)) {
        PVOID outputRaw = nullptr;
        size_t outputLength = 0;
        if (NT_SUCCESS(WdfRequestRetrieveOutputBuffer(
                request, sizeof(BEAM_VDD_STATUS_OUT), &outputRaw, &outputLength))) {
            FillStatus(state, static_cast<BEAM_VDD_STATUS_OUT*>(outputRaw));
            information = sizeof(BEAM_VDD_STATUS_OUT);
        }
    }
    WdfRequestCompleteWithInformation(request, status, information);
}

NTSTATUS CreateVirtualMonitor(IDDCX_ADAPTER adapter,
                              WDFDEVICE device,
                              BeamDeviceState* state,
                              UINT32 slotId,
                              const BEAM_VDD_MODE& preferred,
                              const BEAM_VDD_MODE* modes,
                              UINT32 modeCount)
{
    if (adapter == nullptr || device == nullptr || state == nullptr ||
        slotId >= kMaxMonitors || !IsValidMode(preferred) ||
        modeCount == 0 || modeCount > kMaxModes || modes == nullptr) {
        return STATUS_INVALID_PARAMETER;
    }
    for (UINT32 i = 0; i < modeCount; ++i) {
        if (!IsValidMode(modes[i])) {
            return STATUS_INVALID_PARAMETER;
        }
    }

    std::lock_guard<std::mutex> guard(state->Lock);
    if (state->Monitors[slotId] != nullptr) {
        return STATUS_ALREADY_REGISTERED;
    }

    std::unique_ptr<BeamMonitorState> monitorState(new (std::nothrow) BeamMonitorState);
    if (!monitorState) {
        return STATUS_INSUFFICIENT_RESOURCES;
    }

    monitorState->SlotId = slotId;
    monitorState->Preferred = preferred;
    monitorState->ModeCount = modeCount;
    for (UINT32 i = 0; i < modeCount; ++i) {
        monitorState->Modes[i] = modes[i];
    }

    if (!beam::vdd::BuildEdid256(preferred.width,
                                 preferred.height,
                                 preferred.refreshHz,
                                 monitorState->Edid)) {
        return STATUS_INVALID_PARAMETER;
    }

    IDDCX_MONITOR_INFO monitorInfo{};
    monitorInfo.Size = sizeof(monitorInfo);
    monitorInfo.MonitorType = IDDCX_MONITOR_TYPE_VIRTUAL;
    monitorInfo.ConnectorIndex = slotId;
    monitorInfo.MonitorDescription.Size = sizeof(monitorInfo.MonitorDescription);
    monitorInfo.MonitorDescription.Type = IDDCX_MONITOR_DESCRIPTION_TYPE_EDID;
    monitorInfo.MonitorDescription.DataSize = sizeof(monitorState->Edid);
    monitorInfo.MonitorDescription.pData = monitorState->Edid;
    monitorInfo.EvtMonitorParseMonitorDescription = EvtParseMonitorDescription;
    monitorInfo.EvtMonitorGetDefaultDescriptionModes =
        EvtMonitorGetDefaultDescriptionModes;
    monitorInfo.EvtMonitorQueryTargetModes = EvtMonitorQueryTargetModes;
    monitorInfo.EvtMonitorAssignSwapChain = EvtMonitorAssignSwapChain;
    monitorInfo.EvtMonitorUnassignSwapChain = EvtMonitorUnassignSwapChain;

    WDF_OBJECT_ATTRIBUTES attributes;
    WDF_OBJECT_ATTRIBUTES_INIT_CONTEXT_TYPE(&attributes, BEAM_MONITOR_CONTEXT);
    attributes.EvtCleanupCallback = EvtMonitorCleanup;

    IDDCX_MONITOR monitor = nullptr;
    NTSTATUS status = IddCxMonitorCreate(adapter,
                                         &monitorInfo,
                                         &attributes,
                                         &monitor);
    if (!NT_SUCCESS(status)) {
        return status;
    }

    PBEAM_MONITOR_CONTEXT monitorContext = BeamMonitorGetContext(monitor);
    monitorContext->Monitor = monitor;
    monitorContext->Device = device;
    monitorContext->State = monitorState.release();

    status = IddCxMonitorArrival(monitor, nullptr);
    if (!NT_SUCCESS(status)) {
        WdfObjectDelete(monitor);
        return status;
    }

    state->Monitors[slotId] = monitor;
    ++state->Count;
    return STATUS_SUCCESS;
}

NTSTATUS RemoveVirtualMonitor(BeamDeviceState* state, UINT32 slotId)
{
    if (state == nullptr || slotId >= kMaxMonitors) {
        return STATUS_INVALID_PARAMETER;
    }

    IDDCX_MONITOR monitor = nullptr;
    {
        std::lock_guard<std::mutex> guard(state->Lock);
        monitor = state->Monitors[slotId];
        if (monitor == nullptr) {
            return STATUS_NOT_FOUND;
        }
        state->Monitors[slotId] = nullptr;
        if (state->Count > 0) {
            --state->Count;
        }
    }

    (void)IddCxMonitorDeparture(monitor);
    WdfObjectDelete(monitor);
    return STATUS_SUCCESS;
}

VOID EvtDeviceCleanup(WDFOBJECT object)
{
    PBEAM_DEVICE_CONTEXT context = BeamDeviceGetContext((WDFDEVICE)object);
    if (context == nullptr || context->State == nullptr) {
        return;
    }

    {
        std::lock_guard<std::mutex> guard(context->State->Lock);
        for (UINT i = 0; i < kMaxMonitors; ++i) {
            if (context->State->Monitors[i] == nullptr) {
                continue;
            }
            PBEAM_MONITOR_CONTEXT monitorContext =
                BeamMonitorGetContext(context->State->Monitors[i]);
            if (monitorContext != nullptr && monitorContext->State != nullptr) {
                monitorContext->State->StopSwapChain();
            }
        }
    }

    delete context->State;
    context->State = nullptr;
}

VOID EvtMonitorCleanup(WDFOBJECT object)
{
    PBEAM_MONITOR_CONTEXT context = BeamMonitorGetContext((IDDCX_MONITOR)object);
    if (context == nullptr || context->State == nullptr) {
        return;
    }
    delete context->State;
    context->State = nullptr;
}

NTSTATUS EvtDeviceAdd(WDFDRIVER driver, PWDFDEVICE_INIT deviceInit)
{
    UNREFERENCED_PARAMETER(driver);

    NTSTATUS status = IddCxDeviceInitConfig(deviceInit);
    if (!NT_SUCCESS(status)) {
        return status;
    }

    WDF_PNPPOWER_EVENT_CALLBACKS pnpCallbacks;
    WDF_PNPPOWER_EVENT_CALLBACKS_INIT(&pnpCallbacks);
    pnpCallbacks.EvtDeviceD0Entry = EvtDeviceD0Entry;
    WdfDeviceInitSetPnpPowerEventCallbacks(deviceInit, &pnpCallbacks);

    WDF_OBJECT_ATTRIBUTES deviceAttributes;
    WDF_OBJECT_ATTRIBUTES_INIT_CONTEXT_TYPE(&deviceAttributes, BEAM_DEVICE_CONTEXT);
    deviceAttributes.EvtCleanupCallback = EvtDeviceCleanup;

    WDFDEVICE device = nullptr;
    status = WdfDeviceCreate(&deviceInit, &deviceAttributes, &device);
    if (!NT_SUCCESS(status)) {
        return status;
    }

    PBEAM_DEVICE_CONTEXT context = BeamDeviceGetContext(device);
    context->Device = device;
    context->Adapter = nullptr;
    context->State = new (std::nothrow) BeamDeviceState();
    if (context->State == nullptr) {
        WdfObjectDelete(device);
        return STATUS_INSUFFICIENT_RESOURCES;
    }

    status = WdfDeviceCreateDeviceInterface(device,
                                            &GUID_DEVINTERFACE_BEAM_VDD,
                                            nullptr);
    if (!NT_SUCCESS(status)) {
        WdfObjectDelete(device);
        return status;
    }

    WDF_IO_QUEUE_CONFIG queueConfig;
    WDF_IO_QUEUE_CONFIG_INIT_DEFAULT_QUEUE(&queueConfig,
                                           WdfIoQueueDispatchSequential);
    queueConfig.EvtIoDeviceControl = EvtIoDeviceControl;

    WDFQUEUE queue = nullptr;
    status = WdfIoQueueCreate(device,
                              &queueConfig,
                              WDF_NO_OBJECT_ATTRIBUTES,
                              &queue);
    if (!NT_SUCCESS(status)) {
        WdfObjectDelete(device);
        return status;
    }

    return STATUS_SUCCESS;
}

NTSTATUS EvtDeviceD0Entry(WDFDEVICE device, WDF_POWER_DEVICE_STATE previousState)
{
    UNREFERENCED_PARAMETER(previousState);

    PBEAM_DEVICE_CONTEXT context = BeamDeviceGetContext(device);
    if (context == nullptr || context->State == nullptr) {
        return STATUS_INVALID_DEVICE_STATE;
    }
    if (context->Adapter != nullptr) {
        return STATUS_SUCCESS;
    }

    IDDCX_ADAPTER_INIT adapterInit{};
    adapterInit.Size = sizeof(adapterInit);
    adapterInit.WdfDevice = device;
    adapterInit.EvtAdapterInitFinished = EvtAdapterInitFinished;

    WDF_OBJECT_ATTRIBUTES adapterAttributes;
    WDF_OBJECT_ATTRIBUTES_INIT_CONTEXT_TYPE(&adapterAttributes,
                                            BEAM_ADAPTER_CONTEXT);
    adapterAttributes.ParentObject = device;

    IDDCX_ADAPTER adapter = nullptr;
    NTSTATUS status = IddCxAdapterInitAsync(&adapterInit,
                                            &adapterAttributes,
                                            &adapter);
    if (!NT_SUCCESS(status)) {
        return status;
    }

    context->Adapter = adapter;
    PBEAM_ADAPTER_CONTEXT adapterContext = BeamAdapterGetContext(adapter);
    adapterContext->Device = device;
    adapterContext->DeviceState = context->State;
    return STATUS_SUCCESS;
}

VOID EvtAdapterInitFinished(
    IDDCX_ADAPTER adapter,
    const IDDCX_ADAPTER_INIT_FINISHED* initFinished)
{
    UNREFERENCED_PARAMETER(initFinished);

    PBEAM_ADAPTER_CONTEXT adapterContext = BeamAdapterGetContext(adapter);
    if (adapterContext == nullptr || adapterContext->DeviceState == nullptr ||
        adapterContext->Device == nullptr) {
        return;
    }

    static const BEAM_VDD_MODE kDefaultModes[] = {
        {1920, 1080, 60},
        {1920, 1080, 120},
        {1920, 1080, 200},
        {2560, 1440, 60},
        {2560, 1440, 165},
        {3840, 2160, 60},
    };

    (void)CreateVirtualMonitor(adapter,
                               adapterContext->Device,
                               adapterContext->DeviceState,
                               0,
                               kDefaultModes[0],
                               kDefaultModes,
                               ARRAYSIZE(kDefaultModes));
}

NTSTATUS EvtParseMonitorDescription(
    IDDCX_MONITOR monitor,
    const IDDCX_MONITOR_DESCRIPTION* monitorDescription,
    IDDCX_MONITOR_DESCRIPTION_PARSE_RESULT* parseResult)
{
    UNREFERENCED_PARAMETER(monitor);
    UNREFERENCED_PARAMETER(parseResult);

    if (monitorDescription == nullptr) {
        return STATUS_INVALID_PARAMETER;
    }

    if (monitorDescription->Type == IDDCX_MONITOR_DESCRIPTION_TYPE_EDID) {
        if (monitorDescription->pData == nullptr ||
            monitorDescription->DataSize < 128) {
            return STATUS_INVALID_PARAMETER;
        }

        const std::uint8_t* edid =
            reinterpret_cast<const std::uint8_t*>(monitorDescription->pData);
        if (!beam::vdd::VerifyEdidBlock128(edid)) {
            return STATUS_INVALID_PARAMETER;
        }
        if (monitorDescription->DataSize >= 256 &&
            !beam::vdd::VerifyEdidBlock128(edid + 128)) {
            return STATUS_INVALID_PARAMETER;
        }
        return STATUS_SUCCESS;
    }

    if (monitorDescription->Type == IDDCX_MONITOR_DESCRIPTION_TYPE_DISPLAYID) {
        return STATUS_SUCCESS;
    }

    return STATUS_INVALID_PARAMETER;
}

NTSTATUS EvtMonitorGetDefaultDescriptionModes(
    IDDCX_MONITOR monitor,
    IDDCX_MONITOR_MODE_ORIGIN origin,
    IDDCX_MONITOR_MODE** modes,
    UINT* modeCount)
{
    UNREFERENCED_PARAMETER(monitor);
    UNREFERENCED_PARAMETER(origin);

    if (modes == nullptr || modeCount == nullptr) {
        return STATUS_INVALID_PARAMETER;
    }

    InitializeModeTables();
    *modes = g_DefaultModes;
    *modeCount = ARRAYSIZE(g_DefaultModes);
    return STATUS_SUCCESS;
}

NTSTATUS EvtMonitorQueryTargetModes(
    IDDCX_MONITOR monitor,
    const IDDCX_MONITOR_QUERY_TARGET_MODES* inArgs,
    IDDCX_MONITOR_QUERY_TARGET_MODES_OUT* outArgs)
{
    UNREFERENCED_PARAMETER(monitor);
    UNREFERENCED_PARAMETER(inArgs);

    if (outArgs == nullptr) {
        return STATUS_INVALID_PARAMETER;
    }

    InitializeModeTables();
    outArgs->TargetModeCount = ARRAYSIZE(g_TargetModes);
    outArgs->pTargetModes = g_TargetModes;
    return STATUS_SUCCESS;
}

NTSTATUS EvtMonitorAssignSwapChain(
    IDDCX_MONITOR monitor,
    const IDDCX_SWAPCHAIN_ASSIGNMENT* assignment)
{
    if (assignment == nullptr || assignment->SwapChain == nullptr) {
        return STATUS_INVALID_PARAMETER;
    }

    PBEAM_MONITOR_CONTEXT context = BeamMonitorGetContext(monitor);
    if (context == nullptr || context->State == nullptr) {
        return STATUS_INVALID_DEVICE_STATE;
    }

    return context->State->StartSwapChain(assignment->SwapChain)
               ? STATUS_SUCCESS
               : STATUS_INSUFFICIENT_RESOURCES;
}

VOID EvtMonitorUnassignSwapChain(IDDCX_MONITOR monitor)
{
    PBEAM_MONITOR_CONTEXT context = BeamMonitorGetContext(monitor);
    if (context != nullptr && context->State != nullptr) {
        context->State->StopSwapChain();
    }
}

VOID EvtIoDeviceControl(WDFQUEUE queue,
                        WDFREQUEST request,
                        size_t outputBufferLength,
                        size_t inputBufferLength,
                        ULONG ioControlCode)
{
    UNREFERENCED_PARAMETER(inputBufferLength);

    PBEAM_DEVICE_CONTEXT context =
        BeamDeviceGetContext(WdfIoQueueGetDevice(queue));
    if (context == nullptr || context->State == nullptr) {
        WdfRequestComplete(request, STATUS_INVALID_DEVICE_STATE);
        return;
    }

    switch (ioControlCode) {
    case IOCTL_BEAM_VDD_ADD_MONITOR: {
        PVOID inputRaw = nullptr;
        size_t inputLength = 0;
        NTSTATUS status = WdfRequestRetrieveInputBuffer(
            request, sizeof(BEAM_VDD_ADD_MONITOR_IN), &inputRaw, &inputLength);
        if (NT_SUCCESS(status)) {
            const auto* input =
                static_cast<const BEAM_VDD_ADD_MONITOR_IN*>(inputRaw);
            if (input->monitorId >= kMaxMonitors || !IsValidMode(input->mode)) {
                status = STATUS_INVALID_PARAMETER;
            } else {
                status = CreateVirtualMonitor(context->Adapter,
                                              context->Device,
                                              context->State,
                                              input->monitorId,
                                              input->mode,
                                              &input->mode,
                                              1);
            }
        }
        CompleteWithStatus(request, status, context->State, outputBufferLength);
        return;
    }

    case IOCTL_BEAM_VDD_REMOVE_MONITOR: {
        PVOID inputRaw = nullptr;
        size_t inputLength = 0;
        NTSTATUS status = WdfRequestRetrieveInputBuffer(
            request,
            sizeof(BEAM_VDD_REMOVE_MONITOR_IN),
            &inputRaw,
            &inputLength);
        if (NT_SUCCESS(status)) {
            const auto* input =
                static_cast<const BEAM_VDD_REMOVE_MONITOR_IN*>(inputRaw);
            status = RemoveVirtualMonitor(context->State, input->monitorId);
        }
        CompleteWithStatus(request, status, context->State, outputBufferLength);
        return;
    }

    case IOCTL_BEAM_VDD_SET_MODES: {
        PVOID inputRaw = nullptr;
        size_t inputLength = 0;
        NTSTATUS status = WdfRequestRetrieveInputBuffer(
            request, sizeof(BEAM_VDD_SET_MODES_IN), &inputRaw, &inputLength);
        if (NT_SUCCESS(status)) {
            const auto* input =
                static_cast<const BEAM_VDD_SET_MODES_IN*>(inputRaw);
            if (input->monitorId >= kMaxMonitors ||
                input->modeCount == 0 ||
                input->modeCount > kMaxModes) {
                status = STATUS_INVALID_PARAMETER;
            } else {
                for (UINT32 i = 0; i < input->modeCount; ++i) {
                    if (!IsValidMode(input->modes[i])) {
                        status = STATUS_INVALID_PARAMETER;
                        break;
                    }
                }
            }

            if (NT_SUCCESS(status)) {
                status = RemoveVirtualMonitor(context->State, input->monitorId);
                if (NT_SUCCESS(status)) {
                    status = CreateVirtualMonitor(context->Adapter,
                                                  context->Device,
                                                  context->State,
                                                  input->monitorId,
                                                  input->modes[0],
                                                  input->modes,
                                                  input->modeCount);
                }
            }
        }
        CompleteWithStatus(request, status, context->State, outputBufferLength);
        return;
    }

    case IOCTL_BEAM_VDD_GET_STATUS: {
        if (outputBufferLength < sizeof(BEAM_VDD_STATUS_OUT)) {
            WdfRequestCompleteWithInformation(request, STATUS_BUFFER_TOO_SMALL, 0);
            return;
        }

        PVOID outputRaw = nullptr;
        size_t actualOutputLength = 0;
        NTSTATUS status = WdfRequestRetrieveOutputBuffer(
            request,
            sizeof(BEAM_VDD_STATUS_OUT),
            &outputRaw,
            &actualOutputLength);
        if (NT_SUCCESS(status)) {
            auto* output = static_cast<BEAM_VDD_STATUS_OUT*>(outputRaw);
            FillStatus(context->State, output);
            WdfRequestCompleteWithInformation(request,
                                              STATUS_SUCCESS,
                                              sizeof(BEAM_VDD_STATUS_OUT));
        } else {
            WdfRequestComplete(request, status);
        }
        return;
    }

    default:
        WdfRequestComplete(request, STATUS_INVALID_DEVICE_REQUEST);
        return;
    }
}

} /* namespace */

extern "C" NTSTATUS DriverEntry(_In_ PDRIVER_OBJECT driverObject,
                                _In_ PUNICODE_STRING registryPath)
{
    WDF_DRIVER_CONFIG config;
    WDF_DRIVER_CONFIG_INIT(&config, EvtDeviceAdd);
    return WdfDriverCreate(driverObject,
                           registryPath,
                           WDF_NO_OBJECT_ATTRIBUTES,
                           &config,
                           WDF_NO_HANDLE);
}
