// C++ called from Rust and calling Rust (main.rs).
#include <chrono>
#include <condition_variable>
#include <cstdint>
#include <cstdio>
#include <exception>
#include <mutex>
#include <stdexcept>
#include <string>
#include <thread>
#include <vector>

extern "C" {
int rust_callback(int n);            // calls cxx_throw(n)
void rust_panics();                  // panics
void note(const char *what);         // main.rs keeps the order of these
void cxx_throw(int n);
}

struct Guard {
    const char *name;
    ~Guard() { note(name); }
};

struct MixedError : std::runtime_error {
    int code;
    MixedError(int c) : std::runtime_error("mixed " + std::to_string(c)), code(c) {}
};

// A static object, and one whose destructor Rust sees at exit.
static std::vector<std::string> names{"one", "two"};
static struct Last {
    ~Last() { note("static destructor"); }
} last;
static thread_local struct Local {
    int v = 3;
    ~Local() { note("thread_local destructor"); }
} local;

extern "C" int cxx_catches(int n) {
    try {
        Guard g{"C++ guard"};
        if (n)
            throw MixedError(n);
        return 0;
    } catch (const std::exception &e) {
        return e.what() == "mixed " + std::to_string(n) ? static_cast<const MixedError &>(e).code : -1;
    }
}

void cxx_throw(int n) { throw MixedError(n); }

// C++ -> Rust -> C++ throws.
extern "C" int cxx_through_rust(int n) {
    try {
        return rust_callback(n);
    } catch (const MixedError &e) {
        return -e.code;
    }
}

// Rust -> C++ -> Rust panics: the panic goes on, past this catch.
extern "C" void cxx_around_panic() {
    Guard g{"C++ guard around a panic"};
    rust_panics();
}

extern "C" int cxx_catch_all_panic() {
    try {
        rust_panics();
    } catch (const std::exception &) {
        return 1;
    } catch (...) {
        note("catch (...)");
        throw;
    }
    return 0;
}

// How many of 100 waits of 5 ms did not end as timeouts, after 5 ms.
extern "C" int cxx_timed_waits() {
    using namespace std::chrono;
    std::mutex m;
    std::condition_variable cv;
    std::unique_lock l(m);
    int bad = 0;
    for (int i = 0; i < 100; i++) {
        auto start = steady_clock::now();
        bool timeout = cv.wait_for(l, 5ms) == std::cv_status::timeout;
        bad += !timeout || steady_clock::now() - start < 5ms;
    }
    return bad;
}

extern "C" int cxx_static_names() { return (int)names.size() * 10 + (int)names[1].size(); }
extern "C" int cxx_thread_local() { return ++local.v; }
extern "C" int cxx_thread() {
    int got = 0;
    std::thread([&] {
        try {
            got = rust_callback(5);
        } catch (const MixedError &e) {
            got = e.code;
        }
    }).join();
    return got;
}
