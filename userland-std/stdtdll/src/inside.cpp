// C++ in a DLL with Rust's std (lib.rs's dll_cxx).
#include <stdexcept>
#include <string>

static int *gone;
static struct Static {
    std::string name = "constructed when the DLL was loaded";
    ~Static() {
        if (gone)
            *gone = (int)name.size();
    }
} object;

// 35 when an exception was caught; `*flag` gets that when the DLL goes.
extern "C" int inside_cxx(int *flag) {
    gone = flag;
    try {
        throw std::runtime_error(object.name);
    } catch (const std::exception &e) {
        return (int)std::string(e.what()).size();
    }
}
