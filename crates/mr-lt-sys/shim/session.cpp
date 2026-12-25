#include <algorithm>
#include <clocale>
#include <mutex>
#include <set>
#include <stdexcept>
#include <string_view>
#include <unordered_map>

#include <langinfo.h>
#include <linux/close_range.h>
#include <sys/syscall.h>
#include <unistd.h>
#include <boost/version.hpp>
#include <libtorrent/alert_types.hpp>
#include <libtorrent/announce_entry.hpp>
#include <libtorrent/extensions.hpp>
#include <libtorrent/extensions/smart_ban.hpp>
#include <libtorrent/extensions/ut_metadata.hpp>
#include <libtorrent/extensions/ut_pex.hpp>
#include <libtorrent/ip_filter.hpp>
#include <libtorrent/peer_class_type_filter.hpp>
#include <libtorrent/session_params.hpp>
#include <libtorrent/session_stats.hpp>
#include <openssl/crypto.h>
#if LIBTORRENT_VERSION_NUM >= 20100
#include <libtorrent/extensions/i2p_pex.hpp>
#endif

#include "convert.h"
#include "disk_io.h"

namespace mr
{
    namespace
    {
        /// Stops a torrent as soon as it leaves a checking or metadata state, so that the caller
        /// decides what happens next. Ported from upstream's nativetorrentextension.cpp.
        class TorrentPlugin final : public lt::torrent_plugin
        {
        public:
            explicit TorrentPlugin(lt::torrent_handle torrent)
                : m_torrent {std::move(torrent)}
            {
                on_state(m_torrent.status({}).state);
            }

        private:
            void on_state(const lt::torrent_status::state_t state) override
            {
                // A new check of a torrent that waits for its check begins with the resume data. A pause here would keep
                // that check from ever starting.
                const bool checks_again = (m_state == lt::torrent_status::checking_files)
                    && (state == lt::torrent_status::checking_resume_data);
                if (!checks_again
                    && ((m_state == lt::torrent_status::downloading_metadata) || (m_state == lt::torrent_status::checking_files)))
                {
                    m_torrent.unset_flags(lt::torrent_flags::auto_managed);
                    m_torrent.pause();
                }
                m_state = state;
            }

            lt::torrent_handle m_torrent;
            lt::torrent_status::state_t m_state = lt::torrent_status::checking_resume_data;
        };

        struct NativeState
        {
            lt::torrent_status status;
            std::vector<lt::announce_entry> trackers;
            std::set<std::string> url_seeds;
        };

        int setting_index(const rust::Str name, const int type)
        {
            const int index = lt::setting_by_name(native(name));
            if ((index < 0) || ((index & lt::settings_pack::type_mask) != type))
                throw std::invalid_argument {"unknown setting " + native(name)};
            return index;
        }
    }

    /// Ported from upstream's nativesessionextension.cpp.
    class SessionPlugin final : public lt::plugin
    {
    public:
        bool is_listening() const { return m_listening.load(std::memory_order_relaxed); }

        NativeState take_state(const std::uint64_t key)
        {
            const std::lock_guard lock {m_mutex};
            const auto entry = m_states.extract(key);
            if (entry.empty())
                throw std::out_of_range {"no initial state"};
            return std::move(entry.mapped());
        }

    private:
        void added(const lt::session_handle &session) override { m_session = session; }
        lt::feature_flags_t implemented_features() override { return alert_feature; }

        std::shared_ptr<lt::torrent_plugin> new_torrent(const lt::torrent_handle &torrent, const lt::client_data_t data) override
        {
            if (const std::uint64_t key = to_key(data); key != 0)
            {
                NativeState state {torrent.status(), torrent.trackers(), torrent.url_seeds()};
                const std::lock_guard lock {m_mutex};
                m_states.insert_or_assign(key, std::move(state));
            }
            return std::make_shared<TorrentPlugin>(torrent);
        }

        void on_alert(const lt::alert *alert) override
        {
            if (lt::alert_cast<lt::session_stats_alert>(alert))
            {
                m_listening.store(m_session.is_listening(), std::memory_order_relaxed);
            }
            else if (const auto *rejected = lt::alert_cast<lt::fastresume_rejected_alert>(alert))
            {
                rejected->handle.unset_flags(lt::torrent_flags::auto_managed);
                rejected->handle.pause();
            }
        }

        lt::session_handle m_session;
        std::atomic<bool> m_listening = false;
        std::mutex m_mutex;
        std::unordered_map<std::uint64_t, NativeState> m_states;
    };

    void ensure_utf8_locale()
    {
        static std::once_flag once;
        std::call_once(once, []
        {
            const auto is_utf8 = [] { return std::string_view {nl_langinfo(CODESET)} == "UTF-8"; };
            if (!is_utf8())
                std::setlocale(LC_CTYPE, "");
            if (!is_utf8())
                std::setlocale(LC_CTYPE, "C.UTF-8");
        });
    }

    Versions versions()
    {
        return {text(lt::version()), text(BOOST_LIB_VERSION), text(OpenSSL_version(OPENSSL_VERSION_STRING))};
    }

    void close_descriptors_on_exec()
    {
        // libtorrent opens its sockets without this mark. Before Linux 5.11 nothing happens.
        ::syscall(SYS_close_range, 3U, ~0U, CLOSE_RANGE_CLOEXEC);
    }

    std::int64_t clock_now()
    {
        return clock_seconds(lt::clock_type::now());
    }

    rust::Vec<Metric> session_metrics()
    {
        rust::Vec<Metric> result;
        for (const lt::stats_metric &metric : lt::session_stats_metrics())
            result.push_back({text(metric.name), metric.value_index, metric.type == lt::metric_type_t::gauge});
        return result;
    }

    std::unique_ptr<SettingsPack> new_settings_pack()
    {
        return std::make_unique<SettingsPack>();
    }

    bool has_setting(const rust::Str name)
    {
        return lt::setting_by_name(native(name)) >= 0;
    }

    void SettingsPack::set_int(const rust::Str name, const std::int32_t value)
    {
        native.set_int(setting_index(name, lt::settings_pack::int_type_base), value);
    }

    void SettingsPack::set_bool(const rust::Str name, const bool value)
    {
        native.set_bool(setting_index(name, lt::settings_pack::bool_type_base), value);
    }

    void SettingsPack::set_str(const rust::Str name, const rust::Str value)
    {
        native.set_str(setting_index(name, lt::settings_pack::string_type_base), mr::native(value));
    }

    SessionProxy::SessionProxy(lt::session_proxy proxy)
        : m_proxy {std::move(proxy)}
    {
    }

    std::unique_ptr<Session> new_session(const SettingsPack &settings, const SessionOptions options)
    {
        return std::make_unique<Session>(settings, options);
    }

    Session::Session(const SettingsPack &settings, const SessionOptions &options)
        : m_plugin {std::make_shared<SessionPlugin>()}
        , m_outstanding {std::make_shared<std::atomic_flag>()}
    {
        ensure_utf8_locale();

        // An empty list, because the default one would add extensions before we choose them.
        lt::session_params params {settings.native, std::vector<std::shared_ptr<lt::plugin>> {}};
        params.disk_io_constructor = [type = options.disk_io]
            (lt::io_context &context, const lt::settings_interface &settings, lt::counters &counters)
        {
            return make_disk_io(type, context, settings, counters);
        };
#if LIBTORRENT_VERSION_NUM >= 20100
        params.flags |= lt::session::paused;
        m_native = std::make_shared<lt::session>(std::move(params));
#else
        m_native = std::make_shared<lt::session>(std::move(params), lt::session::paused);
#endif
        m_native->add_extension(&lt::create_smart_ban_plugin);
        m_native->add_extension(&lt::create_ut_metadata_plugin);
        if (options.pex)
            m_native->add_extension(&lt::create_ut_pex_plugin);
#if (LIBTORRENT_VERSION_NUM >= 20100) && TORRENT_USE_I2P
        if (options.i2p_pex)
            m_native->add_extension(&lt::create_i2p_pex_plugin);
#endif
        m_native->add_extension(m_plugin);
    }

    void Session::set_alert_waker(rust::Box<AlertWaker> waker) const
    {
        // `std::function` needs a copyable target.
        m_native->set_alert_notify([waker = std::make_shared<rust::Box<AlertWaker>>(std::move(waker))] { (*waker)->wake(); });
    }

    void Session::apply_settings(const SettingsPack &settings) const { m_native->apply_settings(settings.native); }

    void Session::add_torrent(const AddParams &params, const std::uint64_t key) const
    {
        lt::add_torrent_params copy = params.native;
        copy.userdata = to_client_data(key);
        m_native->async_add_torrent(std::move(copy));
    }

    void Session::remove_torrent(const TorrentHandle &torrent, const RemoveMode mode) const
    {
        const auto flags = [mode]() -> lt::remove_flags_t
        {
            switch (mode)
            {
            case RemoveMode::DeletePartfile:
                return lt::session::delete_partfile;
            case RemoveMode::DeleteFiles:
                return lt::session::delete_files;
            default:
                return {};
            }
        }();
        m_native->remove_torrent(torrent.native, flags);
    }

    void Session::pause() const { m_native->pause(); }
    void Session::resume() const { m_native->resume(); }
    bool Session::is_listening() const { return m_plugin->is_listening(); }
    void Session::post_torrent_updates() const { m_native->post_torrent_updates(); }
    void Session::post_session_stats() const { m_native->post_session_stats(); }

    void Session::set_ip_filter(const rust::Slice<const IpRange4> v4, const rust::Slice<const IpRange6> v6) const
    {
        lt::ip_filter filter;
        // Boost.Asio compares addresses by value and libtorrent asserts on a reversed range.
        const auto add = [&filter](const auto &first, const auto &last)
        {
            if (last < first)
                throw std::invalid_argument {"reversed address range"};
            filter.add_rule(first, last, lt::ip_filter::blocked);
        };
        for (const IpRange4 &range : v4)
            add(lt::address_v4 {range.first}, lt::address_v4 {range.last});
        for (const IpRange6 &range : v6)
            add(lt::address_v6 {range.first}, lt::address_v6 {range.last});
        m_native->set_ip_filter(std::move(filter));
    }

    void Session::configure_peer_classes(const bool ignore_limits_on_lan, const bool limit_utp) const
    {
        const auto mask = [](const lt::peer_class_t peer_class) { return std::uint32_t {1} << static_cast<std::uint32_t>(peer_class); };
        lt::ip_filter filter;
        filter.add_rule(lt::address_v4::any(), lt::address_v4::broadcast(), mask(lt::session::global_peer_class_id));
        filter.add_rule(lt::address_v6::any(), lt::make_address("ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff")
            , mask(lt::session::global_peer_class_id));
        if (ignore_limits_on_lan)
        {
            constexpr std::pair<const char *, const char *> LOCAL_RANGES[] =
            {
                {"10.0.0.0", "10.255.255.255"},
                {"172.16.0.0", "172.31.255.255"},
                {"192.168.0.0", "192.168.255.255"},
                {"169.254.0.0", "169.254.255.255"},
                {"127.0.0.0", "127.255.255.255"},
                {"fe80::", "febf:ffff:ffff:ffff:ffff:ffff:ffff:ffff"},
                {"fc00::", "fdff:ffff:ffff:ffff:ffff:ffff:ffff:ffff"},
                {"::1", "::1"}
            };
            for (const auto &[first, last] : LOCAL_RANGES)
                filter.add_rule(lt::make_address(first), lt::make_address(last), mask(lt::session::local_peer_class_id));
        }
        m_native->set_peer_class_filter(filter);

        using Types = lt::peer_class_type_filter;
        Types types;
        for (const auto type : {Types::tcp_socket, Types::ssl_tcp_socket, Types::i2p_socket})
            types.add(type, lt::session::tcp_peer_class_id);
        if (!limit_utp)
        {
            for (const auto type : {Types::utp_socket, Types::ssl_utp_socket})
                types.disallow(type, lt::session::global_peer_class_id);
        }
        m_native->set_peer_class_type_filter(types);
    }

    rust::Vec<std::int32_t> Session::add_port_mapping(const PortProtocol protocol, const std::uint16_t port) const
    {
        const auto native_protocol = (protocol == PortProtocol::Udp) ? lt::session::udp : lt::session::tcp;
        rust::Vec<std::int32_t> result;
        for (const lt::port_mapping_t mapping : m_native->add_port_mapping(native_protocol, port, port))
            result.push_back(static_cast<std::int32_t>(mapping));
        return result;
    }

    void Session::delete_port_mapping(const std::int32_t mapping) const
    {
        m_native->delete_port_mapping(lt::port_mapping_t {mapping});
    }

    std::unique_ptr<AlertBatch> Session::pop_alerts() const
    {
        if (m_outstanding->test_and_set(std::memory_order_acquire))
            throw std::logic_error {"the previous alert batch is still alive"};
        return std::make_unique<AlertBatch>(m_native, m_outstanding);
    }

    InitialState Session::take_initial_state(const std::uint64_t key) const
    {
        const NativeState state = m_plugin->take_state(key);
        InitialState result {to_status(state.status), {}, {}};
        for (const lt::announce_entry &tracker : state.trackers)
            result.trackers.push_back({text(tracker.url), tracker.tier});
        for (const std::string &url : state.url_seeds)
            result.url_seeds.push_back(text(url));
        return result;
    }

    bool Session::wait_for_alert(const std::int32_t milliseconds) const
    {
        return m_native->wait_for_alert(std::chrono::milliseconds {milliseconds}) != nullptr;
    }

    std::unique_ptr<SessionProxy> Session::abort() const
    {
        return std::make_unique<SessionProxy>(m_native->abort());
    }
}
