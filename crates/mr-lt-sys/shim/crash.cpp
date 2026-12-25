// Reports crashes. Ported from upstream's `signalhandler.cpp`, which does work in the handler that is not safe there.
// This handler only calls what is, and leaves the rest to a new process of the same program.

#include <array>
#include <atomic>
#include <cerrno>
#include <csignal>
#include <cstdlib>
#include <cstring>
#include <ctime>
#include <string>
#include <string_view>

#include <linux/close_range.h>
#include <netinet/in.h>
#include <sys/socket.h>
#include <sys/syscall.h>
#include <sys/un.h>
#include <sys/wait.h>
#include <ucontext.h>
#include <unistd.h>
#include <unwind.h>

#include "convert.h"

// From libgcc, whose own functions use it. Its header is not installed.
extern "C" const void *_Unwind_Find_FDE(void *address, void *bases);

#if defined(__aarch64__) || defined(__x86_64__)
// Calls the function with the argument on another stack. The frame pointer leads back to the old one, for the unwinder
// too.
extern "C" void mr_call_on_stack(void *argument, void (*function)(void *), void *stack_end);
#endif

#if defined(__aarch64__)
asm(R"(
.pushsection .text
.type mr_call_on_stack, %function
.hidden mr_call_on_stack
.globl mr_call_on_stack
mr_call_on_stack:
    .cfi_startproc
    stp x29, x30, [sp, #-16]!
    .cfi_def_cfa_offset 16
    .cfi_offset 29, -16
    .cfi_offset 30, -8
    mov x29, sp
    .cfi_def_cfa_register 29
    mov sp, x2
    blr x1
    mov sp, x29
    .cfi_def_cfa_register 31
    ldp x29, x30, [sp], #16
    .cfi_def_cfa_offset 0
    .cfi_restore 29
    .cfi_restore 30
    ret
    .cfi_endproc
.size mr_call_on_stack, . - mr_call_on_stack
.popsection
)");
#elif defined(__x86_64__)
asm(R"(
.pushsection .text
.type mr_call_on_stack, @function
.hidden mr_call_on_stack
.globl mr_call_on_stack
mr_call_on_stack:
    .cfi_startproc
    pushq %rbp
    .cfi_def_cfa_offset 16
    .cfi_offset 6, -16
    movq %rsp, %rbp
    .cfi_def_cfa_register 6
    movq %rdx, %rsp
    call *%rsi
    leave
    .cfi_def_cfa 7, 8
    ret
    .cfi_endproc
.size mr_call_on_stack, . - mr_call_on_stack
.popsection
)");
#endif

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
        // Where the crash happened and the call that led there, if only the latter is on the stack that gets unwound.
        std::uintptr_t place;
        std::uintptr_t caller;
    };

    // Static, because the stack of a handler can be small.
    Trace trace {};
    // Rust gives its threads 12 KiB for handlers with musl, and the unwinder of LLVM alone needs more.
    alignas(16) std::array<char, 256 * 1024> report_stack;
    std::atomic<bool> main_thread_waits {false};

    void print(const char *text)
    {
        const std::size_t size = std::strlen(text);
        if (::write(STDERR_FILENO, text, size) < static_cast<ssize_t>(size))
            [[maybe_unused]] const ssize_t written = ::write(STDOUT_FILENO, text, size);
    }

    bool add_address(const std::uintptr_t address)
    {
        if ((trace.size + ADDRESS_SIZE) >= trace.text.size())
            return false;
        if (trace.size > 0)
            trace.text[trace.size++] = ',';
        trace.text[trace.size++] = '0';
        trace.text[trace.size++] = 'x';
        for (int shift = 60; shift >= 0; shift -= 4)
            trace.text[trace.size++] = "0123456789abcdef"[(address >> shift) & 0xf];
        return true;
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
        if ((trace.caller != 0) && (address == trace.caller))
        {
            trace.caller = 0;
            if (!add_address(trace.place))
                return _URC_END_OF_STACK;
        }
        return add_address(address) ? _URC_NO_REASON : _URC_END_OF_STACK;
    }

    bool can_unwind(const std::uintptr_t address)
    {
        std::array<void *, 3> bases {};
        return _Unwind_Find_FDE(reinterpret_cast<void *>(address), bases.data()) != nullptr;
    }

    // Linkers can leave the stubs that call into libraries without a description of their stack, and a wild pointer to a
    // function leads to no code at all. The trace would end there, so it goes on from the call that led there, which
    // has only stored its return address yet.
    void trace_stack(ucontext_t &context)
    {
#if defined(__aarch64__)
        auto &place = context.uc_mcontext.pc;
        const auto old_place = place;
        if (!can_unwind(place) && can_unwind(context.uc_mcontext.regs[30] - 4))
        {
            trace.place = place;
            place = trace.caller = context.uc_mcontext.regs[30] - 4;
        }
        _Unwind_Backtrace(add_frame, nullptr);
        // A core dump shows the place itself.
        place = old_place;
#elif defined(__x86_64__)
        greg_t &place = context.uc_mcontext.gregs[REG_RIP];
        greg_t &stack = context.uc_mcontext.gregs[REG_RSP];
        const greg_t old_place = place;
        const greg_t old_stack = stack;
        if (!can_unwind(place))
        {
            const greg_t caller = *reinterpret_cast<const greg_t *>(stack) - 1;
            if (can_unwind(caller))
            {
                trace.place = place;
                trace.caller = caller;
                place = caller;
                stack += sizeof(greg_t);
            }
        }
        _Unwind_Backtrace(add_frame, nullptr);
        // A core dump shows the place itself.
        place = old_place;
        stack = old_stack;
#else
        static_cast<void>(context);
        _Unwind_Backtrace(add_frame, nullptr);
#endif
    }

    bool leads_to_x_server(const int descriptor)
    {
        sockaddr_storage address {};
        socklen_t size = sizeof(address);
        if (::getpeername(descriptor, reinterpret_cast<sockaddr *>(&address), &size) != 0)
            return false;
        if (address.ss_family == AF_UNIX)
        {
            const char *path = reinterpret_cast<const sockaddr_un &>(address).sun_path;
            // An abstract name starts with a zero.
            return std::string_view(path + ((*path == '\0') ? 1 : 0)).starts_with("/tmp/.X11-unix/");
        }
        // SSH forwards a display over TCP. A peer of a torrent can have such a port too, but is of no use anymore.
        in_port_t port = 0;
        if (address.ss_family == AF_INET)
            port = ntohs(reinterpret_cast<const sockaddr_in &>(address).sin_port);
        else if (address.ss_family == AF_INET6)
            port = ntohs(reinterpret_cast<const sockaddr_in6 &>(address).sin6_port);
        return (port >= 6000) && (port < 6100);
    }

    // Xlib ends the program once its connection is gone, so the thread of the interface must not see that.
    bool stop_main_thread()
    {
        const pid_t process = ::getpid();
        if (::gettid() == process)
            return true;
        // Its handler waits, because this thread reports already.
        ::syscall(SYS_tgkill, process, process, SIGABRT);
        for (int tries = 0; (tries < 1000) && !main_thread_waits; ++tries)
        {
            const timespec pause {.tv_sec = 0, .tv_nsec = 1'000'000};
            ::nanosleep(&pause, nullptr);
        }
        return main_thread_waits;
    }

    // GTK now and then keeps the X server to itself for a moment. After a crash in that moment the server would serve
    // nobody else, neither the dialog of the new process, for which this one waits, nor the rest of the desktop.
    void leave_x_server()
    {
        bool is_stopped = false;
        // The connection is as old as the program, so its number is low.
        for (int descriptor = 3; descriptor < 1024; ++descriptor)
        {
            if (!leads_to_x_server(descriptor))
                continue;
            if (!is_stopped && !stop_main_thread())
                return;
            is_stopped = true;
            ::shutdown(descriptor, SHUT_RDWR);
        }
    }

    void report(const char *signal_name, ucontext_t &context)
    {
        print(texts->heading.c_str());
        print(signal_name);
        trace_stack(context);
        // Only now, because the main thread could stop with a lock that the trace needs.
        leave_x_server();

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

    struct Crash
    {
        const char *signal_name;
        ucontext_t *context;
    };

    // Only one thread ever reports, so the stack has one user.
    void report_on_large_stack(Crash crash)
    {
        const auto run = [](void *argument)
        {
            const auto *crash = static_cast<const Crash *>(argument);
            report(crash->signal_name, *crash->context);
        };
#if defined(__aarch64__) || defined(__x86_64__)
        mr_call_on_stack(&crash, run, report_stack.data() + report_stack.size());
#else
        run(&crash);
#endif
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
            report_on_large_stack({((signal == SIGABRT) ? "SIGABRT" : "SIGSEGV"), static_cast<ucontext_t *>(context)});
        else if (before != self)
        {
            if (self == ::getpid())
                main_thread_waits = true;
            // The other thread ends the program.
            for (;;) ::pause();
        }

        // The signal waits until this function returns, so a core dump shows the place of the crash.
        ::signal(signal, SIG_DFL);
        ::raise(signal);
    }
}

#if !defined(__GLIBC__)
// Takes the place of the one in musl, which has no description of its stack, so a trace would end there. The handler
// finds its way out of `syscall`, which leads back to this function.
extern "C" [[noreturn]] void abort()
{
    ::syscall(SYS_tgkill, ::getpid(), ::gettid(), SIGABRT);
    // Something ignores or blocks the signal.
    ::signal(SIGABRT, SIG_DFL);
    sigset_t aborts;
    sigemptyset(&aborts);
    sigaddset(&aborts, SIGABRT);
    ::pthread_sigmask(SIG_UNBLOCK, &aborts, nullptr);
    ::syscall(SYS_tgkill, ::getpid(), ::gettid(), SIGABRT);
    ::_exit(127);
}
#endif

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
