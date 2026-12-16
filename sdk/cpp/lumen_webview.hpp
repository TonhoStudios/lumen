#pragma once
#include "lumen_webview.h"
#include <stdexcept>
#include <string>
namespace lumen {
class WebView {
    lumen_view id;
    struct Result { std::string bytes; bool failed = false; };
    static void receive(const uint8_t *bytes, size_t length, uintptr_t context) noexcept {
        auto *out = reinterpret_cast<Result *>(context);
        try { out->bytes.assign(reinterpret_cast<const char *>(bytes), length); }
        catch (...) { out->failed = true; }
    }
public:
    explicit WebView(const std::string& path = {}) :
        id(lumen_open(reinterpret_cast<const uint8_t *>(path.data()), path.size())) {
        if (!id) throw std::runtime_error("Lumen startup failed");
    }
    WebView(const WebView&) = delete;
    WebView& operator=(const WebView&) = delete;
    ~WebView() { lumen_close(id); }
    std::string command(const std::string& cmd) {
        Result result;
        auto code = lumen_call(id, reinterpret_cast<const uint8_t *>(cmd.data()), cmd.size(),
                               receive, reinterpret_cast<uintptr_t>(&result));
        if (code || result.failed) throw std::runtime_error("Lumen command failed");
        return result.bytes;
    }
    void load_html(const std::string& html) { command("html " + html); }
    void load_url(const std::string& url) { command("url " + url); }
    void show() { command("show"); }
};
}
