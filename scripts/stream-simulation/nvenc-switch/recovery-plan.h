#pragma once
#include <cstdint>

namespace recovery {
enum class Action { none, forced_idr, invalidated, unsupported_idr, exhausted_idr, api_error_idr };
inline const char* label(Action action) {
    switch (action) {
        case Action::none: return "none";
        case Action::forced_idr: return "forced_idr";
        case Action::invalidated: return "invalidated";
        case Action::unsupported_idr: return "unsupported_idr";
        case Action::exhausted_idr: return "exhausted_idr";
        case Action::api_error_idr: return "api_error_idr";
    }
    return "invalid";
}
inline bool forces_idr(Action action) {
    return action != Action::none && action != Action::invalidated;
}

struct Event {
    uint32_t first_missing, feedback;
};
struct Trial {
    const char* name;
    Event first;
    Event second; // zero feedback means unused
};
inline constexpr Trial Trials[] = {
    {"early", {101, 105}, {0, 0}},
    {"late", {101, 108}, {0, 0}},
    {"repeated", {101, 105}, {105, 109}},
};

struct Decision {
    Action action;
    unsigned attempts = 0;
    int api_status = -1;
};
constexpr uint64_t timestamp(uint32_t frame) { return uint64_t(frame) * 1000000 / 60; }

// No client confirmation for this experiment until the final recovery picture.
// Budget the whole unsafe span; request each newly unsafe timestamp at most once.
template <typename Invalidate>
Decision choose(bool experimental, bool supported, unsigned depth, uint32_t oldest_unsafe,
                Event event, Invalidate invalidate) {
    if (!experimental) return {Action::forced_idr};
    if (!supported) return {Action::unsupported_idr};
    if (!oldest_unsafe || oldest_unsafe > event.first_missing || event.first_missing >= event.feedback
            || event.feedback - oldest_unsafe >= depth) return {Action::exhausted_idr};
    Decision result{Action::invalidated, 0, 0};
    for (uint32_t frame = event.first_missing; frame < event.feedback; ++frame) {
        ++result.attempts;
        result.api_status = invalidate(timestamp(frame));
        if (result.api_status != 0) {
            result.action = Action::api_error_idr;
            break;
        }
    }
    return result;
}
}
