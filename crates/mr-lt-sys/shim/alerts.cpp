#include <optional>
#include <stdexcept>
#include <variant>

#include <libtorrent/alert_types.hpp>

#include "convert.h"

namespace mr
{
    namespace
    {
        /// The first alert type in `Types` that `alert` is, passed to `read`.
        template <typename... Types, typename Read>
        auto read_as(const lt::alert *alert, Read read)
        {
            using Result = std::common_type_t<decltype(read(std::declval<const Types &>()))...>;
            std::optional<Result> result;
            const auto attempt = [&](const auto *typed)
            {
                if (typed)
                    result.emplace(read(*typed));
                return typed != nullptr;
            };
            if (!(attempt(lt::alert_cast<Types>(alert)) || ...))
                throw std::invalid_argument {std::string("wrong accessor for ") + alert->what()};
            return std::move(*result);
        }

#if LIBTORRENT_VERSION_NUM >= 20100
        template <typename PeerEndpoint>
        Endpoint to_peer(const PeerEndpoint &endpoint)
        {
            return std::visit([](const auto &value) -> Endpoint
            {
                if constexpr (requires { value.address(); })
                    return to_endpoint(value);
                else
                    return {hex(value), 0};
            }, endpoint);
        }
#endif

        Endpoint peer_of(const lt::peer_alert &alert)
        {
#if LIBTORRENT_VERSION_NUM >= 20100
            return to_peer(alert.ep);
#else
            return to_endpoint(alert.endpoint);
#endif
        }
    }

    AlertBatch::AlertBatch(std::shared_ptr<lt::session> session, std::shared_ptr<std::atomic_flag> outstanding)
        : m_session {std::move(session)}
        , m_outstanding {std::move(outstanding)}
    {
        m_session->pop_alerts(&m_alerts);
    }

    AlertBatch::~AlertBatch()
    {
        m_outstanding->clear(std::memory_order_release);
    }

    std::size_t AlertBatch::count() const { return m_alerts.size(); }

    AlertKind AlertBatch::kind(const std::size_t index) const
    {
        switch (m_alerts.at(index)->type())
        {
        case lt::add_torrent_alert::alert_type: return AlertKind::AddTorrent;
        case lt::alerts_dropped_alert::alert_type: return AlertKind::AlertsDropped;
        case lt::external_ip_alert::alert_type: return AlertKind::ExternalIp;
        case lt::fastresume_rejected_alert::alert_type: return AlertKind::FastresumeRejected;
        case lt::file_completed_alert::alert_type: return AlertKind::FileCompleted;
        case lt::file_error_alert::alert_type: return AlertKind::FileError;
        case lt::file_prio_alert::alert_type: return AlertKind::FilePriorities;
        case lt::file_rename_failed_alert::alert_type: return AlertKind::FileRenameFailed;
        case lt::file_renamed_alert::alert_type: return AlertKind::FileRenamed;
        case lt::i2p_alert::alert_type: return AlertKind::I2pError;
#if LIBTORRENT_VERSION_NUM >= 20103
        case lt::ip_ban_alert::alert_type: return AlertKind::IpBan;
#endif
        case lt::listen_failed_alert::alert_type: return AlertKind::ListenFailed;
        case lt::listen_succeeded_alert::alert_type: return AlertKind::ListenSucceeded;
        case lt::metadata_received_alert::alert_type: return AlertKind::MetadataReceived;
        case lt::peer_ban_alert::alert_type: return AlertKind::PeerBan;
        case lt::peer_blocked_alert::alert_type: return AlertKind::PeerBlocked;
        case lt::performance_alert::alert_type: return AlertKind::Performance;
        case lt::portmap_alert::alert_type: return AlertKind::Portmap;
        case lt::portmap_error_alert::alert_type: return AlertKind::PortmapError;
        case lt::save_resume_data_alert::alert_type: return AlertKind::SaveResumeData;
        case lt::save_resume_data_failed_alert::alert_type: return AlertKind::SaveResumeDataFailed;
        case lt::session_error_alert::alert_type: return AlertKind::SessionError;
        case lt::session_stats_alert::alert_type: return AlertKind::SessionStats;
        case lt::socks5_alert::alert_type: return AlertKind::Socks5;
        case lt::state_update_alert::alert_type: return AlertKind::StateUpdate;
        case lt::storage_moved_alert::alert_type: return AlertKind::StorageMoved;
        case lt::storage_moved_failed_alert::alert_type: return AlertKind::StorageMovedFailed;
        case lt::torrent_checked_alert::alert_type: return AlertKind::TorrentChecked;
        case lt::torrent_conflict_alert::alert_type: return AlertKind::TorrentConflict;
        case lt::torrent_delete_failed_alert::alert_type: return AlertKind::TorrentDeleteFailed;
        case lt::torrent_deleted_alert::alert_type: return AlertKind::TorrentDeleted;
        case lt::torrent_finished_alert::alert_type: return AlertKind::TorrentFinished;
        case lt::torrent_need_cert_alert::alert_type: return AlertKind::TorrentNeedCert;
        case lt::torrent_removed_alert::alert_type: return AlertKind::TorrentRemoved;
        case lt::tracker_announce_alert::alert_type: return AlertKind::TrackerAnnounce;
        case lt::tracker_error_alert::alert_type: return AlertKind::TrackerError;
        case lt::tracker_reply_alert::alert_type: return AlertKind::TrackerReply;
        case lt::tracker_warning_alert::alert_type: return AlertKind::TrackerWarning;
        case lt::url_seed_alert::alert_type: return AlertKind::UrlSeed;
        default: return AlertKind::Other;
        }
    }

    rust::String AlertBatch::message(const std::size_t index) const
    {
        return text(m_alerts.at(index)->message());
    }

    std::uint64_t AlertBatch::torrent_key(const std::size_t index) const
    {
        const lt::alert *alert = m_alerts.at(index);
        // The handle of a removed torrent has expired, and a duplicate's handle is the other torrent.
        if (const auto *removed = lt::alert_cast<lt::torrent_removed_alert>(alert))
            return to_key(removed->userdata);
        if (const auto *added = lt::alert_cast<lt::add_torrent_alert>(alert))
            return to_key(added->params.userdata);
        if (const auto *torrent = dynamic_cast<const lt::torrent_alert *>(alert))
            return to_key(torrent->handle.userdata());
        return 0;
    }

    InfoHashes AlertBatch::info_hashes(const std::size_t index) const
    {
        const lt::alert *alert = m_alerts.at(index);
        if (const auto *added = lt::alert_cast<lt::add_torrent_alert>(alert))
            return to_hashes(added->params.ti ? added->params.ti->info_hashes() : added->params.info_hashes);
        if (const auto *removed = lt::alert_cast<lt::torrent_removed_alert>(alert))
            return to_hashes(removed->info_hashes);
        if (const auto *deleted = lt::alert_cast<lt::torrent_deleted_alert>(alert))
            return to_hashes(deleted->info_hashes);
        if (const auto *failed = lt::alert_cast<lt::torrent_delete_failed_alert>(alert))
            return to_hashes(failed->info_hashes);
        if (const auto *torrent = dynamic_cast<const lt::torrent_alert *>(alert))
            return to_hashes(torrent->handle.info_hashes());
        return {};
    }

    ErrorInfo AlertBatch::error(const std::size_t index) const
    {
        return read_as<lt::add_torrent_alert, lt::fastresume_rejected_alert, lt::file_error_alert, lt::file_rename_failed_alert
            , lt::i2p_alert, lt::listen_failed_alert, lt::portmap_error_alert, lt::save_resume_data_failed_alert, lt::session_error_alert
            , lt::socks5_alert, lt::storage_moved_failed_alert, lt::torrent_delete_failed_alert, lt::tracker_error_alert, lt::url_seed_alert>
            (m_alerts.at(index), [](const auto &alert) { return to_error(alert.error); });
    }

    std::unique_ptr<TorrentHandle> AlertBatch::handle(const std::size_t index) const
    {
        const auto *torrent = dynamic_cast<const lt::torrent_alert *>(m_alerts.at(index));
        return (torrent && torrent->handle.is_valid()) ? std::make_unique<TorrentHandle>(torrent->handle) : nullptr;
    }

    bool AlertBatch::is_unmodified(const std::size_t index) const
    {
        return read_as<lt::save_resume_data_failed_alert>
            (m_alerts.at(index), [](const auto &alert) { return alert.error == lt::errors::resume_data_not_modified; });
    }

    std::int32_t AlertBatch::file_index(const std::size_t index) const
    {
        return read_as<lt::file_completed_alert, lt::file_rename_failed_alert, lt::file_renamed_alert>
            (m_alerts.at(index), [](const auto &alert) { return static_cast<std::int32_t>(alert.index); });
    }

    rust::String AlertBatch::path(const std::size_t index) const
    {
        const lt::alert *alert = m_alerts.at(index);
        if (const auto *renamed = lt::alert_cast<lt::file_renamed_alert>(alert))
            return text(renamed->new_name());
        if (const auto *moved = lt::alert_cast<lt::storage_moved_alert>(alert))
            return text(moved->storage_path());
        if (const auto *failed = lt::alert_cast<lt::file_error_alert>(alert))
            return text(failed->filename());
        if (const auto *seed = lt::alert_cast<lt::url_seed_alert>(alert))
            return text(seed->server_url());
        return read_as<lt::fastresume_rejected_alert, lt::storage_moved_failed_alert>
            (alert, [](const auto &failed) { return text(failed.file_path()); });
    }

    rust::String AlertBatch::old_path(const std::size_t index) const
    {
        const lt::alert *alert = m_alerts.at(index);
        if (const auto *renamed = lt::alert_cast<lt::file_renamed_alert>(alert))
            return text(renamed->old_name());
        return read_as<lt::storage_moved_alert>(alert, [](const auto &moved) { return text(moved.old_path()); });
    }

    rust::String AlertBatch::server_message(const std::size_t index) const
    {
        return read_as<lt::url_seed_alert>(m_alerts.at(index), [](const auto &alert) { return text(alert.error_message()); });
    }

    std::unique_ptr<AddParams> AlertBatch::params(const std::size_t index) const
    {
        return read_as<lt::add_torrent_alert, lt::save_resume_data_alert>
            (m_alerts.at(index), [](const auto &alert) { return std::make_unique<AddParams>(alert.params); });
    }

    std::unique_ptr<TorrentInfo> AlertBatch::conflicting_metadata(const std::size_t index) const
    {
        return read_as<lt::torrent_conflict_alert>
            (m_alerts.at(index), [](const auto &alert) { return std::make_unique<TorrentInfo>(alert.metadata); });
    }

    rust::Vec<TorrentStatus> AlertBatch::statuses(const std::size_t index) const
    {
        return read_as<lt::state_update_alert>(m_alerts.at(index), [](const auto &alert)
        {
            rust::Vec<TorrentStatus> result;
            result.reserve(alert.status.size());
            for (const lt::torrent_status &status : alert.status)
                result.push_back(to_status(status));
            return result;
        });
    }

    rust::Vec<std::int64_t> AlertBatch::counters(const std::size_t index) const
    {
        return read_as<lt::session_stats_alert>(m_alerts.at(index), [](const auto &alert)
        {
            const auto counters = alert.counters();
            rust::Vec<std::int64_t> result;
            result.reserve(static_cast<std::size_t>(counters.size()));
            std::copy(counters.begin(), counters.end(), std::back_inserter(result));
            return result;
        });
    }

    TrackerEvent AlertBatch::tracker(const std::size_t index) const
    {
        const lt::alert *alert = m_alerts.at(index);
        TrackerEvent result = read_as<lt::tracker_announce_alert, lt::tracker_error_alert, lt::tracker_reply_alert, lt::tracker_warning_alert>
            (alert, [](const auto &event) { return TrackerEvent {text(event.tracker_url()), to_endpoint(event.local_endpoint), 0, 0}; });
        if (const auto *reply = lt::alert_cast<lt::tracker_reply_alert>(alert))
        {
            result.protocol_version = (reply->version == lt::protocol_version::V1) ? 1 : 2;
            result.num_peers = reply->num_peers;
        }
        return result;
    }

    // The numbers differ between libtorrent versions, so the name crosses the bridge.
    static rust::String protocol(const lt::socket_type_t type)
    {
        switch (type)
        {
        case lt::socket_type_t::tcp:
            return "TCP";
        case lt::socket_type_t::tcp_ssl:
            return "TCP_SSL";
        case lt::socket_type_t::utp:
            return "UTP";
        case lt::socket_type_t::utp_ssl:
            return "UTP_SSL";
        case lt::socket_type_t::socks5:
            return "SOCKS5";
        case lt::socket_type_t::socks5_ssl:
            return "SOCKS5_SSL";
        case lt::socket_type_t::http:
            return "HTTP";
        case lt::socket_type_t::http_ssl:
            return "HTTP_SSL";
        case lt::socket_type_t::i2p:
            return "I2P";
#if LIBTORRENT_VERSION_NUM >= 20100
        case lt::socket_type_t::rtc:
            return "WebRTC";
#endif
        }
        return "INVALID";
    }

    ListenEvent AlertBatch::listen(const std::size_t index) const
    {
        const lt::alert *alert = m_alerts.at(index);
        const auto read = [](const auto &event)
        {
            return ListenEvent {{text(event.address.to_string()), static_cast<std::uint16_t>(event.port)}
                , protocol(event.socket_type), {}};
        };
        ListenEvent result = read_as<lt::listen_failed_alert, lt::listen_succeeded_alert>(alert, read);
        if (const auto *failed = lt::alert_cast<lt::listen_failed_alert>(alert))
            result.interface = text(failed->listen_interface());
        return result;
    }

    PortmapEvent AlertBatch::portmap(const std::size_t index) const
    {
        const lt::alert *alert = m_alerts.at(index);
        PortmapEvent result = read_as<lt::portmap_alert, lt::portmap_error_alert>(alert, [](const auto &event)
        {
            return PortmapEvent {event.map_transport == lt::portmap_transport::upnp, text(event.local_address.to_string()), 0};
        });
        if (const auto *mapped = lt::alert_cast<lt::portmap_alert>(alert))
            result.external_port = mapped->external_port;
        return result;
    }

    Endpoint AlertBatch::peer(const std::size_t index) const
    {
        const lt::alert *alert = m_alerts.at(index);
        if (const auto *external = lt::alert_cast<lt::external_ip_alert>(alert))
            return {text(external->external_address.to_string()), 0};
#if LIBTORRENT_VERSION_NUM >= 20103
        if (const auto *banned = lt::alert_cast<lt::ip_ban_alert>(alert))
            return {text(banned->banned_address.to_string()), 0};
#endif
        if (const auto *proxy = lt::alert_cast<lt::socks5_alert>(alert))
            return to_endpoint(proxy->ip);
        return read_as<lt::peer_ban_alert, lt::peer_blocked_alert>(alert, [](const auto &event) { return peer_of(event); });
    }

    BlockReason AlertBatch::block_reason(const std::size_t index) const
    {
        return read_as<lt::peer_blocked_alert>(m_alerts.at(index), [](const auto &alert)
        {
            switch (alert.reason)
            {
            case lt::peer_blocked_alert::ip_filter: return BlockReason::IpFilter;
            case lt::peer_blocked_alert::port_filter: return BlockReason::PortFilter;
            case lt::peer_blocked_alert::i2p_mixed: return BlockReason::I2pMixed;
            case lt::peer_blocked_alert::privileged_ports: return BlockReason::PrivilegedPorts;
            case lt::peer_blocked_alert::utp_disabled: return BlockReason::UtpDisabled;
            case lt::peer_blocked_alert::tcp_disabled: return BlockReason::TcpDisabled;
            default: return BlockReason::Other;
            }
        });
    }
}
