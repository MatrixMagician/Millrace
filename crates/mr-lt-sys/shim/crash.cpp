// Reports crashes. Ported from upstream's `signalhandler.cpp`, which does work in the handler that is not safe there.
// This handler only calls what is, and leaves the rest to a new process of the same program.

#include <array>
#include <atomic>
#include <cerrno>
#include <csignal>
#include <cstdlib>
#include <cstring>
#include <string>

#include <linux/close_range.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>
#include <unwind.h>

#include "convert.h"

namespace
{
    constexpr std::size_t MOST_FRAMES = 256;
    // `0x`, 16 digits and a comma.
    constexpr std::size_t ADDRESS_SIZE = 19;

    struct Texts
    {
        std::string heading;
        std::string option;
    };

    // Never freed, because a program can still crash while it ends.
    const Texts *texts = nullptr;
    struct sigaction rust_action {};

    struct Trace
    {
        std::array<char, (MOST_FRAMES * ADDRESS_SIZE) + 1> text;
        std::size_t size;
    };

    // Static, because the stack of a handler can be small.
    Trace trace {};

    void print(const char *text)
    {
        const std::size_t size = std::strlen(text);
        if (::write(STDERR_FILENO, text, size) < static_cast<ssize_t>(size))
            [[maybe_unused]] const ssize_t written = ::write(STDOUT_FILENO, text, size);
    }

    _Unwind_Reason_Code add_frame(_Unwind_Context *context, void *)
    {
        int is_exact = 0;
        std::uintptr_t address = _Unwind_GetIPInfo(context, &is_exact);
        if (address == 0)
            return _URC_END_OF_STACK;
        // A return address belongs to the line after the call.
        if (is_exact == 0)
            --address;
        if ((trace.size + ADDRESS_SIZE) >= trace.text.size())
            return _URC_END_OF_STACK;
        if (trace.size > 0)
            trace.text[trace.size++] = ',';
        trace.text[trace.size++] = '0';
        trace.text[trace.size++] = 'x';
        for (int shift = 60; shift >= 0; shift -= 4)
            trace.text[trace.size++] = "0123456789abcdef"[(address >> shift) & 0xf];
        return _URC_NO_REASON;
    }

    void report(const char *signal_name)
    {
        print(texts->heading.c_str());
        print(signal_name);
        _Unwind_Backtrace(add_frame, nullptr);

        // Unlike `fork`, this one may be called here.
        const pid_t child = ::_Fork();
        if (child == 0)
        {
            sigset_t none;
            sigemptyset(&none);
            ::sigprocmask(SIG_SETMASK, &none, nullptr);
            // Our sockets and the lock of the profile are not for the new process.
            ::syscall(SYS_close_range, 3U, ~0U, 0U);
            // This is the program that crashed, even if another version has taken its place on the disk.
            const char *path = "/proc/self/exe";
            const char *arguments[] = {program_invocation_name, texts->option.c_str(), signal_name, trace.text.data(), nullptr};
            ::execv(path, const_cast<char **>(arguments));
            ::_exit(127);
        }
        int status = 1;
        if (child > 0)
        {
            status = 0;
            while ((::waitpid(child, &status, 0) < 0) && (errno == EINTR)) {}
        }
        if (status != 0)
        {
            // Better than nothing.
            print("\n```\n");
            print(trace.text.data());
            print("\n```\n\n");
        }
    }

    void handle(const int signal, siginfo_t *info, void *context)
    {
        // Rust tells of a stack that overflows and then aborts, which leads back here. Otherwise it only takes its
        // handler off. If SIGABRT were blocked, `abort` would end the program without a report.
        if ((signal == SIGSEGV) && (rust_action.sa_flags & SA_SIGINFO))
        {
            sigset_t aborts;
            sigemptyset(&aborts);
            sigaddset(&aborts, SIGABRT);
            ::pthread_sigmask(SIG_UNBLOCK, &aborts, nullptr);
            rust_action.sa_sigaction(signal, info, context);
            ::pthread_sigmask(SIG_BLOCK, &aborts, nullptr);
        }

        static std::atomic<pid_t> reporter {0};
        const pid_t self = ::gettid();
        pid_t before = 0;
        if (reporter.compare_exchange_strong(before, self))
            report((signal == SIGABRT) ? "SIGABRT" : "SIGSEGV");
        else if (before != self)
            // The other thread ends the program.
            for (;;) ::pause();

        // The signal waits until this function returns, so a core dump shows the place of the crash.
        ::signal(signal, SIG_DFL);
        ::raise(signal);
    }
}

namespace mr
{
    void report_crashes(const rust::Str heading, const rust::Str option)
    {
        if (texts)
            return;
        texts = new Texts {native(heading), native(option)};
        // The first call may load a library, which a handler must not do.
        _Unwind_Backtrace([](_Unwind_Context *, void *) { return _URC_END_OF_STACK; }, nullptr);

        struct sigaction action {};
        action.sa_sigaction = handle;
        action.sa_flags = SA_SIGINFO | SA_ONSTACK;
        sigemptyset(&action.sa_mask);
        // A crash of the handler itself then ends the program at once.
        sigaddset(&action.sa_mask, SIGABRT);
        sigaddset(&action.sa_mask, SIGSEGV);
        ::sigaction(SIGSEGV, &action, &rust_action);
        ::sigaction(SIGABRT, &action, nullptr);
    }
}
