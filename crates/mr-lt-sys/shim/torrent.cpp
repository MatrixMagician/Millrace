#include <algorithm>
#include <ctime>
#include <map>
#include <set>
#include <stdexcept>

#include <libtorrent/announce_entry.hpp>
#include <libtorrent/bencode.hpp>
#include <libtorrent/create_torrent.hpp>
#include <libtorrent/download_priority.hpp>
#include <libtorrent/load_torrent.hpp>
#include <libtorrent/magnet_uri.hpp>
#include <libtorrent/peer_info.hpp>
#include <libtorrent/read_resume_data.hpp>
#include <libtorrent/write_resume_data.hpp>

#include "convert.h"

namespace mr
{
    namespace
    {
        template <typename T>
        bool operator==(const rust::Vec<T> &left, const rust::Vec<T> &right)
        {
            return std::equal(left.begin(), left.end(), right.begin(), right.end());
        }

        lt::load_torrent_limits to_native(const LoadLimits &limits)
        {
            lt::load_torrent_limits result;
            result.max_buffer_size = limits.max_buffer_size;
            result.max_pieces = limits.max_pieces;
            result.max_decode_depth = limits.max_decode_depth;
            result.max_decode_tokens = limits.max_decode_tokens;
            return result;
        }

        lt::span<const char> to_span(const Bytes data)
        {
            return {reinterpret_cast<const char *>(data.data()), static_cast<std::ptrdiff_t>(data.size())};
        }

        std::vector<lt::download_priority_t> to_priorities(const Bytes values)
        {
            std::vector<lt::download_priority_t> result;
            result.reserve(values.size());
            // libtorrent asserts on anything above its top priority.
            for (const std::uint8_t value : values)
                result.emplace_back(std::min(value, static_cast<std::uint8_t>(lt::top_priority)));
            return result;
        }

        template <typename Priorities>
        rust::Vec<std::uint8_t> from_priorities(const Priorities &values)
        {
            rust::Vec<std::uint8_t> result;
            result.reserve(values.size());
            for (const lt::download_priority_t value : values)
                result.push_back(static_cast<std::uint8_t>(value));
            return result;
        }

        const lt::file_storage &file_storage(const lt::torrent_info &info)
        {
#if LIBTORRENT_VERSION_NUM >= 20100
            return info.layout();
#else
            return info.orig_files();
#endif
        }

        AnnounceInfo to_announce(const lt::announce_infohash &info)
        {
            AnnounceInfo result {};
            result.message = text(info.message);
            result.error = to_error(info.last_error);
            if (info.fails == 0)
                result.failure = AnnounceFailure::None;
            else if (info.last_error == lt::errors::tracker_failure)
                result.failure = AnnounceFailure::Rejected;
            else if (info.last_error == lt::errors::announce_skipped)
                result.failure = AnnounceFailure::Skipped;
            else
                result.failure = AnnounceFailure::Other;
            result.updating = info.updating;
            result.next_announce = clock_seconds(info.next_announce);
            result.min_announce = clock_seconds(info.min_announce);
            result.scrape_complete = info.scrape_complete;
            result.scrape_incomplete = info.scrape_incomplete;
            result.scrape_downloaded = info.scrape_downloaded;
            return result;
        }

        lt::announce_entry to_native(const TrackerSpec &tracker)
        {
            lt::announce_entry entry {native(tracker.url)};
            entry.tier = tracker.tier;
            return entry;
        }
    }

    TorrentStatus to_status(const lt::torrent_status &status)
    {
        TorrentStatus result {};
        result.key = to_key(status.handle.userdata());
        result.info_hashes = to_hashes(status.info_hashes);
        result.state = static_cast<std::int32_t>(status.state);
        result.flags = static_cast<std::uint64_t>(status.flags);
        result.error = to_error(status.errc);
        result.name = text(status.name);
        result.save_path = text(status.save_path);
        result.current_tracker = text(status.current_tracker);
        result.has_metadata = status.has_metadata;
#if LIBTORRENT_VERSION_NUM >= 20100
        // The reasons upstream acts on.
        constexpr lt::resume_data_flags_t REASONS = lt::torrent_handle::if_download_progress | lt::torrent_handle::if_config_changed
            | lt::torrent_handle::if_state_changed | lt::torrent_handle::if_metadata_changed | lt::torrent_handle::if_counters_changed;
        result.need_save_resume = static_cast<bool>(status.need_save_resume_data & REASONS);
#else
        result.need_save_resume = status.need_save_resume;
#endif
        result.progress = status.progress;
        result.distributed_copies = status.distributed_copies;
        result.queue_position = static_cast<std::int32_t>(status.queue_position);
        result.added_time = status.added_time;
        result.completed_time = status.completed_time;
        result.last_seen_complete_time = status.last_seen_complete;
        result.last_upload = clock_seconds(status.last_upload);
        result.last_download = clock_seconds(status.last_download);
        result.active_seconds = status.active_duration.count();
        result.finished_seconds = status.finished_duration.count();
        result.seeding_seconds = status.seeding_duration.count();
        result.next_announce_seconds = std::chrono::duration_cast<std::chrono::seconds>(status.next_announce).count();
        result.all_time_upload = status.all_time_upload;
        result.all_time_download = status.all_time_download;
        result.total_done = status.total_done;
        result.total_wanted = status.total_wanted;
        result.total_wanted_done = status.total_wanted_done;
        result.total_payload_upload = status.total_payload_upload;
        result.total_payload_download = status.total_payload_download;
        result.total_failed_bytes = status.total_failed_bytes;
        result.total_redundant_bytes = status.total_redundant_bytes;
        result.upload_payload_rate = status.upload_payload_rate;
        result.download_payload_rate = status.download_payload_rate;
        result.num_seeds = status.num_seeds;
        result.num_peers = status.num_peers;
        result.num_complete = status.num_complete;
        result.num_incomplete = status.num_incomplete;
        result.list_seeds = status.list_seeds;
        result.list_peers = status.list_peers;
        result.num_connections = status.num_connections;
        result.connections_limit = status.connections_limit;
        result.uploads_limit = status.uploads_limit;
        result.num_pieces = status.num_pieces;
        result.pieces = bits(status.pieces);
        return result;
    }

    // TorrentInfo

    TorrentInfo::TorrentInfo(std::shared_ptr<const lt::torrent_info> info)
        : native {std::move(info)}
    {
    }

    std::unique_ptr<TorrentInfo> TorrentInfo::duplicate() const
    {
        return std::make_unique<TorrentInfo>(native);
    }

    Metadata TorrentInfo::describe() const
    {
        const lt::file_storage &storage = file_storage(*native);
        Metadata result {};
        result.name = text(storage.name());
        result.info_hashes = to_hashes(native->info_hashes());
        result.piece_length = native->piece_length();
        result.num_pieces = native->num_pieces();
        result.total_size = native->total_size();
        result.is_private = native->priv();
        result.files.reserve(static_cast<std::size_t>(storage.num_files()));
        for (const lt::file_index_t index : storage.file_range())
            result.files.push_back({text(storage.file_path(index)), storage.file_size(index), storage.file_offset(index), storage.pad_file_at(index)});
        return result;
    }

    rust::Vec<std::uint8_t> TorrentInfo::piece_hashes() const
    {
        rust::Vec<std::uint8_t> result;
        if (!native->info_hashes().has_v1())
            return result;
        result.reserve(static_cast<std::size_t>(native->num_pieces()) * lt::sha1_hash::size());
        for (const lt::piece_index_t index : native->piece_range())
        {
            const lt::sha1_hash hash = native->hash_for_piece(index);
            std::copy(hash.begin(), hash.end(), std::back_inserter(result));
        }
        return result;
    }

    rust::Vec<std::uint8_t> TorrentInfo::info_section() const
    {
        return bytes(native->info_section());
    }

    // AddParams

    AddParams::AddParams(lt::add_torrent_params params)
        : native {std::move(params)}
    {
    }

    std::unique_ptr<AddParams> AddParams::duplicate() const
    {
        return std::make_unique<AddParams>(native);
    }

    ParamsFields AddParams::fields() const
    {
        ParamsFields result {};
        result.name = text(native.name);
        result.save_path = text(native.save_path);
        result.flags = static_cast<std::uint64_t>(native.flags);
        result.preallocate = (native.storage_mode == lt::storage_mode_allocate);
        for (std::size_t i = 0; i < native.trackers.size(); ++i)
        {
            const int tier = (i < native.tracker_tiers.size()) ? native.tracker_tiers[i] : 0;
            result.trackers.push_back({text(native.trackers[i]), static_cast<std::uint8_t>(tier)});
        }
        for (const std::string &url : native.url_seeds)
            result.url_seeds.push_back(text(url));
        result.file_priorities = from_priorities(native.file_priorities);
        result.piece_priorities = from_priorities(native.piece_priorities);
        for (const auto &[index, path] : native.renamed_files)
            result.renamed_files.push_back({static_cast<std::int32_t>(index), text(path)});
        result.upload_limit = native.upload_limit;
        result.download_limit = native.download_limit;
        result.max_connections = native.max_connections;
        result.max_uploads = native.max_uploads;
        result.added_time = native.added_time;
        result.completed_time = native.completed_time;
        return result;
    }

    void AddParams::set_fields(const ParamsFields &fields)
    {
        // Text that is not valid UTF-8 reads back changed. Only what the caller edited is written, so
        // the rest keeps its bytes.
        const ParamsFields current = this->fields();
        if (fields.name != current.name)
            native.name = mr::native(fields.name);
        if (fields.save_path != current.save_path)
            native.save_path = mr::native(fields.save_path);
        if (!(fields.trackers == current.trackers))
        {
            native.trackers.clear();
            native.tracker_tiers.clear();
            for (const TrackerSpec &tracker : fields.trackers)
            {
                native.trackers.push_back(mr::native(tracker.url));
                native.tracker_tiers.push_back(tracker.tier);
            }
        }
        if (!(fields.url_seeds == current.url_seeds))
        {
            native.url_seeds.clear();
            for (const rust::String &url : fields.url_seeds)
                native.url_seeds.push_back(mr::native(url));
        }
        if (!(fields.renamed_files == current.renamed_files))
        {
            native.renamed_files.clear();
            for (const RenamedFile &file : fields.renamed_files)
                native.renamed_files.insert_or_assign(lt::file_index_t {file.index}, mr::native(file.path));
        }
        native.flags = static_cast<lt::torrent_flags_t>(fields.flags);
        native.storage_mode = fields.preallocate ? lt::storage_mode_allocate : lt::storage_mode_sparse;
        native.file_priorities = to_priorities({fields.file_priorities.data(), fields.file_priorities.size()});
        native.piece_priorities = to_priorities({fields.piece_priorities.data(), fields.piece_priorities.size()});
        native.upload_limit = fields.upload_limit;
        native.download_limit = fields.download_limit;
        native.max_connections = fields.max_connections;
        native.max_uploads = fields.max_uploads;
        native.added_time = fields.added_time;
        native.completed_time = fields.completed_time;
    }

    ParamsInfo AddParams::info() const
    {
        ParamsInfo result {};
        result.has_metadata = native.ti && native.ti->is_valid();
        result.info_hashes = to_hashes(result.has_metadata ? native.ti->info_hashes() : native.info_hashes);
#if LIBTORRENT_VERSION_NUM >= 20100
        result.comment = text(native.comment);
        result.created_by = text(native.created_by);
        result.creation_date = native.creation_date;
#else
        if (native.ti)
        {
            result.comment = text(native.ti->comment());
            result.created_by = text(native.ti->creator());
            result.creation_date = native.ti->creation_date();
        }
#endif
        return result;
    }

    std::unique_ptr<TorrentInfo> AddParams::metadata() const
    {
        if (!native.ti || !native.ti->is_valid())
            return nullptr;
        return std::make_unique<TorrentInfo>(native.ti);
    }

    void AddParams::set_metadata(const TorrentInfo &metadata)
    {
        // A copy, because libtorrent may rename files in the one it is given.
        native.ti = std::make_shared<lt::torrent_info>(*metadata.native);
    }

    void AddParams::copy_metadata(const AddParams &from)
    {
        native.ti = from.native.ti;
#if LIBTORRENT_VERSION_NUM >= 20100
        native.comment = from.native.comment;
        native.created_by = from.native.created_by;
        native.creation_date = from.native.creation_date;
#endif
    }

    bool AddParams::has_pieces() const
    {
        return !native.have_pieces.empty();
    }

    void AddParams::clear_pieces()
    {
        native.have_pieces.clear();
        native.verified_pieces.clear();
        native.unfinished_pieces.clear();
    }

    void AddParams::copy_pieces(const AddParams &from)
    {
        native.have_pieces = from.native.have_pieces;
        native.verified_pieces = from.native.verified_pieces;
        native.unfinished_pieces = from.native.unfinished_pieces;
    }

    rust::Vec<std::uint8_t> AddParams::to_resume_data() const
    {
        return bytes(lt::write_resume_data_buf(native));
    }

    rust::Vec<std::uint8_t> AddParams::to_torrent_file() const
    {
        return bytes(lt::write_torrent_file_buf(native, {}));
    }

    std::unique_ptr<AddParams> params_from_torrent(const Bytes data, const LoadLimits limits)
    {
        return std::make_unique<AddParams>(lt::load_torrent_buffer(to_span(data), to_native(limits)));
    }

    std::unique_ptr<AddParams> params_from_magnet(const rust::Str uri)
    {
        return std::make_unique<AddParams>(lt::parse_magnet_uri(native(uri)));
    }

    std::unique_ptr<AddParams> params_from_resume(const Bytes data, const LoadLimits limits)
    {
        return std::make_unique<AddParams>(lt::read_resume_data(to_span(data), to_native(limits)));
    }

    // Creation

    namespace
    {
#if LIBTORRENT_VERSION_NUM >= 20100
        using FileList = std::vector<lt::create_file_entry>;
#else
        using FileList = lt::file_storage;
#endif

        FileList list_files(const CreateRequest &request)
        {
            if (request.files.empty())
                throw lt::system_error {lt::errors::make_error_code(lt::errors::no_files_in_torrent)};
            // libtorrent only corrects or refuses such a size in torrents that have a v2 hash.
            if ((request.piece_size < 0) && (request.format == TorrentFormat::V1))
                throw lt::system_error {lt::errors::make_error_code(lt::errors::invalid_piece_size)};
            ensure_utf8_locale();

            const auto attributes = [](const NewFile &file) -> lt::file_flags_t
            {
                if (file.is_executable)
                    return lt::file_storage::flag_executable;
                return {};
            };
            FileList files;
            for (const NewFile &file : request.files)
            {
#if LIBTORRENT_VERSION_NUM >= 20100
                files.emplace_back(native(file.path), file.size, attributes(file));
#else
                files.add_file(native(file.path), file.size, attributes(file));
#endif
            }
            return files;
        }

        lt::create_flags_t to_flags(const TorrentFormat format)
        {
            switch (format)
            {
            case TorrentFormat::V1:
                return lt::create_torrent::v1_only;
            case TorrentFormat::V2:
                return lt::create_torrent::v2_only;
            default:
                return {};
            }
        }
    }

    std::int32_t count_pieces(const CreateRequest &request)
    {
        FileList files = list_files(request);
        return lt::create_torrent {files, request.piece_size, to_flags(request.format)}.num_pieces();
    }

    CreatedTorrent create_torrent(const CreateRequest &request, const CreateProgress &progress)
    {
        // libtorrent 2.0 keeps a reference to it.
        FileList files = list_files(request);
        lt::create_torrent torrent {files, request.piece_size, to_flags(request.format)};
        for (const rust::String &url : request.url_seeds)
            torrent.add_url_seed(native(url));
        for (const TrackerSpec &tracker : request.trackers)
            torrent.add_tracker(native(tracker.url), tracker.tier);

        const int total = torrent.num_pieces();
        // An exception from the callback destroys the file list before the disk threads stop, while
        // they may still hash. So they are stopped here first.
        lt::disk_interface *disk = nullptr;
        const auto make_disk = [&disk](lt::io_context &context, const lt::settings_interface &settings, lt::counters &counters)
        {
            auto made = lt::default_disk_io_constructor(context, settings, counters);
            disk = made.get();
            return made;
        };
        const auto on_piece = [&](const lt::piece_index_t piece)
        {
            if (progress.on_piece(static_cast<int>(piece), total))
                return;
            disk->abort(true);
            throw std::runtime_error {"cancelled"};
        };
        lt::error_code error;
        lt::set_piece_hashes(torrent, native(request.parent_path), lt::settings_pack {}, make_disk, on_piece, error);
        if (error)
            throw lt::system_error {error};

        torrent.set_creator(native(request.creator).c_str());
        torrent.set_comment(native(request.comment).c_str());
        torrent.set_priv(request.is_private);

        lt::entry entry = torrent.generate();
        if (!request.source.empty())
            entry["info"]["source"] = native(request.source);

        std::vector<char> data;
        lt::bencode(std::back_inserter(data), entry);
        return {bytes(data), torrent.piece_length()};
    }

    // TorrentHandle

    TorrentHandle::TorrentHandle(lt::torrent_handle handle)
        : native {std::move(handle)}
    {
    }

    std::uint64_t TorrentHandle::key() const { return to_key(native.userdata()); }
    void TorrentHandle::pause() const { native.pause(); }
    void TorrentHandle::resume() const { native.resume(); }

    void TorrentHandle::set_flags(const std::uint64_t flags, const std::uint64_t mask) const
    {
        native.set_flags(static_cast<lt::torrent_flags_t>(flags), static_cast<lt::torrent_flags_t>(mask));
    }

    void TorrentHandle::force_recheck() const { native.force_recheck(); }

    void TorrentHandle::force_reannounce(const std::int32_t tracker) const
    {
        native.force_reannounce(0, tracker, lt::torrent_handle::ignore_min_interval);
    }

    void TorrentHandle::force_dht_announce() const { native.force_dht_announce(); }

    void TorrentHandle::move_storage(const rust::Str path, const std::uint8_t mode) const
    {
        if (mode > static_cast<std::uint8_t>(lt::move_flags_t::dont_replace))
            throw std::invalid_argument {"unknown move mode"};
        native.move_storage(mr::native(path), static_cast<lt::move_flags_t>(mode));
    }

    void TorrentHandle::rename_file(const std::int32_t index, const rust::Str path) const
    {
        native.rename_file(lt::file_index_t {index}, mr::native(path));
    }

    void TorrentHandle::prioritize_files(const Bytes priorities) const { native.prioritize_files(to_priorities(priorities)); }
    void TorrentHandle::prioritize_pieces(const Bytes priorities) const { native.prioritize_pieces(to_priorities(priorities)); }
    void TorrentHandle::add_tracker(const TrackerSpec &tracker) const { native.add_tracker(to_native(tracker)); }

    void TorrentHandle::replace_trackers(const rust::Slice<const TrackerSpec> trackers) const
    {
        std::vector<lt::announce_entry> entries;
        entries.reserve(trackers.size());
        for (const TrackerSpec &tracker : trackers)
            entries.push_back(to_native(tracker));
        native.replace_trackers(entries);
    }

    void TorrentHandle::add_url_seed(const rust::Str url) const { native.add_url_seed(mr::native(url)); }
    void TorrentHandle::remove_url_seed(const rust::Str url) const { native.remove_url_seed(mr::native(url)); }

    void TorrentHandle::connect_peer(const Endpoint &peer) const
    {
        native.connect_peer({lt::make_address(mr::native(peer.address)), peer.port});
    }

    void TorrentHandle::clear_peers() const { native.clear_peers(); }
    void TorrentHandle::clear_error() const { native.clear_error(); }
    void TorrentHandle::flush_cache() const { native.flush_cache(); }
    void TorrentHandle::set_upload_limit(const std::int32_t limit) const { native.set_upload_limit(limit); }
    void TorrentHandle::set_download_limit(const std::int32_t limit) const { native.set_download_limit(limit); }
    void TorrentHandle::set_max_connections(const std::int32_t limit) const { native.set_max_connections(limit); }
    void TorrentHandle::set_max_uploads(const std::int32_t limit) const { native.set_max_uploads(limit); }

    void TorrentHandle::set_ssl_certificate(const rust::Str certificate, const rust::Str private_key, const rust::Str dh_params) const
    {
        native.set_ssl_certificate_buffer(mr::native(certificate), mr::native(private_key), mr::native(dh_params));
    }

    void TorrentHandle::queue_position_up() const { native.queue_position_up(); }
    void TorrentHandle::queue_position_down() const { native.queue_position_down(); }
    void TorrentHandle::queue_position_top() const { native.queue_position_top(); }
    void TorrentHandle::queue_position_bottom() const { native.queue_position_bottom(); }

    void TorrentHandle::queue_position_set(const std::int32_t position) const
    {
        if (position < 0)
            throw std::invalid_argument {"negative queue position"};
        native.queue_position_set(lt::queue_position_t {position});
    }

    void TorrentHandle::save_resume_data(const bool save_info_dict, const bool only_if_modified) const
    {
        // The bits behind these names differ between libtorrent 2.0 and 2.1.
        lt::resume_data_flags_t flags;
        if (save_info_dict)
            flags |= lt::torrent_handle::save_info_dict;
        if (only_if_modified)
            flags |= lt::torrent_handle::only_if_modified;
        native.save_resume_data(flags);
    }

    bool TorrentHandle::set_metadata(const TorrentInfo &metadata) const
    {
        return native.set_metadata(metadata.native->info_section());
    }

    TorrentStatus TorrentHandle::status() const { return to_status(native.status()); }

    std::unique_ptr<TorrentInfo> TorrentHandle::metadata() const
    {
#if LIBTORRENT_VERSION_NUM >= 20100
        std::shared_ptr<const lt::torrent_info> info = native.torrent_file();
#else
        // libtorrent 2.0 renames files inside the object that `torrent_file` shares. This one is a copy.
        std::shared_ptr<const lt::torrent_info> info = native.torrent_file_with_hashes();
#endif
        return info ? std::make_unique<TorrentInfo>(std::move(info)) : nullptr;
    }

    rust::Vec<TrackerEntry> TorrentHandle::trackers() const
    {
        rust::Vec<TrackerEntry> result;
        for (const lt::announce_entry &entry : native.trackers())
        {
            TrackerEntry tracker {};
            tracker.url = text(entry.url);
            tracker.tier = entry.tier;
            tracker.verified = entry.verified;
            for (const lt::announce_endpoint &endpoint : entry.endpoints)
            {
                tracker.endpoints.push_back({to_endpoint(endpoint.local_endpoint)
                    , to_announce(endpoint.info_hashes[lt::protocol_version::V1])
                    , to_announce(endpoint.info_hashes[lt::protocol_version::V2])});
            }
            result.push_back(std::move(tracker));
        }
        return result;
    }

    rust::Vec<rust::String> TorrentHandle::url_seeds() const
    {
        rust::Vec<rust::String> result;
        for (const std::string &url : native.url_seeds())
            result.push_back(text(url));
        return result;
    }

    rust::Vec<PeerInfo> TorrentHandle::peers() const
    {
        std::vector<lt::peer_info> peers;
        native.get_peer_info(peers);

        rust::Vec<PeerInfo> result;
        result.reserve(peers.size());
        for (const lt::peer_info &peer : peers)
        {
            PeerInfo info {};
            info.is_i2p = static_cast<bool>(peer.flags & lt::peer_info::i2p_socket);
            if (info.is_i2p)
                info.endpoint.address = hex(peer.i2p_destination());
            else
#if LIBTORRENT_VERSION_NUM >= 20100
                info.endpoint = to_endpoint(peer.remote_endpoint());
#else
                info.endpoint = to_endpoint(peer.ip);
#endif
            info.client = bytes(peer.client);
            std::copy(peer.pid.begin(), peer.pid.end(), info.peer_id.begin());
            info.flags = static_cast<std::uint32_t>(peer.flags);
            info.source = static_cast<std::uint8_t>(peer.source);
            info.is_web_seed = static_cast<bool>(peer.connection_type & ~lt::peer_info::standard_bittorrent);
            info.progress = peer.progress;
            info.payload_up_speed = peer.payload_up_speed;
            info.payload_down_speed = peer.payload_down_speed;
            info.total_upload = peer.total_upload;
            info.total_download = peer.total_download;
            info.downloading_piece = static_cast<std::int32_t>(peer.downloading_piece_index);
            info.pieces = bits(peer.pieces);
            result.push_back(std::move(info));
        }
        return result;
    }

    rust::Vec<std::int32_t> TorrentHandle::piece_availability() const
    {
        std::vector<int> availability;
        native.piece_availability(availability);
        rust::Vec<std::int32_t> result;
        result.reserve(availability.size());
        std::copy(availability.begin(), availability.end(), std::back_inserter(result));
        return result;
    }

    rust::Vec<std::int64_t> TorrentHandle::file_progress(const bool piece_granularity) const
    {
        const auto flags = piece_granularity ? lt::torrent_handle::piece_granularity : lt::file_progress_flags_t {};
        rust::Vec<std::int64_t> result;
        for (const std::int64_t progress : native.file_progress(flags))
            result.push_back(progress);
        return result;
    }

    rust::Vec<PartialPiece> TorrentHandle::download_queue() const
    {
        rust::Vec<PartialPiece> result;
        for (const lt::partial_piece_info &piece : native.get_download_queue())
            result.push_back({static_cast<std::int32_t>(piece.piece_index), piece.blocks_in_piece, piece.finished, piece.writing, piece.requested});
        return result;
    }
}
