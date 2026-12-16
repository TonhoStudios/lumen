#ifndef LUMEN_WEBVIEW_H
#define LUMEN_WEBVIEW_H
#include <stddef.h>
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif
typedef uint64_t lumen_view;
typedef void (*lumen_reply)(const uint8_t *bytes, size_t length, uintptr_t context);
uint32_t lumen_abi_version(void);
/* Pass NULL,0 for discovery. All handles are bound to the calling thread. */
lumen_view lumen_open(const uint8_t *absolute_path, size_t length);
/* 0 success, 1 runtime error, -1 invalid call. The buffer expires on callback return. */
int32_t lumen_call(lumen_view view, const uint8_t *command, size_t length, lumen_reply reply, uintptr_t context);
int32_t lumen_close(lumen_view view);
#ifdef __cplusplus
}
#endif
#endif
