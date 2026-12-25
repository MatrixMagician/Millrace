#pragma once

#include <atomic>
#include <cstdint>
#include <memory>
#include <vector>

#include <libtorrent/add_torrent_params.hpp>
#include <libtorrent/session.hpp>
#include <libtorrent/settings_pack.hpp>
#include <libtorrent/torrent_handle.hpp>
#include <libtorrent/torrent_info.hpp>
#include <libtorrent/torrent_status.hpp>
#include <libtorrent/version.hpp>

#include "rust/cxx.h"

namespace mr
{
    struct AlertWaker;
    struct CreatedTorrent;
    struct CreateProgress;
    struct CreateRequest;
    struct Endpoint;
    struct ErrorInfo;
    struct InfoHashes;
    struct InitialState;
    struct IpRange4;
    struct IpRange6;
    struct ListenEvent;
    struct LoadLimits;
    struct Metadata;
    struct Metric;
    struct ParamsFields;
    struct ParamsInfo;
    struct PartialPiece;
    struct PeerInfo;
    struct PortmapEvent;
    struct SessionOptions;
    struct TorrentStatus;
    struct TrackerEntry;
    struct TrackerEvent;
    struct TrackerSpec;
    struct Versions;
    enum class AlertKind : std::uint8_t;
    enum class BlockReason : std::uint8_t;
    enum class PortProtocol : std::uint8_t;
    enum class RemoveMode : std::uint8_t;

    using Bytes = rust::Slice<const std::uint8_t>;

    class SettingsPack
    {
    public:
        void set_int(rust::Str name, std::int32_t value);
        void set_bool(rust::Str name, bool value);
        void set_str(rust::Str name, rust::Str value);

        lt::settings_pack native;
    };

    class TorrentInfo
    {
    public:
        explicit TorrentInfo(std::shared_ptr<const lt::torrent_info> info);

        std::unique_ptr<TorrentInfo> duplicate() const;
        Metadata describe() const;
        rust::Vec<std::uint8_t> piece_hashes() const;
        rust::Vec<std::uint8_t> info_section() const;

        std::shared_ptr<const lt::torrent_info> native;
    };

    class AddParams
    {
    public:
        explicit AddParams(lt::add_torrent_params params);

        std::unique_ptr<AddParams> duplicate() const;
        ParamsFields fields() const;
        void set_fields(const ParamsFields &fields);
        ParamsInfo info() const;
        std::unique_ptr<TorrentInfo> metadata() const;
        void set_metadata(const TorrentInfo &metadata);
        void copy_metadata(const AddParams &from);
        bool has_pieces() const;
        void clear_pieces();
        void copy_pieces(const AddParams &from);
        rust::Vec<std::uint8_t> to_resume_data() const;
        rust::Vec<std::uint8_t> to_torrent_file() const;

        lt::add_torrent_params native;
    };

    class TorrentHandle
    {
    public:
        explicit TorrentHandle(lt::torrent_handle handle);

        std::uint64_t key() const;
        void pause() const;
        void resume() const;
        void set_flags(std::uint64_t flags, std::uint64_t mask) const;
        void force_recheck() const;
        void force_reannounce(std::int32_t tracker) const;
        void force_dht_announce() const;
        void move_storage(rust::Str path, std::uint8_t mode) const;
        void rename_file(std::int32_t index, rust::Str path) const;
        void prioritize_files(Bytes priorities) const;
        void prioritize_pieces(Bytes priorities) const;
        void add_tracker(const TrackerSpec &tracker) const;
        void replace_trackers(rust::Slice<const TrackerSpec> trackers) const;
        void add_url_seed(rust::Str url) const;
        void remove_url_seed(rust::Str url) const;
        void connect_peer(const Endpoint &peer) const;
        void clear_peers() const;
        void clear_error() const;
        void flush_cache() const;
        void set_upload_limit(std::int32_t limit) const;
        void set_download_limit(std::int32_t limit) const;
        void set_max_connections(std::int32_t limit) const;
        void set_max_uploads(std::int32_t limit) const;
        void set_ssl_certificate(rust::Str certificate, rust::Str private_key, rust::Str dh_params) const;
        void queue_position_up() const;
        void queue_position_down() const;
        void queue_position_top() const;
        void queue_position_bottom() const;
        void queue_position_set(std::int32_t position) const;
        void save_resume_data(bool save_info_dict, bool only_if_modified) const;
        bool set_metadata(const TorrentInfo &metadata) const;
        TorrentStatus status() const;
        std::unique_ptr<TorrentInfo> metadata() const;
        rust::Vec<TrackerEntry> trackers() const;
        rust::Vec<rust::String> url_seeds() const;
        rust::Vec<PeerInfo> peers() const;
        rust::Vec<std::int32_t> piece_availability() const;
        rust::Vec<std::int64_t> file_progress(bool piece_granularity) const;
        rust::Vec<PartialPiece> download_queue() const;

        // A few of its calls lack `const`, though none changes the handle.
        mutable lt::torrent_handle native;
    };

    /// Alerts stay valid until the next `pop_alerts`, so a session hands out one batch at a time.
    class AlertBatch
    {
    public:
        AlertBatch(std::shared_ptr<lt::session> session, std::shared_ptr<std::atomic_flag> outstanding);
        ~AlertBatch();
        AlertBatch(const AlertBatch &) = delete;
        AlertBatch &operator=(const AlertBatch &) = delete;

        std::size_t count() const;
        AlertKind kind(std::size_t index) const;
        rust::String message(std::size_t index) const;
        std::uint64_t torrent_key(std::size_t index) const;
        InfoHashes info_hashes(std::size_t index) const;
        ErrorInfo error(std::size_t index) const;
        std::unique_ptr<TorrentHandle> handle(std::size_t index) const;
        bool is_unmodified(std::size_t index) const;
        std::int32_t file_index(std::size_t index) const;
        rust::String path(std::size_t index) const;
        rust::String old_path(std::size_t index) const;
        rust::String server_message(std::size_t index) const;
        std::unique_ptr<AddParams> params(std::size_t index) const;
        std::unique_ptr<TorrentInfo> conflicting_metadata(std::size_t index) const;
        rust::Vec<TorrentStatus> statuses(std::size_t index) const;
        rust::Vec<std::int64_t> counters(std::size_t index) const;
        TrackerEvent tracker(std::size_t index) const;
        ListenEvent listen(std::size_t index) const;
        PortmapEvent portmap(std::size_t index) const;
        Endpoint peer(std::size_t index) const;
        BlockReason block_reason(std::size_t index) const;

    private:
        std::shared_ptr<lt::session> m_session;
        std::shared_ptr<std::atomic_flag> m_outstanding;
        std::vector<lt::alert *> m_alerts;
    };

    class SessionProxy
    {
    public:
        explicit SessionProxy(lt::session_proxy proxy);

    private:
        lt::session_proxy m_proxy;
    };

    class SessionPlugin;

    class Session
    {
    public:
        Session(const SettingsPack &settings, const SessionOptions &options);

        void set_alert_waker(rust::Box<AlertWaker> waker) const;
        void apply_settings(const SettingsPack &settings) const;
        void add_torrent(const AddParams &params, std::uint64_t key) const;
        void remove_torrent(const TorrentHandle &torrent, RemoveMode mode) const;
        void pause() const;
        void resume() const;
        bool is_listening() const;
        void post_torrent_updates() const;
        void post_session_stats() const;
        void set_ip_filter(rust::Slice<const IpRange4> v4, rust::Slice<const IpRange6> v6) const;
        void configure_peer_classes(bool ignore_limits_on_lan, bool limit_utp) const;
        rust::Vec<std::int32_t> add_port_mapping(PortProtocol protocol, std::uint16_t port) const;
        void delete_port_mapping(std::int32_t mapping) const;
        std::unique_ptr<AlertBatch> pop_alerts() const;
        InitialState take_initial_state(std::uint64_t key) const;
        bool wait_for_alert(std::int32_t milliseconds) const;
        std::unique_ptr<SessionProxy> abort() const;

    private:
        std::shared_ptr<lt::session> m_native;
        std::shared_ptr<SessionPlugin> m_plugin;
        std::shared_ptr<std::atomic_flag> m_outstanding;
    };

    Versions versions();
    void close_descriptors_on_exec();
    void report_crashes(rust::Str heading, rust::Str option);
    std::int64_t clock_now();
    rust::Vec<Metric> session_metrics();
    std::unique_ptr<SettingsPack> new_settings_pack();
    bool has_setting(rust::Str name);
    std::unique_ptr<Session> new_session(const SettingsPack &settings, SessionOptions options);
    std::unique_ptr<AddParams> params_from_torrent(Bytes data, LoadLimits limits);
    std::unique_ptr<AddParams> params_from_magnet(rust::Str uri);
    std::unique_ptr<AddParams> params_from_resume(Bytes data, LoadLimits limits);
    CreatedTorrent create_torrent(const CreateRequest &request, const CreateProgress &progress);
    std::int32_t count_pieces(const CreateRequest &request);
}
