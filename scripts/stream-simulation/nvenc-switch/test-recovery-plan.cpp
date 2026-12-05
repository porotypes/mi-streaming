#include "recovery-plan.h"
#include <cassert>
#include <vector>

int main() {
    using namespace recovery;
    std::vector<uint64_t> calls;
    const auto invalidate = [&](uint64_t ts) { calls.push_back(ts); return 0; };
    assert(choose(false, true, 6, 101, Trials[0].first, invalidate).action == Action::forced_idr);
    assert(choose(true, false, 6, 101, Trials[0].first, invalidate).action == Action::unsupported_idr);
    assert(choose(true, true, 6, 101, Trials[1].first, invalidate).action == Action::exhausted_idr);
    assert(choose(true, true, 8, 101, Trials[2].second, invalidate).action == Action::exhausted_idr);
    assert(calls.empty());
    auto early = choose(true, true, 6, 101, Trials[0].first, invalidate);
    assert(early.action == Action::invalidated && early.attempts == 4 && early.api_status == 0);
    assert((calls == std::vector<uint64_t>{1683333, 1700000, 1716666, 1733333}));
    auto late = choose(true, true, 8, 101, Trials[1].first, invalidate);
    assert(late.action == Action::invalidated && late.attempts == 7 && calls.back() == timestamp(107));
    calls.clear();
    auto error = choose(true, true, 6, 101, Trials[0].first, [&](uint64_t ts) {
        calls.push_back(ts);
        return calls.size() == 2 ? 8 : 0;
    });
    assert(error.attempts == 2 && error.api_status == 8 && error.action == Action::api_error_idr);
    assert(forces_idr(error.action) && !forces_idr(early.action));
    assert((calls == std::vector<uint64_t>{timestamp(101), timestamp(102)}));
    assert(choose(true, true, 8, 0, {0, 2}, invalidate).action == Action::exhausted_idr);
}
