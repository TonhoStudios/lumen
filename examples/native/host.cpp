#include "lumen_webview.hpp"
int main() {
    lumen::WebView view;
    view.load_html("<title>Cpp</title>");
    return view.command("title") == "Cpp" ? 0 : 1;
}
