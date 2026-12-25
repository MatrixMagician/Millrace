#include "disk_io.h"

#include <algorithm>
#include <cctype>
#include <filesystem>
#include <map>
#include <string>
#include <string_view>
#include <unordered_map>

#include <libtorrent/add_torrent_params.hpp>
#include <libtorrent/disk_buffer_holder.hpp>
#include <libtorrent/download_priority.hpp>
#include <libtorrent/mmap_disk_io.hpp>
#include <libtorrent/peer_request.hpp>
#include <libtorrent/posix_disk_io.hpp>
#include <libtorrent/session.hpp>
#include <libtorrent/storage_defs.hpp>
#include <libtorrent/version.hpp>
#if LIBTORRENT_VERSION_NUM >= 20100
#include <libtorrent/pread_disk_io.hpp>
#endif

#include "convert.h"

namespace mr
{
    namespace
    {
        namespace fs = std::filesystem;

        constexpr std::string_view INCOMPLETE = ".!qB";

        bool is_incomplete(const std::string &path)
        {
            if (path.size() <= INCOMPLETE.size())
                return false;
            const auto same = [](const unsigned char a, const unsigned char b) { return std::tolower(a) == std::tolower(b); };
            return std::equal(INCOMPLETE.rbegin(), INCOMPLETE.rend(), path.rbegin(), same);
        }

#if LIBTORRENT_VERSION_NUM >= 20100
        namespace DiskStatus = lt::disk_status;
#else
        using DiskStatus = lt::status_t;
#endif

        struct StorageData
        {
            std::string save_path;
            // Only the names that `adopt_complete_files` needs. A copy of all files takes much memory with many torrents.
            std::map<lt::file_index_t, std::string> incomplete;
            lt::aux::vector<lt::download_priority_t, lt::file_index_t> priorities;
        };

        class DiskIoWrapper final : public lt::disk_interface
        {
        public:
            explicit DiskIoWrapper(std::unique_ptr<lt::disk_interface> inner)
                : m_inner {std::move(inner)}
            {
            }

            lt::storage_holder new_torrent(const lt::storage_params &params, const std::shared_ptr<void> &torrent) override
            {
                lt::storage_holder holder = m_inner->new_torrent(params, torrent);
#if LIBTORRENT_VERSION_NUM >= 20100
                const lt::filenames files {params.files, params.renamed_files};
#else
                const lt::file_storage &files = params.mapped_files ? *params.mapped_files : params.files;
#endif
                std::map<lt::file_index_t, std::string> incomplete;
                for (const lt::file_index_t index : files.file_range())
                {
                    if (files.pad_file_at(index))
                        continue;
                    if (std::string path = files.file_path(index); is_incomplete(path))
                        incomplete.emplace(index, std::move(path));
                }
                m_storages.insert_or_assign(static_cast<lt::storage_index_t>(holder), StorageData
                {
                    .save_path = std::string(params.path),
                    .incomplete = std::move(incomplete),
                    .priorities = params.priorities
                });
                return holder;
            }

            void remove_torrent(const lt::storage_index_t storage) override
            {
                m_inner->remove_torrent(storage);
                m_storages.erase(storage);
            }

            void async_read(lt::storage_index_t storage, const lt::peer_request &request
                , std::function<void (lt::disk_buffer_holder, const lt::storage_error &)> handler, lt::disk_job_flags_t flags) override
            {
                m_inner->async_read(storage, request, std::move(handler), flags);
            }

            bool async_write(lt::storage_index_t storage, const lt::peer_request &request, const char *buffer
                , std::shared_ptr<lt::disk_observer> observer, std::function<void (const lt::storage_error &)> handler
                , lt::disk_job_flags_t flags) override
            {
                return m_inner->async_write(storage, request, buffer, std::move(observer), std::move(handler), flags);
            }

            void async_hash(lt::storage_index_t storage, lt::piece_index_t piece, lt::span<lt::sha256_hash> v2
                , lt::disk_job_flags_t flags
                , std::function<void (lt::piece_index_t, const lt::sha1_hash &, const lt::storage_error &)> handler) override
            {
                m_inner->async_hash(storage, piece, v2, flags, std::move(handler));
            }

            void async_hash2(lt::storage_index_t storage, lt::piece_index_t piece, int offset, lt::disk_job_flags_t flags
                , std::function<void (lt::piece_index_t, const lt::sha256_hash &, const lt::storage_error &)> handler) override
            {
                m_inner->async_hash2(storage, piece, offset, flags, std::move(handler));
            }

            void async_move_storage(lt::storage_index_t storage, std::string path, lt::move_flags_t flags
                , std::function<void (lt::status_t, const std::string &, const lt::storage_error &)> handler) override
            {
                if (flags == lt::move_flags_t::dont_replace)
                    adopt_complete_files(storage, path);

                m_inner->async_move_storage(storage, path, flags
                    , [this, storage, target = path, handler = std::move(handler)]
                        (const lt::status_t status, const std::string &path, const lt::storage_error &error)
                {
                    if ((status != DiskStatus::fatal_disk_error) && (status != DiskStatus::file_exist))
                    {
                        if (const auto found = m_storages.find(storage); found != m_storages.end())
                            found->second.save_path = target;
                    }
                    handler(status, path, error);
                });
            }

            void async_release_files(lt::storage_index_t storage, std::function<void ()> handler) override
            {
                m_inner->async_release_files(storage, std::move(handler));
            }

            void async_check_files(lt::storage_index_t storage, const lt::add_torrent_params *resume
                , lt::aux::vector<std::string, lt::file_index_t> links
                , std::function<void (lt::status_t, const lt::storage_error &)> handler) override
            {
                if (const auto found = m_storages.find(storage); found != m_storages.end())
                    adopt_complete_files(storage, found->second.save_path);
                m_inner->async_check_files(storage, resume, std::move(links), std::move(handler));
            }

            void async_stop_torrent(lt::storage_index_t storage, std::function<void ()> handler) override
            {
                m_inner->async_stop_torrent(storage, std::move(handler));
            }

            void async_rename_file(lt::storage_index_t storage, lt::file_index_t index, std::string name
                , std::function<void (const std::string &, lt::file_index_t, const lt::storage_error &)> handler) override
            {
                m_inner->async_rename_file(storage, index, std::move(name)
                    , [this, storage, handler = std::move(handler)]
                        (const std::string &name, const lt::file_index_t index, const lt::storage_error &error)
                {
                    if (const auto found = m_storages.find(storage); !error && (found != m_storages.end()))
                    {
                        if (is_incomplete(name))
                            found->second.incomplete.insert_or_assign(index, name);
                        else
                            found->second.incomplete.erase(index);
                    }
                    handler(name, index, error);
                });
            }

            void async_delete_files(lt::storage_index_t storage, lt::remove_flags_t options
                , std::function<void (const lt::storage_error &)> handler) override
            {
                m_inner->async_delete_files(storage, options, std::move(handler));
            }

            void async_set_file_priority(lt::storage_index_t storage
                , lt::aux::vector<lt::download_priority_t, lt::file_index_t> priorities
                , std::function<void (const lt::storage_error &, lt::aux::vector<lt::download_priority_t, lt::file_index_t>)> handler) override
            {
                m_inner->async_set_file_priority(storage, std::move(priorities)
                    , [this, storage, handler = std::move(handler)]
                        (const lt::storage_error &error, lt::aux::vector<lt::download_priority_t, lt::file_index_t> priorities)
                {
                    if (const auto found = m_storages.find(storage); found != m_storages.end())
                        found->second.priorities = priorities;
                    handler(error, std::move(priorities));
                });
            }

            void async_clear_piece(lt::storage_index_t storage, lt::piece_index_t index
                , std::function<void (lt::piece_index_t)> handler) override
            {
                m_inner->async_clear_piece(storage, index, std::move(handler));
            }

            void update_stats_counters(lt::counters &counters) const override { m_inner->update_stats_counters(counters); }
            std::vector<lt::open_file_state> get_status(lt::storage_index_t storage) const override { return m_inner->get_status(storage); }
            void abort(const bool wait) override { m_inner->abort(wait); }
            void submit_jobs() override { m_inner->submit_jobs(); }
            void settings_updated() override { m_inner->settings_updated(); }

        private:
            void adopt_complete_files(const lt::storage_index_t storage, const fs::path &save_path)
            {
                const auto found = m_storages.find(storage);
                if (found == m_storages.end())
                    return;

                const StorageData &data = found->second;
                for (const auto &[index, path] : data.incomplete)
                {
                    if ((data.priorities.end_index() > index) && (data.priorities[index] == lt::dont_download))
                        continue;

                    const fs::path incomplete = save_path / path;
                    const fs::path complete = save_path / path.substr(0, path.size() - INCOMPLETE.size());
                    std::error_code error;
                    if (!fs::exists(complete, error))
                        continue;
                    // As upstream, a failed removal keeps both files. A missing file is no failure.
                    fs::remove(incomplete, error);
                    if (!error)
                        fs::rename(complete, incomplete, error);
                }
            }

            std::unique_ptr<lt::disk_interface> m_inner;
            // libtorrent calls the interface and its handlers on the network thread only.
            std::unordered_map<lt::storage_index_t, StorageData> m_storages;
        };
    }

    std::unique_ptr<lt::disk_interface> make_disk_io(const DiskIo type, lt::io_context &context
        , const lt::settings_interface &settings, lt::counters &counters)
    {
        const auto constructor = [type]() -> lt::disk_io_constructor_type
        {
            switch (type)
            {
            case DiskIo::Mmap:
                return lt::mmap_disk_io_constructor;
            case DiskIo::Posix:
                return lt::posix_disk_io_constructor;
#if LIBTORRENT_VERSION_NUM >= 20100
            case DiskIo::Pread:
                return lt::pread_disk_io_constructor;
#endif
            default:
                return lt::default_disk_io_constructor;
            }
        }();
        return std::make_unique<DiskIoWrapper>(constructor(context, settings, counters));
    }
}
