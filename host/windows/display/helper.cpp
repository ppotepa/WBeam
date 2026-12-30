#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <winioctl.h>
#include <cfgmgr32.h>
#include <cstdio>
#include <cwchar>
#include <vector>
#include "protocol.h"
#include "connectors.h"

using waybeam::Target;

static HANDLE open_adapter() {
    GUID id = waybeam::control;
    ULONG chars = 0;
    if (CM_Get_Device_Interface_List_SizeW(&chars, &id, nullptr, CM_GET_DEVICE_INTERFACE_LIST_PRESENT)
        != CR_SUCCESS || chars < 2) return INVALID_HANDLE_VALUE;
    std::vector<wchar_t> paths(chars);
    if (CM_Get_Device_Interface_ListW(&id, nullptr, paths.data(), chars,
        CM_GET_DEVICE_INTERFACE_LIST_PRESENT) != CR_SUCCESS || !paths[0]) return INVALID_HANDLE_VALUE;
    return CreateFileW(paths.data(), GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
                       nullptr, OPEN_EXISTING, 0, nullptr);
}

static bool same(LUID a, LUID b) {
    return a.HighPart == b.HighPart && a.LowPart == b.LowPart;
}

static bool same(Target a, Target b) {
    return a.id == b.id && same(a.adapter, b.adapter);
}

// The IddCx connector index is not a Windows target id. Match the precise
// adapter/target returned by arrival, and reject a clone of another display.
static const DISPLAYCONFIG_PATH_INFO* select_path(
    const std::vector<DISPLAYCONFIG_PATH_INFO>& paths, Target t) {
    for (const auto& p : paths) {
        if (!(p.flags & DISPLAYCONFIG_PATH_ACTIVE) || !p.targetInfo.targetAvailable ||
            !same(Target{p.targetInfo.adapterId, p.targetInfo.id}, t)) continue;
        for (const auto& other : paths) {
            if (&other != &p && (other.flags & DISPLAYCONFIG_PATH_ACTIVE) &&
                other.sourceInfo.id == p.sourceInfo.id &&
                same(other.sourceInfo.adapterId, p.sourceInfo.adapterId)) return nullptr;
        }
        return &p;
    }
    return nullptr;
}

struct Search { const wchar_t* name; HMONITOR handle; };

static BOOL CALLBACK find_monitor(HMONITOR monitor, HDC, LPRECT, LPARAM param) {
    auto& search = *reinterpret_cast<Search*>(param);
    MONITORINFOEXW info{};
    info.cbSize = sizeof(info);
    if (GetMonitorInfoW(monitor, &info) && _wcsicmp(info.szDevice, search.name) == 0) {
        search.handle = monitor;
        return FALSE;
    }
    return TRUE;
}

static bool active_paths(std::vector<DISPLAYCONFIG_PATH_INFO>& paths) {
    std::vector<DISPLAYCONFIG_MODE_INFO> modes;
    for (int attempt = 0; attempt < 3; ++attempt) {
        UINT path_count = 0, mode_count = 0;
        if (GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &path_count, &mode_count) != ERROR_SUCCESS)
            return false;
        paths.resize(path_count);
        modes.resize(mode_count);
        const auto result = QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &path_count, paths.data(), &mode_count,
                                               modes.data(), nullptr);
        if (result == ERROR_INSUFFICIENT_BUFFER) continue;
        if (result != ERROR_SUCCESS) return false;
        paths.resize(path_count);
        return true;
    }
    return false;
}

struct Output {
    HMONITOR monitor;
    Target source;
    DISPLAYCONFIG_ROTATION rotation;
};

static bool still_selected(Output initial, Output current) {
    // A half-turn can retain the same source, HMONITOR and resolution.
    return current.monitor && current.monitor == initial.monitor &&
           same(current.source, initial.source) && current.rotation == initial.rotation;
}

static Output resolve(Target target) {
    std::vector<DISPLAYCONFIG_PATH_INFO> paths;
    if (!active_paths(paths)) return {};
    auto* match = select_path(paths, target);
    if (!match) return {};
    const auto rotation = match->targetInfo.rotation;
    if (rotation < DISPLAYCONFIG_ROTATION_IDENTITY || rotation > DISPLAYCONFIG_ROTATION_ROTATE270)
        return {};
    DISPLAYCONFIG_SOURCE_DEVICE_NAME name{};
    name.header.type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
    name.header.size = sizeof(name);
    name.header.adapterId = match->sourceInfo.adapterId;
    name.header.id = match->sourceInfo.id;
    if (DisplayConfigGetDeviceInfo(&name.header) != ERROR_SUCCESS) return {};
    Search search{name.viewGdiDeviceName, nullptr};
    EnumDisplayMonitors(nullptr, nullptr, find_monitor, reinterpret_cast<LPARAM>(&search));
    return {search.handle, {name.header.adapterId, name.header.id}, rotation};
}

static bool parse_mode(const wchar_t* value, waybeam::Mode& mode) {
    mode = {1920, 1080, 60};
    if (!_wcsicmp(value, L"auto")) return true;
    if (wcslen(value) > 9 || wcsspn(value, L"0123456789x") != wcslen(value)) return false;
    wchar_t extra;
    return swscanf_s(value, L"%4ux%4u%c", &mode.width, &mode.height, &extra, 1u) == 2 && mode.valid();
}

static int self_test() {
    waybeam::Mode mode{};
    if (!parse_mode(L"2560x1600", mode) || parse_mode(L"800x601", mode) ||
        parse_mode(L"1920x1080x", mode) || parse_mode(L"9999x9999", mode)) return 1;
    std::vector<DISPLAYCONFIG_PATH_INFO> paths(2);
    Target target{{8, 0}, 42};
    paths[0].flags = paths[1].flags = DISPLAYCONFIG_PATH_ACTIVE;
    paths[1].targetInfo.targetAvailable = TRUE;
    paths[1].targetInfo.id = 42;
    paths[1].targetInfo.adapterId = target.adapter;
    if (select_path(paths, target)) return 1; // Both currently share source 0.
    paths[1].sourceInfo.id = 2;
    if (select_path(paths, target) != &paths[1]) return 1;
    paths[1].targetInfo.targetAvailable = FALSE;
    if (select_path(paths, target)) return 1;
    paths[1].targetInfo.targetAvailable = TRUE;
    paths[1].flags = 0;
    if (select_path(paths, target)) return 1;
    paths[1].flags = DISPLAYCONFIG_PATH_ACTIVE;
    target.adapter.LowPart++;
    if (select_path(paths, target)) return 1;
    const Output original{reinterpret_cast<HMONITOR>(1), {{8, 0}, 2}, DISPLAYCONFIG_ROTATION_IDENTITY};
    if (!still_selected(original, original) || still_selected(original, {}) ||
        still_selected(original, {reinterpret_cast<HMONITOR>(2), original.source, original.rotation}) ||
        still_selected(original, {original.monitor, {{8, 0}, 3}, original.rotation}) ||
        still_selected(original, {original.monitor, original.source, DISPLAYCONFIG_ROTATION_ROTATE180}))
        return 1;
    puts("PASS mode validation, exact active target selection, clone rejection and rotation watchdog");

    waybeam::Connectors<unsigned, unsigned, 1> connectors{};
    waybeam::FileState closing{}, current{};
    unsigned slot;
    if (connectors.find_slot(1, closing, slot) != waybeam::Claim::available || slot != 0) return 1;
    connectors.slots[slot] = {1, 42};
    if (connectors.find_slot(1, closing, slot) != waybeam::Claim::busy) return 1;
    connectors.begin_cleanup(1, closing);
    if (connectors.find_slot(1, closing, slot) != waybeam::Claim::closing ||
        !connectors.retire([](unsigned) { return false; }) ||
        connectors.find_slot(2, current, slot) != waybeam::Claim::full ||
        connectors.retire([](unsigned monitor) { return monitor == 42; }) ||
        connectors.find_slot(2, current, slot) != waybeam::Claim::available) return 1;
    waybeam::FileState interrupted{};
    connectors.begin_cleanup(3, interrupted);
    if (connectors.find_slot(3, interrupted, slot) != waybeam::Claim::closing) return 1;
    puts("PASS closing-file rejection, failed departure retention and connector reuse after retry");
    return 0;
}

static int error(const char* reason) {
    std::printf("ERROR %s\n", reason);
    return 1;
}

static bool parent_alive(HANDLE pipe) {
    DWORD pending = 0;
    return PeekNamedPipe(pipe, nullptr, 0, nullptr, &pending, nullptr) && pending == 0;
}

int wmain(int argc, wchar_t** argv) {
    if (argc == 2 && !wcscmp(argv[1], L"--self-test")) return self_test();
    const bool check = argc == 2 && !wcscmp(argv[1], L"--probe");
    waybeam::Mode mode{};
    // Serial labels are accepted for the host interface. The open device
    // handle, never a serial provided by another client, owns the display.
    if (!check && !((argc == 3 || (argc == 5 && !wcscmp(argv[3], L"--serial"))) &&
        !wcscmp(argv[1], L"--create") && parse_mode(argv[2], mode))) {
        return error("expected --probe or --create WIDTHxHEIGHT [--serial NAME]");
    }
    const HANDLE parent = GetStdHandle(STD_INPUT_HANDLE);
    if (!check && GetFileType(parent) != FILE_TYPE_PIPE) return error("start Extend desktop from WayBeam");
    HANDLE device = open_adapter();
    if (device == INVALID_HANDLE_VALUE) return error("WayBeam display driver is unavailable");
    DWORD version = 0, size = 0;
    if (!DeviceIoControl(device, waybeam::probe, nullptr, 0, &version, sizeof(version), &size,
                         nullptr) || size != sizeof(version) || version != waybeam::version) {
        CloseHandle(device);
        return error("WayBeam display driver is not ready or has a different version");
    }
    if (check) {
        CloseHandle(device);
        puts("OK");
        return 0;
    }
    Target target{};
    if (!DeviceIoControl(device, waybeam::create, &mode, sizeof(mode), &target, sizeof(target),
                         &size, nullptr) || size != sizeof(target)) {
        CloseHandle(device);
        return error("display creation failed");
    }
    Output output{};
    for (int i = 0; i < 120 && !output.monitor; ++i) {
        if (!parent_alive(parent)) {
            CloseHandle(device);
            return 0;
        }
        output = resolve(target);
        if (!output.monitor) Sleep(100);
    }
    if (!output.monitor) {
        CloseHandle(device);
        return error("Open Windows Settings > System > Display, retry in WayBeam, and choose Extend desktop to this display for the new WayBeam display while it is connecting.");
    }
    std::printf("READY %llu\n", static_cast<unsigned long long>(reinterpret_cast<UINT_PTR>(output.monitor)));
    std::fflush(stdout);
    // The host owns the write end of this pipe. Stop if it goes away or if the
    // capture handle no longer resolves to this exact extended display.
    int status = 0;
    while (parent_alive(parent)) {
        if (!still_selected(output, resolve(target))) {
            status = 1;
            break;
        }
        Sleep(250);
    }
    CloseHandle(device);
    return status;
}
