#pragma once

#include <string>
#include <string_view>

#include <libtorrent/client_data.hpp>
#include <libtorrent/error_code.hpp>
#include <libtorrent/info_hash.hpp>
#include <libtorrent/socket.hpp>
#include <libtorrent/time.hpp>

#include "mr-lt-sys/src/lib.rs.h"

namespace mr
{
    /// libtorrent strings come from peers, trackers and torrent files, so they may be invalid UTF-8.
    inline rust::String text(std::string_view value)
    {
        return rust::String::lossy(value.data(), value.size());
    }

    inline std::string native(rust::Str value)
    {
        return {value.data(), value.size()};
    }

    template <typename Container>
    rust::Vec<std::uint8_t> bytes(const Container &container)
    {
        rust::Vec<std::uint8_t> result;
        result.reserve(container.size());
        for (const char byte : container)
            result.push_back(static_cast<std::uint8_t>(byte));
        return result;
    }

    inline ErrorInfo to_error(const lt::error_code &error)
    {
        if (!error)
            return {};
        return {error.value(), text(error.category().name()), text(error.message())};
    }

    inline InfoHashes to_hashes(const lt::info_hash_t &hashes)
    {
        InfoHashes result {};
        result.has_v1 = hashes.has_v1();
        result.has_v2 = hashes.has_v2();
        std::copy(hashes.v1.begin(), hashes.v1.end(), result.v1.begin());
        std::copy(hashes.v2.begin(), hashes.v2.end(), result.v2.begin());
        return result;
    }

    inline Endpoint to_endpoint(const lt::tcp::endpoint &endpoint)
    {
        return {text(endpoint.address().to_string()), endpoint.port()};
    }

    template <typename Digest>
    rust::String hex(const Digest &digest)
    {
        constexpr char DIGITS[] = "0123456789abcdef";
        std::string result;
        for (const char byte : digest)
        {
            result += DIGITS[(static_cast<unsigned char>(byte) >> 4) & 0xF];
            result += DIGITS[static_cast<unsigned char>(byte) & 0xF];
        }
        return text(result);
    }

    /// libtorrent 2.0 converts file names to the character set of the process. Services and
    /// containers often run without one, and every non-ASCII name then fails. Qt avoids this the same way.
    void ensure_utf8_locale();

    /// The key travels as a pointer value that nothing dereferences.
    struct KeyTag;

    inline lt::client_data_t to_client_data(const std::uint64_t key)
    {
        return lt::client_data_t {reinterpret_cast<KeyTag *>(static_cast<std::uintptr_t>(key))};
    }

    inline std::uint64_t to_key(const lt::client_data_t &data)
    {
        return reinterpret_cast<std::uintptr_t>(static_cast<KeyTag *>(data));
    }

    template <typename TimePoint>
    std::int64_t clock_seconds(const TimePoint &time)
    {
        return std::chrono::duration_cast<std::chrono::seconds>(time.time_since_epoch()).count();
    }

    template <typename Bitfield>
    rust::Vec<std::uint8_t> bits(const Bitfield &field)
    {
        rust::Vec<std::uint8_t> result;
        const auto size = static_cast<std::size_t>((field.size() + 7) / 8);
        result.reserve(size);
        for (std::size_t i = 0; i < size; ++i)
            result.push_back(static_cast<std::uint8_t>(field.data()[i]));
        return result;
    }

    TorrentStatus to_status(const lt::torrent_status &status);
}
