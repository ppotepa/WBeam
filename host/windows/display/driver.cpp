// WayBeam user-mode indirect display adapter. The display is scoped to the
// requesting file handle. Only the interactive streamer captures desktop pixels.
#define NOMINMAX
#define WIN32_NO_STATUS
#include <windows.h>
#undef WIN32_NO_STATUS
#include <cstdint>
#include <bugcodes.h>
#include <wudfwdm.h>
#pragma warning(push)
#pragma warning(disable:4324)
#include <wdf.h>
#pragma warning(pop)
#define IDDCX_VERSION_MAJOR 1
#define IDDCX_VERSION_MINOR 4
#include <iddcx.h>
#include <dxgi1_5.h>
#include <wrl/client.h>
#include "protocol.h"
#include "connectors.h"

#pragma comment(lib, "ntdll.lib") // DbgPrintEx in the UMDF entry stub.

using Microsoft::WRL::ComPtr;
using waybeam::FileState;

namespace {
struct Adapter { volatile LONG ready; };
struct Display {
    waybeam::Mode mode;
    IDDCX_SWAPCHAIN chain;
    HANDLE stop, frames, thread;
    LUID gpu;
};
struct Device {
    IDDCX_ADAPTER adapter;
    SRWLOCK lock;
    WDFTIMER departures;
    bool powered;
    waybeam::Connectors<WDFFILEOBJECT, IDDCX_MONITOR, waybeam::slots> outputs;
};
WDF_DECLARE_CONTEXT_TYPE_WITH_NAME(Adapter, adapter_state);
WDF_DECLARE_CONTEXT_TYPE_WITH_NAME(Display, display_state);
WDF_DECLARE_CONTEXT_TYPE_WITH_NAME(Device, device_state);
WDF_DECLARE_CONTEXT_TYPE_WITH_NAME(FileState, file_state);

struct Guard {
    SRWLOCK* lock;
    explicit Guard(SRWLOCK& value) : lock(&value) { AcquireSRWLockExclusive(lock); }
    ~Guard() { ReleaseSRWLockExclusive(lock); }
};

static void drain(Display& d) {
    ComPtr<IDXGIFactory4> factory;
    ComPtr<IDXGIAdapter> gpu;
    ComPtr<ID3D11Device> d3d;
    ComPtr<IDXGIDevice> dxgi;
    if (FAILED(CreateDXGIFactory1(IID_PPV_ARGS(&factory))) ||
        FAILED(factory->EnumAdapterByLuid(d.gpu, IID_PPV_ARGS(&gpu))) ||
        FAILED(D3D11CreateDevice(gpu.Get(), D3D_DRIVER_TYPE_UNKNOWN, nullptr,
            D3D11_CREATE_DEVICE_BGRA_SUPPORT, nullptr, 0, D3D11_SDK_VERSION, &d3d, nullptr, nullptr)) ||
        FAILED(d3d.As(&dxgi))) return;
    IDARG_IN_SWAPCHAINSETDEVICE set{};
    set.pDevice = dxgi.Get();
    if (FAILED(IddCxSwapChainSetDevice(d.chain, &set))) return;
    HANDLE events[]{d.stop, d.frames};
    while (WaitForSingleObject(d.stop, 0) == WAIT_TIMEOUT) {
        IDARG_OUT_RELEASEANDACQUIREBUFFER frame{};
        auto hr = IddCxSwapChainReleaseAndAcquireBuffer(d.chain, &frame);
        if (hr == E_PENDING) {
            if (WaitForMultipleObjects(2, events, FALSE, INFINITE) != WAIT_OBJECT_0 + 1) break;
            continue;
        }
        if (FAILED(hr)) break;
        // The companion captures only the matching HMONITOR via WGC. No
        // shared framebuffer, network code or encoder runs in the driver.
        frame.MetaData.pSurface->Release();
        if (FAILED(IddCxSwapChainFinishedProcessingFrame(d.chain))) break;
    }
}

static DWORD WINAPI run_chain(void* context) {
    auto& d = *static_cast<Display*>(context);
    drain(d);
    WdfObjectDelete(static_cast<WDFOBJECT>(d.chain));
    return 0;
}

static void stop_chain(Display& d) {
    if (d.thread) {
        SetEvent(d.stop);
        WaitForSingleObject(d.thread, INFINITE);
        CloseHandle(d.thread);
        d.thread = nullptr;
    }
    if (d.stop) { CloseHandle(d.stop); d.stop = nullptr; }
}

static NTSTATUS assign(IDDCX_MONITOR monitor, const IDARG_IN_SETSWAPCHAIN* in) {
    auto& d = *display_state(monitor);
    stop_chain(d);
    d.chain = in->hSwapChain;
    d.frames = in->hNextSurfaceAvailable;
    d.gpu = in->RenderAdapterLuid;
    d.stop = CreateEventW(nullptr, TRUE, FALSE, nullptr);
    if (d.stop) d.thread = CreateThread(nullptr, 0, run_chain, &d, 0, nullptr);
    if (!d.thread) {
        stop_chain(d);
        WdfObjectDelete(static_cast<WDFOBJECT>(d.chain));
    }
    return STATUS_SUCCESS;
}

static DISPLAYCONFIG_VIDEO_SIGNAL_INFO signal_for(waybeam::Mode mode, bool target) {
    DISPLAYCONFIG_VIDEO_SIGNAL_INFO s{};
    s.activeSize = s.totalSize = {mode.width, mode.height};
    s.vSyncFreq = {mode.hz, 1};
    s.hSyncFreq = {mode.hz * mode.height, 1};
    s.pixelRate = uint64_t(mode.width) * mode.height * mode.hz;
    s.scanLineOrdering = DISPLAYCONFIG_SCANLINE_ORDERING_PROGRESSIVE;
    s.AdditionalSignalInfo.videoStandard = 255;
    s.AdditionalSignalInfo.vSyncFreqDivider = target ? 1 : 0;
    return s;
}

static NTSTATUS modes(IDDCX_MONITOR monitor, const IDARG_IN_GETDEFAULTDESCRIPTIONMODES* in,
                      IDARG_OUT_GETDEFAULTDESCRIPTIONMODES* out) {
    out->DefaultMonitorModeBufferOutputCount = 1;
    out->PreferredMonitorModeIdx = 0;
    if (in->DefaultMonitorModeBufferInputCount) {
        auto& m = in->pDefaultMonitorModes[0];
        m = {};
        m.Size = sizeof(m);
        m.Origin = IDDCX_MONITOR_MODE_ORIGIN_DRIVER;
        m.MonitorVideoSignalInfo = signal_for(display_state(monitor)->mode, false);
    }
    return STATUS_SUCCESS;
}

static NTSTATUS targets(IDDCX_MONITOR monitor, const IDARG_IN_QUERYTARGETMODES* in,
                        IDARG_OUT_QUERYTARGETMODES* out) {
    out->TargetModeBufferOutputCount = 1;
    if (in->TargetModeBufferInputCount) {
        auto& m = in->pTargetModes[0];
        m = {};
        m.Size = sizeof(m);
        m.TargetVideoSignalInfo.targetVideoSignalInfo = signal_for(display_state(monitor)->mode, true);
    }
    return STATUS_SUCCESS;
}

static NTSTATUS attach(Device& dev, WDFFILEOBJECT owner, waybeam::Mode mode, waybeam::Target& target) {
    Guard guard(dev.lock);
    if (!dev.powered || !dev.adapter || !InterlockedCompareExchange(&adapter_state(dev.adapter)->ready, 0, 0)) {
        return STATUS_DEVICE_NOT_READY;
    }
    unsigned slot;
    switch (dev.outputs.find_slot(owner, *file_state(owner), slot)) {
        case waybeam::Claim::closing: return STATUS_FILE_CLOSED;
        case waybeam::Claim::busy: return STATUS_DEVICE_BUSY;
        case waybeam::Claim::full: return STATUS_INSUFFICIENT_RESOURCES;
        case waybeam::Claim::available: break;
    }
    IDDCX_MONITOR_INFO info{};
    info.Size = sizeof(info);
    info.MonitorType = DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HDMI;
    info.ConnectorIndex = slot;
    info.MonitorDescription.Size = sizeof(info.MonitorDescription);
    info.MonitorDescription.Type = IDDCX_MONITOR_DESCRIPTION_TYPE_EDID;
    info.MonitorContainerId = waybeam::control;
    info.MonitorContainerId.Data1 += slot + 1;
    WDF_OBJECT_ATTRIBUTES attr;
    WDF_OBJECT_ATTRIBUTES_INIT_CONTEXT_TYPE(&attr, Display);
    attr.EvtCleanupCallback = [](WDFOBJECT object) { stop_chain(*display_state(object)); };
    IDARG_IN_MONITORCREATE input{};
    input.ObjectAttributes = &attr;
    input.pMonitorInfo = &info;
    IDARG_OUT_MONITORCREATE result{};
    NTSTATUS status = IddCxMonitorCreate(dev.adapter, &input, &result);
    if (!NT_SUCCESS(status)) return status;
    display_state(result.MonitorObject)->mode = mode;
    IDARG_OUT_MONITORARRIVAL arrival{};
    status = IddCxMonitorArrival(result.MonitorObject, &arrival);
    if (!NT_SUCCESS(status)) {
        WdfObjectDelete(static_cast<WDFOBJECT>(result.MonitorObject));
        return status;
    }
    dev.outputs.slots[slot] = {owner, result.MonitorObject};
    target = {arrival.OsAdapterLuid, arrival.OsTargetId};
    return STATUS_SUCCESS;
}

// Retain the monitor and its connector on failure. A new owner can claim the
// connector only after IddCx has accepted the departure.
static void depart_closed_files(Device& dev) {
    if (dev.powered && dev.outputs.retire([](IDDCX_MONITOR monitor) {
        return NT_SUCCESS(IddCxMonitorDeparture(monitor));
    })) {
        WdfTimerStart(dev.departures, WDF_REL_TIMEOUT_IN_MS(1000));
    }
}

static void retry_departures(WDFTIMER timer) {
    auto& dev = *device_state(WdfTimerGetParentObject(timer));
    Guard guard(dev.lock);
    depart_closed_files(dev);
}

static void release(WDFFILEOBJECT owner) {
    auto& dev = *device_state(WdfFileObjectGetDevice(owner));
    Guard guard(dev.lock);
    dev.outputs.begin_cleanup(owner, *file_state(owner));
    depart_closed_files(dev);
}

static void control(WDFDEVICE device, WDFREQUEST request, size_t output, size_t input, ULONG code) {
    auto& dev = *device_state(device);
    WDFFILEOBJECT owner = WdfRequestGetFileObject(request);
    if (!owner) {
        WdfRequestComplete(request, STATUS_DEVICE_NOT_READY);
        return;
    }
    void* buffer = nullptr;
    NTSTATUS status = STATUS_INVALID_DEVICE_REQUEST;
    size_t written = 0;
    if (code == waybeam::probe && output == sizeof(DWORD) && input == 0) {
        Guard guard(dev.lock);
        status = dev.powered && dev.adapter && InterlockedCompareExchange(&adapter_state(dev.adapter)->ready, 0, 0)
            ? WdfRequestRetrieveOutputBuffer(request, sizeof(DWORD), &buffer, nullptr)
            : STATUS_DEVICE_NOT_READY;
        if (NT_SUCCESS(status)) {
            *static_cast<DWORD*>(buffer) = waybeam::version;
            written = sizeof(DWORD);
        }
    } else if (code == waybeam::create && input == sizeof(waybeam::Mode) && output == sizeof(waybeam::Target)) {
        status = WdfRequestRetrieveInputBuffer(request, sizeof(waybeam::Mode), &buffer, nullptr);
        if (NT_SUCCESS(status)) {
            const auto mode = *static_cast<const waybeam::Mode*>(buffer);
            status = mode.valid() ? WdfRequestRetrieveOutputBuffer(request, sizeof(waybeam::Target), &buffer, nullptr)
                                  : STATUS_INVALID_PARAMETER;
            if (NT_SUCCESS(status)) {
                status = attach(dev, owner, mode, *static_cast<waybeam::Target*>(buffer));
                if (NT_SUCCESS(status)) written = sizeof(waybeam::Target);
            }
        }
    }
    WdfRequestCompleteWithInformation(request, status, written);
}

static NTSTATUS power_on(WDFDEVICE device, WDF_POWER_DEVICE_STATE) {
    auto& dev = *device_state(device);
    Guard guard(dev.lock);
    if (dev.adapter) {
        dev.powered = true;
        depart_closed_files(dev);
        return STATUS_SUCCESS;
    }
    IDDCX_ADAPTER_CAPS caps{};
    caps.Size = sizeof(caps);
    caps.MaxMonitorsSupported = waybeam::slots;
    auto& diag = caps.EndPointDiagnostics;
    diag.Size = sizeof(diag);
    diag.GammaSupport = IDDCX_FEATURE_IMPLEMENTATION_NONE;
    diag.TransmissionType = IDDCX_TRANSMISSION_TYPE_WIRED_OTHER;
    diag.pEndPointFriendlyName = L"WayBeam";
    diag.pEndPointManufacturerName = L"WayBeam";
    diag.pEndPointModelName = L"Android display";
    IDDCX_ENDPOINT_VERSION version{};
    version.Size = sizeof(version);
    version.MajorVer = 1;
    diag.pFirmwareVersion = diag.pHardwareVersion = &version;
    WDF_OBJECT_ATTRIBUTES attr;
    WDF_OBJECT_ATTRIBUTES_INIT_CONTEXT_TYPE(&attr, Adapter);
    IDARG_IN_ADAPTER_INIT in{};
    in.pCaps = &caps;
    in.WdfDevice = device;
    in.ObjectAttributes = &attr;
    IDARG_OUT_ADAPTER_INIT out{};
    auto status = IddCxAdapterInitAsync(&in, &out);
    if (NT_SUCCESS(status)) {
        dev.adapter = out.AdapterObject;
        dev.powered = true;
    }
    return status;
}

static NTSTATUS power_off(WDFDEVICE device, WDF_POWER_DEVICE_STATE) {
    auto& dev = *device_state(device);
    {
        Guard guard(dev.lock);
        dev.powered = false;
    }
    WdfTimerStop(dev.departures, TRUE);
    return STATUS_SUCCESS;
}

static NTSTATUS add_device(WDFDRIVER, PWDFDEVICE_INIT init) {
    WDF_PNPPOWER_EVENT_CALLBACKS power;
    WDF_PNPPOWER_EVENT_CALLBACKS_INIT(&power);
    power.EvtDeviceD0Entry = power_on;
    power.EvtDeviceD0Exit = power_off;
    WdfDeviceInitSetPnpPowerEventCallbacks(init, &power);
    WDF_FILEOBJECT_CONFIG files;
    WDF_FILEOBJECT_CONFIG_INIT(&files, nullptr, nullptr, release);
    WDF_OBJECT_ATTRIBUTES file_attributes;
    WDF_OBJECT_ATTRIBUTES_INIT_CONTEXT_TYPE(&file_attributes, FileState);
    file_attributes.SynchronizationScope = WdfSynchronizationScopeNone;
    file_attributes.ExecutionLevel = WdfExecutionLevelPassive;
    WdfDeviceInitSetFileObjectConfig(init, &files, &file_attributes);
    IDD_CX_CLIENT_CONFIG callbacks;
    IDD_CX_CLIENT_CONFIG_INIT(&callbacks);
    callbacks.EvtIddCxDeviceIoControl = control;
    callbacks.EvtIddCxAdapterInitFinished = [](IDDCX_ADAPTER adapter,
        const IDARG_IN_ADAPTER_INIT_FINISHED* in) -> NTSTATUS {
        if (NT_SUCCESS(in->AdapterInitStatus)) InterlockedExchange(&adapter_state(adapter)->ready, 1);
        return STATUS_SUCCESS;
    };
    callbacks.EvtIddCxAdapterCommitModes = [](IDDCX_ADAPTER, const IDARG_IN_COMMITMODES*) -> NTSTATUS {
        return STATUS_SUCCESS;
    };
    callbacks.EvtIddCxParseMonitorDescription = [](const IDARG_IN_PARSEMONITORDESCRIPTION*,
        IDARG_OUT_PARSEMONITORDESCRIPTION*) -> NTSTATUS { return STATUS_NOT_SUPPORTED; };
    callbacks.EvtIddCxMonitorGetDefaultDescriptionModes = modes;
    callbacks.EvtIddCxMonitorQueryTargetModes = targets;
    callbacks.EvtIddCxMonitorAssignSwapChain = assign;
    callbacks.EvtIddCxMonitorUnassignSwapChain = [](IDDCX_MONITOR monitor) -> NTSTATUS {
        stop_chain(*display_state(monitor));
        return STATUS_SUCCESS;
    };
    auto status = IddCxDeviceInitConfig(init, &callbacks);
    if (!NT_SUCCESS(status)) return status;
    WDF_OBJECT_ATTRIBUTES attr;
    WDF_OBJECT_ATTRIBUTES_INIT_CONTEXT_TYPE(&attr, Device);
    WDFDEVICE device{};
    status = WdfDeviceCreate(&init, &attr, &device);
    if (!NT_SUCCESS(status)) return status;
    status = IddCxDeviceInitialize(device);
    if (!NT_SUCCESS(status)) return status;
    WDF_TIMER_CONFIG timer;
    WDF_TIMER_CONFIG_INIT(&timer, retry_departures);
    timer.AutomaticSerialization = FALSE;
    WDF_OBJECT_ATTRIBUTES timer_attributes;
    WDF_OBJECT_ATTRIBUTES_INIT(&timer_attributes);
    timer_attributes.ParentObject = device;
    timer_attributes.ExecutionLevel = WdfExecutionLevelPassive;
    status = WdfTimerCreate(&timer, &timer_attributes, &device_state(device)->departures);
    if (!NT_SUCCESS(status)) return status;
    return WdfDeviceCreateDeviceInterface(device, &waybeam::control, nullptr);
}
}

extern "C" NTSTATUS DriverEntry(PDRIVER_OBJECT driver, PUNICODE_STRING registry) {
    WDF_DRIVER_CONFIG config;
    WDF_DRIVER_CONFIG_INIT(&config, add_device);
    return WdfDriverCreate(driver, registry, WDF_NO_OBJECT_ATTRIBUTES, &config, WDF_NO_HANDLE);
}
