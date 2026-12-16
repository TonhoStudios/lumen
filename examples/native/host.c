#include "lumen_webview.h"
#include <stdio.h>
#include <string.h>
static void check(const uint8_t *data, size_t n, uintptr_t ctx) {
    *(int *)ctx = n == 1 && data[0] == '3';
}
int main(void) {
    if (lumen_abi_version() != 1) return 1;
    lumen_view view = lumen_open(NULL, 0);
    if (!view) return 2;
    const char *page = "html <title>C</title>";
    const char *js = "eval 1+2";
    int valid = 0;
    int status = lumen_call(view, (const uint8_t *)page, strlen(page), NULL, 0);
    status |= lumen_call(view, (const uint8_t *)js, strlen(js), check, (uintptr_t)&valid);
    status |= lumen_close(view);
    return status || !valid;
}
