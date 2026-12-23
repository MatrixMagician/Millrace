#pragma once

#include <memory>

#include <libtorrent/disk_interface.hpp>
#include <libtorrent/io_context.hpp>

namespace mr
{
    enum class DiskIo : std::uint8_t;

    /// Wraps a libtorrent disk backend. Before a file check or a move, a complete file `x` replaces
    /// an incomplete `x.!qB` beside it. Ported from upstream's customstorage.cpp.
    std::unique_ptr<lt::disk_interface> make_disk_io(DiskIo type, lt::io_context &context
        , const lt::settings_interface &settings, lt::counters &counters);
}
