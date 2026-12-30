#pragma once

namespace waybeam {

struct FileState { bool closing; };

enum class Claim { available, closing, busy, full };

// The driver holds its device lock while it checks, assigns or retires slots.
template <typename Owner, typename Monitor, unsigned Count>
struct Connectors {
    struct Slot { Owner owner; Monitor monitor; } slots[Count];

    Claim find_slot(Owner owner, const FileState& file, unsigned& index) const {
        if (file.closing) return Claim::closing;
        index = Count;
        for (unsigned i = 0; i < Count; ++i) {
            if (slots[i].owner == owner) return Claim::busy;
            if (!slots[i].monitor && index == Count) index = i;
        }
        return index == Count ? Claim::full : Claim::available;
    }

    void begin_cleanup(Owner owner, FileState& file) {
        file.closing = true;
        for (auto& slot : slots) {
            if (slot.owner == owner) slot.owner = {};
        }
    }

    template <typename Depart>
    bool retire(Depart depart) {
        bool pending = false;
        for (auto& slot : slots) {
            if (slot.owner || !slot.monitor) continue;
            if (depart(slot.monitor)) slot = {};
            else pending = true;
        }
        return pending;
    }
};

}
