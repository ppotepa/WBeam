#pragma once

// The interface is private to the WayBeam adapter. Each file handle owns at
// most one output. Closing the handle also releases the connector after a crash.
namespace waybeam {
inline constexpr GUID control = {0xdc271a7e,0xeca5,0x492b,{0xa5,0xf2,0xdf,0x75,0xba,0x49,0x4c,0x14}};
inline constexpr DWORD create = CTL_CODE(FILE_DEVICE_UNKNOWN, 0x810, METHOD_BUFFERED, FILE_WRITE_DATA);
inline constexpr DWORD probe = CTL_CODE(FILE_DEVICE_UNKNOWN, 0x811, METHOD_BUFFERED, FILE_READ_DATA);
inline constexpr DWORD version = 1;
inline constexpr unsigned slots = 4;
struct Mode {
    UINT width, height, hz;
    bool valid() const {
        return width >= 320 && width <= 4096 && !(width % 2) &&
               height >= 320 && height <= 4096 && !(height % 2) &&
               (hz == 60 || hz == 90 || hz == 120);
    }
};
struct Target { LUID adapter; UINT id; };
static_assert(sizeof(Mode) == 12 && sizeof(Target) == 12);
}
