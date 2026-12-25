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
    // For Rust's own handler and the signal of its abort. The stack that Rust gives its threads for handlers is too small
    // for both signals on x86_64 with musl, where the program then ended with SIGSEGV.
    alignas(16) std::array<char, 64 * 1024> overflow_stack;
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

    // Moves the place of an interruption while a trace is made. The unwinder of LLVM, which comes with musl, takes every
    // place for a return address and describes the stack as it was before that instruction. Right after the stack pointer
    // has moved that is wrong, and after an overflow it leads into memory that cannot be read.
    class PlaceForUnwinder
    {
    public:
        explicit PlaceForUnwinder([[maybe_unused]] ucontext_t &context)
#if !defined(__GLIBC__) && defined(__aarch64__)
            : m_place {&context.uc_mcontext.pc}
#elif !defined(__GLIBC__) && defined(__x86_64__)
            : m_place {&context.uc_mcontext.gregs[REG_RIP]}
#endif
        {
            if (m_place)
                ++*m_place;
        }

        ~PlaceForUnwinder()
        {
            if (m_place)
                --*m_place;
        }

        PlaceForUnwinder(const PlaceForUnwinder &) = delete;
        PlaceForUnwinder &operator=(const PlaceForUnwinder &) = delete;

    private:
#if defined(__x86_64__)
        greg_t *m_place = nullptr;
#else
        decltype(mcontext_t::pc) *m_place = nullptr;
#endif
    };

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
            _Unwind_Backtrace(add_frame, nullptr);
        }
        else
        {
            const PlaceForUnwinder moved {context};
            _Unwind_Backtrace(add_frame, nullptr);
        }
        // A core dump shows the place itself.
        place = old_place;
#elif defined(__x86_64__)
        greg_t &place = context.uc_mcontext.gregs[REG_RIP];
        greg_t &stack = context.uc_mcontext.gregs[REG_RSP];
        const greg_t old_place = place;
        const greg_t old_stack = stack;
        const greg_t caller = can_unwind(place) ? 0 : (*reinterpret_cast<const greg_t *>(stack) - 1);
        if ((caller != 0) && can_unwind(caller))
        {
            trace.place = place;
            trace.caller = caller;
            place = caller;
            stack += sizeof(greg_t);
            _Unwind_Backtrace(add_frame, nullptr);
        }
        else
        {
            const PlaceForUnwinder moved {context};
            _Unwind_Backtrace(add_frame, nullptr);
        }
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

    // Another thread ends the program.
    [[noreturn]] void wait_for_end()
    {
        if (::gettid() == ::getpid())
            main_thread_waits = true;
        for (;;) ::pause();
    }

    struct Fault
    {
        siginfo_t *info;
        void *context;
    };

    // Rust tells of a stack that overflows and then aborts, which leads back to `handle`. Otherwise it only takes its
    // handler off. If SIGABRT were blocked, `abort` would end the program without a report.
    void ask_rust(Fault fault)
    {
        // All others wait, so the stack has one user.
        static std::atomic<bool> is_asked {false};
        if (is_asked.exchange(true))
            wait_for_end();

        const auto run = [](void *argument)
        {
#if defined(__aarch64__) || defined(__x86_64__)
            // The next signal would start at the top of the small stack again, over what is still in use there. Without
            // that stack it goes on here. The end of the handler brings the small one back.
            stack_t none {};
            none.ss_flags = SS_DISABLE;
            ::sigaltstack(&none, nullptr);
#endif
            const auto *fault = static_cast<const Fault *>(argument);
            sigset_t aborts;
            sigemptyset(&aborts);
            sigaddset(&aborts, SIGABRT);
            ::pthread_sigmask(SIG_UNBLOCK, &aborts, nullptr);
            {
                // The trace of that abort leads through this place too.
                const PlaceForUnwinder moved {*static_cast<ucontext_t *>(fault->context)};
                rust_action.sa_sigaction(SIGSEGV, fault->info, fault->context);
            }
            ::pthread_sigmask(SIG_BLOCK, &aborts, nullptr);
        };
#if defined(__aarch64__) || defined(__x86_64__)
        mr_call_on_stack(&fault, run, overflow_stack.data() + overflow_stack.size());
#else
        run(&fault);
#endif
    }

    void handle(const int signal, siginfo_t *info, void *context)
    {
        if ((signal == SIGSEGV) && (rust_action.sa_flags & SA_SIGINFO))
            ask_rust({info, context});

        static std::atomic<pid_t> reporter {0};
        const pid_t self = ::gettid();
        pid_t before = 0;
        if (reporter.compare_exchange_strong(before, self))
            report_on_large_stack({((signal == SIGABRT) ? "SIGABRT" : "SIGSEGV"), static_cast<ucontext_t *>(context)});
        else if (before != self)
            wait_for_end();

        // The signal waits until this function returns, so a core dump shows the place of the crash.
        ::signal(signal, SIG_DFL);
        ::raise(signal);
    }
}

#if !defined(__GLIBC__) && defined(__x86_64__)
// Takes the place of the one in musl, to which a handler returns. That one does not tell where the registers of the
// interrupted code are, so a trace would end at the handler. The stack pointer leads to an `ucontext_t`, and the numbers
// are places in it. The unwinder looks at the byte before a return address, hence the `nop`.
asm(R"(
.macro mr_saved register, low, high
    .cfi_escape 0x10, \register, 3, 0x77, \low, \high
.endm
.macro mr_saved_near register, place
    .cfi_escape 0x10, \register, 2, 0x77, \place
.endm
.pushsection .text
    .cfi_startproc
    .cfi_signal_frame
    .cfi_escape 0x0f, 4, 0x77, 0xa0, 0x01, 0x06
    mr_saved_near 8, 0x28
    mr_saved_near 9, 0x30
    mr_saved_near 10, 0x38
    mr_saved 11, 0xc0, 0x00
    mr_saved 12, 0xc8, 0x00
    mr_saved 13, 0xd0, 0x00
    mr_saved 14, 0xd8, 0x00
    mr_saved 15, 0xe0, 0x00
    mr_saved 5, 0xe8, 0x00
    mr_saved 4, 0xf0, 0x00
    mr_saved 6, 0xf8, 0x00
    mr_saved 3, 0x80, 0x01
    mr_saved 1, 0x88, 0x01
    mr_saved 0, 0x90, 0x01
    mr_saved 2, 0x98, 0x01
    mr_saved 16, 0xa8, 0x01
    nop
.type __restore_rt, @function
.hidden __restore_rt
.globl __restore_rt
__restore_rt:
    movq $15, %rax
    syscall
    .cfi_endproc
.size __restore_rt, . - __restore_rt
.popsection
)");
#endif

#if !defined(__GLIBC__)
// Sends SIGABRT to this thread. The functions of musl have no description of their stack either, so this must not be one
// of them, or a trace would end there.
[[gnu::always_inline]] static inline void abort_thread(const long process, const long thread)
{
#if defined(__x86_64__)
    long result = SYS_tgkill;
    asm volatile("syscall" : "+a"(result) : "D"(process), "S"(thread), "d"(static_cast<long>(SIGABRT))
        : "rcx", "r11", "memory");
#elif defined(__aarch64__)
    register long number asm("x8") = SYS_tgkill;
    register long first asm("x0") = process;
    register long second asm("x1") = thread;
    register long third asm("x2") = SIGABRT;
    asm volatile("svc 0" : "+r"(first) : "r"(number), "r"(second), "r"(third) : "memory", "cc");
#else
    ::syscall(SYS_tgkill, process, thread, SIGABRT);
#endif
}

// Takes the place of the one in musl, where a trace would end.
extern "C" [[noreturn]] void abort()
{
    const long process = ::getpid();
    const long thread = ::gettid();
    abort_thread(process, thread);
    // Something ignores or blocks the signal.
    ::signal(SIGABRT, SIG_DFL);
    sigset_t aborts;
    sigemptyset(&aborts);
    sigaddset(&aborts, SIGABRT);
    ::pthread_sigmask(SIG_UNBLOCK, &aborts, nullptr);
    abort_thread(process, thread);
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
